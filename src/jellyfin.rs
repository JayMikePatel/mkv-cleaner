use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use reqwest::Client;
use serde::Serialize;
use tracing::{info, warn};

use crate::config::Config;

#[derive(Serialize)]
struct MediaUpdatePayload {
    #[serde(rename = "Updates")]
    updates: Vec<MediaUpdateItem>,
}

#[derive(Serialize)]
struct MediaUpdateItem {
    #[serde(rename = "Path")]
    path: String,
    #[serde(rename = "UpdateType")]
    update_type: &'static str,
}

#[derive(Clone)]
pub struct JellyfinClient {
    http: Client,
    cfg: Config,
}

impl JellyfinClient {
    pub fn new(cfg: Config) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("failed to build reqwest client");
        Self { http, cfg }
    }

    fn map_local_to_jellyfin_path(&self, local_path: &Path) -> String {
        if let Some(jf_prefix) = Config::clean_opt(&self.cfg.jellyfin_path_prefix) {
            if let Ok(rel) = local_path.strip_prefix(&self.cfg.media_root) {
                let base = jf_prefix.trim_end_matches('/');
                return format!("{}/{}", base, rel.to_string_lossy().trim_start_matches('/'));
            }
        }
        local_path.to_string_lossy().into_owned()
    }

    /// Notify Jellyfin that a single media file was modified so it re-probes MediaStreams
    /// without triggering a full library scan.
    pub async fn notify_modified(&self, local_path: &Path) -> Result<()> {
        let Some(api_key) = Config::clean_opt(&self.cfg.jellyfin_api_key) else {
            return Ok(());
        };

        let jf_path = self.map_local_to_jellyfin_path(local_path);
        let url = format!(
            "{}/Library/Media/Updated",
            self.cfg.jellyfin_url.trim_end_matches('/')
        );

        let payload = MediaUpdatePayload {
            updates: vec![MediaUpdateItem {
                path: jf_path.clone(),
                update_type: "Modified",
            }],
        };

        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("MediaBrowser Token=\"{}\"", api_key))
            .json(&payload)
            .send()
            .await;

        match resp {
            Ok(r) if r.status().is_success() => {
                info!(jellyfin_path = %jf_path, "triggered Jellyfin metadata refresh");
            }
            Ok(r) => {
                warn!(
                    jellyfin_path = %jf_path,
                    status = %r.status(),
                    "Jellyfin metadata refresh returned non-success status"
                );
            }
            Err(e) => {
                warn!(
                    jellyfin_path = %jf_path,
                    error = %e,
                    "failed to notify Jellyfin for metadata refresh"
                );
            }
        }

        Ok(())
    }
}
