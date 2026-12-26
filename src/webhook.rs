use std::path::PathBuf;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::arr::ArrClient;
use crate::config::Config;
use crate::lang::normalize_lang;

#[derive(Debug, Clone)]
pub struct Job {
    pub path: PathBuf,
    pub original_lang_hint: Option<String>,
    pub source: &'static str,
}

#[derive(Clone)]
pub struct AppState {
    pub tx: mpsc::Sender<Job>,
    pub arr: ArrClient,
    pub cfg: Config,
}

#[derive(Debug, Deserialize)]
struct WebhookLang {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SonarrSeriesPayload {
    path: Option<String>,
    #[serde(rename = "originalLanguage")]
    original_language: Option<WebhookLang>,
}

#[derive(Debug, Deserialize)]
struct SonarrEpisodeFilePayload {
    path: Option<String>,
    #[serde(rename = "relativePath")]
    relative_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SonarrWebhook {
    #[serde(rename = "eventType")]
    event_type: Option<String>,
    series: Option<SonarrSeriesPayload>,
    #[serde(rename = "episodeFile")]
    episode_file: Option<SonarrEpisodeFilePayload>,
    #[serde(rename = "episodeFiles")]
    episode_files: Option<Vec<SonarrEpisodeFilePayload>>,
}

#[derive(Debug, Deserialize)]
struct RadarrMoviePayload {
    #[serde(rename = "folderPath")]
    folder_path: Option<String>,
    #[serde(rename = "originalLanguage")]
    original_language: Option<WebhookLang>,
}

#[derive(Debug, Deserialize)]
struct RadarrMovieFilePayload {
    path: Option<String>,
    #[serde(rename = "relativePath")]
    relative_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RadarrWebhook {
    #[serde(rename = "eventType")]
    event_type: Option<String>,
    movie: Option<RadarrMoviePayload>,
    #[serde(rename = "movieFile")]
    movie_file: Option<RadarrMovieFilePayload>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/webhook/sonarr", post(handle_sonarr))
        .route("/webhook/radarr", post(handle_radarr))
        .with_state(state)
}

async fn health() -> (StatusCode, Json<Value>) {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "version": crate::version::VERSION,
            "git_sha": crate::version::GIT_SHA,
        })),
    )
}

async fn handle_sonarr(
    State(state): State<AppState>,
    Json(payload): Json<SonarrWebhook>,
) -> (StatusCode, Json<Value>) {
    let event = payload.event_type.as_deref().unwrap_or("Unknown");
    if event.eq_ignore_ascii_case("Test") {
        info!("received Sonarr test webhook");
        return (StatusCode::OK, Json(json!({ "ok": true, "event": "Test" })));
    }

    let orig_lang = payload
        .series
        .as_ref()
        .and_then(|s| s.original_language.as_ref())
        .and_then(|l| l.name.as_deref())
        .map(normalize_lang);

    let series_dir = payload.series.as_ref().and_then(|s| s.path.as_deref());
    let mut raw_paths = Vec::new();

    if let Some(ref ef) = payload.episode_file {
        if let Some(p) = resolve_payload_path(ef.path.as_deref(), series_dir, ef.relative_path.as_deref()) {
            raw_paths.push(p);
        }
    }
    if let Some(ref files) = payload.episode_files {
        for ef in files {
            if let Some(p) = resolve_payload_path(ef.path.as_deref(), series_dir, ef.relative_path.as_deref()) {
                raw_paths.push(p);
            }
        }
    }

    if raw_paths.is_empty() {
        info!(event = %event, "Sonarr webhook had no episode file paths; ignoring");
        return (StatusCode::OK, Json(json!({ "ok": true, "queued": 0 })));
    }

    let count = raw_paths.len();
    for raw in raw_paths {
        let local_path = state
            .arr
            .map_arr_path_to_local(&raw, &state.cfg.sonarr_path_prefix);
        schedule_delayed_job(
            state.tx.clone(),
            state.cfg.webhook_delay_secs,
            Job {
                path: local_path,
                original_lang_hint: orig_lang.clone(),
                source: "sonarr-webhook",
            },
        );
    }

    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "queued": count })))
}

async fn handle_radarr(
    State(state): State<AppState>,
    Json(payload): Json<RadarrWebhook>,
) -> (StatusCode, Json<Value>) {
    let event = payload.event_type.as_deref().unwrap_or("Unknown");
    if event.eq_ignore_ascii_case("Test") {
        info!("received Radarr test webhook");
        return (StatusCode::OK, Json(json!({ "ok": true, "event": "Test" })));
    }

    let orig_lang = payload
        .movie
        .as_ref()
        .and_then(|m| m.original_language.as_ref())
        .and_then(|l| l.name.as_deref())
        .map(normalize_lang);

    let folder = payload.movie.as_ref().and_then(|m| m.folder_path.as_deref());
    let raw_path = payload.movie_file.as_ref().and_then(|mf| {
        resolve_payload_path(mf.path.as_deref(), folder, mf.relative_path.as_deref())
    });

    let Some(raw) = raw_path else {
        info!(event = %event, "Radarr webhook had no movie file path; ignoring");
        return (StatusCode::OK, Json(json!({ "ok": true, "queued": 0 })));
    };

    let local_path = state
        .arr
        .map_arr_path_to_local(&raw, &state.cfg.radarr_path_prefix);

    schedule_delayed_job(
        state.tx.clone(),
        state.cfg.webhook_delay_secs,
        Job {
            path: local_path,
            original_lang_hint: orig_lang,
            source: "radarr-webhook",
        },
    );

    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "queued": 1 })))
}

fn resolve_payload_path(
    abs_path: Option<&str>,
    parent_dir: Option<&str>,
    rel_path: Option<&str>,
) -> Option<String> {
    if let Some(p) = abs_path.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    if let (Some(dir), Some(rel)) = (
        parent_dir.map(str::trim).filter(|s| !s.is_empty()),
        rel_path.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        return Some(format!(
            "{}/{}",
            dir.trim_end_matches('/'),
            rel.trim_start_matches('/')
        ));
    }
    None
}

fn schedule_delayed_job(tx: mpsc::Sender<Job>, delay_secs: u64, job: Job) {
    info!(
        source = job.source,
        file = %job.path.display(),
        delay_secs = delay_secs,
        "scheduled post-import clean job"
    );
    tokio::spawn(async move {
        if delay_secs > 0 {
            tokio::time::sleep(Duration::from_secs(delay_secs)).await;
        }
        if let Err(e) = tx.send(job).await {
            warn!(error = %e, "failed to enqueue webhook job");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn health_returns_version_metadata() {
        let (status, Json(body)) = health().await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");
        assert_eq!(body["version"], crate::version::VERSION);
        assert_eq!(body["git_sha"], crate::version::GIT_SHA);
    }
}
