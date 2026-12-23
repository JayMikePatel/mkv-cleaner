use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use tokio::process::Command;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MkvInfo {
    #[serde(default)]
    pub container: Container,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Container {
    #[serde(default)]
    pub properties: ContainerProperties,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContainerProperties {
    /// Total container duration in nanoseconds as reported by `mkvmerge -J`.
    #[serde(default)]
    pub duration: Option<u64>,
}

impl MkvInfo {
    /// Total container duration in seconds, if present in `mkvmerge -J` output.
    pub fn duration_secs(&self) -> Option<f64> {
        self.container
            .properties
            .duration
            .map(|ns| ns as f64 / 1_000_000_000.0)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    pub id: u64,
    #[serde(rename = "type")]
    pub track_type: String,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub properties: TrackProperties,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrackProperties {
    #[serde(default)]
    pub codec_id: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub language_ietf: Option<String>,
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub default_track: Option<bool>,
    #[serde(default)]
    pub forced_track: Option<bool>,
    #[serde(default)]
    pub flag_hearing_impaired: Option<bool>,
    #[serde(default)]
    pub flag_commentary: Option<bool>,
    #[serde(default)]
    pub flag_visual_impaired: Option<bool>,
    #[serde(default)]
    pub audio_channels: Option<u32>,
}

impl Track {
    /// Best available language tag from mkvmerge metadata (prefers IETF if present, falls back to ISO 639-2).
    pub fn raw_language(&self) -> &str {
        if let Some(ref ietf) = self.properties.language_ietf {
            if !ietf.trim().is_empty() {
                return ietf.as_str();
            }
        }
        self.properties
            .language
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("und")
    }

    pub fn is_default(&self) -> bool {
        self.properties.default_track.unwrap_or(false)
    }

    pub fn is_forced(&self) -> bool {
        if self.properties.forced_track.unwrap_or(false) {
            return true;
        }
        self.properties
            .track_name
            .as_deref()
            .map(|n| n.to_ascii_lowercase().contains("forced"))
            .unwrap_or(false)
    }

    pub fn is_sdh(&self) -> bool {
        if self.properties.flag_hearing_impaired.unwrap_or(false) {
            return true;
        }
        self.properties
            .track_name
            .as_deref()
            .map(|n| {
                let lower = n.to_ascii_lowercase();
                lower.contains("sdh") || lower.contains("hearing impaired") || lower.contains("cc")
            })
            .unwrap_or(false)
    }

    pub fn is_commentary_or_ad(&self) -> bool {
        if self.properties.flag_commentary.unwrap_or(false)
            || self.properties.flag_visual_impaired.unwrap_or(false)
        {
            return true;
        }
        self.properties
            .track_name
            .as_deref()
            .map(|n| {
                let lower = n.to_ascii_lowercase();
                lower.contains("commentary")
                    || lower.contains("director")
                    || lower.contains("audio description")
                    || lower.contains("descriptive")
            })
            .unwrap_or(false)
    }

    pub fn codec_id_upper(&self) -> String {
        self.properties
            .codec_id
            .as_deref()
            .unwrap_or(&self.codec)
            .to_ascii_uppercase()
    }
}

/// Inspect an MKV file with `mkvmerge -J`.
pub async fn identify(path: &Path) -> Result<MkvInfo> {
    let output = Command::new("mkvmerge")
        .arg("-J")
        .arg(path)
        .output()
        .await
        .with_context(|| format!("failed to execute mkvmerge -J on {}", path.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!(
            "mkvmerge -J failed for {} (exit {:?}): {} {}",
            path.display(),
            output.status.code(),
            stderr.trim(),
            stdout.trim()
        );
    }

    let info: MkvInfo = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("failed to parse mkvmerge -J JSON for {}", path.display()))?;

    Ok(info)
}
