use std::cmp::Reverse;

use crate::config::CleanScope;
use crate::lang::{is_english, is_undetermined, langs_match, normalize_lang};
use crate::mkv::{MkvInfo, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    /// File already meets all compliance criteria.
    Skip,
    /// Only default audio track flags need updating; can be applied in-place via `mkvpropedit`.
    PropEditOnly,
    /// Tracks must be stripped or a compatibility audio track synthesized via `mkvmerge`.
    Remux,
}

#[derive(Debug, Clone)]
pub struct CompatAudioSpec {
    /// Zero-based audio stream index within the input file for `ffmpeg -map 0:a:<idx>`.
    pub ffmpeg_audio_index: usize,
    /// Original mkvmerge track ID of the source audio track.
    pub source_track_id: u64,
    /// Source audio channel count (defaults to 6 when absent from metadata).
    pub channels: u32,
    /// Normalized 3-letter ISO 639-2 language code to tag on the synthesized EAC3 track.
    pub language: String,
    /// Human-readable track name.
    pub track_name: String,
}

impl CompatAudioSpec {
    /// Return `(ffmpeg_channels, ffmpeg_bitrate, display_layout)` matching the source channel count.
    pub fn encoding_profile(&self) -> (&'static str, &'static str, &'static str) {
        match self.channels {
            1 => ("1", "128k", "1.0"),
            2 => ("2", "256k", "2.0"),
            _ => ("6", "640k", "5.1"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CleanPlan {
    pub action: PlanAction,
    pub reasons: Vec<String>,
    pub streams_before: usize,
    pub streams_after: usize,
    pub video_track_ids: Vec<u64>,
    pub kept_audio_ids: Vec<u64>,
    pub kept_subtitle_ids: Vec<u64>,
    /// Pairs of `(track_id, one_based_audio_ordinal)` across all audio tracks in the source file
    /// for in-place `mkvpropedit --edit track:a<ordinal>` updates.
    pub audio_track_ordinals: Vec<(u64, usize)>,
    /// Existing track ID to flag as default audio, or `None` when the synthesized compat track is default.
    pub default_audio_track_id: Option<u64>,
    /// Optional audio-only EAC3 track to synthesize via ffmpeg and mux via mkvmerge.
    pub compat_audio: Option<CompatAudioSpec>,
}

pub struct PlanOptions<'a> {
    pub original_lang: Option<&'a str>,
    pub max_streams: usize,
    pub clean_scope: CleanScope,
    pub add_compat_audio: bool,
    pub prefer_original_audio: bool,
}

pub fn is_tizen_compatible_audio(track: &Track) -> bool {
    let cid = track.codec_id_upper();
    if cid.starts_with("A_EAC3") || cid.starts_with("A_AC3") || cid.starts_with("A_AAC") {
        return true;
    }
    let codec = track.codec.to_ascii_uppercase();
    if codec.contains("TRUEHD") || codec.contains("DTS") {
        return false;
    }
    codec.contains("E-AC-3") || codec.contains("EAC3") || codec.contains("AC-3") || codec.contains("AAC")
}

fn audio_codec_rank(track: &Track) -> u8 {
    let cid = track.codec_id_upper();
    let codec = track.codec.to_ascii_uppercase();
    if cid.starts_with("A_EAC3") || codec.contains("E-AC-3") || codec.contains("EAC3") {
        60
    } else if cid.starts_with("A_AC3") || (codec.contains("AC-3") && !codec.contains("TRUEHD")) {
        55
    } else if cid.starts_with("A_AAC") || codec.contains("AAC") {
        50
    } else if cid.starts_with("A_MPEG/L3") || codec.contains("MP3") {
        35
    } else if cid.starts_with("A_FLAC") || codec.contains("FLAC") {
        30
    } else if cid.starts_with("A_OPUS") || codec.contains("OPUS") {
        25
    } else if cid.starts_with("A_PCM") || codec.contains("PCM") {
        20
    } else if cid.starts_with("A_DTS") || codec.contains("DTS") {
        10
    } else if cid.starts_with("A_TRUEHD") || codec.contains("TRUEHD") {
        5
    } else {
        15
    }
}

fn lang_preference_rank(track_lang: &str, orig_lang: Option<&str>, prefer_original: bool) -> u8 {
    let is_eng = is_english(track_lang);
    let is_orig = orig_lang
        .filter(|l| !is_undetermined(l))
        .map(|l| langs_match(track_lang, l))
        .unwrap_or(false);

    if prefer_original && orig_lang.map(|l| !is_english(l) && !is_undetermined(l)).unwrap_or(false) {
        if is_orig {
            2
        } else if is_eng {
            1
        } else {
            0
        }
    } else if is_eng {
        2
    } else if is_orig {
        1
    } else {
        0
    }
}

/// Build a lossless cleaning plan from `mkvmerge -J` track metadata.
pub fn build_plan(info: &MkvInfo, opts: &PlanOptions<'_>) -> CleanPlan {
    let streams_before = info.tracks.len();
    let norm_orig = opts
        .original_lang
        .map(normalize_lang)
        .filter(|l| l != "und");

    let video_tracks: Vec<&Track> = info
        .tracks
        .iter()
        .filter(|t| t.track_type == "video")
        .collect();
    let audio_tracks: Vec<&Track> = info
        .tracks
        .iter()
        .filter(|t| t.track_type == "audio")
        .collect();
    let subtitle_tracks: Vec<&Track> = info
        .tracks
        .iter()
        .filter(|t| t.track_type == "subtitles")
        .collect();

    let video_track_ids: Vec<u64> = video_tracks.iter().map(|t| t.id).collect();
    let audio_track_ordinals: Vec<(u64, usize)> = audio_tracks
        .iter()
        .enumerate()
        .map(|(idx, t)| (t.id, idx + 1))
        .collect();

    // 1. Audio selection: English + original language, with `und` and full-audio safety rails.
    let mut kept_audio: Vec<&Track> = audio_tracks
        .iter()
        .copied()
        .filter(|t| {
            let lang = t.raw_language();
            is_english(lang)
                || norm_orig
                    .as_deref()
                    .map(|orig| langs_match(lang, orig))
                    .unwrap_or(false)
        })
        .collect();

    if kept_audio.is_empty() {
        // Fallback 1: keep undetermined (`und`) audio tracks so no file loses all audio.
        kept_audio = audio_tracks
            .iter()
            .copied()
            .filter(|t| is_undetermined(t.raw_language()))
            .collect();
    }
    if kept_audio.is_empty() {
        // Fallback 2: keep all original audio tracks rather than producing a silent file.
        kept_audio = audio_tracks.clone();
    }

    // 2. Check Tizen 4.0 audio compatibility & optional EAC3 synthesis for TrueHD/DTS-only files.
    let has_tizen_compat = kept_audio.iter().any(|t| is_tizen_compatible_audio(t));

    let compat_audio = if opts.add_compat_audio && !has_tizen_compat && !kept_audio.is_empty() {
        let best_src = kept_audio
            .iter()
            .copied()
            .max_by_key(|t| {
                let non_comm = if t.is_commentary_or_ad() { 0u8 } else { 1u8 };
                let lrank = lang_preference_rank(
                    t.raw_language(),
                    norm_orig.as_deref(),
                    opts.prefer_original_audio,
                );
                let ch = t.properties.audio_channels.unwrap_or(2);
                (non_comm, lrank, ch, Reverse(t.id))
            })
            .expect("kept_audio is non-empty");

        let ffmpeg_audio_index = audio_tracks
            .iter()
            .position(|t| t.id == best_src.id)
            .unwrap_or(0);
        let channels = best_src.properties.audio_channels.unwrap_or(6);
        let layout = match channels {
            1 => "1.0",
            2 => "2.0",
            _ => "5.1",
        };
        let lang = normalize_lang(best_src.raw_language());
        let track_name = format!("Compatibility EAC3 {} ({})", layout, lang.to_uppercase());

        Some(CompatAudioSpec {
            ffmpeg_audio_index,
            source_track_id: best_src.id,
            channels,
            language: lang,
            track_name,
        })
    } else {
        None
    };

    // 3. Choose default audio track among kept tracks (if not synthesizing a new default compat track).
    let best_existing_audio_id = kept_audio
        .iter()
        .copied()
        .max_by_key(|t| {
            let non_comm = if t.is_commentary_or_ad() { 0u8 } else { 1u8 };
            let compat = if is_tizen_compatible_audio(t) { 1u8 } else { 0u8 };
            let lrank = lang_preference_rank(
                t.raw_language(),
                norm_orig.as_deref(),
                opts.prefer_original_audio,
            );
            let crank = audio_codec_rank(t);
            let ch = t.properties.audio_channels.unwrap_or(2);
            (non_comm, compat, lrank, crank, ch, Reverse(t.id))
        })
        .map(|t| t.id);

    let default_audio_track_id = if compat_audio.is_some() {
        None
    } else {
        best_existing_audio_id
    };

    // 4. Subtitle selection: English only, preserving forced and SDH flags, capped at MAX_STREAMS.
    let mut kept_subs: Vec<&Track> = subtitle_tracks
        .iter()
        .copied()
        .filter(|t| is_english(t.raw_language()))
        .collect();

    let extra_compat_stream = usize::from(compat_audio.is_some());
    let non_sub_streams = video_track_ids.len() + kept_audio.len() + extra_compat_stream;
    let sub_budget = opts.max_streams.saturating_sub(non_sub_streams);

    if kept_subs.len() > sub_budget {
        kept_subs.sort_by_key(|t| {
            (
                Reverse(u8::from(t.is_forced())),
                Reverse(u8::from(t.is_default())),
                Reverse(u8::from(t.is_sdh())),
                t.id,
            )
        });
        kept_subs.truncate(sub_budget);
        kept_subs.sort_by_key(|t| t.id);
    }

    let kept_audio_ids: Vec<u64> = kept_audio.iter().map(|t| t.id).collect();
    let kept_subtitle_ids: Vec<u64> = kept_subs.iter().map(|t| t.id).collect();

    // 5. Evaluate reasons and choose action (`Skip`, `PropEditOnly`, or `Remux`).
    let mut reasons = Vec::new();
    let mut needs_remux = false;

    if streams_before > opts.max_streams {
        reasons.push(format!(
            "streams {} > limit {}",
            streams_before, opts.max_streams
        ));
        needs_remux = true;
    }

    if let Some(ref compat) = compat_audio {
        let (_, _, layout) = compat.encoding_profile();
        reasons.push(format!(
            "no Tizen-compatible audio (adding EAC3 {} compat track)",
            layout
        ));
        needs_remux = true;
    } else if let Some(target_default) = default_audio_track_id {
        let current_defaults: Vec<u64> = audio_tracks
            .iter()
            .filter(|t| t.is_default())
            .map(|t| t.id)
            .collect();
        if current_defaults != vec![target_default] {
            reasons.push(format!(
                "default audio {:?} -> [{}]",
                current_defaults, target_default
            ));
        }
    }

    let dropped_audio = audio_tracks.len().saturating_sub(kept_audio_ids.len());
    let dropped_subs = subtitle_tracks.len().saturating_sub(kept_subtitle_ids.len());
    let has_extra_tracks = dropped_audio > 0 || dropped_subs > 0;

    if opts.clean_scope == CleanScope::All && has_extra_tracks {
        reasons.push(format!(
            "extra tracks (drop {} audio, {} subtitles)",
            dropped_audio, dropped_subs
        ));
        needs_remux = true;
    }

    let action = if reasons.is_empty() {
        PlanAction::Skip
    } else if !needs_remux && default_audio_track_id.is_some() {
        PlanAction::PropEditOnly
    } else {
        PlanAction::Remux
    };

    // In-place propedit does not remove any tracks, so stream count stays unchanged.
    let streams_after = match action {
        PlanAction::Skip | PlanAction::PropEditOnly => streams_before,
        PlanAction::Remux => non_sub_streams + kept_subtitle_ids.len(),
    };

    CleanPlan {
        action,
        reasons,
        streams_before,
        streams_after,
        video_track_ids,
        kept_audio_ids,
        kept_subtitle_ids,
        audio_track_ordinals,
        default_audio_track_id,
        compat_audio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mkv::TrackProperties;

    fn mk_track(
        id: u64,
        ttype: &str,
        codec_id: &str,
        lang: &str,
        default: bool,
        forced: bool,
        sdh: bool,
        channels: Option<u32>,
    ) -> Track {
        Track {
            id,
            track_type: ttype.to_string(),
            codec: codec_id.to_string(),
            properties: TrackProperties {
                codec_id: Some(codec_id.to_string()),
                language: Some(lang.to_string()),
                default_track: Some(default),
                forced_track: Some(forced),
                flag_hearing_impaired: Some(sdh),
                audio_channels: channels,
                ..Default::default()
            },
        }
    }

    #[test]
    fn uses_propedit_fast_path_for_default_audio_only_fix_under_needed_scope() {
        let info = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_EAC3", "fra", true, false, false, Some(6)),
                mk_track(2, "audio", "A_TRUEHD", "eng", false, false, false, Some(8)),
                mk_track(3, "audio", "A_AC3", "eng", false, false, false, Some(6)),
                mk_track(4, "subtitles", "S_TEXT/UTF8", "eng", false, true, false, None),
                mk_track(5, "subtitles", "S_TEXT/UTF8", "eng", false, false, true, None),
                mk_track(6, "subtitles", "S_TEXT/UTF8", "spa", false, false, false, None),
            ],
            ..Default::default()
        };

        let plan = build_plan(
            &info,
            &PlanOptions {
                original_lang: Some("English"),
                max_streams: 32,
                clean_scope: CleanScope::Needed,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );

        assert_eq!(plan.action, PlanAction::PropEditOnly);
        assert_eq!(plan.streams_before, 7);
        assert_eq!(plan.streams_after, 7);
        assert_eq!(plan.default_audio_track_id, Some(3));
        assert_eq!(plan.audio_track_ordinals, vec![(1, 1), (2, 2), (3, 3)]);
        assert!(plan.compat_audio.is_none());
    }

    #[test]
    fn uses_remux_under_all_scope_when_extra_tracks_exist() {
        let info = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_EAC3", "fra", true, false, false, Some(6)),
                mk_track(2, "audio", "A_AC3", "eng", false, false, false, Some(6)),
                mk_track(3, "subtitles", "S_TEXT/UTF8", "eng", false, true, false, None),
                mk_track(4, "subtitles", "S_TEXT/UTF8", "spa", false, false, false, None),
            ],
            ..Default::default()
        };

        let plan = build_plan(
            &info,
            &PlanOptions {
                original_lang: Some("English"),
                max_streams: 32,
                clean_scope: CleanScope::All,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );

        assert_eq!(plan.action, PlanAction::Remux);
        assert_eq!(plan.kept_audio_ids, vec![2]);
        assert_eq!(plan.kept_subtitle_ids, vec![3]);
        assert_eq!(plan.streams_after, 3);
    }

    #[test]
    fn synthesizes_eac3_compat_matching_source_channels() {
        let info_mono = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_DTS", "eng", true, false, false, Some(1)),
            ],
            ..Default::default()
        };

        let plan_mono = build_plan(
            &info_mono,
            &PlanOptions {
                original_lang: Some("eng"),
                max_streams: 32,
                clean_scope: CleanScope::Needed,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );

        assert_eq!(plan_mono.action, PlanAction::Remux);
        let compat_mono = plan_mono.compat_audio.expect("compat audio expected");
        assert_eq!(compat_mono.channels, 1);
        assert_eq!(compat_mono.encoding_profile(), ("1", "128k", "1.0"));
        assert_eq!(compat_mono.track_name, "Compatibility EAC3 1.0 (ENG)");
        assert_eq!(plan_mono.default_audio_track_id, None);
        assert_eq!(plan_mono.streams_after, 3);

        let info_stereo = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_DTS", "eng", true, false, false, Some(2)),
            ],
            ..Default::default()
        };

        let plan = build_plan(
            &info_stereo,
            &PlanOptions {
                original_lang: Some("eng"),
                max_streams: 32,
                clean_scope: CleanScope::Needed,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );

        assert_eq!(plan.action, PlanAction::Remux);
        let compat = plan.compat_audio.expect("compat audio expected");
        assert_eq!(compat.channels, 2);
        assert_eq!(compat.encoding_profile(), ("2", "256k", "2.0"));
        assert_eq!(compat.track_name, "Compatibility EAC3 2.0 (ENG)");
        assert_eq!(plan.default_audio_track_id, None);
        assert_eq!(plan.streams_after, 3);

        let info_atmos = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_TRUEHD", "eng", true, false, false, Some(8)),
            ],
            ..Default::default()
        };
        let plan_atmos = build_plan(
            &info_atmos,
            &PlanOptions {
                original_lang: Some("eng"),
                max_streams: 32,
                clean_scope: CleanScope::Needed,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );
        let compat_atmos = plan_atmos.compat_audio.expect("compat audio expected");
        assert_eq!(compat_atmos.encoding_profile(), ("6", "640k", "5.1"));
        assert_eq!(compat_atmos.track_name, "Compatibility EAC3 5.1 (ENG)");
    }

    #[test]
    fn und_fallback_prevents_losing_all_audio() {
        let info = MkvInfo {
            tracks: vec![
                mk_track(0, "video", "V_MPEGH/ISO/HEVC", "und", true, false, false, None),
                mk_track(1, "audio", "A_AC3", "und", true, false, false, Some(6)),
            ],
            ..Default::default()
        };

        let plan = build_plan(
            &info,
            &PlanOptions {
                original_lang: Some("eng"),
                max_streams: 32,
                clean_scope: CleanScope::All,
                add_compat_audio: true,
                prefer_original_audio: false,
            },
        );

        assert_eq!(plan.kept_audio_ids, vec![1]);
        assert_eq!(plan.action, PlanAction::Skip);
    }
}
