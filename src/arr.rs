use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use reqwest::Client;
use serde::Deserialize;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::lang::normalize_lang;

#[derive(Debug, Deserialize)]
struct ArrLanguage {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SonarrSeries {
    path: Option<String>,
    #[serde(rename = "originalLanguage")]
    original_language: Option<ArrLanguage>,
}

#[derive(Debug, Deserialize)]
struct RadarrMovie {
    path: Option<String>,
    #[serde(rename = "originalLanguage")]
    original_language: Option<ArrLanguage>,
}

struct CachedMap {
    /// Lowercased directory prefix -> normalized 3-letter original language code.
    dir_langs: HashMap<String, String>,
    refreshed_at: Instant,
}

#[derive(Clone)]
pub struct ArrClient {
    http: Client,
    cfg: Config,
    cache: Arc<RwLock<Option<CachedMap>>>,
}

impl ArrClient {
    pub fn new(cfg: Config) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .expect("failed to build reqwest client");
        Self {
            http,
            cfg,
            cache: Arc::new(RwLock::new(None)),
        }
    }

    /// Map a path reported by Sonarr/Radarr into the container's `MEDIA_ROOT` path.
    pub fn map_arr_path_to_local(&self, raw_path: &str, prefix_opt: &Option<String>) -> PathBuf {
        if let Some(prefix) = Config::clean_opt(prefix_opt) {
            let trimmed_prefix = prefix.trim_end_matches('/');
            if let Some(rest) = raw_path.strip_prefix(trimmed_prefix) {
                let rel = rest.trim_start_matches('/');
                return self.cfg.media_root.join(rel);
            }
        }
        PathBuf::from(raw_path)
    }

    /// Force-refresh the cached series/movie original-language map from Sonarr & Radarr.
    pub async fn refresh_cache(&self) -> Result<()> {
        let mut dir_langs = HashMap::new();

        if let Some(api_key) = Config::clean_opt(&self.cfg.sonarr_api_key) {
            match self.fetch_sonarr_languages(api_key).await {
                Ok(entries) => {
                    info!(count = entries.len(), "loaded Sonarr original languages");
                    for (dir, lang) in entries {
                        dir_langs.insert(dir, lang);
                    }
                }
                Err(e) => warn!(error = %e, "failed to fetch Sonarr series list"),
            }
        }

        if let Some(api_key) = Config::clean_opt(&self.cfg.radarr_api_key) {
            match self.fetch_radarr_languages(api_key).await {
                Ok(entries) => {
                    info!(count = entries.len(), "loaded Radarr original languages");
                    for (dir, lang) in entries {
                        dir_langs.insert(dir, lang);
                    }
                }
                Err(e) => warn!(error = %e, "failed to fetch Radarr movie list"),
            }
        }

        let mut guard = self.cache.write().await;
        *guard = Some(CachedMap {
            dir_langs,
            refreshed_at: Instant::now(),
        });
        Ok(())
    }

    /// Resolve a file's original language (ISO 639-2/T 3-letter code) using the cached
    /// Sonarr/Radarr directory mapping, refreshing if stale (>30 minutes).
    pub async fn lookup_original_language(&self, file_path: &Path) -> Option<String> {
        let needs_refresh = {
            let guard = self.cache.read().await;
            match &*guard {
                None => true,
                Some(c) => c.refreshed_at.elapsed() > Duration::from_secs(1800),
            }
        };

        if needs_refresh {
            let _ = self.refresh_cache().await;
        }

        let guard = self.cache.read().await;
        let map = guard.as_ref()?;

        // Walk ancestor directories from deepest to shallowest to match Sonarr series / Radarr movie folder.
        let mut current = file_path.parent();
        while let Some(dir) = current {
            let key = normalize_dir_key(dir);
            if let Some(lang) = map.dir_langs.get(&key) {
                debug!(file = %file_path.display(), original_lang = %lang, "matched original language from *arr");
                return Some(lang.clone());
            }
            current = dir.parent();
        }

        None
    }

    async fn fetch_sonarr_languages(&self, api_key: &str) -> Result<Vec<(String, String)>> {
        let url = format!("{}/api/v3/series", self.cfg.sonarr_url.trim_end_matches('/'));
        let series: Vec<SonarrSeries> = self
            .http
            .get(&url)
            .header("X-Api-Key", api_key)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let mut out = Vec::with_capacity(series.len());
        for s in series {
            if let (Some(path), Some(lang_name)) = (
                s.path,
                s.original_language.and_then(|l| l.name),
            ) {
                let local = self.map_arr_path_to_local(&path, &self.cfg.sonarr_path_prefix);
                out.push((normalize_dir_key(&local), normalize_lang(&lang_name)));
            }
        }
        Ok(out)
    }

    async fn fetch_radarr_languages(&self, api_key: &str) -> Result<Vec<(String, String)>> {
        let url = format!("{}/api/v3/movie", self.cfg.radarr_url.trim_end_matches('/'));
        let movies: Vec<RadarrMovie> = self
            .http
            .get(&url)
            .header("X-Api-Key", api_key)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let mut out = Vec::with_capacity(movies.len());
        for m in movies {
            if let (Some(path), Some(lang_name)) = (
                m.path,
                m.original_language.and_then(|l| l.name),
            ) {
                let local = self.map_arr_path_to_local(&path, &self.cfg.radarr_path_prefix);
                out.push((normalize_dir_key(&local), normalize_lang(&lang_name)));
            }
        }
        Ok(out)
    }
}

fn normalize_dir_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches('/')
        .to_ascii_lowercase()
}
