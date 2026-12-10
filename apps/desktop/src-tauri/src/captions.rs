//! Local whisper.cpp speech-to-captions pipeline (ARCHITECTURE §5.2, DATA_MODEL §7,
//! PROGRESS_AND_ETA §2, docs/benchmarks/S3-speech.md).
//!
//! Stages: `extract_audio` (0-10%) -> `transcribe` (10-95%) -> `map` (95-100%).
//! Produces a `SourceTranscript` persisted in SOURCE time under workspace artifact kind
//! `transcript`, cached by `sha256(segment audio, model, language, flags)`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::composition::{canonicalize_and_hash, CompositionV1};
use crate::eta::{
    self, EtaConfidence, EtaEstimator, EtaSource, LiveEtaConfig, LiveStageEtaTracker,
};
use crate::hardware::HardwareProfile;
use crate::installer::InUseRegistry;
use crate::jobs::{
    captions_stage_index_and_count, cleanup_job_temp_dir, compute_captions_overall_percent,
    job_temp_dir, CaptionsStageId, JobCoordinator, JobEventEta, JobEventOverall, JobEventPayload,
    JobEventRate, JobEventStage, JobEventStageProgress, JobEventTracker, JOB_KIND_CAPTIONS,
};
use crate::progress_parser::FfmpegPipeProgressParser;
use crate::resolver::{ComponentResolver, ResolverError};
use crate::security;
use crate::sidecars::{create_component_spec, SidecarError, SidecarSupervisor};
use crate::speech::{self, SpeechModel};
use crate::store::{ArtifactRepo, LocalStore, NewErrorEvent, ProjectRecord};

pub const TRIM_CONTEXT_PAD_MS: u32 = 2_000;
pub const DTW_SELF_CHECK_MIN_RATIO: f64 = 0.95;
pub const REPEATED_LOOP_THRESHOLD: usize = 4;
pub const DEFAULT_WHISPER_STALL_TIMEOUT: Duration = Duration::from_secs(180);
pub const SETTING_APP_CONFIG_CAPTION_BLOCKLIST: &str = "app_config_caption_blocklist_json";

pub const DEFAULT_CAPTION_PHRASE_BLOCKLIST: &[&str] = &[
    "terima kasih telah menonton",
    "terima kasih sudah menonton",
    "sampai jumpa di video selanjutnya",
    "jangan lupa like comment dan subscribe",
    "jangan lupa like komen dan subscribe",
    "jangan lupa subscribe",
    "subtitles by",
    "subtitle by",
    "amara.org",
    "selamat tinggal",
];

static RE_WHISPER_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)progress\s*=\s*(\d+)%").expect("valid whisper progress regex")
});
static RE_SPECIAL_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\[_.*\]|<\|.*\|>)$").expect("valid special token regex"));
static RE_PUNCT_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^[.,!?;:"')\]}…]+$"#).expect("valid punct regex"));

#[derive(Error, Debug)]
pub enum CaptionsPipelineError {
    #[error("Missing component: {code}: {message}")]
    ComponentMissing {
        code: String,
        component: String,
        message: String,
        action_keys: Vec<String>,
    },
    #[error("Transcription failed ({code}): {detail}")]
    Failed { code: String, detail: String },
    #[error("Captions job cancelled")]
    Cancelled,
}

impl CaptionsPipelineError {
    pub fn error_code(&self) -> &str {
        match self {
            CaptionsPipelineError::ComponentMissing { code, .. } => code,
            CaptionsPipelineError::Failed { code, .. } => code,
            CaptionsPipelineError::Cancelled => "E_JOB_CANCELLED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceTranscriptWord {
    pub id: String,
    pub t0: u32,
    pub t1: u32,
    pub text: String,
    pub timing_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptDiagnostics {
    pub total_text_tokens: u32,
    pub dtw_valid_tokens: u32,
    pub dtw_ratio: f64,
    pub dtw_self_check_passed: bool,
    pub blocklist_removed: u32,
    pub loops_collapsed: u32,
    pub measured_rtf: f64,
    pub downgrade_suggested: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceTranscript {
    pub schema_version: u32,
    pub project_id: String,
    pub source_id: String,
    pub model: String,
    pub language: String,
    pub dtw_preset: Option<String>,
    pub cache_key: String,
    /// Merged inclusive-like `[start_ms, end_ms]` ranges covered cleanly in SOURCE time.
    pub coverage: Vec<[u32; 2]>,
    pub words: Vec<SourceTranscriptWord>,
    pub diagnostics: TranscriptDiagnostics,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CaptionsEtaPreview {
    pub clip_audio_seconds: f64,
    pub model_id: String,
    pub seconds: f64,
    pub low_seconds: f64,
    pub high_seconds: f64,
    pub confidence: EtaConfidence,
    pub source: EtaSource,
    pub downgrade_suggested: bool,
    pub suggested_lighter_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CaptionsOutcome {
    pub project_id: String,
    pub transcript_rel_path: String,
    pub cache_key: String,
    pub cache_hit: bool,
    pub word_count: u32,
    pub dominant_timing_source: String,
    pub diagnostics: TranscriptDiagnostics,
}

fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Strips emoji and pictographs outside BMP text/punctuation for MVP ASS/preview portability
/// (docs/benchmarks/S4-render.md / PRD FR-CAP: strip emoji for MVP).
pub fn strip_emoji_for_mvp(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let cp = ch as u32;
        let is_emoji_block = matches!(
            cp,
            0x1F000..=0x1FAFF
                | 0x2600..=0x27BF
                | 0xFE0E..=0xFE0F
                | 0x200D
                | 0x20E3
                | 0xE0020..=0xE007F
        );
        if !is_emoji_block {
            out.push(ch);
        }
    }
    out
}

/// Maps quantized or model variant names to canonical `-dtw` preset accepted by whisper-cli.exe.
/// Returns `None` if unknown (caller must disable `-dtw` and fall back away from `dtw`).
pub fn canonical_dtw_preset_from_name(model_name: &str) -> Option<&'static str> {
    let norm = model_name.trim().to_ascii_lowercase();
    let trimmed = norm
        .strip_prefix("ggml-")
        .unwrap_or(norm.as_str())
        .strip_suffix(".bin")
        .unwrap_or_else(|| norm.strip_prefix("ggml-").unwrap_or(norm.as_str()));

    if trimmed == "tiny" || trimmed.starts_with("tiny-") || trimmed == "tiny.en" {
        Some("tiny")
    } else if trimmed == "base" || trimmed.starts_with("base-") || trimmed == "base.en" {
        Some("base")
    } else if trimmed == "small" || trimmed.starts_with("small-") || trimmed == "small.en" {
        Some("small")
    } else if trimmed == "medium" || trimmed.starts_with("medium-") || trimmed == "medium.en" {
        Some("medium")
    } else if trimmed == "large-v3" || trimmed == "large.v3" || trimmed.starts_with("large-v3-") {
        Some("large.v3")
    } else if trimmed == "large-v2" || trimmed == "large.v2" || trimmed.starts_with("large-v2-") {
        Some("large.v2")
    } else if trimmed == "large-v1" || trimmed == "large.v1" || trimmed == "large" {
        Some("large.v1")
    } else {
        None
    }
}

pub fn canonical_dtw_preset(model: SpeechModel) -> Option<&'static str> {
    canonical_dtw_preset_from_name(model.as_str())
}

/// Computes whisper CPU threads strictly capped at `min(6, physical_cores)` per S3 benchmark.
pub fn whisper_thread_count(physical_cores: u32) -> u32 {
    physical_cores.clamp(1, 6)
}

/// Canonical language token passed to whisper-cli `-l` (defaults to forced `id` per S3).
pub fn normalize_whisper_language(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" => "en",
        "auto" => "auto",
        _ => "id",
    }
}

/// Stable flag signature string included in the SHA-256 transcript cache key.
pub fn canonical_whisper_flags_signature(language: &str, dtw_preset: Option<&str>) -> String {
    format!(
        "l={}|dtw={}|nfa|sow|sns|ojf|pp|vad=off",
        normalize_whisper_language(language),
        dtw_preset.unwrap_or("none")
    )
}

/// Builds the pinned `whisper-cli.exe` argument array per S3-speech.md (`-l`, `-dtw`, `-nfa`, `-sow`,
/// `-sns`, `-ojf`, `--print-progress`, `-of`). Never includes `--vad`.
pub fn build_whisper_args(
    model_path: &Path,
    wav_path: &Path,
    output_prefix: &Path,
    threads: u32,
    language: &str,
    dtw_preset: Option<&str>,
) -> Vec<String> {
    let lang = normalize_whisper_language(language);
    let mut args = vec![
        "-m".to_string(),
        model_path.to_string_lossy().to_string(),
        "-f".to_string(),
        wav_path.to_string_lossy().to_string(),
        "-t".to_string(),
        threads.clamp(1, 6).to_string(),
        "-l".to_string(),
        lang.to_string(),
    ];
    if let Some(dtw) = dtw_preset {
        args.push("-dtw".to_string());
        args.push(dtw.to_string());
    }
    args.extend([
        "-nfa".to_string(),
        "-sow".to_string(),
        "-sns".to_string(),
        "-ojf".to_string(),
        "--print-progress".to_string(),
        "-of".to_string(),
        output_prefix.to_string_lossy().to_string(),
    ]);
    args
}

/// Pre-start ETA range shown before clicking "Buat caption otomatis".
pub fn estimate_captions_pre_start_eta(
    store: &LocalStore,
    device_profile: &str,
    model: SpeechModel,
    clip_audio_seconds: f64,
) -> CaptionsEtaPreview {
    let audio_secs = clip_audio_seconds.max(1.0);
    // Account for 2s padding per side (~4s max) on padded transcription work
    let transcribe_work = audio_secs + 4.0;
    let transcribe_eta = EtaEstimator::new()
        .estimate_stage(
            Some(store),
            device_profile,
            "transcribe",
            model.as_str(),
            transcribe_work,
        )
        .unwrap_or(eta::EtaEstimate {
            seconds: transcribe_work * 1.65 + 8.0,
            low_seconds: transcribe_work * 1.1 + 6.0,
            high_seconds: transcribe_work * 2.2 + 10.0,
            confidence: EtaConfidence::Low,
            source: EtaSource::PriorRange,
        });

    // extract_audio + map overhead (~1.5s..3.5s)
    let extract_low = (audio_secs * 0.03).max(0.5);
    let extract_high = (audio_secs * 0.08).max(1.5) + 1.0;
    let low_seconds = round1(transcribe_eta.low_seconds + extract_low);
    let high_seconds = round1((transcribe_eta.high_seconds + extract_high).max(low_seconds + 1.0));
    let seconds = round1(((low_seconds + high_seconds) * 0.5).clamp(low_seconds, high_seconds));

    let speech_state = speech::resolve_speech_model_state(store, None).ok();
    let downgrade_suggested = speech_state
        .as_ref()
        .map(|s| s.downgrade_suggested)
        .unwrap_or(false);
    let suggested_lighter_model = speech_state
        .and_then(|s| s.suggested_lighter_model)
        .map(|m| m.as_str().to_string());

    CaptionsEtaPreview {
        clip_audio_seconds: round2(audio_secs),
        model_id: model.as_str().to_string(),
        seconds,
        low_seconds,
        high_seconds,
        confidence: transcribe_eta.confidence,
        source: transcribe_eta.source,
        downgrade_suggested,
        suggested_lighter_model,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WhisperProgressUpdate {
    pub percent: u32,
    pub audio_seconds_done: f64,
    pub total_audio_seconds: f64,
    pub rate_audio_sec_per_wall_sec: f64,
    pub rtf_equivalent: f64,
    pub eta_seconds: f64,
    pub eta_low_seconds: f64,
    pub eta_high_seconds: f64,
    pub elapsed_seconds: f64,
}

/// Pure parser & smoothed ETA estimator for `whisper-cli --print-progress` lines
/// (`whisper_print_progress_callback: progress =  10%`).
pub struct WhisperProgressParser {
    total_audio_seconds: f64,
    prior_rate: f64,
    model_load_prior_s: f64,
    current_percent: u32,
    audio_seconds_done: f64,
    first_seen_at: Option<f64>,
    last_update_at: Option<f64>,
    last_audio_seconds_done: f64,
    smoothed_rate: f64,
    alpha: f64,
}

impl WhisperProgressParser {
    pub fn new(total_audio_seconds: f64, prior_rtf: f64, model_load_prior_s: f64) -> Self {
        let safe_total = total_audio_seconds.max(0.5);
        let safe_prior_rate = 1.0 / prior_rtf.max(0.05);
        Self {
            total_audio_seconds: safe_total,
            prior_rate: safe_prior_rate,
            model_load_prior_s: model_load_prior_s.max(0.0),
            current_percent: 0,
            audio_seconds_done: 0.0,
            first_seen_at: None,
            last_update_at: None,
            last_audio_seconds_done: 0.0,
            smoothed_rate: safe_prior_rate,
            alpha: 0.2,
        }
    }

    /// Parses one stdout/stderr line at wall-clock timestamp `now_secs` (monotonic or epoch seconds).
    pub fn parse_line(&mut self, line: &str, now_secs: f64) -> Option<WhisperProgressUpdate> {
        let caps = RE_WHISPER_PROGRESS.captures(line)?;
        let raw_pct: u32 = caps.get(1)?.as_str().parse().ok()?;
        let pct = raw_pct.min(100);
        if pct < self.current_percent
            || (pct == self.current_percent && self.first_seen_at.is_some())
        {
            return None;
        }
        self.current_percent = pct;

        let first = *self.first_seen_at.get_or_insert(now_secs);
        let prev_update = *self.last_update_at.get_or_insert(now_secs);

        self.audio_seconds_done = (pct as f64 / 100.0) * self.total_audio_seconds;
        let elapsed = (now_secs - first).max(0.001);

        let dt = now_secs - prev_update;
        if dt >= 0.5 {
            let d_work = self.audio_seconds_done - self.last_audio_seconds_done;
            if d_work > 0.0 {
                let inst_rate = (d_work / dt).clamp(0.02, 20.0);
                self.smoothed_rate =
                    self.alpha * inst_rate + (1.0 - self.alpha) * self.smoothed_rate;
                self.last_update_at = Some(now_secs);
                self.last_audio_seconds_done = self.audio_seconds_done;
            }
        }

        // Blend weight per PROGRESS_AND_ETA §4.2: ramp 0 -> 1 over first 15% work done.
        let w_blend = ((self.audio_seconds_done / self.total_audio_seconds) / 0.15).clamp(0.0, 1.0);
        let effective_rate =
            (w_blend * self.smoothed_rate + (1.0 - w_blend) * self.prior_rate).max(0.02);

        let remaining_work = (self.total_audio_seconds - self.audio_seconds_done).max(0.0);
        let load_remaining = if pct == 0 {
            self.model_load_prior_s
        } else {
            0.0
        };
        let eta_seconds = remaining_work / effective_rate + load_remaining;
        let spread = 1.0 - 0.15 * w_blend;
        let low = (eta_seconds * (1.0 - 0.25 * spread)).max(0.0);
        let high = (eta_seconds * (1.0 + 0.35 * spread)).max(low);

        Some(WhisperProgressUpdate {
            percent: pct,
            audio_seconds_done: round2(self.audio_seconds_done),
            total_audio_seconds: round2(self.total_audio_seconds),
            rate_audio_sec_per_wall_sec: round2(effective_rate),
            rtf_equivalent: round2(1.0 / effective_rate),
            eta_seconds: round1(eta_seconds),
            eta_low_seconds: round1(low),
            eta_high_seconds: round1(high),
            elapsed_seconds: round2(elapsed),
        })
    }

    pub fn current_percent(&self) -> u32 {
        self.current_percent
    }

    pub fn current_audio_seconds_done(&self) -> f64 {
        self.audio_seconds_done
    }
}

fn is_special_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || RE_SPECIAL_TOKEN.is_match(trimmed)
}

fn clean_token_text(raw: &str) -> String {
    raw.replace('\r', "").replace('\u{00a0}', " ")
}

#[derive(Debug, Clone)]
struct ParsedToken {
    cleaned: String,
    offset_from: Option<i64>,
    offset_to: Option<i64>,
    t_dtw: Option<i64>,
}

#[derive(Debug, Clone)]
struct RawWord {
    t0: i64,
    t1: i64,
    text: String,
    timing_source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WhisperConversionOutput {
    pub words: Vec<SourceTranscriptWord>,
    pub total_text_tokens: u32,
    pub dtw_valid_tokens: u32,
    pub dtw_ratio: f64,
    pub dtw_self_check_passed: bool,
}

fn token_attaches_to_previous(cleaned: &str) -> bool {
    let starts_new_word = cleaned.starts_with(' ') || cleaned.starts_with('\n');
    let content = cleaned.trim_start_matches([' ', '\n']);
    if content.is_empty() {
        return true;
    }
    if !starts_new_word {
        return true;
    }
    // Punctuation-only tokens attach even if preceded by whitespace;
    // Indonesian apostrophe suffixes (e.g. `'nya`, `'kan`) without preceding space handled by !starts_new_word,
    // and standalone apostrophe attaches cleanly.
    RE_PUNCT_ONLY.is_match(content) || content == "'" || content == "’" || content == "-"
}

/// Computes a deterministic stable word ID from `(source_id, t0, text, ordinal)` so re-running
/// on unchanged audio keeps stable IDs for user `captions.edits`.
pub fn stable_word_id(source_id: &str, t0_ms: u32, text: &str, ordinal: usize) -> String {
    let mut hasher = Sha256::new();
    let payload = format!(
        "{}|{}|{}|{}",
        source_id,
        t0_ms,
        text.to_lowercase(),
        ordinal
    );
    hasher.update(payload.as_bytes());
    let hex_str = hex::encode(hasher.finalize());
    format!("w_{}", &hex_str[..10])
}

/// Ports `spikes/s3-speech/whisper_to_words.py` into Rust with S3d/M1.6 guarantees:
/// 1. Global >= 95% DTW self-check across non-special text tokens; if < 95% or `dtw_enabled == false`,
///    never emits `timingSource == 'dtw'` (falls back to `'interpolated'` / `'segment'`).
/// 2. Word `t0`/`t1` come strictly from `t_dtw * 10 ms` when DTW passes, never `offsets.from`.
/// 3. Sub-word tokens, punctuation, and Indonesian apostrophes/hyphens merge accurately.
/// 4. Strips emoji for MVP compatibility.
/// 5. Maps relative WAV ms `+ wav_start_source_ms` into SOURCE time and drops any word whose
///    center `(t0 + t1) / 2` lies outside `[clip_in_ms, clip_out_ms]`.
pub fn convert_whisper_json_to_source_words(
    whisper_json: &serde_json::Value,
    source_id: &str,
    wav_start_source_ms: u32,
    clip_in_ms: u32,
    clip_out_ms: u32,
    dtw_enabled: bool,
) -> Result<WhisperConversionOutput, CaptionsPipelineError> {
    let transcription = whisper_json
        .get("transcription")
        .and_then(|v| v.as_array())
        .or_else(|| {
            whisper_json
                .get("result")
                .and_then(|r| r.get("transcription"))
                .and_then(|v| v.as_array())
        })
        .ok_or_else(|| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: "Malformed whisper JSON output: missing 'transcription' array".to_string(),
        })?;

    // First pass: collect tokens per segment & evaluate global DTW coverage self-check.
    let mut parsed_segments: Vec<(i64, i64, String, Vec<ParsedToken>)> =
        Vec::with_capacity(transcription.len());
    let mut total_text_tokens: u32 = 0;
    let mut dtw_valid_tokens: u32 = 0;

    for seg in transcription {
        let seg_from = seg
            .get("offsets")
            .and_then(|o| o.get("from"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let mut seg_to = seg
            .get("offsets")
            .and_then(|o| o.get("to"))
            .and_then(|v| v.as_i64())
            .unwrap_or(seg_from + 1000);
        if seg_to <= seg_from {
            seg_to = seg_from + 1000;
        }
        let seg_text = seg
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let mut text_tokens = Vec::new();
        if let Some(tokens_arr) = seg.get("tokens").and_then(|v| v.as_array()) {
            for tok in tokens_arr {
                let raw_text = tok.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if is_special_token(raw_text) {
                    continue;
                }
                let cleaned = clean_token_text(raw_text);
                if cleaned.is_empty() {
                    continue;
                }
                let t_dtw = tok.get("t_dtw").and_then(|v| v.as_i64());
                let offset_from = tok
                    .get("offsets")
                    .and_then(|o| o.get("from"))
                    .and_then(|v| v.as_i64());
                let offset_to = tok
                    .get("offsets")
                    .and_then(|o| o.get("to"))
                    .and_then(|v| v.as_i64());

                total_text_tokens = total_text_tokens.saturating_add(1);
                if matches!(t_dtw, Some(v) if v >= 0) {
                    dtw_valid_tokens = dtw_valid_tokens.saturating_add(1);
                }

                text_tokens.push(ParsedToken {
                    cleaned,
                    offset_from,
                    offset_to,
                    t_dtw,
                });
            }
        }
        parsed_segments.push((seg_from, seg_to, seg_text, text_tokens));
    }

    let dtw_ratio = if total_text_tokens > 0 {
        dtw_valid_tokens as f64 / total_text_tokens as f64
    } else {
        0.0
    };
    let dtw_self_check_passed =
        dtw_enabled && total_text_tokens > 0 && dtw_ratio >= DTW_SELF_CHECK_MIN_RATIO;

    if dtw_enabled && total_text_tokens > 0 && !dtw_self_check_passed {
        tracing::warn!(
            "Whisper DTW self-check below {:.0}% threshold ({}/{} = {:.1}%); downgrading timingSource from 'dtw'",
            DTW_SELF_CHECK_MIN_RATIO * 100.0,
            dtw_valid_tokens,
            total_text_tokens,
            dtw_ratio * 100.0
        );
    }

    // Second pass: assemble words in WAV-relative ms.
    let mut raw_words: Vec<RawWord> = Vec::new();
    for (seg_from, seg_to, seg_text, text_tokens) in parsed_segments {
        if text_tokens.is_empty() {
            let trimmed = strip_emoji_for_mvp(&seg_text);
            let pieces: Vec<&str> = trimmed.split_whitespace().collect();
            if pieces.is_empty() {
                continue;
            }
            let total_chars: usize = pieces
                .iter()
                .map(|p| p.chars().count())
                .sum::<usize>()
                .max(1);
            let dur = (seg_to - seg_from).max((pieces.len() as i64) * 50);
            let mut curr_t = seg_from;
            for piece in pieces {
                let w_dur = ((dur as f64) * (piece.chars().count() as f64 / total_chars as f64))
                    .round()
                    .max(50.0) as i64;
                raw_words.push(RawWord {
                    t0: curr_t,
                    t1: curr_t + w_dur,
                    text: piece.to_string(),
                    timing_source: "segment".to_string(),
                });
                curr_t += w_dur;
            }
            continue;
        }

        // Segment-level DTW applicability: both global self-check and >=50% segment DTW tokens
        let seg_dtw_valid = text_tokens
            .iter()
            .filter(|t| matches!(t.t_dtw, Some(v) if v >= 0))
            .count();
        let seg_uses_dtw =
            dtw_self_check_passed && (seg_dtw_valid as f64) >= (text_tokens.len() as f64) * 0.5;

        let mut word_groups: Vec<Vec<ParsedToken>> = Vec::new();
        let mut curr_group: Vec<ParsedToken> = Vec::new();
        for tok in text_tokens {
            if token_attaches_to_previous(&tok.cleaned) && !curr_group.is_empty() {
                curr_group.push(tok);
            } else {
                if !curr_group.is_empty() {
                    word_groups.push(curr_group);
                }
                curr_group = vec![tok];
            }
        }
        if !curr_group.is_empty() {
            word_groups.push(curr_group);
        }

        let mut seg_words: Vec<RawWord> = Vec::new();
        for i in 0..word_groups.len() {
            let group = &word_groups[i];
            let raw_joined: String = group.iter().map(|t| t.cleaned.as_str()).collect();
            let word_text = strip_emoji_for_mvp(raw_joined.trim());
            let word_text = word_text.trim().to_string();
            if word_text.is_empty() {
                continue;
            }

            if seg_uses_dtw {
                let first_dtw = group.iter().filter_map(|t| t.t_dtw).find(|&v| v >= 0);
                let last_dtw = group.iter().rev().filter_map(|t| t.t_dtw).find(|&v| v >= 0);
                if let Some(fd) = first_dtw {
                    let w_t0 = fd * 10;
                    let char_len_ms = ((word_text.chars().count() as i64) * 35).max(60);
                    let mut w_t1 = if i + 1 < word_groups.len() {
                        let next_dtw = word_groups[i + 1]
                            .iter()
                            .filter_map(|t| t.t_dtw)
                            .find(|&v| v >= 0);
                        match next_dtw {
                            Some(nd) if nd * 10 > w_t0 => (nd * 10).min(w_t0 + 1500),
                            _ => w_t0 + char_len_ms,
                        }
                    } else {
                        match last_dtw {
                            Some(ld) if ld * 10 > w_t0 => seg_to.min(ld * 10 + 100),
                            _ => seg_to.min(w_t0 + char_len_ms),
                        }
                    };
                    w_t1 = w_t1.max(w_t0 + 30);
                    seg_words.push(RawWord {
                        t0: w_t0,
                        t1: w_t1,
                        text: word_text,
                        timing_source: "dtw".to_string(),
                    });
                    continue;
                }
            }

            // Fallback Case B: token offsets (non-DTW)
            let first_off = group.iter().filter_map(|t| t.offset_from).next();
            if let Some(fo) = first_off {
                let lo = group
                    .iter()
                    .rev()
                    .filter_map(|t| t.offset_to)
                    .next()
                    .unwrap_or(fo + 50);
                seg_words.push(RawWord {
                    t0: fo,
                    t1: lo.max(fo + 30),
                    text: word_text,
                    timing_source: "interpolated".to_string(),
                });
                continue;
            }

            // Case C: mark for character-proportional interpolation across seg_from..seg_to
            seg_words.push(RawWord {
                t0: -1,
                t1: -1,
                text: word_text,
                timing_source: "interpolated".to_string(),
            });
        }

        if seg_words.iter().any(|w| w.t0 < 0) {
            let total_chars: usize = seg_words
                .iter()
                .map(|w| w.text.chars().count())
                .sum::<usize>()
                .max(1);
            let dur = (seg_to - seg_from).max((seg_words.len() as i64) * 50);
            let mut curr_t = seg_from;
            for w in &mut seg_words {
                if w.t0 < 0 {
                    let w_dur = ((dur as f64)
                        * (w.text.chars().count() as f64 / total_chars as f64))
                        .round()
                        .max(50.0) as i64;
                    w.t0 = curr_t;
                    w.t1 = curr_t + w_dur;
                    curr_t += w_dur;
                } else {
                    curr_t = curr_t.max(w.t1);
                }
            }
        }

        raw_words.extend(seg_words);
    }

    // Third pass: map WAV-relative ms -> SOURCE ms, enforce monotonic/non-zero, drop words
    // whose center lies strictly outside `[clip_in_ms, clip_out_ms]`, assign stable IDs.
    let mut out_words: Vec<SourceTranscriptWord> = Vec::with_capacity(raw_words.len());
    let mut prev_t0: u32 = 0;
    let mut seen_keys: HashMap<(u32, String), usize> = HashMap::new();

    for rw in raw_words {
        let text = rw.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let rel_t0 = rw.t0.max(0) as u32;
        let rel_t1 = rw.t1.max(rw.t0.max(0) + 20) as u32;
        let src_t0 = wav_start_source_ms.saturating_add(rel_t0).max(prev_t0);
        let src_t1 = wav_start_source_ms
            .saturating_add(rel_t1)
            .max(src_t0.saturating_add(20));

        let center = (src_t0 as u64 + src_t1 as u64) / 2;
        if center < clip_in_ms as u64 || center > clip_out_ms as u64 {
            continue;
        }

        // Preserve exact bounds cleanly within source segment range if minor tail overshoot
        let clamped_t0 = src_t0.max(clip_in_ms);
        let clamped_t1 = src_t1.min(clip_out_ms).max(clamped_t0.saturating_add(20));
        prev_t0 = clamped_t0;

        let occ_key = (clamped_t0 / 50, text.to_lowercase());
        let ord = *seen_keys.get(&occ_key).unwrap_or(&0);
        seen_keys.insert(occ_key, ord + 1);

        let id = stable_word_id(source_id, clamped_t0, &text, ord);
        out_words.push(SourceTranscriptWord {
            id,
            t0: clamped_t0,
            t1: clamped_t1,
            text,
            timing_source: rw.timing_source,
        });
    }

    Ok(WhisperConversionOutput {
        words: out_words,
        total_text_tokens,
        dtw_valid_tokens,
        dtw_ratio: round2(dtw_ratio * 100.0) / 100.0,
        dtw_self_check_passed,
    })
}

fn normalize_word_for_match(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '"' | '\'' | '…'))
        .to_ascii_lowercase()
}

/// Loads phrase blocklist from `LocalStore` (`app_config_caption_blocklist_json`) or defaults.
pub fn load_caption_phrase_blocklist(store: Option<&LocalStore>) -> Vec<String> {
    if let Some(st) = store {
        if let Ok(Some(raw)) = st.get_setting(SETTING_APP_CONFIG_CAPTION_BLOCKLIST) {
            if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw) {
                let cleaned: Vec<String> = parsed
                    .into_iter()
                    .map(|s| normalize_phrase(&s))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !cleaned.is_empty() {
                    return cleaned;
                }
            }
        }
    }
    DEFAULT_CAPTION_PHRASE_BLOCKLIST
        .iter()
        .map(|s| normalize_phrase(s))
        .filter(|s| !s.is_empty())
        .collect()
}

fn normalize_phrase(raw: &str) -> String {
    raw.split_whitespace()
        .map(normalize_word_for_match)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HallucinationGuardStats {
    pub blocklist_removed: u32,
    pub loops_collapsed: u32,
}

/// Applies S3 hallucination guards:
/// 1. Collapses `>= 4` identical consecutive words (`REPEATED_LOOP_THRESHOLD`) down to 1 and counts loops.
/// 2. Removes known outro / hallucination phrases matching `blocklist` (including trailing silence tropes).
pub fn apply_hallucination_guard(
    words: Vec<SourceTranscriptWord>,
    blocklist: &[String],
) -> (Vec<SourceTranscriptWord>, HallucinationGuardStats) {
    // 1. Repeated-token loop detection & collapse
    let mut deduped: Vec<SourceTranscriptWord> = Vec::with_capacity(words.len());
    let mut loops_collapsed: u32 = 0;

    let mut idx = 0usize;
    while idx < words.len() {
        let norm = normalize_word_for_match(&words[idx].text);
        let mut run_end = idx + 1;
        if !norm.is_empty() {
            while run_end < words.len() && normalize_word_for_match(&words[run_end].text) == norm {
                run_end += 1;
            }
        }
        let run_len = run_end - idx;
        if run_len >= REPEATED_LOOP_THRESHOLD {
            loops_collapsed = loops_collapsed.saturating_add(1);
            deduped.push(words[idx].clone());
            idx = run_end;
        } else {
            for w in &words[idx..run_end] {
                deduped.push(w.clone());
            }
            idx = run_end;
        }
    }

    // 2. Phrase blocklist removal (tokenized exact consecutive phrase match)
    let phrase_tokens: Vec<Vec<String>> = blocklist
        .iter()
        .map(|p| {
            normalize_phrase(p)
                .split_whitespace()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .collect();

    if phrase_tokens.is_empty() {
        return (
            deduped,
            HallucinationGuardStats {
                blocklist_removed: 0,
                loops_collapsed,
            },
        );
    }

    let norm_words: Vec<String> = deduped
        .iter()
        .map(|w| normalize_word_for_match(&w.text))
        .collect();
    let mut drop_flags = vec![false; deduped.len()];
    let mut blocklist_removed: u32 = 0;

    let mut pos = 0usize;
    while pos < deduped.len() {
        let mut matched_len: Option<usize> = None;
        for pat in &phrase_tokens {
            if pos + pat.len() <= norm_words.len() && norm_words[pos..pos + pat.len()] == pat[..] {
                matched_len = Some(matched_len.map_or(pat.len(), |prev| prev.max(pat.len())));
            }
        }
        if let Some(len) = matched_len {
            for flag in &mut drop_flags[pos..pos + len] {
                *flag = true;
            }
            blocklist_removed = blocklist_removed.saturating_add(1);
            pos += len;
        } else {
            pos += 1;
        }
    }

    let filtered = deduped
        .into_iter()
        .enumerate()
        .filter_map(|(i, w)| if drop_flags[i] { None } else { Some(w) })
        .collect();

    (
        filtered,
        HallucinationGuardStats {
            blocklist_removed,
            loops_collapsed,
        },
    )
}

/// Computes `sha256(segment audio bytes, model, language, flags)` cache key for a segment WAV.
pub fn compute_segment_transcript_cache_key(
    wav_path: &Path,
    model: SpeechModel,
    language: &str,
    dtw_preset: Option<&str>,
) -> Result<String, CaptionsPipelineError> {
    use std::io::Read;

    let mut file = std::fs::File::open(wav_path).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Failed to read segment WAV for cache hash: {}", e),
    })?;

    let mut audio_hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail: format!("Failed streaming WAV bytes for cache hash: {}", e),
            })?;
        if n == 0 {
            break;
        }
        audio_hasher.update(&buf[..n]);
    }
    let audio_hex = hex::encode(audio_hasher.finalize());
    let flags_sig = canonical_whisper_flags_signature(language, dtw_preset);

    let mut key_hasher = Sha256::new();
    key_hasher.update(
        format!(
            "transcript:v1|{}|{}|{}|{}",
            audio_hex,
            model.as_str(),
            normalize_whisper_language(language),
            flags_sig
        )
        .as_bytes(),
    );
    Ok(format!("transcript_{}", hex::encode(key_hasher.finalize())))
}

/// Merges overlapping or adjacent `[in, out]` coverage intervals sorted by start ms.
pub fn merge_coverage_intervals(mut ranges: Vec<[u32; 2]>) -> Vec<[u32; 2]> {
    ranges.retain(|r| r[1] > r[0]);
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r[0], r[1]));
    let mut merged = Vec::with_capacity(ranges.len());
    let mut curr = ranges[0];
    for r in ranges.into_iter().skip(1) {
        if r[0] <= curr[1] {
            curr[1] = curr[1].max(r[1]);
        } else {
            merged.push(curr);
            curr = r;
        }
    }
    merged.push(curr);
    merged
}

pub fn transcript_covers_timeline(
    transcript: &SourceTranscript,
    composition: &CompositionV1,
) -> bool {
    if composition.timeline.is_empty() {
        return false;
    }
    for seg in &composition.timeline {
        let seg_covered = transcript
            .coverage
            .iter()
            .any(|cov| cov[0] <= seg.in_ms && seg.out_ms <= cov[1]);
        if !seg_covered {
            return false;
        }
    }
    true
}

/// Saves `SourceTranscript` JSON under `cache/transcripts/<project_id>/<cache_key>.json`
/// and registers artifact kind `transcript` in SQLite.
pub fn persist_transcript_artifact(
    ws_root: &Path,
    store: &LocalStore,
    transcript: &SourceTranscript,
) -> Result<String, CaptionsPipelineError> {
    let rel_path = format!(
        "cache/transcripts/{}/{}.json",
        transcript.project_id, transcript.cache_key
    );
    let abs_path = security::resolve_workspace_path_with_root(ws_root, &rel_path).map_err(|e| {
        CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Invalid transcript path: {}", e),
        }
    })?;
    if let Some(parent) = abs_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Failed to create transcript dir: {}", e),
        })?;
    }

    let bytes =
        serde_json::to_vec_pretty(transcript).map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Serialize transcript failed: {}", e),
        })?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let sha = hex::encode(hasher.finalize());
    let size = bytes.len() as u64;

    let tmp_path = abs_path.with_extension("json.tmp");
    std::fs::write(&tmp_path, &bytes).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Write transcript failed: {}", e),
    })?;
    if abs_path.exists() {
        let _ = std::fs::remove_file(&abs_path);
    }
    std::fs::rename(&tmp_path, &abs_path).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Rename transcript failed: {}", e),
    })?;

    ArtifactRepo::new(store)
        .upsert(
            Some(&transcript.project_id),
            "transcript",
            &transcript.cache_key,
            &rel_path,
            size,
            Some(&sha),
        )
        .map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Index transcript artifact failed: {}", e),
        })?;

    Ok(rel_path)
}

/// Loads the latest verified `SourceTranscript` for `project_id` from workspace + SQLite.
pub fn load_project_transcript(
    ws_root: &Path,
    store: &LocalStore,
    project_id: &str,
) -> Result<Option<SourceTranscript>, CaptionsPipelineError> {
    let Some(record) = ArtifactRepo::new(store)
        .get_latest_by_project_and_kind(project_id, "transcript")
        .map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Lookup transcript failed: {}", e),
        })?
    else {
        return Ok(None);
    };

    let abs_path =
        security::resolve_workspace_path_with_root(ws_root, &record.path).map_err(|e| {
            CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail: format!("Transcript path invalid: {}", e),
            }
        })?;
    if !abs_path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&abs_path).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Read transcript failed: {}", e),
    })?;
    let transcript: SourceTranscript =
        serde_json::from_slice(&bytes).map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Parse transcript JSON failed: {}", e),
        })?;
    Ok(Some(transcript))
}

fn format_ffmpeg_sec(ms: u32) -> String {
    format!("{:.3}", ms as f64 / 1000.0)
}

fn is_oom_failure(exit_code: Option<i32>, stderr_text: &str) -> bool {
    let lower = stderr_text.to_ascii_lowercase();
    if lower.contains("out of memory")
        || lower.contains("bad_alloc")
        || lower.contains("failed to allocate")
        || lower.contains("cannot allocate")
        || lower.contains("not enough memory")
        || lower.contains("ggml_malloc")
        || lower.contains("memory allocation failed")
    {
        return true;
    }
    // Windows STATUS_NO_MEMORY (0xC0000017 = -1073741801) or OOM killer 137
    matches!(exit_code, Some(-1073741801) | Some(137))
}

fn captions_stage_meta(stage: CaptionsStageId) -> JobEventStage {
    let (index, count) = captions_stage_index_and_count(stage);
    JobEventStage {
        id: stage.as_str().to_string(),
        index,
        count,
        label_key: stage.label_key().to_string(),
        label_args: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_captions_failed(
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
    stage: CaptionsStageId,
    code: &str,
    message_key: &str,
    detail: String,
    action_keys: Vec<String>,
    retryable: bool,
) {
    if let Ok(mut guard) = tracker.lock() {
        let mut d = HashMap::new();
        d.insert(
            "errorDetail".to_string(),
            security::redact_sensitive_text(&detail),
        );
        let pct = guard.last_overall_percent();
        guard.emit(
            JobEventPayload {
                job_id: job_id.to_string(),
                project_id: project_id.to_string(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "failed".to_string(),
                stage: captions_stage_meta(stage),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: None,
                    unit: stage.unit().to_string(),
                },
                overall: JobEventOverall { percent: pct },
                rate: None,
                eta: None,
                detail: Some(d),
                error: Some(crate::jobs::JobEventError {
                    code: code.to_string(),
                    message_key: message_key.to_string(),
                    retryable,
                    action_keys,
                }),
                ts: now_epoch_ms(),
            },
            true,
        );
    }
}

fn emit_captions_cancelled(
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
    stage: CaptionsStageId,
) {
    if let Ok(mut guard) = tracker.lock() {
        let pct = guard.last_overall_percent();
        guard.emit(
            JobEventPayload {
                job_id: job_id.to_string(),
                project_id: project_id.to_string(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "cancelled".to_string(),
                stage: captions_stage_meta(stage),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: None,
                    unit: stage.unit().to_string(),
                },
                overall: JobEventOverall { percent: pct },
                rate: None,
                eta: None,
                detail: None,
                error: None,
                ts: now_epoch_ms(),
            },
            true,
        );
    }
}

fn record_captions_error(
    store: &LocalStore,
    code: &str,
    stage: CaptionsStageId,
    job_id: &str,
    detail: &str,
    stderr_tail: &str,
) {
    let _ = store.record_error_event(NewErrorEvent {
        code: code.to_string(),
        stage: stage.as_str().to_string(),
        job_id: Some(job_id.to_string()),
        message_key: format!("err.{}.body", code),
        detail: security::redact_sensitive_text(detail),
        stderr_tail: security::redact_sensitive_text(stderr_tail),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        component_versions_json: "{}".to_string(),
    });
}

fn resolve_missing_err(
    store: &LocalStore,
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
    stage: CaptionsStageId,
    err: ResolverError,
) -> CaptionsPipelineError {
    match err {
        ResolverError::Missing(advice) => {
            let action_keys = if advice.repair_action {
                vec![
                    "repair_component".to_string(),
                    "open_components".to_string(),
                ]
            } else {
                vec!["open_components".to_string()]
            };
            record_captions_error(store, &advice.code, stage, job_id, &advice.message, "");
            emit_captions_failed(
                tracker,
                job_id,
                project_id,
                stage,
                &advice.code,
                &format!("err.{}.body", advice.code),
                advice.message.clone(),
                action_keys.clone(),
                true,
            );
            CaptionsPipelineError::ComponentMissing {
                code: advice.code,
                component: advice.component,
                message: advice.message,
                action_keys,
            }
        }
        other => {
            let detail = other.to_string();
            record_captions_error(store, "E_COMPONENT_MISSING", stage, job_id, &detail, "");
            emit_captions_failed(
                tracker,
                job_id,
                project_id,
                stage,
                "E_COMPONENT_MISSING",
                "err.E_COMPONENT_MISSING.body",
                detail.clone(),
                vec!["open_components".to_string()],
                true,
            );
            CaptionsPipelineError::ComponentMissing {
                code: "E_COMPONENT_MISSING".to_string(),
                component: "whisper-cli".to_string(),
                message: detail,
                action_keys: vec!["open_components".to_string()],
            }
        }
    }
}

pub struct CaptionsRunParams {
    pub ws_root: PathBuf,
    pub store: LocalStore,
    pub coordinator: JobCoordinator,
    pub job: crate::store::JobRecord,
    pub project: ProjectRecord,
    pub composition: CompositionV1,
    pub hw_profile: HardwareProfile,
    pub device_profile: String,
    pub cancel_token: CancellationToken,
    pub event_sink: Arc<dyn Fn(JobEventPayload) + Send + Sync>,
    pub extra_sidecar_env: Vec<(String, String)>,
    pub stall_timeout_override: Option<Duration>,
}

struct ActiveGuard {
    coordinator: JobCoordinator,
    ws_root: PathBuf,
    job_id: String,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.coordinator.finish_active(&self.job_id);
        cleanup_job_temp_dir(&self.ws_root, &self.job_id);
    }
}

/// Executes the full captions pipeline (`extract_audio` -> `transcribe` -> `map`) and persists
/// `SourceTranscript` in workspace cache + updates `composition.captions`.
pub async fn execute_captions_job(
    params: CaptionsRunParams,
) -> Result<CaptionsOutcome, CaptionsPipelineError> {
    let CaptionsRunParams {
        ws_root,
        store,
        coordinator,
        job,
        project: _project,
        composition,
        hw_profile,
        device_profile,
        cancel_token,
        event_sink,
        extra_sidecar_env,
        stall_timeout_override,
    } = params;

    let job_id = job.id.clone();
    let project_id = composition.id.clone();
    let _active_guard = ActiveGuard {
        coordinator: coordinator.clone(),
        ws_root: ws_root.clone(),
        job_id: job_id.clone(),
    };

    let tracker = Arc::new(Mutex::new(JobEventTracker::new(
        store.clone(),
        job_id.clone(),
        project_id.clone(),
        JOB_KIND_CAPTIONS,
        event_sink,
    )));

    // 1. Resolve active speech model, whisper-cli, model file, and ffmpeg
    let speech_state = speech::resolve_speech_model_state(&store, hw_profile.ram_bytes_u64())
        .map_err(|e| {
            let detail = format!("Failed to resolve speech model setting: {}", e);
            record_captions_error(
                &store,
                "E_TRANSCRIBE_FAILED",
                CaptionsStageId::ExtractAudio,
                &job_id,
                &detail,
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::ExtractAudio,
                "E_TRANSCRIBE_FAILED",
                "err.E_TRANSCRIBE_FAILED.body",
                detail.clone(),
                vec!["retry".to_string()],
                true,
            );
            CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail,
            }
        })?;
    let model = speech_state.active_model;
    let language = normalize_whisper_language(&composition.captions.language).to_string();
    let dtw_preset = canonical_dtw_preset(model).map(|s| s.to_string());
    let threads = whisper_thread_count(hw_profile.physical_cores);

    let resolver = ComponentResolver::new(ws_root.clone(), store.clone(), InUseRegistry::new());
    let resolved_ffmpeg = resolver
        .resolve_executable("ffmpeg", "ffmpeg.exe")
        .map_err(|e| {
            resolve_missing_err(
                &store,
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::ExtractAudio,
                e,
            )
        })?;
    let resolved_whisper = resolver
        .resolve_executable("whisper-cli", "whisper-cli.exe")
        .map_err(|e| {
            resolve_missing_err(
                &store,
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Transcribe,
                e,
            )
        })?;
    let resolved_model = resolver
        .resolve_model(model.manifest_component())
        .map_err(|e| {
            resolve_missing_err(
                &store,
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Transcribe,
                e,
            )
        })?;

    if composition.timeline.is_empty() {
        let detail = "Timeline has no segments to transcribe".to_string();
        record_captions_error(
            &store,
            "E_TRANSCRIBE_FAILED",
            CaptionsStageId::ExtractAudio,
            &job_id,
            &detail,
            "",
        );
        emit_captions_failed(
            &tracker,
            &job_id,
            &project_id,
            CaptionsStageId::ExtractAudio,
            "E_TRANSCRIBE_FAILED",
            "err.E_TRANSCRIBE_FAILED.body",
            detail.clone(),
            vec![],
            false,
        );
        return Err(CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail,
        });
    }

    let temp_dir = job_temp_dir(&ws_root, &job_id).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Failed to resolve job temp dir: {}", e),
    })?;
    std::fs::create_dir_all(&temp_dir).map_err(|e| CaptionsPipelineError::Failed {
        code: "E_TRANSCRIBE_FAILED".to_string(),
        detail: format!("Failed to create job temp dir: {}", e),
    })?;

    // Compute total padded media duration across timeline segments
    struct SegPlan {
        source_id: String,
        source_abs_path: PathBuf,
        in_ms: u32,
        out_ms: u32,
        pad_in_ms: u32,
        pad_out_ms: u32,
        wav_path: PathBuf,
        json_prefix: PathBuf,
    }
    let mut seg_plans = Vec::with_capacity(composition.timeline.len());
    let mut total_padded_secs = 0.0_f64;

    for (idx, seg) in composition.timeline.iter().enumerate() {
        let src = composition
            .sources
            .iter()
            .find(|s| s.id == seg.source_id)
            .ok_or_else(|| CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail: format!("Missing source '{}' in composition", seg.source_id),
            })?;
        let source_abs =
            security::resolve_workspace_path_with_root(&ws_root, &src.path).map_err(|e| {
                CaptionsPipelineError::Failed {
                    code: "E_TRANSCRIBE_FAILED".to_string(),
                    detail: format!("Invalid source path: {}", e),
                }
            })?;
        if !source_abs.is_file() {
            let detail = "Source video file missing; unduh ulang klip.".to_string();
            record_captions_error(
                &store,
                "E_TRANSCRIBE_FAILED",
                CaptionsStageId::ExtractAudio,
                &job_id,
                &detail,
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::ExtractAudio,
                "E_TRANSCRIBE_FAILED",
                "err.E_TRANSCRIBE_FAILED.body",
                detail.clone(),
                vec![],
                true,
            );
            return Err(CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail,
            });
        }

        let pad_in_ms = seg.in_ms.saturating_sub(TRIM_CONTEXT_PAD_MS);
        let pad_out_ms = seg
            .out_ms
            .saturating_add(TRIM_CONTEXT_PAD_MS)
            .min(src.duration_ms.max(seg.out_ms));
        total_padded_secs += (pad_out_ms.saturating_sub(pad_in_ms) as f64 / 1000.0).max(0.5);

        seg_plans.push(SegPlan {
            source_id: src.id.clone(),
            source_abs_path: source_abs,
            in_ms: seg.in_ms,
            out_ms: seg.out_ms,
            pad_in_ms,
            pad_out_ms,
            wav_path: temp_dir.join(format!("seg_{}.wav", idx)),
            json_prefix: temp_dir.join(format!("seg_{}_whisper", idx)),
        });
    }

    // ── Stage 1: ExtractAudio (0–10%) ───────────────────────────────────
    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "running".to_string(),
                stage: captions_stage_meta(CaptionsStageId::ExtractAudio),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: Some(round2(total_padded_secs)),
                    unit: "media_seconds".to_string(),
                },
                overall: JobEventOverall { percent: 0.0 },
                rate: None,
                eta: None,
                detail: None,
                error: None,
                ts: now_epoch_ms(),
            },
            true,
        );
    }

    let supervisor = SidecarSupervisor::new();
    let mut extracted_done_base = 0.0_f64;

    for plan in &seg_plans {
        if cancel_token.is_cancelled() {
            emit_captions_cancelled(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::ExtractAudio,
            );
            return Err(CaptionsPipelineError::Cancelled);
        }

        let seg_padded_secs =
            (plan.pad_out_ms.saturating_sub(plan.pad_in_ms) as f64 / 1000.0).max(0.5);
        let args = vec![
            "-y".to_string(),
            "-ss".to_string(),
            format_ffmpeg_sec(plan.pad_in_ms),
            "-i".to_string(),
            plan.source_abs_path.to_string_lossy().to_string(),
            "-t".to_string(),
            format_ffmpeg_sec(plan.pad_out_ms.saturating_sub(plan.pad_in_ms).max(100)),
            "-vn".to_string(),
            "-acodec".to_string(),
            "pcm_s16le".to_string(),
            "-ar".to_string(),
            "16000".to_string(),
            "-ac".to_string(),
            "1".to_string(),
            "-progress".to_string(),
            "pipe:1".to_string(),
            "-nostats".to_string(),
            plan.wav_path.to_string_lossy().to_string(),
        ];
        let mut spec = create_component_spec("ffmpeg", &resolved_ffmpeg.path, &args, &ws_root)
            .map_err(|e| CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail: format!("Failed to prepare ffmpeg sidecar env: {}", e),
            })?;
        for (k, v) in &extra_sidecar_env {
            spec = spec.env(k, v);
        }

        let pipe_parser = Arc::new(Mutex::new(FfmpegPipeProgressParser::new(Some(
            seg_padded_secs,
        ))));
        let tracker_c = tracker.clone();
        let job_id_c = job_id.clone();
        let project_id_c = project_id.clone();

        let res = supervisor
            .spawn_streaming_with_hooks(
                &spec,
                move |line| {
                    let parsed_opt = pipe_parser.lock().ok().and_then(|mut p| p.push_line(&line));
                    if let Some(parsed) = parsed_opt {
                        if let Some(t) = parsed.time_s {
                            let seg_done = t.min(seg_padded_secs);
                            let total_done =
                                (extracted_done_base + seg_done).min(total_padded_secs);
                            let frac = (total_done / total_padded_secs).clamp(0.0, 1.0);
                            if let Ok(mut guard) = tracker_c.lock() {
                                guard.emit(
                                    JobEventPayload {
                                        job_id: job_id_c.clone(),
                                        project_id: project_id_c.clone(),
                                        kind: JOB_KIND_CAPTIONS.to_string(),
                                        state: "running".to_string(),
                                        stage: captions_stage_meta(CaptionsStageId::ExtractAudio),
                                        stage_progress: JobEventStageProgress {
                                            done: round2(total_done),
                                            total: Some(round2(total_padded_secs)),
                                            unit: "media_seconds".to_string(),
                                        },
                                        overall: JobEventOverall {
                                            percent: compute_captions_overall_percent(
                                                CaptionsStageId::ExtractAudio,
                                                frac,
                                            ),
                                        },
                                        rate: parsed.speed_ratio.map(|s| JobEventRate {
                                            value: round2(s),
                                            unit: "media_seconds/s".to_string(),
                                            smoothed: false,
                                        }),
                                        eta: None,
                                        detail: None,
                                        error: None,
                                        ts: now_epoch_ms(),
                                    },
                                    false,
                                );
                            }
                        }
                    }
                },
                |_| {},
                || {},
                Some(&cancel_token),
            )
            .await;

        match res {
            Ok(out) if out.exit_code == 0 && plan.wav_path.is_file() => {
                extracted_done_base += seg_padded_secs;
            }
            Ok(out) => {
                let detail = format!("FFmpeg extract_audio failed (exit {})", out.exit_code);
                record_captions_error(
                    &store,
                    "E_TRANSCRIBE_FAILED",
                    CaptionsStageId::ExtractAudio,
                    &job_id,
                    &detail,
                    &out.stderr_tail,
                );
                emit_captions_failed(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::ExtractAudio,
                    "E_TRANSCRIBE_FAILED",
                    "err.E_TRANSCRIBE_FAILED.body",
                    detail.clone(),
                    vec!["retry".to_string()],
                    true,
                );
                return Err(CaptionsPipelineError::Failed {
                    code: "E_TRANSCRIBE_FAILED".to_string(),
                    detail,
                });
            }
            Err(SidecarError::Cancelled) => {
                emit_captions_cancelled(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::ExtractAudio,
                );
                return Err(CaptionsPipelineError::Cancelled);
            }
            Err(e) => {
                let detail = format!("FFmpeg extract_audio error: {}", e);
                record_captions_error(
                    &store,
                    "E_TRANSCRIBE_FAILED",
                    CaptionsStageId::ExtractAudio,
                    &job_id,
                    &detail,
                    "",
                );
                emit_captions_failed(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::ExtractAudio,
                    "E_TRANSCRIBE_FAILED",
                    "err.E_TRANSCRIBE_FAILED.body",
                    detail.clone(),
                    vec!["retry".to_string()],
                    true,
                );
                return Err(CaptionsPipelineError::Failed {
                    code: "E_TRANSCRIBE_FAILED".to_string(),
                    detail,
                });
            }
        }
    }

    // ── Stage 2: Transcribe (10–95%) ────────────────────────────────────
    let pre_eta =
        estimate_captions_pre_start_eta(&store, &device_profile, model, total_padded_secs);
    let prior_rtf = match model {
        SpeechModel::Tiny => 1.3,
        SpeechModel::Base => 3.2,
        SpeechModel::SmallQ5_1 => 1.65,
        SpeechModel::Small => 2.9,
        SpeechModel::Medium => 5.75,
    };
    let model_load_prior_s = match model {
        SpeechModel::Tiny => 4.0,
        SpeechModel::Base => 5.0,
        SpeechModel::SmallQ5_1 => 8.0,
        SpeechModel::Small => 10.0,
        SpeechModel::Medium => 15.0,
    };

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "running".to_string(),
                stage: captions_stage_meta(CaptionsStageId::Transcribe),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: Some(round2(total_padded_secs)),
                    unit: "audio_seconds".to_string(),
                },
                overall: JobEventOverall {
                    percent: compute_captions_overall_percent(CaptionsStageId::Transcribe, 0.0),
                },
                rate: None,
                eta: Some(JobEventEta {
                    seconds: pre_eta.seconds,
                    low_seconds: pre_eta.low_seconds,
                    high_seconds: pre_eta.high_seconds,
                    confidence: format!("{:?}", pre_eta.confidence).to_ascii_lowercase(),
                }),
                detail: None,
                error: None,
                ts: now_epoch_ms(),
            },
            true,
        );
    }

    let mut all_source_words: Vec<SourceTranscriptWord> = Vec::new();
    let mut all_coverages: Vec<[u32; 2]> = Vec::new();
    let mut agg_total_tokens: u32 = 0;
    let mut agg_dtw_tokens: u32 = 0;
    let mut agg_blocklist_removed: u32 = 0;
    let mut agg_loops_collapsed: u32 = 0;
    let mut agg_dtw_passed = true;
    let mut any_fresh_transcribe = false;
    let mut fresh_audio_secs = 0.0_f64;
    let mut fresh_wall_ms: i64 = 0;
    let mut combined_cache_keys = Vec::with_capacity(seg_plans.len());
    let mut all_segments_cache_hit = true;
    let blocklist = load_caption_phrase_blocklist(Some(&store));
    let stall_limit = stall_timeout_override.unwrap_or(DEFAULT_WHISPER_STALL_TIMEOUT);

    let mut transcribe_done_base = 0.0_f64;
    for plan in &seg_plans {
        if cancel_token.is_cancelled() {
            emit_captions_cancelled(&tracker, &job_id, &project_id, CaptionsStageId::Transcribe);
            return Err(CaptionsPipelineError::Cancelled);
        }

        let seg_padded_secs =
            (plan.pad_out_ms.saturating_sub(plan.pad_in_ms) as f64 / 1000.0).max(0.5);
        let seg_cache_key = compute_segment_transcript_cache_key(
            &plan.wav_path,
            model,
            &language,
            dtw_preset.as_deref(),
        )?;
        combined_cache_keys.push(seg_cache_key.clone());

        // Check workspace transcript cache artifact first
        let mut cache_loaded: Option<SourceTranscript> = None;
        if let Ok(Some(art)) = ArtifactRepo::new(&store).get_by_cache_key(&seg_cache_key) {
            if let Ok(abs) = security::resolve_workspace_path_with_root(&ws_root, &art.path) {
                if let Ok(bytes) = std::fs::read(&abs) {
                    if let Ok(parsed) = serde_json::from_slice::<SourceTranscript>(&bytes) {
                        cache_loaded = Some(parsed);
                    }
                }
            }
        }

        if let Some(cached) = cache_loaded {
            for w in &cached.words {
                let c = (w.t0 as u64 + w.t1 as u64) / 2;
                if c >= plan.in_ms as u64 && c <= plan.out_ms as u64 {
                    all_source_words.push(w.clone());
                }
            }
            all_coverages.extend(cached.coverage.iter().copied());
            agg_total_tokens =
                agg_total_tokens.saturating_add(cached.diagnostics.total_text_tokens);
            agg_dtw_tokens = agg_dtw_tokens.saturating_add(cached.diagnostics.dtw_valid_tokens);
            agg_blocklist_removed =
                agg_blocklist_removed.saturating_add(cached.diagnostics.blocklist_removed);
            agg_loops_collapsed =
                agg_loops_collapsed.saturating_add(cached.diagnostics.loops_collapsed);
            if !cached.diagnostics.dtw_self_check_passed {
                agg_dtw_passed = false;
            }
            transcribe_done_base += seg_padded_secs;
            continue;
        }

        all_segments_cache_hit = false;
        any_fresh_transcribe = true;

        let args = build_whisper_args(
            &resolved_model.path,
            &plan.wav_path,
            &plan.json_prefix,
            threads,
            &language,
            dtw_preset.as_deref(),
        );
        let mut spec =
            create_component_spec("whisper-cli", &resolved_whisper.path, &args, &ws_root).map_err(
                |e| CaptionsPipelineError::Failed {
                    code: "E_TRANSCRIBE_FAILED".to_string(),
                    detail: format!("Failed to prepare whisper sidecar env: {}", e),
                },
            )?;
        for (k, v) in &extra_sidecar_env {
            spec = spec.env(k, v);
        }

        let live_cfg = LiveEtaConfig {
            stage: "transcribe".to_string(),
            total_units: seg_padded_secs.max(0.5),
            prior_rate_units_per_sec: 1.0 / prior_rtf,
            has_calibrated_prior: pre_eta.source == EtaSource::CalibratedStats,
            is_download_stage: false,
        };
        let live_eta = Arc::new(Mutex::new(LiveStageEtaTracker::new(live_cfg, 0)));
        let parser_arc = Arc::new(Mutex::new(WhisperProgressParser::new(
            seg_padded_secs,
            prior_rtf,
            model_load_prior_s,
        )));
        let run_start = Instant::now();
        let last_progress_at = Arc::new(Mutex::new(Instant::now()));
        let stalled_flag = Arc::new(Mutex::new(false));
        let sidecar_cancel = cancel_token.child_token();

        let parse_and_emit = {
            let parser_c = parser_arc.clone();
            let live_eta_c = live_eta.clone();
            let tracker_c = tracker.clone();
            let last_prog_c = last_progress_at.clone();
            let job_id_c = job_id.clone();
            let project_id_c = project_id.clone();
            move |line: String, force_heartbeat: bool| {
                let elapsed_ms = run_start.elapsed().as_millis() as u64;
                let elapsed_secs = elapsed_ms as f64 / 1000.0;
                let mut maybe_update = None;
                if let Ok(mut p) = parser_c.lock() {
                    if let Some(upd) = p.parse_line(&line, elapsed_secs) {
                        if let Ok(mut lp) = last_prog_c.lock() {
                            *lp = Instant::now();
                        }
                        if let Ok(mut le) = live_eta_c.lock() {
                            let _ = le.update(elapsed_ms, Some(upd.audio_seconds_done));
                        }
                        maybe_update = Some(upd);
                    }
                }

                if maybe_update.is_none() && !force_heartbeat {
                    return;
                }

                let (seg_done, rate_val, eta_opt) = if let Some(upd) = maybe_update {
                    let conf = if upd.percent >= 20 { "medium" } else { "low" };
                    (
                        upd.audio_seconds_done,
                        upd.rate_audio_sec_per_wall_sec,
                        Some(JobEventEta {
                            seconds: upd.eta_seconds,
                            low_seconds: upd.eta_low_seconds,
                            high_seconds: upd.eta_high_seconds,
                            confidence: conf.to_string(),
                        }),
                    )
                } else {
                    let seg_done = parser_c
                        .lock()
                        .map(|p| p.current_audio_seconds_done())
                        .unwrap_or(0.0);
                    let snap = live_eta_c
                        .lock()
                        .ok()
                        .map(|mut le| le.update(elapsed_ms, Some(seg_done)));
                    match snap.and_then(|s| s.eta) {
                        Some(e) => (
                            seg_done,
                            round2(1.0 / prior_rtf),
                            Some(JobEventEta {
                                seconds: round1(e.seconds),
                                low_seconds: round1(e.low_seconds),
                                high_seconds: round1(e.high_seconds),
                                confidence: format!("{:?}", e.confidence).to_ascii_lowercase(),
                            }),
                        ),
                        None => (seg_done, round2(1.0 / prior_rtf), None),
                    }
                };

                let total_done = (transcribe_done_base + seg_done).min(total_padded_secs);
                let frac = (total_done / total_padded_secs).clamp(0.0, 1.0);
                if let Ok(mut g) = tracker_c.lock() {
                    g.emit(
                        JobEventPayload {
                            job_id: job_id_c.clone(),
                            project_id: project_id_c.clone(),
                            kind: JOB_KIND_CAPTIONS.to_string(),
                            state: "running".to_string(),
                            stage: captions_stage_meta(CaptionsStageId::Transcribe),
                            stage_progress: JobEventStageProgress {
                                done: round2(total_done),
                                total: Some(round2(total_padded_secs)),
                                unit: "audio_seconds".to_string(),
                            },
                            overall: JobEventOverall {
                                percent: compute_captions_overall_percent(
                                    CaptionsStageId::Transcribe,
                                    frac,
                                ),
                            },
                            rate: Some(JobEventRate {
                                value: rate_val,
                                unit: "audio_seconds/s".to_string(),
                                smoothed: true,
                            }),
                            eta: eta_opt,
                            detail: None,
                            error: None,
                            ts: now_epoch_ms(),
                        },
                        force_heartbeat,
                    );
                }
            }
        };

        let on_stdout = {
            let f = parse_and_emit.clone();
            move |line: String| f(line, false)
        };
        let on_stderr = {
            let f = parse_and_emit.clone();
            move |line: String| f(line, false)
        };
        let on_tick = {
            let f = parse_and_emit.clone();
            let last_prog_c = last_progress_at.clone();
            let stalled_c = stalled_flag.clone();
            let sidecar_cancel_c = sidecar_cancel.clone();
            move || {
                if let Ok(lp) = last_prog_c.lock() {
                    if lp.elapsed() > stall_limit {
                        if let Ok(mut sf) = stalled_c.lock() {
                            *sf = true;
                        }
                        sidecar_cancel_c.cancel();
                        return;
                    }
                }
                f(String::new(), true);
            }
        };

        let sidecar_res = supervisor
            .spawn_streaming_with_hooks(&spec, on_stdout, on_stderr, on_tick, Some(&sidecar_cancel))
            .await;

        let wall_ms = run_start.elapsed().as_millis() as i64;
        let was_stalled = stalled_flag.lock().map(|g| *g).unwrap_or(false);

        if cancel_token.is_cancelled() {
            emit_captions_cancelled(&tracker, &job_id, &project_id, CaptionsStageId::Transcribe);
            return Err(CaptionsPipelineError::Cancelled);
        }

        if was_stalled {
            let detail = format!(
                "Whisper transcription stalled without progress for {:?}",
                stall_limit
            );
            record_captions_error(
                &store,
                "E_TRANSCRIBE_FAILED",
                CaptionsStageId::Transcribe,
                &job_id,
                &detail,
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Transcribe,
                "E_TRANSCRIBE_FAILED",
                "err.E_TRANSCRIBE_FAILED.body",
                detail.clone(),
                vec!["retry".to_string()],
                true,
            );
            return Err(CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail,
            });
        }

        match sidecar_res {
            Ok(out) if out.exit_code == 0 => {}
            Ok(out) => {
                let code = if is_oom_failure(Some(out.exit_code), &out.stderr_tail) {
                    "E_TRANSCRIBE_OOM"
                } else {
                    "E_TRANSCRIBE_FAILED"
                };
                let action_keys = if code == "E_TRANSCRIBE_OOM" {
                    vec!["switch_lighter_model".to_string(), "retry".to_string()]
                } else {
                    vec!["retry".to_string()]
                };
                let detail = format!("whisper-cli exited with code {}", out.exit_code);
                record_captions_error(
                    &store,
                    code,
                    CaptionsStageId::Transcribe,
                    &job_id,
                    &detail,
                    &out.stderr_tail,
                );
                emit_captions_failed(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::Transcribe,
                    code,
                    &format!("err.{}.body", code),
                    detail.clone(),
                    action_keys,
                    true,
                );
                return Err(CaptionsPipelineError::Failed {
                    code: code.to_string(),
                    detail,
                });
            }
            Err(SidecarError::Cancelled) => {
                emit_captions_cancelled(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::Transcribe,
                );
                return Err(CaptionsPipelineError::Cancelled);
            }
            Err(SidecarError::ExecutionFailed {
                exit_code,
                stderr_tail,
            }) => {
                let code = if is_oom_failure(exit_code, &stderr_tail) {
                    "E_TRANSCRIBE_OOM"
                } else {
                    "E_TRANSCRIBE_FAILED"
                };
                let detail = format!("whisper-cli execution failed (exit {:?})", exit_code);
                record_captions_error(
                    &store,
                    code,
                    CaptionsStageId::Transcribe,
                    &job_id,
                    &detail,
                    &stderr_tail,
                );
                emit_captions_failed(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::Transcribe,
                    code,
                    &format!("err.{}.body", code),
                    detail.clone(),
                    vec!["retry".to_string()],
                    true,
                );
                return Err(CaptionsPipelineError::Failed {
                    code: code.to_string(),
                    detail,
                });
            }
            Err(e) => {
                let detail = format!("whisper-cli error: {}", e);
                record_captions_error(
                    &store,
                    "E_TRANSCRIBE_FAILED",
                    CaptionsStageId::Transcribe,
                    &job_id,
                    &detail,
                    "",
                );
                emit_captions_failed(
                    &tracker,
                    &job_id,
                    &project_id,
                    CaptionsStageId::Transcribe,
                    "E_TRANSCRIBE_FAILED",
                    "err.E_TRANSCRIBE_FAILED.body",
                    detail.clone(),
                    vec!["retry".to_string()],
                    true,
                );
                return Err(CaptionsPipelineError::Failed {
                    code: "E_TRANSCRIBE_FAILED".to_string(),
                    detail,
                });
            }
        }

        // Read whisper JSON output (`<json_prefix>.json`)
        let json_path = PathBuf::from(format!("{}.json", plan.json_prefix.to_string_lossy()));
        let json_bytes = std::fs::read(&json_path).map_err(|e| {
            let detail = format!("Missing whisper JSON output {:?}: {}", json_path, e);
            record_captions_error(
                &store,
                "E_TRANSCRIBE_FAILED",
                CaptionsStageId::Map,
                &job_id,
                &detail,
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Map,
                "E_TRANSCRIBE_FAILED",
                "err.E_TRANSCRIBE_FAILED.body",
                detail.clone(),
                vec!["retry".to_string()],
                true,
            );
            CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail,
            }
        })?;
        let whisper_json: serde_json::Value = serde_json::from_slice(&json_bytes).map_err(|e| {
            let detail = format!("Malformed whisper JSON output: {}", e);
            record_captions_error(
                &store,
                "E_TRANSCRIBE_FAILED",
                CaptionsStageId::Map,
                &job_id,
                &detail,
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Map,
                "E_TRANSCRIBE_FAILED",
                "err.E_TRANSCRIBE_FAILED.body",
                detail.clone(),
                vec!["retry".to_string()],
                true,
            );
            CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail,
            }
        })?;

        let converted = convert_whisper_json_to_source_words(
            &whisper_json,
            &plan.source_id,
            plan.pad_in_ms,
            plan.in_ms,
            plan.out_ms,
            dtw_preset.is_some(),
        )
        .inspect_err(|e| {
            record_captions_error(
                &store,
                e.error_code(),
                CaptionsStageId::Map,
                &job_id,
                &e.to_string(),
                "",
            );
            emit_captions_failed(
                &tracker,
                &job_id,
                &project_id,
                CaptionsStageId::Map,
                e.error_code(),
                "err.E_TRANSCRIBE_FAILED.body",
                e.to_string(),
                vec!["retry".to_string()],
                true,
            );
        })?;

        let (guarded_words, guard_stats) = apply_hallucination_guard(converted.words, &blocklist);

        agg_total_tokens = agg_total_tokens.saturating_add(converted.total_text_tokens);
        agg_dtw_tokens = agg_dtw_tokens.saturating_add(converted.dtw_valid_tokens);
        agg_blocklist_removed = agg_blocklist_removed.saturating_add(guard_stats.blocklist_removed);
        agg_loops_collapsed = agg_loops_collapsed.saturating_add(guard_stats.loops_collapsed);
        if !converted.dtw_self_check_passed {
            agg_dtw_passed = false;
        }
        all_source_words.extend(guarded_words.clone());
        all_coverages.push([plan.in_ms, plan.out_ms]);
        fresh_audio_secs += seg_padded_secs;
        fresh_wall_ms += wall_ms.max(1);

        // Cache per-segment artifact individually so subsequent runs reuse it
        let seg_transcript = SourceTranscript {
            schema_version: 1,
            project_id: project_id.clone(),
            source_id: plan.source_id.clone(),
            model: model.as_str().to_string(),
            language: language.clone(),
            dtw_preset: dtw_preset.clone(),
            cache_key: seg_cache_key.clone(),
            coverage: vec![[plan.in_ms, plan.out_ms]],
            words: guarded_words,
            diagnostics: TranscriptDiagnostics {
                total_text_tokens: converted.total_text_tokens,
                dtw_valid_tokens: converted.dtw_valid_tokens,
                dtw_ratio: converted.dtw_ratio,
                dtw_self_check_passed: converted.dtw_self_check_passed,
                blocklist_removed: guard_stats.blocklist_removed,
                loops_collapsed: guard_stats.loops_collapsed,
                measured_rtf: if seg_padded_secs > 0.0 {
                    round2((wall_ms as f64 / 1000.0) / seg_padded_secs)
                } else {
                    0.0
                },
                downgrade_suggested: false,
            },
            created_at: now_epoch_ms(),
        };
        let _ = persist_transcript_artifact(&ws_root, &store, &seg_transcript);

        transcribe_done_base += seg_padded_secs;
    }

    // ── Stage 3: Map (95–100%) ──────────────────────────────────────────
    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "running".to_string(),
                stage: captions_stage_meta(CaptionsStageId::Map),
                stage_progress: JobEventStageProgress {
                    done: all_source_words.len() as f64,
                    total: Some(all_source_words.len().max(1) as f64),
                    unit: "words".to_string(),
                },
                overall: JobEventOverall {
                    percent: compute_captions_overall_percent(CaptionsStageId::Map, 0.5),
                },
                rate: None,
                eta: None,
                detail: None,
                error: None,
                ts: now_epoch_ms(),
            },
            true,
        );
    }

    let (final_words, final_guard) = apply_hallucination_guard(all_source_words, &blocklist);

    let rtf_outcome = if any_fresh_transcribe && fresh_audio_secs > 0.0 && fresh_wall_ms > 0 {
        speech::record_transcribe_run_rtf(
            &store,
            &device_profile,
            model,
            fresh_audio_secs,
            fresh_wall_ms,
        )
        .unwrap_or(speech::RtfRecordOutcome {
            measured_rtf: 0.0,
            consecutive_slow_runs: 0,
            downgrade_suggested: false,
        })
    } else {
        speech::RtfRecordOutcome {
            measured_rtf: 0.0,
            consecutive_slow_runs: 0,
            downgrade_suggested: speech_state.downgrade_suggested,
        }
    };

    let overall_dtw_ratio = if agg_total_tokens > 0 {
        round2((agg_dtw_tokens as f64 / agg_total_tokens as f64) * 100.0) / 100.0
    } else {
        0.0
    };

    let combined_cache_key = {
        let mut h = Sha256::new();
        h.update(combined_cache_keys.join("|").as_bytes());
        format!("transcript_comp_{}", hex::encode(h.finalize()))
    };
    let merged_coverage = merge_coverage_intervals(all_coverages);
    let primary_source_id = seg_plans
        .first()
        .map(|s| s.source_id.clone())
        .unwrap_or_else(|| "src-1".to_string());

    let diagnostics = TranscriptDiagnostics {
        total_text_tokens: agg_total_tokens,
        dtw_valid_tokens: agg_dtw_tokens,
        dtw_ratio: overall_dtw_ratio,
        dtw_self_check_passed: agg_dtw_passed
            && agg_total_tokens > 0
            && overall_dtw_ratio >= DTW_SELF_CHECK_MIN_RATIO,
        blocklist_removed: agg_blocklist_removed.saturating_add(final_guard.blocklist_removed),
        loops_collapsed: agg_loops_collapsed.saturating_add(final_guard.loops_collapsed),
        measured_rtf: round2(rtf_outcome.measured_rtf),
        downgrade_suggested: rtf_outcome.downgrade_suggested,
    };

    let full_transcript = SourceTranscript {
        schema_version: 1,
        project_id: project_id.clone(),
        source_id: primary_source_id,
        model: model.as_str().to_string(),
        language: language.clone(),
        dtw_preset,
        cache_key: combined_cache_key.clone(),
        coverage: merged_coverage,
        words: final_words.clone(),
        diagnostics: diagnostics.clone(),
        created_at: now_epoch_ms(),
    };
    let transcript_rel_path = persist_transcript_artifact(&ws_root, &store, &full_transcript)?;

    // Authoritatively derive output-timeline words and save updated composition
    let mut updated_comp = composition;
    updated_comp.captions.enabled = true;
    updated_comp.captions.language = language;
    crate::composition::sync_composition_captions_from_transcript(
        &mut updated_comp,
        Some(&full_transcript),
    );
    let (canonical_json, comp_hash) =
        canonicalize_and_hash(&updated_comp).map_err(|e| CaptionsPipelineError::Failed {
            code: "E_TRANSCRIBE_FAILED".to_string(),
            detail: format!("Canonicalize composition after captions failed: {}", e),
        })?;
    let _comp_rel =
        crate::composition::write_project_composition_file(&ws_root, &project_id, &canonical_json)
            .map_err(|e| CaptionsPipelineError::Failed {
                code: "E_TRANSCRIBE_FAILED".to_string(),
                detail: format!("Write composition after captions failed: {}", e),
            })?;
    let _ = crate::store::ProjectRepo::new(&store).save_composition(
        &project_id,
        &canonical_json,
        &comp_hash,
        "edited",
    );

    let mut timing_mix = crate::store::CaptionTimingMix::default();
    for w in &updated_comp.captions.words {
        match w.timing_source.as_str() {
            "dtw" => timing_mix.dtw = timing_mix.dtw.saturating_add(1),
            "interpolated" => timing_mix.interpolated = timing_mix.interpolated.saturating_add(1),
            _ => timing_mix.segment = timing_mix.segment.saturating_add(1),
        }
    }
    let _ = store.record_caption_run_metric(
        &project_id,
        &job.id,
        model.as_str(),
        diagnostics.measured_rtf,
        diagnostics.dtw_ratio,
        updated_comp.captions.words.len() as u64,
        timing_mix,
    );

    let dominant_timing_source = updated_comp
        .captions
        .words
        .first()
        .map(|w| w.timing_source.clone())
        .unwrap_or_else(|| "interpolated".to_string());

    let mut detail = HashMap::new();
    detail.insert("transcriptPath".to_string(), transcript_rel_path.clone());
    detail.insert("cacheKey".to_string(), combined_cache_key.clone());
    detail.insert("cacheHit".to_string(), all_segments_cache_hit.to_string());
    detail.insert("wordCount".to_string(), final_words.len().to_string());
    detail.insert("timingSource".to_string(), dominant_timing_source.clone());
    detail.insert("dtwRatio".to_string(), format!("{:.2}", overall_dtw_ratio));
    detail.insert(
        "downgradeSuggested".to_string(),
        diagnostics.downgrade_suggested.to_string(),
    );
    detail.insert(
        "loopsCollapsed".to_string(),
        diagnostics.loops_collapsed.to_string(),
    );
    detail.insert(
        "blocklistRemoved".to_string(),
        diagnostics.blocklist_removed.to_string(),
    );

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id,
                project_id: project_id.clone(),
                kind: JOB_KIND_CAPTIONS.to_string(),
                state: "succeeded".to_string(),
                stage: captions_stage_meta(CaptionsStageId::Map),
                stage_progress: JobEventStageProgress {
                    done: final_words.len() as f64,
                    total: Some(final_words.len() as f64),
                    unit: "words".to_string(),
                },
                overall: JobEventOverall { percent: 100.0 },
                rate: None,
                eta: None,
                detail: Some(detail),
                error: None,
                ts: now_epoch_ms(),
            },
            true,
        );
    }

    Ok(CaptionsOutcome {
        project_id,
        transcript_rel_path,
        cache_key: combined_cache_key,
        cache_hit: all_segments_cache_hit,
        word_count: final_words.len() as u32,
        dominant_timing_source,
        diagnostics,
    })
}

pub fn compute_timeline_signature(composition: &CompositionV1) -> String {
    let mut parts = Vec::with_capacity(composition.timeline.len());
    for seg in &composition.timeline {
        parts.push(format!("{}:{}-{}", seg.source_id, seg.in_ms, seg.out_ms));
    }
    let mut h = Sha256::new();
    h.update(parts.join("|").as_bytes());
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::ExtractedFileRecord;
    use crate::composition::{
        default_caption_style, AudioNormalizeConfig, CompositionAudio, CompositionCanvas,
        CompositionCaptions, CompositionExportConfig, CompositionLayout, CompositionSource,
        TimelineSegment,
    };
    use crate::download::tests::setup_fake_components;
    use crate::installer::{model_receipt_path, InstallReceipt};
    use crate::jobs::{compute_captions_idempotency_key, StartJobDisposition};
    use crate::probe::{PreviewMode, ProbeInfo};
    use crate::store::ProjectRepo;
    use crate::url_intake;

    fn test_hw_profile(cores: u32, ram_gb: u64) -> HardwareProfile {
        HardwareProfile {
            cpu_model: "Test Ryzen".into(),
            physical_cores: cores,
            logical_cores: cores * 2,
            ram_bytes: Some((ram_gb * 1024 * 1024 * 1024) as f64),
            windows_product: "Windows 11".into(),
            windows_display_version: Some("24H2".into()),
            windows_build: "26100".into(),
            is_windows_n_kn: false,
            webview2_version: Some("130.0".into()),
            system_locale: "id-ID".into(),
            timezone: "UTC+07:00".into(),
            ac_power: Some(true),
            power_plan: "Balanced".into(),
            fingerprint: "test-fp-1".into(),
            gpus: vec![],
        }
    }

    fn setup_whisper_and_model_fixtures(
        ws: &Path,
        store: &LocalStore,
        model_filename: &str,
    ) -> (PathBuf, PathBuf) {
        let fake_bin = crate::sidecars::test_fake_sidecar_bin();
        assert!(fake_bin.is_file(), "fake_sidecar binary missing");
        let fake_bytes = std::fs::read(&fake_bin).unwrap();
        let fake_sha = hex::encode(Sha256::digest(&fake_bytes));
        let fake_size = fake_bytes.len() as u64;

        let w_dir = ws.join("bin").join("whisper-cli").join("v1.9.5");
        std::fs::create_dir_all(&w_dir).unwrap();
        let w_exe = w_dir.join("whisper-cli.exe");
        std::fs::copy(&fake_bin, &w_exe).unwrap();
        let w_files = vec![ExtractedFileRecord {
            path: "whisper-cli.exe".to_string(),
            sha256: fake_sha.clone(),
            size_bytes: fake_size,
        }];
        let w_files_json = serde_json::to_string(&w_files).unwrap();
        let w_receipt = InstallReceipt {
            schema: 1,
            component: "whisper-cli".to_string(),
            version: "v1.9.5".to_string(),
            kind: "bin".to_string(),
            manifest_sequence: 1,
            files: w_files,
            installed_at: 1_700_000_000,
        };
        std::fs::write(
            w_dir.join("install.json"),
            serde_json::to_vec(&w_receipt).unwrap(),
        )
        .unwrap();
        store
            .set_component_installed_current(
                "whisper-cli",
                "v1.9.5",
                "bin",
                "bin/whisper-cli/v1.9.5",
                1,
                &w_files_json,
                None,
                1_700_000_000,
            )
            .unwrap();

        let models_dir = ws.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();
        let model_path = models_dir.join(model_filename);
        let dummy_model = b"GGML_FAKE_MODEL_WEIGHTS";
        std::fs::write(&model_path, dummy_model).unwrap();
        let m_sha = hex::encode(Sha256::digest(dummy_model));
        let m_files = vec![ExtractedFileRecord {
            path: model_filename.to_string(),
            sha256: m_sha,
            size_bytes: dummy_model.len() as u64,
        }];
        let m_files_json = serde_json::to_string(&m_files).unwrap();
        let m_receipt = InstallReceipt {
            schema: 1,
            component: model_filename.to_string(),
            version: "1.0.0".to_string(),
            kind: "model".to_string(),
            manifest_sequence: 1,
            files: m_files,
            installed_at: 1_700_000_000,
        };
        std::fs::write(
            model_receipt_path(&models_dir, model_filename),
            serde_json::to_vec(&m_receipt).unwrap(),
        )
        .unwrap();
        store
            .set_component_installed_current(
                model_filename,
                "1.0.0",
                "model",
                "models",
                1,
                &m_files_json,
                None,
                1_700_000_000,
            )
            .unwrap();

        (w_exe, model_path)
    }

    fn setup_captions_project_fixture() -> (
        tempfile::TempDir,
        PathBuf,
        LocalStore,
        ProjectRecord,
        CompositionV1,
        JobCoordinator,
    ) {
        let tmp_parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let _ = std::fs::create_dir_all(&tmp_parent);
        let tmp = tempfile::Builder::new()
            .prefix("live_cap_e2e_")
            .tempdir_in(&tmp_parent)
            .unwrap();
        let ws = security::ensure_workspace_with_root(tmp.path()).unwrap();
        let store = LocalStore::open(&ws.join("klypwise.db")).unwrap();
        let _ = setup_fake_components(&ws, &store);
        let _ = setup_whisper_and_model_fixtures(&ws, &store, "ggml-small-q5_1.bin");

        let parsed =
            url_intake::parse_youtube_url("https://www.youtube.com/watch?v=aqz-KE-bpKQ").unwrap();
        let info = ProbeInfo {
            id: "aqz-KE-bpKQ".into(),
            title: "Gaming Stream".into(),
            channel: "Streamer".into(),
            duration_seconds: 120,
            live_status: Some("not_live".into()),
            availability: Some("public".into()),
            playable_in_embed: true,
            was_live: false,
            is_live: false,
            estimated_bytes_per_second: Some(1_000_000.0),
            has_avc1_1080p: true,
            preview_mode: PreviewMode::Embed,
        };
        let repo = ProjectRepo::new(&store);
        let proj = repo.create_from_probe(&parsed, &info).unwrap();
        let proj = repo.update_range(&proj.id, 10_000, 22_000).unwrap();

        let src_rel = "cache/youtube/aqz-KE-bpKQ/src.mp4".to_string();
        let src_abs = ws.join(&src_rel);
        std::fs::create_dir_all(src_abs.parent().unwrap()).unwrap();
        std::fs::write(&src_abs, b"FAKE_SOURCE_MEDIA").unwrap();

        let comp = CompositionV1 {
            schema_version: 1,
            id: proj.id.clone(),
            canvas: CompositionCanvas {
                width: 1080,
                height: 1920,
                fps: 30,
            },
            sources: vec![CompositionSource {
                id: "src-1".into(),
                provider: "youtube".into(),
                video_id: "aqz-KE-bpKQ".into(),
                path: src_rel,
                preview_path: None,
                absolute_start_ms: 5_000,
                duration_ms: 30_000,
                width: 1920,
                height: 1080,
                fps: 30.0,
            }],
            timeline: vec![TimelineSegment {
                id: "seg-1".into(),
                source_id: "src-1".into(),
                in_ms: 5_000,
                out_ms: 17_000,
            }],
            layout: CompositionLayout::Fill {
                crop: crate::composition::compute_centered_portrait_crop(1920, 1080),
            },
            captions: CompositionCaptions {
                enabled: false,
                status: "none".into(),
                language: "id".into(),
                words: vec![],
                edits: vec![],
                style: default_caption_style(),
            },
            overlays: vec![],
            audio: CompositionAudio {
                gain_db: 0.0,
                normalize: AudioNormalizeConfig {
                    enabled: false,
                    target_lufs: -14.0,
                },
            },
            template: None,
            export: CompositionExportConfig {
                preset: "standard".into(),
                audio_kbps: 160,
            },
        };
        let (canonical_json, hash) = canonicalize_and_hash(&comp).unwrap();
        let _ = crate::composition::write_project_composition_file(&ws, &proj.id, &canonical_json);
        let proj = repo
            .save_composition(&proj.id, &canonical_json, &hash, "downloaded")
            .unwrap();

        (tmp, ws, store, proj, comp, JobCoordinator::new())
    }

    #[test]
    fn test_dtw_preset_mapping_thread_cap_and_pinned_s3_flags() {
        assert_eq!(canonical_dtw_preset(SpeechModel::Tiny), Some("tiny"));
        assert_eq!(canonical_dtw_preset(SpeechModel::Base), Some("base"));
        assert_eq!(canonical_dtw_preset(SpeechModel::SmallQ5_1), Some("small"));
        assert_eq!(canonical_dtw_preset(SpeechModel::Small), Some("small"));
        assert_eq!(canonical_dtw_preset(SpeechModel::Medium), Some("medium"));
        assert_eq!(canonical_dtw_preset_from_name("unknown-custom-q4"), None);

        assert_eq!(whisper_thread_count(0), 1);
        assert_eq!(whisper_thread_count(4), 4);
        assert_eq!(whisper_thread_count(6), 6);
        assert_eq!(whisper_thread_count(16), 6);

        let args = build_whisper_args(
            Path::new("models/ggml-small-q5_1.bin"),
            Path::new("cache/tmp/seg_0.wav"),
            Path::new("cache/tmp/seg_0_whisper"),
            8,
            "id",
            Some("small"),
        );
        assert!(args.windows(2).any(|w| w == ["-l", "id"]));
        assert!(args.windows(2).any(|w| w == ["-dtw", "small"]));
        assert!(args.windows(2).any(|w| w == ["-t", "6"]));
        for flag in ["-nfa", "-sow", "-sns", "-ojf", "--print-progress"] {
            assert!(args.iter().any(|a| a == flag), "missing flag {}", flag);
        }
        assert!(!args.iter().any(|a| a == "--vad" || a == "-vm"));
    }

    #[test]
    fn test_whisper_progress_parser_real_lines_monotonic_and_eta() {
        let mut p = WhisperProgressParser::new(60.0, 1.5, 8.0);
        assert!(p
            .parse_line("whisper_init_from_file: loading model", 0.5)
            .is_none());

        let u0 = p
            .parse_line("whisper_print_progress_callback: progress =   0%", 1.0)
            .unwrap();
        assert_eq!(u0.percent, 0);
        assert!(u0.eta_seconds >= 8.0); // includes model load prior at 0%

        let u1 = p
            .parse_line("whisper_print_progress_callback: progress =  10%", 5.0)
            .unwrap();
        assert_eq!(u1.percent, 10);
        assert_eq!(u1.audio_seconds_done, 6.0);
        assert!(u1.eta_high_seconds >= u1.eta_low_seconds);

        // Non-monotonic regression ignored
        assert!(p
            .parse_line("whisper_print_progress_callback: progress =   5%", 6.0)
            .is_none());

        let u2 = p
            .parse_line("whisper_print_progress_callback: progress = 100%", 30.0)
            .unwrap();
        assert_eq!(u2.percent, 100);
        assert_eq!(u2.eta_seconds, 0.0);
    }

    #[test]
    fn test_converter_real_captured_json_subwords_punctuation_and_pad_center_filter() {
        // Real captured token stream modeled directly from live_baseline_vad_off.json
        // WAV covers padded range [8_000 .. 18_000] ms; clip trim is [10_000 .. 16_000] ms.
        let captured_json = serde_json::json!({
            "transcription": [
                {
                    "offsets": { "from": 0, "to": 9000 },
                    "text": "intro oh suamran nih jum'at!",
                    "tokens": [
                        { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 }, "t_dtw": -1 },
                        // Center = 8000 + 800 = 8800 < 10_000 -> dropped!
                        { "text": " intro", "offsets": { "from": 0, "to": 1000 }, "t_dtw": 50 },
                        // Center = 8000 + 2150 = 10_150 >= 10_000 -> kept! (t0=210*10+8000=10100ms, never offsets.from!)
                        { "text": " oh", "offsets": { "from": 2000, "to": 2200 }, "t_dtw": 210 },
                        { "text": " su", "offsets": { "from": 2200, "to": 2300 }, "t_dtw": 230 },
                        { "text": "am", "offsets": { "from": 2300, "to": 2500 }, "t_dtw": 245 },
                        { "text": "ran", "offsets": { "from": 2500, "to": 2700 }, "t_dtw": 265 },
                        { "text": " nih", "offsets": { "from": 2800, "to": 3100 }, "t_dtw": 285 },
                        { "text": " jum", "offsets": { "from": 3200, "to": 3400 }, "t_dtw": 325 },
                        { "text": "'", "offsets": { "from": 3400, "to": 3420 }, "t_dtw": 340 },
                        { "text": "at", "offsets": { "from": 3420, "to": 3600 }, "t_dtw": 350 },
                        { "text": "!", "offsets": { "from": 3600, "to": 3620 }, "t_dtw": 360 },
                        // Center = 8000 + 8500 = 16_500 > 16_000 -> dropped!
                        { "text": " luar", "offsets": { "from": 8400, "to": 8800 }, "t_dtw": 840 },
                        { "text": "[_TT_450]", "offsets": { "from": 8800, "to": 8800 }, "t_dtw": -1 }
                    ]
                }
            ]
        });

        let out = convert_whisper_json_to_source_words(
            &captured_json,
            "src-1",
            8_000,
            10_000,
            16_000,
            true,
        )
        .unwrap();

        assert!(out.dtw_self_check_passed);
        let texts: Vec<&str> = out.words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, vec!["oh", "suamran", "nih", "jum'at!"]);
        assert_eq!(out.words[0].t0, 10_100); // 210 * 10 + 8000 (not offsets.from 2000!)
        assert!(out.words.iter().all(|w| w.timing_source == "dtw"));
        assert!(out.words.iter().all(|w| !w.id.is_empty()));
    }

    #[test]
    fn test_converter_dtw_self_check_below_95_percent_degrades_non_fatally() {
        // 19 tokens valid DTW out of 21 -> 90.48% < 95%
        let mut tokens = Vec::new();
        for i in 0..19 {
            tokens.push(serde_json::json!({
                "text": format!(" kata{}", i),
                "offsets": { "from": i * 200, "to": i * 200 + 180 },
                "t_dtw": i * 20
            }));
        }
        for i in 19..21 {
            tokens.push(serde_json::json!({
                "text": format!(" miss{}", i),
                "offsets": { "from": i * 200, "to": i * 200 + 180 },
                "t_dtw": -1
            }));
        }
        let json = serde_json::json!({
            "transcription": [{
                "offsets": { "from": 0, "to": 5000 },
                "text": "kata...",
                "tokens": tokens
            }]
        });

        let out = convert_whisper_json_to_source_words(&json, "src-1", 0, 0, 5_000, true).unwrap();
        assert!(!out.dtw_self_check_passed);
        assert!(out.words.len() >= 19);
        assert!(out.words.iter().all(|w| w.timing_source != "dtw"));
    }

    #[test]
    fn test_hallucination_guard_blocklist_trailing_silence_and_loop_collapse() {
        let tmp_parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let _ = std::fs::create_dir_all(&tmp_parent);
        let tmp = tempfile::Builder::new()
            .prefix("live_cap_e2e_")
            .tempdir_in(&tmp_parent)
            .unwrap();
        let ws = security::ensure_workspace_with_root(tmp.path()).unwrap();
        let store = LocalStore::open(&ws.join("klypwise.db")).unwrap();
        store
            .set_setting(
                SETTING_APP_CONFIG_CAPTION_BLOCKLIST,
                r#"["terima kasih telah menonton","khusus klip beta"]"#,
            )
            .unwrap();
        let blocklist = load_caption_phrase_blocklist(Some(&store));

        let input = vec![
            SourceTranscriptWord {
                id: "1".into(),
                t0: 1000,
                t1: 1200,
                text: "Main".into(),
                timing_source: "dtw".into(),
            },
            // Repeated loop >= 4 consecutive words -> collapse to 1 & flag
            SourceTranscriptWord {
                id: "2".into(),
                t0: 1300,
                t1: 1400,
                text: "ya".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "3".into(),
                t0: 1400,
                t1: 1500,
                text: "ya,".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "4".into(),
                t0: 1500,
                t1: 1600,
                text: "ya".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "5".into(),
                t0: 1600,
                t1: 1700,
                text: "ya!".into(),
                timing_source: "dtw".into(),
            },
            // Trailing silence outro hallucination -> dropped cleanly
            SourceTranscriptWord {
                id: "6".into(),
                t0: 8000,
                t1: 8200,
                text: "Terima".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "7".into(),
                t0: 8200,
                t1: 8400,
                text: "kasih".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "8".into(),
                t0: 8400,
                t1: 8600,
                text: "telah".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "9".into(),
                t0: 8600,
                t1: 9000,
                text: "menonton.".into(),
                timing_source: "dtw".into(),
            },
        ];

        let (clean, stats) = apply_hallucination_guard(input, &blocklist);
        assert_eq!(stats.loops_collapsed, 1);
        assert_eq!(stats.blocklist_removed, 1);
        let texts: Vec<&str> = clean.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, vec!["Main", "ya"]);
    }

    #[tokio::test]
    async fn test_captions_pipeline_success_cache_hit_and_rtf_slow_suggestion() {
        let (_tmp, ws, store, proj, comp, coordinator) = setup_captions_project_fixture();
        let hw = test_hw_profile(4, 8);
        let dev_prof = hw.device_profile_key();

        let events_log: Arc<Mutex<Vec<JobEventPayload>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_c = events_log.clone();

        let key1 = compute_captions_idempotency_key(&proj.id, "sig1", "small-q5_1", "id");
        let (job1, token1) = match coordinator.begin_captions(&store, &proj.id, &key1).unwrap() {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started captions job"),
        };

        let out1 = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job1,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: token1,
            event_sink: Arc::new(move |p| {
                ev_c.lock().unwrap().push(p);
            }),
            extra_sidecar_env: vec![
                ("KLYPWISE_FAKE_WHISPER_SCENARIO".into(), "success".into()),
                ("KLYPWISE_FAKE_WAV_TAG".into(), "same-clip".into()),
            ],
            stall_timeout_override: None,
        })
        .await
        .expect("fake whisper captions pipeline should succeed");

        assert!(!out1.cache_hit);
        assert_eq!(out1.dominant_timing_source, "dtw");
        // Fake whisper emitted: halo (merged), teman,, jum'at, + blocklisted trailing "terima kasih telah menonton"
        assert_eq!(out1.diagnostics.blocklist_removed, 1);
        assert_eq!(out1.word_count, 3);
        assert!(ws.join(&out1.transcript_rel_path).is_file());

        // Verify stages emitted in order
        {
            let logged = events_log.lock().unwrap();
            assert!(logged.iter().any(|e| e.stage.id == "extract_audio"));
            assert!(logged.iter().any(|e| e.stage.id == "transcribe"));
            assert!(logged
                .iter()
                .any(|e| e.stage.id == "map" && e.state == "succeeded"));
        }

        // Second run with same WAV bytes hits transcript cache!
        let key2 = compute_captions_idempotency_key(&proj.id, "sig2", "small-q5_1", "id");
        let (job2, token2) = match coordinator.begin_captions(&store, &proj.id, &key2).unwrap() {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started second job"),
        };
        let out2 = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job2,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: token2,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![
                (
                    "KLYPWISE_FAKE_WHISPER_SCENARIO".into(),
                    "fail_if_called".into(),
                ),
                ("KLYPWISE_FAKE_WAV_TAG".into(), "same-clip".into()),
            ],
            stall_timeout_override: None,
        })
        .await
        .expect("second captions run should hit transcript cache");
        assert!(out2.cache_hit);

        // Two slow small-q5_1 runs (RTF > 1.5) -> suggests 'base' cleanly
        let _ = crate::speech::record_transcribe_run_rtf(
            &store,
            &dev_prof,
            SpeechModel::SmallQ5_1,
            10.0,
            20_000,
        )
        .unwrap();
        let _ = crate::speech::record_transcribe_run_rtf(
            &store,
            &dev_prof,
            SpeechModel::SmallQ5_1,
            10.0,
            20_000,
        )
        .unwrap();
        let state_after =
            crate::speech::resolve_speech_model_state(&store, hw.ram_bytes_u64()).unwrap();
        assert!(state_after.downgrade_suggested);
        assert_eq!(state_after.suggested_lighter_model, Some(SpeechModel::Base));
        // Never auto-switched!
        assert_eq!(state_after.active_model, SpeechModel::SmallQ5_1);
    }

    #[tokio::test]
    async fn test_captions_pipeline_oom_malformed_stall_cancel_and_missing_component() {
        let (_tmp, ws, store, proj, comp, coordinator) = setup_captions_project_fixture();
        let hw = test_hw_profile(4, 8);
        let dev_prof = hw.device_profile_key();

        // 1. OOM -> E_TRANSCRIBE_OOM
        let (job_oom, tok_oom) = match coordinator
            .begin_captions(&store, &proj.id, "k-oom")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let err_oom = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job_oom,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: tok_oom,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![("KLYPWISE_FAKE_WHISPER_SCENARIO".into(), "oom".into())],
            stall_timeout_override: None,
        })
        .await
        .unwrap_err();
        assert_eq!(err_oom.error_code(), "E_TRANSCRIBE_OOM");

        // 2. Malformed JSON -> E_TRANSCRIBE_FAILED
        let (job_bad, tok_bad) = match coordinator
            .begin_captions(&store, &proj.id, "k-bad")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let err_bad = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job_bad,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: tok_bad,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![("KLYPWISE_FAKE_WHISPER_SCENARIO".into(), "malformed".into())],
            stall_timeout_override: None,
        })
        .await
        .unwrap_err();
        assert_eq!(err_bad.error_code(), "E_TRANSCRIBE_FAILED");

        // 3. Stall -> E_TRANSCRIBE_FAILED after short override timeout
        let (job_stall, tok_stall) = match coordinator
            .begin_captions(&store, &proj.id, "k-stall")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let err_stall = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job_stall,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: tok_stall,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![("KLYPWISE_FAKE_WHISPER_SCENARIO".into(), "stall".into())],
            stall_timeout_override: Some(Duration::from_millis(120)),
        })
        .await
        .unwrap_err();
        assert_eq!(err_stall.error_code(), "E_TRANSCRIBE_FAILED");

        // 4. Cancel -> E_JOB_CANCELLED + cleanup cache/tmp/<job_id>
        let (job_can, tok_can) = match coordinator
            .begin_captions(&store, &proj.id, "k-can")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let jcan_id = job_can.id.clone();
        let tok_c = tok_can.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            tok_c.cancel();
        });
        let err_can = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job_can,
            project: proj.clone(),
            composition: comp.clone(),
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: tok_can,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![("KLYPWISE_FAKE_WHISPER_SCENARIO".into(), "cancel".into())],
            stall_timeout_override: None,
        })
        .await
        .unwrap_err();
        assert_eq!(err_can.error_code(), "E_JOB_CANCELLED");
        assert!(!job_temp_dir(&ws, &jcan_id).unwrap().exists());

        // 5. Missing model -> E_COMPONENT_MISSING persisted in error_events
        let _ = std::fs::remove_file(ws.join("models").join("ggml-small-q5_1.bin"));
        let (job_miss, tok_miss) = match coordinator
            .begin_captions(&store, &proj.id, "k-miss")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let err_miss = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: job_miss,
            project: proj,
            composition: comp,
            hw_profile: hw,
            device_profile: dev_prof,
            cancel_token: tok_miss,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![],
            stall_timeout_override: None,
        })
        .await
        .unwrap_err();
        assert_eq!(err_miss.error_code(), "E_COMPONENT_MISSING");
        let recorded = store.list_error_events(None, 20).unwrap();
        assert!(recorded.iter().any(|e| e.code == "E_TRANSCRIBE_OOM"));
        assert!(recorded.iter().any(|e| e.code == "E_COMPONENT_MISSING"));
    }

    #[tokio::test]
    #[ignore = "Local-only real whisper-cli + FFmpeg 20s transcribe + burned caption export test"]
    async fn test_live_whisper_20s_captions_and_burned_export() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let whisper_exe =
            repo_root.join("spikes/s3-speech/bin/whisper-bin-x64/Release/whisper-cli.exe");
        let model_file = repo_root.join("spikes/s3-speech/models/ggml-small-q5_1.bin");
        let ffmpeg_dir = PathBuf::from(
            std::env::var("KLYPWISE_LIVE_FFMPEG_DIR").unwrap_or_else(|_| {
                repo_root
                    .join("spikes/s5-ffmpeg/bin/ffmpeg-release-shared/ffmpeg-n9.0.2-58-g8c7ef49002-win64-lgpl-shared-9.0/bin")
                    .to_string_lossy()
                    .to_string()
            }),
        );
        let sample_mp4 = std::env::var("KLYPWISE_LIVE_SAMPLE_MP4")
            .map(PathBuf::from)
            .unwrap_or_else(|_| repo_root.join("spikes/s3-speech/downloads/gaming_live.mp4"));

        assert!(whisper_exe.is_file(), "Missing {:?}", whisper_exe);
        assert!(model_file.is_file(), "Missing {:?}", model_file);
        assert!(sample_mp4.is_file(), "Missing {:?}", sample_mp4);
        let ffmpeg_exe = ffmpeg_dir.join("ffmpeg.exe");
        let ffprobe_exe = ffmpeg_dir.join("ffprobe.exe");
        assert!(ffmpeg_exe.is_file() && ffprobe_exe.is_file());

        let tmp_parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let _ = std::fs::create_dir_all(&tmp_parent);
        let tmp = tempfile::Builder::new()
            .prefix("live_cap_e2e_")
            .tempdir_in(&tmp_parent)
            .unwrap();
        let ws = security::ensure_workspace_with_root(tmp.path()).unwrap();
        let store = LocalStore::open(&ws.join("klypwise.db")).unwrap();

        // Install real whisper-cli.exe into workspace bin/whisper-cli/v1.9.5/
        let w_bytes = std::fs::read(&whisper_exe).unwrap();
        let w_sha = hex::encode(Sha256::digest(&w_bytes));
        let w_dir = ws.join("bin/whisper-cli/v1.9.5");
        std::fs::create_dir_all(&w_dir).unwrap();
        std::fs::copy(&whisper_exe, w_dir.join("whisper-cli.exe")).unwrap();
        // Copy whisper sibling DLLs (whisper.dll / ggml*.dll) if present
        if let Some(bin_dir) = whisper_exe.parent() {
            if let Ok(rd) = std::fs::read_dir(bin_dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("dll") {
                        let _ = std::fs::copy(&p, w_dir.join(p.file_name().unwrap()));
                    }
                }
            }
        }
        let w_files = vec![ExtractedFileRecord {
            path: "whisper-cli.exe".into(),
            sha256: w_sha,
            size_bytes: w_bytes.len() as u64,
        }];
        let w_files_json = serde_json::to_string(&w_files).unwrap();
        std::fs::write(
            w_dir.join("install.json"),
            serde_json::to_vec(&InstallReceipt {
                schema: 1,
                component: "whisper-cli".into(),
                version: "v1.9.5".into(),
                kind: "bin".into(),
                manifest_sequence: 1,
                files: w_files,
                installed_at: 1_700_000_000,
            })
            .unwrap(),
        )
        .unwrap();
        store
            .set_component_installed_current(
                "whisper-cli",
                "v1.9.5",
                "bin",
                "bin/whisper-cli/v1.9.5",
                1,
                &w_files_json,
                None,
                1_700_000_000,
            )
            .unwrap();

        // Copy real ggml-small-q5_1.bin into workspace models/
        let m_bytes = std::fs::read(&model_file).unwrap();
        let m_sha = hex::encode(Sha256::digest(&m_bytes));
        let models_dir = ws.join("models");
        std::fs::create_dir_all(&models_dir).unwrap();
        std::fs::copy(&model_file, models_dir.join("ggml-small-q5_1.bin")).unwrap();
        let m_files = vec![ExtractedFileRecord {
            path: "ggml-small-q5_1.bin".into(),
            sha256: m_sha,
            size_bytes: m_bytes.len() as u64,
        }];
        let m_files_json = serde_json::to_string(&m_files).unwrap();
        std::fs::write(
            model_receipt_path(&models_dir, "ggml-small-q5_1.bin"),
            serde_json::to_vec(&InstallReceipt {
                schema: 1,
                component: "ggml-small-q5_1.bin".into(),
                version: "1.9.5".into(),
                kind: "model".into(),
                manifest_sequence: 1,
                files: m_files,
                installed_at: 1_700_000_000,
            })
            .unwrap(),
        )
        .unwrap();
        store
            .set_component_installed_current(
                "ggml-small-q5_1.bin",
                "1.9.5",
                "model",
                "models",
                1,
                &m_files_json,
                None,
                1_700_000_000,
            )
            .unwrap();

        // Use real FFmpeg override
        store
            .set_setting(
                crate::resolver::SETTING_CUSTOM_FFMPEG_PATH,
                &ffmpeg_exe.to_string_lossy(),
            )
            .unwrap();
        store
            .set_setting(crate::resolver::SETTING_CUSTOM_FFMPEG_WARNING, "true")
            .unwrap();

        let src_rel = "cache/live/sample_20s.mp4".to_string();
        std::fs::create_dir_all(ws.join("cache/live")).unwrap();
        let src_abs = ws.join(&src_rel);

        let probe_src = std::process::Command::new(&ffprobe_exe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,width,height:format=duration",
                "-of",
                "json",
                &sample_mp4.to_string_lossy(),
            ])
            .output()
            .expect("ffprobe sample_mp4");
        assert!(probe_src.status.success());
        let src_json: serde_json::Value = serde_json::from_slice(&probe_src.stdout).unwrap();
        let has_video_stream = src_json["streams"]
            .as_array()
            .map(|arr| arr.iter().any(|s| s["codec_type"] == "video"))
            .unwrap_or(false);

        if has_video_stream {
            std::fs::copy(&sample_mp4, &src_abs).unwrap();
        } else {
            // `gaming_live.mp4` is audio-only Indonesian speech; mux real 30s video stream so
            // burned-in ASS video export runs against a valid AV container.
            let video_donor =
                repo_root.join("spikes/s1-downloader/results/s1b/cached_info_30s.mp4");
            assert!(
                video_donor.is_file(),
                "Audio-only sample requires donor video {:?}",
                video_donor
            );
            let mux_status = std::process::Command::new(&ffmpeg_exe)
                .args([
                    "-y",
                    "-i",
                    &video_donor.to_string_lossy(),
                    "-i",
                    &sample_mp4.to_string_lossy(),
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-c",
                    "copy",
                    "-t",
                    "30",
                    &src_abs.to_string_lossy(),
                ])
                .status()
                .expect("mux donor video with live audio");
            assert!(mux_status.success(), "mux donor video + live audio failed");
        }

        let probe_final = std::process::Command::new(&ffprobe_exe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,width,height",
                "-of",
                "json",
                &src_abs.to_string_lossy(),
            ])
            .output()
            .expect("ffprobe final sample");
        assert!(probe_final.status.success());
        let final_json: serde_json::Value = serde_json::from_slice(&probe_final.stdout).unwrap();
        let v_stream = final_json["streams"]
            .as_array()
            .and_then(|arr| arr.iter().find(|s| s["codec_type"] == "video"))
            .expect("video stream present");
        let src_w = v_stream["width"].as_u64().unwrap_or(1920) as u32;
        let src_h = v_stream["height"].as_u64().unwrap_or(1080) as u32;

        let parsed =
            url_intake::parse_youtube_url("https://www.youtube.com/watch?v=aqz-KE-bpKQ").unwrap();
        let info = ProbeInfo {
            id: "aqz-KE-bpKQ".into(),
            title: "Live Indonesian 20s".into(),
            channel: "Streamer".into(),
            duration_seconds: 60,
            live_status: Some("not_live".into()),
            availability: Some("public".into()),
            playable_in_embed: true,
            was_live: false,
            is_live: false,
            estimated_bytes_per_second: Some(1_000_000.0),
            has_avc1_1080p: true,
            preview_mode: PreviewMode::Embed,
        };
        let repo = ProjectRepo::new(&store);
        let proj = repo.create_from_probe(&parsed, &info).unwrap();

        let comp = CompositionV1 {
            schema_version: 1,
            id: proj.id.clone(),
            canvas: CompositionCanvas {
                width: 1080,
                height: 1920,
                fps: 30,
            },
            sources: vec![CompositionSource {
                id: "src-1".into(),
                provider: "youtube".into(),
                video_id: "aqz-KE-bpKQ".into(),
                path: src_rel,
                preview_path: None,
                absolute_start_ms: 0,
                duration_ms: 30_000,
                width: src_w,
                height: src_h,
                fps: 30.0,
            }],
            timeline: vec![TimelineSegment {
                id: "seg-1".into(),
                source_id: "src-1".into(),
                in_ms: 2_000,
                out_ms: 22_000, // 20 s trimmed range
            }],
            layout: CompositionLayout::Fill {
                crop: crate::composition::compute_centered_portrait_crop(src_w, src_h),
            },
            captions: CompositionCaptions {
                enabled: true,
                status: "none".into(),
                language: "id".into(),
                words: vec![],
                edits: vec![],
                style: crate::composition::caption_style_for_preset(
                    crate::composition::CaptionStylePreset::Tebal,
                ),
            },
            overlays: vec![],
            audio: CompositionAudio {
                gain_db: 0.0,
                normalize: AudioNormalizeConfig {
                    enabled: false,
                    target_lufs: -14.0,
                },
            },
            template: None,
            export: CompositionExportConfig {
                preset: "standard".into(),
                audio_kbps: 160,
            },
        };
        let (cjson, chash) = canonicalize_and_hash(&comp).unwrap();
        let _ = crate::composition::write_project_composition_file(&ws, &proj.id, &cjson);
        let proj = repo
            .save_composition(&proj.id, &cjson, &chash, "downloaded")
            .unwrap();

        let hw = crate::hardware::probe_hardware_profile();
        let dev_prof = hw.device_profile_key();
        let coordinator = JobCoordinator::new();
        let (cap_job, cap_tok) = match coordinator
            .begin_captions(&store, &proj.id, "live-20s")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };

        let cap_out = execute_captions_job(CaptionsRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: cap_job,
            project: proj.clone(),
            composition: comp,
            hw_profile: hw.clone(),
            device_profile: dev_prof.clone(),
            cancel_token: cap_tok,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![],
            stall_timeout_override: None,
        })
        .await
        .expect("real whisper 20s captions should succeed");

        eprintln!(
            "[LIVE_CAPTIONS] words={} dtw_passed={} dtw_ratio={:.2} rtf={:.2}",
            cap_out.word_count,
            cap_out.diagnostics.dtw_self_check_passed,
            cap_out.diagnostics.dtw_ratio,
            cap_out.diagnostics.measured_rtf
        );
        assert!(cap_out.word_count >= 5);
        assert!(cap_out.diagnostics.dtw_self_check_passed);
        assert_eq!(cap_out.dominant_timing_source, "dtw");

        // Reload updated composition and export with burned ASS captions!
        let updated_json = repo.get_composition_json(&proj.id).unwrap().unwrap();
        let updated_comp: CompositionV1 = serde_json::from_str(&updated_json).unwrap();
        assert_eq!(updated_comp.captions.status, "ready");
        let (_, updated_hash) = canonicalize_and_hash(&updated_comp).unwrap();

        let (exp_job, exp_tok) = match coordinator
            .begin_export(&store, &proj.id, "live-exp-cap")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started export"),
        };
        let exp_out =
            crate::export_pipeline::execute_export_job(crate::export_pipeline::ExportRunParams {
                ws_root: ws.clone(),
                store: store.clone(),
                coordinator,
                job: exp_job,
                project: proj,
                composition: updated_comp,
                composition_hash: updated_hash,
                hw_profile: hw,
                device_profile: dev_prof,
                output_dir: ws.join("live_exports"),
                free_space_override: None,
                cancel_token: exp_tok,
                event_sink: Arc::new(|_| {}),
                extra_sidecar_env: vec![],
                ticket_provider: Box::new(crate::export_pipeline::FakeTicketProvider),
                source_has_audio: true,
            })
            .await
            .expect("live FFmpeg export with burned ASS captions must succeed");

        eprintln!(
            "[LIVE_BURN_EXPORT] path={} bytes={} encoder={} x_rt={:.2}",
            exp_out.output_path,
            exp_out.file_size_bytes,
            exp_out.encoder_used,
            exp_out.render_x_realtime
        );
        assert!(Path::new(&exp_out.output_path).is_file());
        assert!(exp_out.file_size_bytes > 50_000);

        let probe_out = std::process::Command::new(&ffprobe_exe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,width,height:format=duration",
                "-of",
                "json",
                &exp_out.output_path,
            ])
            .output()
            .unwrap();
        assert!(probe_out.status.success());
        let pj: serde_json::Value = serde_json::from_slice(&probe_out.stdout).unwrap();
        let dur: f64 = pj["format"]["duration"].as_str().unwrap().parse().unwrap();
        assert!(
            (dur - 20.0).abs() < 0.5,
            "expected ~20s export, got {}",
            dur
        );
    }
}
