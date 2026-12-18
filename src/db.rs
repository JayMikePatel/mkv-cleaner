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
}
