use std::path::PathBuf;

use clap::{ArgAction, Parser, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CleanScope {
    /// Only remux files that exceed MAX_STREAMS, have a suboptimal default audio track,
    /// or lack a Tizen-compatible audio track (when ADD_COMPAT_AUDIO=true).
    Needed,
    /// Remux any file that contains unwanted audio or subtitle languages.
    All,
}

#[derive(Parser, Debug, Clone)]
#[command(
    name = "mkv-cleaner",
    version = crate::version::FULL_VERSION,
    about = "Lossless MKV track-stripping service using mkvmerge for Samsung Tizen 4.0 Direct Play"
)]
pub struct Config {
    /// Run as an always-on webhook listener + daily catch-up scanner (default mode).
    #[arg(long, default_value_t = false)]
    pub serve: bool,

    /// Run a one-time scan over MEDIA_ROOT and exit.
    #[arg(long, default_value_t = false)]
    pub scan_all: bool,

    /// Clean a single MKV file and exit.
    #[arg(long)]
    pub file: Option<PathBuf>,

    /// Perform a local healthcheck against LISTEN_ADDR and exit 0 if healthy.
    #[arg(long, default_value_t = false)]
    pub healthcheck: bool,

    /// HTTP listen address for webhook & health endpoints.
    #[arg(long, env = "LISTEN_ADDR", default_value = "0.0.0.0:8787")]
    pub listen_addr: String,

    /// Root directory of media files on ZFS.
    #[arg(long, env = "MEDIA_ROOT", default_value = "/tank/media")]
    pub media_root: PathBuf,

    /// Path to SQLite state tracking database.
    #[arg(long, env = "DB_PATH", default_value = "/data/mkv-cleaner.db")]
    pub db_path: PathBuf,

    /// Preview planned changes without modifying files or notifying Jellyfin.
    #[arg(long, env = "DRY_RUN", default_value_t = true, action = ArgAction::Set)]
    pub dry_run: bool,

    /// Maximum total streams permitted for Direct Play (Samsung Tizen 4.0 limit = 32).
    #[arg(long, env = "MAX_STREAMS", default_value_t = 32)]
    pub max_streams: usize,

    /// Library cleaning scope: `needed` (performance-optimized default) or `all`.
    #[arg(long, env = "CLEAN_SCOPE", value_enum, default_value_t = CleanScope::Needed)]
    pub clean_scope: CleanScope,

    /// For TrueHD/DTS-only releases with no Tizen-compatible audio, synthesize an EAC3 5.1 640k
    /// audio-only track via ffmpeg and mux losslessly via mkvmerge (preserves DV 8.1 + HDR10+).
    #[arg(long, env = "ADD_COMPAT_AUDIO", default_value_t = true, action = ArgAction::Set)]
    pub add_compat_audio: bool,

    /// When original language is not English, prefer original language over English for default audio.
    #[arg(long, env = "PREFER_ORIGINAL_AUDIO", default_value_t = false, action = ArgAction::Set)]
    pub prefer_original_audio: bool,

    /// Delay in seconds after receiving a Sonarr/Radarr webhook before processing the file.
    #[arg(long, env = "WEBHOOK_DELAY_SECS", default_value_t = 15)]
    pub webhook_delay_secs: u64,

    /// Interval in hours between background catch-up scans (0 disables periodic scan).
    #[arg(long, env = "CATCHUP_INTERVAL_HOURS", default_value_t = 24)]
    pub catchup_interval_hours: u64,

    /// Sonarr base URL.
    #[arg(long, env = "SONARR_URL", default_value = "http://host.containers.internal:8989")]
    pub sonarr_url: String,

    /// Sonarr API key.
    #[arg(long, env = "SONARR_API_KEY")]
    pub sonarr_api_key: Option<String>,

    /// Optional path prefix seen by Sonarr that maps to MEDIA_ROOT.
    #[arg(long, env = "SONARR_PATH_PREFIX")]
    pub sonarr_path_prefix: Option<String>,

    /// Radarr base URL.
    #[arg(long, env = "RADARR_URL", default_value = "http://host.containers.internal:7878")]
    pub radarr_url: String,

    /// Radarr API key.
    #[arg(long, env = "RADARR_API_KEY")]
    pub radarr_api_key: Option<String>,

    /// Optional path prefix seen by Radarr that maps to MEDIA_ROOT.
    #[arg(long, env = "RADARR_PATH_PREFIX")]
    pub radarr_path_prefix: Option<String>,

    /// Jellyfin base URL.
    #[arg(long, env = "JELLYFIN_URL", default_value = "http://host.containers.internal:8096")]
    pub jellyfin_url: String,

    /// Jellyfin API key.
    #[arg(long, env = "JELLYFIN_API_KEY")]
    pub jellyfin_api_key: Option<String>,

    /// Optional path prefix seen by Jellyfin that maps to MEDIA_ROOT.
    #[arg(long, env = "JELLYFIN_PATH_PREFIX")]
    pub jellyfin_path_prefix: Option<String>,
}

impl Config {
    /// Normalize an optional env var so empty strings are treated as None.
    pub fn clean_opt(opt: &Option<String>) -> Option<&str> {
        opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}
