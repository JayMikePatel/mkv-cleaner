use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone)]
pub struct FileRecord {
    pub path: String,
    pub mtime_secs: i64,
    pub size_bytes: u64,
    pub status: String,
    pub streams_before: usize,
    pub streams_after: usize,
    pub note: String,
}

pub struct StateDb {
    conn: Mutex<Connection>,
}

impl StateDb {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create DB parent dir {}", parent.display())
                })?;
            }
        }

        let conn = Connection::open(db_path)
            .with_context(|| format!("failed to open SQLite DB at {}", db_path.display()))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS files (
                 path           TEXT PRIMARY KEY,
                 mtime_secs     INTEGER NOT NULL,
                 size_bytes     INTEGER NOT NULL,
                 status         TEXT NOT NULL,
                 streams_before INTEGER NOT NULL,
                 streams_after  INTEGER NOT NULL,
                 cleaned_at     TEXT NOT NULL,
                 note           TEXT NOT NULL DEFAULT ''
             );",
        )
        .context("failed to initialize SQLite schema")?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Returns true if the exact `(path, mtime_secs, size_bytes)` has already been processed
    /// with a terminal status (`cleaned` or `skipped`).
    pub fn is_unchanged_and_processed(
        &self,
        path: &str,
        mtime_secs: i64,
        size_bytes: u64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("SQLite mutex poisoned");
        let row: Option<(i64, i64, String)> = conn
            .query_row(
                "SELECT mtime_secs, size_bytes, status FROM files WHERE path = ?1",
                params![path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .context("failed to query files table")?;

        if let Some((db_mtime, db_size, status)) = row {
            let terminal = status == "cleaned" || status == "skipped";
            if terminal && db_mtime == mtime_secs && db_size as u64 == size_bytes {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn upsert(&self, rec: &FileRecord) -> Result<()> {
        let conn = self.conn.lock().expect("SQLite mutex poisoned");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO files (path, mtime_secs, size_bytes, status, streams_before, streams_after, cleaned_at, note)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET
                 mtime_secs     = excluded.mtime_secs,
                 size_bytes     = excluded.size_bytes,
                 status         = excluded.status,
                 streams_before = excluded.streams_before,
                 streams_after  = excluded.streams_after,
                 cleaned_at     = excluded.cleaned_at,
                 note           = excluded.note",
            params![
                rec.path,
                rec.mtime_secs,
                rec.size_bytes as i64,
                rec.status,
                rec.streams_before as i64,
                rec.streams_after as i64,
                now,
                rec.note
            ],
        )
        .context("failed to upsert file state record")?;
        Ok(())
    }

    /// Delete rows whose paths are no longer present in `existing_paths`.
    pub fn prune_missing(&self, existing_paths: &HashSet<String>) -> Result<usize> {
        let mut conn = self.conn.lock().expect("SQLite mutex poisoned");
        let stale: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT path FROM files")
                .context("failed to prepare path scan for pruning")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .context("failed to query paths for pruning")?;
            let mut to_delete = Vec::new();
            for row in rows {
                let p = row.context("failed to read path row")?;
                if !existing_paths.contains(&p) {
                    to_delete.push(p);
                }
            }
            to_delete
        };

        if stale.is_empty() {
            return Ok(0);
        }

        let tx = conn
            .transaction()
            .context("failed to begin prune transaction")?;
        {
            let mut del = tx
                .prepare("DELETE FROM files WHERE path = ?1")
                .context("failed to prepare prune delete statement")?;
            for p in &stale {
                del.execute(params![p])
                    .context("failed to delete stale file row")?;
            }
        }
        tx.commit().context("failed to commit prune transaction")?;
        Ok(stale.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_only_missing_paths() {
        let mut tmp = std::env::temp_dir();
        tmp.push(format!("mkv-cleaner-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&tmp);

        let db = StateDb::open(&tmp).expect("open db");
        for p in ["/media/keep.mkv", "/media/stale1.mkv", "/media/stale2.mkv"] {
            db.upsert(&FileRecord {
                path: p.to_string(),
                mtime_secs: 100,
                size_bytes: 1000,
                status: "cleaned".to_string(),
                streams_before: 40,
                streams_after: 4,
                note: "ok".to_string(),
            })
            .expect("upsert");
        }

        let existing: HashSet<String> = ["/media/keep.mkv".to_string()].into_iter().collect();
        let pruned = db.prune_missing(&existing).expect("prune");
        assert_eq!(pruned, 2);
        assert!(db.is_unchanged_and_processed("/media/keep.mkv", 100, 1000).unwrap());
        assert!(!db.is_unchanged_and_processed("/media/stale1.mkv", 100, 1000).unwrap());

        let _ = std::fs::remove_file(&tmp);
    }
}
