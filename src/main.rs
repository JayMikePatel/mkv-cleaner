mod arr;
mod config;
mod db;
mod jellyfin;
mod lang;
mod mkv;
mod planner;
mod remux;
mod version;
mod webhook;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Parser;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use walkdir::WalkDir;

use crate::arr::ArrClient;
use crate::config::Config;
use crate::db::{FileRecord, StateDb};
use crate::jellyfin::JellyfinClient;
use crate::planner::{PlanAction, PlanOptions};
use crate::webhook::{AppState, Job};

#[derive(Debug, Default)]
struct ScanStats {
    scanned: usize,
    cached_skip: usize,
    clean_skip: usize,
    processed: usize,
    errors: usize,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cfg = Config::parse();

    if cfg.healthcheck {
        return run_healthcheck(&cfg.listen_addr).await;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("mkv_cleaner=info")),
        )
        .init();

    info!(
        version = version::VERSION,
        git_sha = version::GIT_SHA,
        dry_run = cfg.dry_run,
        max_streams = cfg.max_streams,
        clean_scope = ?cfg.clean_scope,
        add_compat_audio = cfg.add_compat_audio,
        media_root = %cfg.media_root.display(),
        db_path = %cfg.db_path.display(),
        "starting mkv-cleaner"
    );

    let db = Arc::new(StateDb::open(&cfg.db_path)?);
    let arr = ArrClient::new(cfg.clone());
    let jellyfin = JellyfinClient::new(cfg.clone());

    if let Some(ref target_file) = cfg.file {
        let _ = arr.refresh_cache().await;
        process_single_file(target_file, None, "cli-file", &cfg, &db, &arr, &jellyfin).await?;
        return Ok(());
    }

    if cfg.scan_all {
        let _ = arr.refresh_cache().await;
        let stats = run_full_scan(&cfg, &db, &arr, &jellyfin).await;
        info!(
            scanned = stats.scanned,
            cached_skip = stats.cached_skip,
            clean_skip = stats.clean_skip,
            processed = stats.processed,
            errors = stats.errors,
            dry_run = cfg.dry_run,
            "one-time --scan-all completed"
        );
        return Ok(());
    }

    // Default: --serve mode (lightweight always-on webhook listener + daily catch-up scan).
    let (tx, mut rx) = mpsc::channel::<Job>(512);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Single serialized worker prevents concurrent multi-GB 4K remuxes from thrashing the ZFS mirror.
    let worker_cfg = cfg.clone();
    let worker_db = Arc::clone(&db);
    let worker_arr = arr.clone();
    let worker_jf = jellyfin.clone();
    let worker_handle = tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            if let Err(e) = process_single_file(
                &job.path,
                job.original_lang_hint.as_deref(),
                job.source,
                &worker_cfg,
                &worker_db,
                &worker_arr,
                &worker_jf,
            )
            .await
            {
                error!(file = %job.path.display(), source = job.source, error = %e, "job failed");
            }
        }
        info!("worker queue drained; exiting");
    });

    // Periodic daily catch-up sweep to handle any files missed during downtime.
    let sched_handle = if cfg.catchup_interval_hours > 0 {
        let sched_tx = tx.clone();
        let sched_root = cfg.media_root.clone();
        let sched_arr = arr.clone();
        let sched_db = Arc::clone(&db);
        let hours = cfg.catchup_interval_hours;
        let mut sched_shutdown = shutdown_rx.clone();
        Some(tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(hours * 3600));
            // Skip immediate tick on startup so initial boot stays fast; use --scan-all for backlog.
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = sched_shutdown.changed() => {
                        break;
                    }
                    _ = interval.tick() => {}
                }

                info!(media_root = %sched_root.display(), "starting scheduled catch-up scan");
                let _ = sched_arr.refresh_cache().await;
                let files = discover_mkv_files(&sched_root);
                let checked = files.len();

                let existing_paths: HashSet<String> = files
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let pruned = match sched_db.prune_missing(&existing_paths) {
                    Ok(n) => n,
                    Err(e) => {
                        warn!(error = %e, "failed to prune stale SQLite rows during catch-up");
                        0
                    }
                };

                let mut cached_skip = 0usize;
                let mut enqueued = 0usize;
                for path in files {
                    if *sched_shutdown.borrow() {
                        break;
                    }
                    if let Ok((mtime_secs, size_bytes)) = file_fingerprint(&path).await {
                        let path_str = path.to_string_lossy();
                        if matches!(
                            sched_db.is_unchanged_and_processed(&path_str, mtime_secs, size_bytes),
                            Ok(true)
                        ) {
                            cached_skip += 1;
                            continue;
                        }
                    }

                    if sched_tx
                        .send(Job {
                            path,
                            original_lang_hint: None,
                            source: "daily-catchup",
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                    enqueued += 1;
                }

                info!(
                    checked = checked,
                    cached_skip = cached_skip,
                    enqueued = enqueued,
                    pruned = pruned,
                    "scheduled catch-up scan completed"
                );
            }
        }))
    } else {
        None
    };

    let state = AppState {
        tx,
        arr,
        cfg: cfg.clone(),
    };
    let app = webhook::router(state);

    let listener = tokio::net::TcpListener::bind(&cfg.listen_addr)
        .await
        .with_context(|| format!("failed to bind listener on {}", cfg.listen_addr))?;
    info!(listen_addr = %cfg.listen_addr, "webhook server listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = shutdown_tx.send(true);
        })
        .await
        .context("HTTP server error")?;

    // Wait for catch-up scheduler to exit and drop its sender, then drain the active worker job.
    if let Some(handle) = sched_handle {
        let _ = handle.await;
    }
    info!("waiting for active worker job to finish");
    let _ = worker_handle.await;

    Ok(())
}

async fn run_healthcheck(listen_addr: &str) -> Result<()> {
    let port: u16 = listen_addr
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8787);

    let mut stream = tokio::time::timeout(
        Duration::from_secs(3),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .context("healthcheck timed out")??;

    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;

    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).await?;
    let resp = String::from_utf8_lossy(&buf[..n]);
    if !resp.starts_with("HTTP/1.1 200") && !resp.starts_with("HTTP/1.0 200") {
        bail!("healthcheck returned unexpected response: {}", resp.trim());
    }
    Ok(())
}

fn discover_mkv_files(root: &Path) -> Vec<PathBuf> {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| is_target_mkv(p))
        .collect()
}

fn is_target_mkv(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.contains(".mkv-cleaner.") {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("mkv"))
        .unwrap_or(false)
}

async fn run_full_scan(
    cfg: &Config,
    db: &StateDb,
    arr: &ArrClient,
    jellyfin: &JellyfinClient,
) -> ScanStats {
    let files = discover_mkv_files(&cfg.media_root);
    info!(count = files.len(), root = %cfg.media_root.display(), "discovered MKV files");

    let mut stats = ScanStats::default();
    for path in files {
        stats.scanned += 1;
        match process_single_file(&path, None, "scan-all", cfg, db, arr, jellyfin).await {
            Ok(FileOutcome::CachedSkip) => stats.cached_skip += 1,
            Ok(FileOutcome::CleanSkip) => stats.clean_skip += 1,
            Ok(FileOutcome::Processed) => stats.processed += 1,
            Err(e) => {
                stats.errors += 1;
                error!(file = %path.display(), error = %e, "failed to process file");
            }
        }
    }
    stats
}

enum FileOutcome {
    CachedSkip,
    CleanSkip,
    Processed,
}

async fn process_single_file(
    path: &Path,
    original_lang_hint: Option<&str>,
    source: &str,
    cfg: &Config,
    db: &StateDb,
    arr: &ArrClient,
    jellyfin: &JellyfinClient,
) -> Result<FileOutcome> {
    let is_webhook = matches!(source, "sonarr-webhook" | "radarr-webhook");

    if !is_target_mkv(path) {
        return Ok(FileOutcome::CleanSkip);
    }
    if !path.exists() {
        warn!(file = %path.display(), source = source, "file does not exist on disk; skipping");
        return Ok(FileOutcome::CleanSkip);
    }

    let (mtime_secs, size_bytes) = file_fingerprint(path).await?;
    let path_str = path.to_string_lossy().into_owned();

    if db.is_unchanged_and_processed(&path_str, mtime_secs, size_bytes)? {
        if is_webhook {
            info!(file = %path.display(), source = source, "webhook file already processed (cached); skipped");
        }
        return Ok(FileOutcome::CachedSkip);
    }

    let info = mkv::identify(path).await?;
    let resolved_orig = match original_lang_hint {
        Some(hint) => Some(hint.to_string()),
        None => arr.lookup_original_language(path).await,
    };

    let plan = planner::build_plan(
        &info,
        &PlanOptions {
            original_lang: resolved_orig.as_deref(),
            max_streams: cfg.max_streams,
            clean_scope: cfg.clean_scope,
            add_compat_audio: cfg.add_compat_audio,
            prefer_original_audio: cfg.prefer_original_audio,
        },
    );

    if plan.action == PlanAction::Skip {
        if !cfg.dry_run {
            db.upsert(&FileRecord {
                path: path_str,
                mtime_secs,
                size_bytes,
                status: "skipped".to_string(),
                streams_before: plan.streams_before,
                streams_after: plan.streams_after,
                note: "already compliant".to_string(),
            })?;
        }
        if is_webhook {
            info!(
                file = %path.display(),
                source = source,
                streams = plan.streams_before,
                "webhook file already compliant; skipped"
            );
        }
        return Ok(FileOutcome::CleanSkip);
    }

    let reasons_joined = plan.reasons.join("; ");
    if cfg.dry_run {
        info!(
            file = %path.display(),
            source = source,
            action = ?plan.action,
            original_lang = ?resolved_orig,
            streams_before = plan.streams_before,
            streams_after = plan.streams_after,
            kept_audio = ?plan.kept_audio_ids,
            default_audio = ?plan.default_audio_track_id,
            add_eac3_compat = plan.compat_audio.is_some(),
            kept_subs = ?plan.kept_subtitle_ids,
            reasons = %reasons_joined,
            "[DRY_RUN] would process file"
        );
        return Ok(FileOutcome::Processed);
    }

    let exec_result = match plan.action {
        PlanAction::PropEditOnly => remux::execute_propedit(path, &plan).await,
        PlanAction::Remux => {
            remux::execute_remux(path, &plan, cfg.max_streams, info.duration_secs(), size_bytes)
                .await
        }
        PlanAction::Skip => unreachable!(),
    };

    let final_streams = match exec_result {
        Ok(streams) => streams,
        Err(e) => {
            let err_note = format!("error: {}", e);
            let _ = db.upsert(&FileRecord {
                path: path_str,
                mtime_secs,
                size_bytes,
                status: "error".to_string(),
                streams_before: plan.streams_before,
                streams_after: plan.streams_before,
                note: err_note.chars().take(500).collect(),
            });
            return Err(e);
        }
    };

    let (new_mtime, new_size) = file_fingerprint(path).await?;

    db.upsert(&FileRecord {
        path: path_str,
        mtime_secs: new_mtime,
        size_bytes: new_size,
        status: "cleaned".to_string(),
        streams_before: plan.streams_before,
        streams_after: final_streams,
        note: reasons_joined,
    })?;

    let _ = jellyfin.notify_modified(path).await;
    Ok(FileOutcome::Processed)
}

async fn file_fingerprint(path: &Path) -> Result<(i64, u64)> {
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("failed to stat {}", path.display()))?;
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok((mtime_secs, meta.len()))
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("received shutdown signal");
}
