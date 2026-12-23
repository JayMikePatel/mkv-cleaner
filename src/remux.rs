use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use tokio::process::Command;
use tracing::{info, warn};

use crate::mkv;
use crate::planner::{CleanPlan, CompatAudioSpec};

/// Build a hidden temporary path in the same directory as `src` so the final
/// `tokio::fs::rename` is an atomic same-filesystem (same ZFS dataset) rename.
fn temp_path_for(src: &Path, suffix: &str) -> Result<PathBuf> {
    let parent = src
        .parent()
        .context("source file has no parent directory")?;
    let file_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .context("source filename is not valid UTF-8")?;
    Ok(parent.join(format!(".{}.mkv-cleaner.{}", file_name, suffix)))
}

/// Strip carriage-return `Progress: N%` spam from `mkvmerge` output and prefer
/// `Warning:` / `Error:` lines when present so logs stay concise and readable.
pub fn extract_mkvmerge_diagnostics(raw: &str) -> String {
    let non_progress: Vec<&str> = raw
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("Progress:"))
        .collect();

    let important: Vec<&str> = non_progress
        .iter()
        .copied()
        .filter(|line| line.starts_with("Warning:") || line.starts_with("Error:"))
        .collect();

    if !important.is_empty() {
        important.join(" | ")
    } else {
        non_progress.join(" | ")
    }
}

/// Returns true if `mkvmerge` diagnostics indicate Matroska container corruption
/// or a resync failure that could produce a truncated output file.
pub fn has_fatal_mkvmerge_warning(diagnostics: &str) -> bool {
    diagnostics.contains("Error in the Matroska file structure")
        || diagnostics.contains("Resync failed")
}

/// In-place header edit via `mkvpropedit` when only default audio flags need fixing.
/// Avoids rewriting multi-GB files on ZFS when no tracks are stripped or synthesized.
pub async fn execute_propedit(src: &Path, plan: &CleanPlan) -> Result<usize> {
    let target_default = plan
        .default_audio_track_id
        .context("propedit requested without a target default audio track")?;

    let started = Instant::now();
    let mut cmd = Command::new("mkvpropedit");
    cmd.arg(src);

    for &(track_id, ordinal) in &plan.audio_track_ordinals {
        let flag = if track_id == target_default { "1" } else { "0" };
        cmd.arg("--edit")
            .arg(format!("track:a{}", ordinal))
            .arg("--set")
            .arg(format!("flag-default={}", flag));
    }

    info!(
        file = %src.display(),
        default_audio = target_default,
        streams = plan.streams_before,
        "running in-place mkvpropedit default-audio update"
    );

    let output = cmd
        .output()
        .await
        .context("failed to execute mkvpropedit")?;

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "mkvpropedit failed (exit {:?}): {} {}",
            output.status.code(),
            stderr.trim(),
            stdout.trim()
        );
    }

    // Verify updated default flags via `mkvmerge -J`.
    let verified = mkv::identify(src)
        .await
        .context("post-propedit mkvmerge -J verification failed")?;

    let active_defaults: Vec<u64> = verified
        .tracks
        .iter()
        .filter(|t| t.track_type == "audio" && t.is_default())
        .map(|t| t.id)
        .collect();

    if active_defaults != vec![target_default] {
        bail!(
            "propedit verification failed: expected default audio [{}], got {:?}",
            target_default,
            active_defaults
        );
    }

    info!(
        file = %src.display(),
        default_audio = target_default,
        streams = verified.tracks.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "in-place mkvpropedit verified and committed"
    );

    Ok(verified.tracks.len())
}

/// Extract and encode a single audio-only EAC3 compatibility stream via ffmpeg,
/// matching the source track's channel layout and appropriate bitrate.
/// Video and subtitle streams are completely ignored (`-vn -sn -dn`) so Dolby Vision 8.1 + HDR10+
/// are never touched by ffmpeg.
async fn synthesize_compat_eac3(src: &Path, spec: &CompatAudioSpec, out_eac3: &Path) -> Result<()> {
    let (ac, bitrate, layout) = spec.encoding_profile();
    info!(
        file = %src.display(),
        source_track_id = spec.source_track_id,
        ffmpeg_audio_index = spec.ffmpeg_audio_index,
        channels = ac,
        bitrate = bitrate,
        layout = layout,
        "synthesizing audio-only EAC3 compatibility track"
    );

    let map_arg = format!("0:a:{}", spec.ffmpeg_audio_index);
    let output = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(src)
        .args([
            "-map",
            &map_arg,
            "-vn",
            "-sn",
            "-dn",
            "-c:a",
            "eac3",
            "-ac",
            ac,
            "-b:a",
            bitrate,
        ])
        .arg(out_eac3)
        .output()
        .await
        .context("failed to execute ffmpeg for EAC3 compatibility track")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg EAC3 synthesis failed (exit {:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }

    Ok(())
}

/// Execute atomic remux + `mkvmerge -J` verification and replace `src` in place.
/// On any failure, temporary files are cleaned up and `src` remains untouched.
pub async fn execute_remux(
    src: &Path,
    plan: &CleanPlan,
    max_streams: usize,
    src_duration_secs: Option<f64>,
    src_size: u64,
) -> Result<usize> {
    let tmp_mkv = temp_path_for(src, "tmp.mkv")?;
    let tmp_eac3 = temp_path_for(src, "compat.eac3")?;

    // Ensure no stale temp files exist before starting.
    let _ = tokio::fs::remove_file(&tmp_mkv).await;
    let _ = tokio::fs::remove_file(&tmp_eac3).await;

    let result = run_remux_inner(
        src,
        plan,
        max_streams,
        src_duration_secs,
        src_size,
        &tmp_mkv,
        &tmp_eac3,
    )
    .await;

    // Always clean up compat audio temp file; remove tmp_mkv on error.
    let _ = tokio::fs::remove_file(&tmp_eac3).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp_mkv).await;
    }

    result
}

async fn run_remux_inner(
    src: &Path,
    plan: &CleanPlan,
    max_streams: usize,
    src_duration_secs: Option<f64>,
    src_size: u64,
    tmp_mkv: &Path,
    tmp_eac3: &Path,
) -> Result<usize> {
    let started = Instant::now();

    if let Some(ref compat) = plan.compat_audio {
        synthesize_compat_eac3(src, compat, tmp_eac3).await?;
    }

    let mut cmd = Command::new("mkvmerge");
    cmd.arg("-o").arg(tmp_mkv);

    // Keep all video tracks untouched.
    if !plan.video_track_ids.is_empty() {
        let v_ids = join_ids(&plan.video_track_ids);
        cmd.arg("--video-tracks").arg(v_ids);
    }

    // Audio tracks selection & default flag assignment.
    if !plan.kept_audio_ids.is_empty() {
        let a_ids = join_ids(&plan.kept_audio_ids);
        cmd.arg("--audio-tracks").arg(a_ids);

        for &id in &plan.kept_audio_ids {
            let is_default = plan.default_audio_track_id == Some(id);
            cmd.arg("--default-track-flag")
                .arg(format!("{}:{}", id, if is_default { "yes" } else { "no" }));
        }
    }

    // Subtitle tracks selection (English only; mkvmerge preserves forced & SDH flags natively).
    if plan.kept_subtitle_ids.is_empty() {
        cmd.arg("--no-subtitles");
    } else {
        let s_ids = join_ids(&plan.kept_subtitle_ids);
        cmd.arg("--subtitle-tracks").arg(s_ids);
    }

    // Input MKV file.
    cmd.arg(src);

    // Append synthesized EAC3 track as default audio when needed.
    if let Some(ref compat) = plan.compat_audio {
        cmd.arg("--language")
            .arg(format!("0:{}", compat.language))
            .arg("--track-name")
            .arg(format!("0:{}", compat.track_name))
            .arg("--default-track-flag")
            .arg("0:yes")
            .arg(tmp_eac3);
    }

    info!(
        file = %src.display(),
        streams_before = plan.streams_before,
        streams_after = plan.streams_after,
        "running mkvmerge remux"
    );

    let output = cmd
        .output()
        .await
        .context("failed to execute mkvmerge")?;

    // mkvmerge exit codes: 0 = ok, 1 = warnings (remux succeeded), 2 = error.
    let exit_code = output.status.code().unwrap_or(2);
    if exit_code >= 2 {
        let stdout_diag = extract_mkvmerge_diagnostics(&String::from_utf8_lossy(&output.stdout));
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "mkvmerge failed (exit {}): {} {}",
            exit_code,
            stderr.trim(),
            stdout_diag
        );
    }
    if exit_code == 1 {
        let diag = extract_mkvmerge_diagnostics(&String::from_utf8_lossy(&output.stdout));
        if has_fatal_mkvmerge_warning(&diag) {
            bail!(
                "mkvmerge reported Matroska structure corruption; aborting remux to preserve original: {}",
                diag
            );
        }
        warn!(file = %src.display(), warnings = %diag, "mkvmerge completed with warnings");
    }

    // Verify output file integrity via `mkvmerge -J` before replacing original.
    let verified = mkv::identify(tmp_mkv)
        .await
        .context("post-remux mkvmerge -J verification failed")?;

    let out_video = verified.tracks.iter().filter(|t| t.track_type == "video").count();
    let out_audio = verified.tracks.iter().filter(|t| t.track_type == "audio").count();
    let out_total = verified.tracks.len();

    if out_video != plan.video_track_ids.len() {
        bail!(
            "verification failed: video track count mismatch (expected {}, got {})",
            plan.video_track_ids.len(),
            out_video
        );
    }
    if out_audio == 0 && !plan.kept_audio_ids.is_empty() {
        bail!("verification failed: output file has 0 audio tracks");
    }
    if out_total > max_streams {
        bail!(
            "verification failed: output stream count {} still exceeds limit {}",
            out_total,
            max_streams
        );
    }

    if let (Some(in_dur), Some(out_dur)) = (src_duration_secs, verified.duration_secs()) {
        if in_dur > 0.0 {
            let dropped = in_dur - out_dur;
            if dropped > 5.0 && (dropped / in_dur) > 0.01 {
                bail!(
                    "verification failed: duration dropped from {:.2}s to {:.2}s (lost {:.2}s)",
                    in_dur,
                    out_dur,
                    dropped
                );
            }
        }
    }

    let tmp_meta = tokio::fs::metadata(tmp_mkv)
        .await
        .context("failed to stat remuxed temp file")?;
    if tmp_meta.len() == 0 {
        bail!("verification failed: remuxed temp file is 0 bytes");
    }

    // Atomic POSIX rename on the same ZFS dataset.
    tokio::fs::rename(tmp_mkv, src)
        .await
        .with_context(|| format!("atomic rename failed for {}", src.display()))?;

    let elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let bytes_delta = tmp_meta.len() as i64 - src_size as i64;

    info!(
        file = %src.display(),
        streams_before = plan.streams_before,
        streams_after = out_total,
        size_bytes = tmp_meta.len(),
        bytes_delta = bytes_delta,
        elapsed_secs = elapsed_secs,
        "atomic remux verified and committed"
    );

    Ok(out_total)
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_warnings_and_strips_progress_spam() {
        let raw = "mkvmerge v88.0 ('All I Know') 64-bit\n\
                   Progress: 0%\rProgress: 50%\rProgress: 99%\r\
                   Warning: /tank/media/movie.mkv: Error in the Matroska file structure at position 123.\n\
                   Warning: Resync failed: no valid Matroska level 1 element found.\n\
                   Progress: 100%\rMultiplexing took 5 minutes.\n";

        let diag = extract_mkvmerge_diagnostics(raw);
        assert!(!diag.contains("Progress:"));
        assert!(diag.contains("Error in the Matroska file structure"));
        assert!(diag.contains("Resync failed"));
        assert!(has_fatal_mkvmerge_warning(&diag));
    }

    #[test]
    fn benign_warning_is_not_flagged_fatal() {
        let diag = extract_mkvmerge_diagnostics(
            "Progress: 100%\rWarning: Could not keep the track UID 42 because it is already allocated.\n",
        );
        assert!(!diag.contains("Progress:"));
        assert!(diag.contains("Could not keep the track UID"));
        assert!(!has_fatal_mkvmerge_warning(&diag));
    }
}
