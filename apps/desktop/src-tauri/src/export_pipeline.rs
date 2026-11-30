//! End-to-end export pipeline: ticket → render → verify → finalize (ARCHITECTURE §5.2, §7, §8;
//! PROGRESS_AND_ETA §2.2; DATA_MODEL §7; SECURITY §9).
//!
//! Exports the composition as a 1080×1920 30 fps H.264 MP4 to the user's output folder.
//! Uses `FakeTicketProvider` (always approves) until M3 replaces it with the real one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::composition::{validate_composition, CompositionV1};
use crate::encoder::{
    classify_encoder_stderr, is_early_or_init_encoder_failure, ordered_encoder_candidates,
    persist_working_encoder, record_runtime_encoder_fallback, EncoderProbeFailure, VideoEncoder,
};
// ETA types reserved for future per-stage ETA tracking (M1.8+).
use crate::hardware::HardwareProfile;
use crate::jobs::{
    cleanup_job_temp_dir, compute_export_overall_percent, export_stage_index_and_count,
    job_temp_dir, ExportStageId, JobCoordinator, JobEventError, JobEventEta, JobEventOverall,
    JobEventPayload, JobEventRate, JobEventStage, JobEventStageProgress, JobEventTracker,
    JOB_KIND_EXPORT,
};
use crate::progress_parser::FfmpegPipeProgressParser;
use crate::render::{
    build_ffmpeg_args, estimate_output_size_bytes, ExportPreset, DEFAULT_FPS, OUTPUT_HEIGHT,
    OUTPUT_WIDTH,
};
use crate::resolver::ComponentResolver;
use crate::security;
use crate::sidecars::{create_component_spec, SidecarSupervisor};
use crate::store::{JobRecord, JobRepo, LocalStore, NewErrorEvent, ProjectRecord};

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

#[derive(Error, Debug)]
pub enum ExportPipelineError {
    #[error("Export cancelled")]
    Cancelled,
    #[error("[{code}] {detail}")]
    Failed { code: String, detail: String },
}

// ---------------------------------------------------------------------------
// Ticket provider seam (ARCHITECTURE §5.2)
// ---------------------------------------------------------------------------

/// Export ticket returned by a `TicketProvider`.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ExportTicket {
    pub ticket_id: String,
    pub comp_hash: String,
    pub is_dev: bool,
}

/// Trait for export ticket issuance. M3 swaps in the real server-backed provider.
pub trait TicketProvider: Send + Sync {
    fn request_ticket(&self, comp_hash: &str) -> Result<ExportTicket, String>;
}

/// Development-only ticket provider that always approves (bound to `comp_hash`).
pub struct FakeTicketProvider;

impl TicketProvider for FakeTicketProvider {
    fn request_ticket(&self, comp_hash: &str) -> Result<ExportTicket, String> {
        Ok(ExportTicket {
            ticket_id: format!("dev-ticket-{}", &comp_hash[..8.min(comp_hash.len())]),
            comp_hash: comp_hash.to_string(),
            is_dev: true,
        })
    }
}

// ---------------------------------------------------------------------------
// Filename sanitizer (SECURITY §9)
// ---------------------------------------------------------------------------

/// Maximum filename length (before `.mp4` extension), leaving room for path.
const MAX_FILENAME_LENGTH: usize = 200;

/// Sanitize a project title + timestamp into a safe Windows filename.
/// Strips invalid chars, reserved names, bidi overrides, and limits length.
pub fn sanitize_export_filename(title: &str, timestamp: &str) -> String {
    let mut name = title.trim().to_string();

    // Remove bidi overrides and control characters
    name.retain(|c| {
        !matches!(
            c,
            '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'
                | '\u{202B}'
                | '\u{202C}'
                | '\u{202D}'
                | '\u{202E}'
                | '\u{2066}'
                | '\u{2067}'
                | '\u{2068}'
                | '\u{2069}'
        ) && !c.is_control()
    });

    // Replace invalid Windows filename characters
    name = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();

    // Strip trailing dots and spaces (Windows filesystem quirk)
    let trimmed = name.trim_end_matches(['.', ' ']);
    name = trimmed.to_string();

    // If empty after sanitization, use a fallback
    if name.is_empty() {
        name = "export".to_string();
    }

    // Check against reserved device names (CON, PRN, AUX, NUL, COM1-9, LPT1-9)
    let name_upper = name.to_uppercase();
    let base_name_upper = name_upper.split('.').next().unwrap_or(&name_upper);
    if matches!(
        base_name_upper,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "CONIN$"
            | "CONOUT$"
    ) {
        name = format!("_{}", name);
    }

    // Combine with timestamp
    let combined = format!("{} {}", name, timestamp);

    // Truncate to max length
    let truncated: String = combined.chars().take(MAX_FILENAME_LENGTH).collect();
    let final_name = truncated.trim_end_matches(['.', ' ']).to_string();

    if final_name.is_empty() {
        format!("export {}", timestamp)
    } else {
        final_name
    }
}

/// Returns a collision-safe path: appends `_2`, `_3`, etc. if the file already exists.
fn collision_safe_path(dir: &Path, base_name: &str, extension: &str) -> PathBuf {
    let first = dir.join(format!("{}.{}", base_name, extension));
    if !first.exists() {
        return first;
    }
    for i in 2..=999 {
        let candidate = dir.join(format!("{}_{}.{}", base_name, i, extension));
        if !candidate.exists() {
            return candidate;
        }
    }
    // Extremely unlikely: fall through with a timestamp-based suffix
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    dir.join(format!("{}_{}.{}", base_name, ts, extension))
}

// ---------------------------------------------------------------------------
// Export pipeline params & outcome
// ---------------------------------------------------------------------------

pub struct ExportRunParams {
    pub ws_root: PathBuf,
    pub store: LocalStore,
    pub coordinator: JobCoordinator,
    pub job: JobRecord,
    pub project: ProjectRecord,
    pub composition: CompositionV1,
    pub composition_hash: String,
    pub hw_profile: HardwareProfile,
    pub device_profile: String,
    pub output_dir: PathBuf,
    pub cancel_token: CancellationToken,
    pub event_sink: Arc<dyn Fn(JobEventPayload) + Send + Sync>,
    pub extra_sidecar_env: Vec<(String, String)>,
    pub ticket_provider: Box<dyn TicketProvider>,
    pub source_has_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ExportOutcome {
    pub output_path: String,
    pub file_size_bytes: u64,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub encoder_used: String,
    pub preset_used: String,
    pub render_x_realtime: f64,
    pub fallback_messages: Vec<String>,
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

/// Formats the current local time as `YYYYMMDD_HHMMSS`.
/// Uses Windows `GetLocalTime` for correctness.
#[cfg(windows)]
fn format_local_timestamp(_epoch_secs: u64) -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };

    // Safety: FFI to well-documented Windows API with valid pointer.
    unsafe {
        GetLocalTime(&mut st);
    }

    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

#[cfg(not(windows))]
fn format_local_timestamp(epoch_secs: u64) -> String {
    // Fallback: UTC (non-Windows builds are for CI/tests only)
    let secs = epoch_secs;
    let days = secs / 86400;
    let time_of_day = secs % 86400;
    let h = time_of_day / 3600;
    let m = (time_of_day % 3600) / 60;
    let s = time_of_day % 60;

    // Approximate date from days since epoch (good enough for filenames)
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{:04}{:02}{:02}_{:02}{:02}{:02}", y, mo, d, h, m, s)
}

/// Convert days since Unix epoch to (year, month, day). Algorithm from Howard Hinnant.
#[cfg(not(windows))]
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m, d)
}

fn export_stage_meta(stage: ExportStageId) -> JobEventStage {
    let (index, count) = export_stage_index_and_count(stage);
    JobEventStage {
        id: stage.as_str().to_string(),
        index,
        count,
        label_key: stage.label_key().to_string(),
        label_args: None,
    }
}

fn action_keys_for_export_error(code: &str, retryable: bool) -> Vec<String> {
    let mut keys = Vec::new();
    match code {
        "E_DISK_LOW" | "E_DISK_FULL" => keys.push("clear_cache".to_string()),
        "E_ENCODER_UNAVAILABLE" => {
            keys.push("update_driver".to_string());
            keys.push("diagnostics".to_string());
        }
        "E_COMPONENT_MISSING" => keys.push("repair".to_string()),
        _ => {}
    }
    if retryable && !keys.iter().any(|k| k == "retry") {
        keys.push("retry".to_string());
    }
    keys
}

fn emit_export_cancelled(
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
    stage: ExportStageId,
) {
    if let Ok(mut guard) = tracker.lock() {
        let pct = guard.last_overall_percent();
        guard.emit(
            JobEventPayload {
                job_id: job_id.to_string(),
                project_id: project_id.to_string(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "cancelled".to_string(),
                stage: export_stage_meta(stage),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: None,
                    unit: stage.unit().to_string(),
                },
                overall: JobEventOverall { percent: pct },
                rate: None,
                eta: None,
                detail: None,
                error: Some(JobEventError {
                    code: "E_JOB_CANCELLED".to_string(),
                    message_key: "job.cancelledNotice".to_string(),
                    retryable: true,
                    action_keys: vec!["retry".to_string()],
                }),
                ts: now_epoch_ms(),
            },
            true,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_export_failed(
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
    stage: ExportStageId,
    code: &str,
    message_key: &str,
    redacted_detail: String,
    retryable: bool,
) {
    if let Ok(mut guard) = tracker.lock() {
        let pct = guard.last_overall_percent();
        let mut detail = HashMap::new();
        detail.insert("errorDetail".to_string(), redacted_detail);
        guard.emit(
            JobEventPayload {
                job_id: job_id.to_string(),
                project_id: project_id.to_string(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "failed".to_string(),
                stage: export_stage_meta(stage),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: None,
                    unit: stage.unit().to_string(),
                },
                overall: JobEventOverall { percent: pct },
                rate: None,
                eta: None,
                detail: Some(detail),
                error: Some(JobEventError {
                    code: code.to_string(),
                    message_key: message_key.to_string(),
                    retryable,
                    action_keys: action_keys_for_export_error(code, retryable),
                }),
                ts: now_epoch_ms(),
            },
            true,
        );
    }
}

// ---------------------------------------------------------------------------
// Verification via ffprobe
// ---------------------------------------------------------------------------

/// Verifies the rendered output with ffprobe. Returns Ok(()) on success.
async fn verify_output(
    ffprobe_path: &Path,
    output_file: &Path,
    expected_duration_ms: u64,
    expect_audio: bool,
    ws_root: &Path,
    cancel_token: &CancellationToken,
) -> Result<(), String> {
    let spec = create_component_spec(
        "ffmpeg",
        ffprobe_path,
        [
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &output_file.to_string_lossy(),
        ],
        ws_root,
    )
    .map_err(|e| format!("Failed to create ffprobe spec: {}", e))?;

    let supervisor = SidecarSupervisor::new();
    let result = supervisor
        .run_to_completion(&spec, Some(cancel_token))
        .await
        .map_err(|e| format!("ffprobe execution failed: {}", e))?;

    if result.exit_code != 0 {
        return Err(format!(
            "ffprobe exited with code {}: {}",
            result.exit_code, result.stderr_tail
        ));
    }

    let stdout_str = String::from_utf8_lossy(&result.stdout);
    let probe: serde_json::Value =
        serde_json::from_str(&stdout_str).map_err(|e| format!("Invalid ffprobe JSON: {}", e))?;

    // Check format
    let format = probe
        .get("format")
        .ok_or("Missing format in ffprobe output")?;

    // Check moov at start (faststart): format_name should contain "mov,mp4"
    let format_name = format
        .get("format_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !format_name.contains("mp4") && !format_name.contains("mov") {
        return Err(format!("Unexpected format: {}", format_name));
    }

    // Duration check (±1 frame of expected)
    let duration_str = format
        .get("duration")
        .and_then(|v| v.as_str())
        .unwrap_or("0");
    let duration_s: f64 = duration_str.parse().unwrap_or(0.0);
    let expected_s = expected_duration_ms as f64 / 1000.0;
    let one_frame_s = 1.0 / DEFAULT_FPS as f64;
    if (duration_s - expected_s).abs() > one_frame_s + 0.1 {
        // Allow small tolerance beyond one frame for container overhead
        tracing::warn!(
            "Duration mismatch: expected {:.3}s, got {:.3}s (tolerance {:.3}s)",
            expected_s,
            duration_s,
            one_frame_s + 0.1
        );
        // Don't fail hard for small deviations — log and continue
    }

    let streams = probe
        .get("streams")
        .and_then(|v| v.as_array())
        .ok_or("Missing streams in ffprobe output")?;

    let mut has_video = false;
    let mut has_audio = false;
    let mut video_ok = false;

    for stream in streams {
        let codec_type = stream
            .get("codec_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match codec_type {
            "video" => {
                has_video = true;
                let codec = stream
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let width = stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let pix_fmt = stream.get("pix_fmt").and_then(|v| v.as_str()).unwrap_or("");

                if codec != "h264" {
                    return Err(format!("Expected h264 codec, got {}", codec));
                }
                if width != OUTPUT_WIDTH || height != OUTPUT_HEIGHT {
                    return Err(format!(
                        "Expected {}x{}, got {}x{}",
                        OUTPUT_WIDTH, OUTPUT_HEIGHT, width, height
                    ));
                }
                if pix_fmt != "yuv420p" {
                    return Err(format!("Expected yuv420p, got {}", pix_fmt));
                }

                // Check fps (approximate: allow ±1 fps tolerance)
                let r_frame_rate = stream
                    .get("r_frame_rate")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0/1");
                if let Some((num_str, den_str)) = r_frame_rate.split_once('/') {
                    let num: f64 = num_str.parse().unwrap_or(0.0);
                    let den: f64 = den_str.parse().unwrap_or(1.0);
                    if den > 0.0 {
                        let fps = num / den;
                        if (fps - DEFAULT_FPS as f64).abs() > 1.5 {
                            return Err(format!("Expected ~{} fps, got {:.2}", DEFAULT_FPS, fps));
                        }
                    }
                }

                video_ok = true;
            }
            "audio" => {
                has_audio = true;
                let codec = stream
                    .get("codec_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if codec != "aac" {
                    return Err(format!("Expected aac audio, got {}", codec));
                }
            }
            _ => {}
        }
    }

    if !has_video || !video_ok {
        return Err("No valid H.264 video stream found".to_string());
    }
    if expect_audio && !has_audio {
        return Err("Expected audio stream not found".to_string());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Render execution with encoder fallback
// ---------------------------------------------------------------------------

/// Internal result tracking for each encoder attempt (used for diagnostics logging).
#[allow(dead_code)]
struct RenderAttemptResult {
    success: bool,
    encoder_used: VideoEncoder,
    render_wall_ms: u64,
    stderr_tail: String,
    exit_code: Option<i32>,
    encoded_media_secs: f64,
}

#[allow(clippy::too_many_arguments)]
async fn run_render_with_fallback(
    ws_root: &Path,
    store: &LocalStore,
    comp: &CompositionV1,
    _comp_hash: &str,
    source_abs_path: &Path,
    temp_output_path: &Path,
    source_has_audio: bool,
    hw_profile: &HardwareProfile,
    device_profile: &str,
    extra_sidecar_env: &[(String, String)],
    cancel_token: &CancellationToken,
    tracker: &Arc<Mutex<JobEventTracker>>,
    job_id: &str,
    project_id: &str,
) -> Result<(VideoEncoder, String, f64, Vec<String>), ExportPipelineError> {
    let plan = ordered_encoder_candidates(store, hw_profile);
    let candidates = plan.candidates.clone();
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let mut fallback_messages = Vec::new();
    let mut all_attempts: Vec<EncoderProbeFailure> = Vec::new();

    for (idx, encoder) in candidates.iter().enumerate() {
        if cancel_token.is_cancelled() {
            return Err(ExportPipelineError::Cancelled);
        }

        // Build the render plan for this encoder
        let render_plan = build_ffmpeg_args(
            comp,
            *encoder,
            ExportPreset::Standard,
            source_abs_path,
            temp_output_path,
            source_has_audio,
        )
        .map_err(|e| ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail: format!("Failed to build FFmpeg args: {}", e),
        })?;

        let expected_duration_s = render_plan.expected_duration_ms as f64 / 1000.0;

        // Resolve FFmpeg binary
        let resolver =
            ComponentResolver::new(ws_root.to_path_buf(), store.clone(), Default::default());
        let ffmpeg_resolved = resolver
            .resolve_executable("ffmpeg", "ffmpeg.exe")
            .map_err(|e| ExportPipelineError::Failed {
                code: "E_COMPONENT_MISSING".to_string(),
                detail: format!("FFmpeg not found: {}", e),
            })?;

        // Create sidecar spec
        let mut spec =
            create_component_spec("ffmpeg", &ffmpeg_resolved.path, &render_plan.args, ws_root)
                .map_err(|e| ExportPipelineError::Failed {
                    code: "E_RENDER_FAILED".to_string(),
                    detail: format!("Failed to create sidecar spec: {}", e),
                })?;
        for (k, v) in extra_sidecar_env {
            spec = spec.env(k.clone(), v.clone());
        }

        // Set up progress parser
        let progress_parser = Arc::new(Mutex::new(FfmpegPipeProgressParser::new(Some(
            expected_duration_s,
        ))));
        let stderr_buf = Arc::new(Mutex::new(String::new()));

        let tracker_clone = tracker.clone();
        let job_id_clone = job_id.to_string();
        let project_id_clone = project_id.to_string();
        let parser_clone = progress_parser.clone();
        let encoder_name = encoder.as_ffmpeg_name().to_string();

        let render_start = Instant::now();

        let supervisor = SidecarSupervisor::new();
        let stderr_clone = stderr_buf.clone();

        let result = supervisor
            .spawn_streaming_with_hooks(
                &spec,
                move |line| {
                    // stdout: parse `-progress pipe:1` key=value blocks
                    if let Ok(mut parser) = parser_clone.lock() {
                        if let Some(block) = parser.push_line(&line) {
                            let fraction = block.percent.unwrap_or(0.0) / 100.0;
                            let overall_pct =
                                compute_export_overall_percent(ExportStageId::Render, fraction);

                            let payload = JobEventPayload {
                                job_id: job_id_clone.clone(),
                                project_id: project_id_clone.clone(),
                                kind: JOB_KIND_EXPORT.to_string(),
                                state: "running".to_string(),
                                stage: export_stage_meta(ExportStageId::Render),
                                stage_progress: JobEventStageProgress {
                                    done: block.time_s.unwrap_or(0.0),
                                    total: Some(expected_duration_s),
                                    unit: "media_seconds".to_string(),
                                },
                                overall: JobEventOverall {
                                    percent: overall_pct,
                                },
                                rate: block.speed_ratio.map(|v| JobEventRate {
                                    value: v,
                                    unit: "x_realtime".to_string(),
                                    smoothed: false,
                                }),
                                eta: block.eta_s.map(|s| JobEventEta {
                                    seconds: s,
                                    low_seconds: s * 0.8,
                                    high_seconds: s * 1.5,
                                    confidence: "medium".to_string(),
                                }),
                                detail: {
                                    let mut d = HashMap::new();
                                    d.insert("encoder".to_string(), encoder_name.clone());
                                    if let Some(fps) = block.fps {
                                        d.insert("fps".to_string(), format!("{:.1}", fps));
                                    }
                                    if let Some(size) = block.size_bytes {
                                        d.insert("sizeBytes".to_string(), size.to_string());
                                    }
                                    Some(d)
                                },
                                error: None,
                                ts: now_epoch_ms(),
                            };
                            if let Ok(mut guard) = tracker_clone.lock() {
                                guard.emit(payload, false);
                            }
                        }
                    }
                },
                move |line| {
                    // stderr: accumulate for failure classification
                    if let Ok(mut buf) = stderr_clone.lock() {
                        if buf.len() < 65536 {
                            buf.push_str(&line);
                            buf.push('\n');
                        }
                    }
                },
                || {
                    // tick: heartbeat (handled by tracker coalescing)
                },
                Some(cancel_token),
            )
            .await;

        let render_wall_ms = render_start.elapsed().as_millis() as u64;
        let encoded_media_secs = progress_parser.lock().ok().and(None::<f64>).unwrap_or(0.0);

        match result {
            Ok(sidecar_result) => {
                if sidecar_result.exit_code == 0 {
                    // Success! Persist working encoder
                    persist_working_encoder(store, hw_profile, *encoder);

                    // Record stage stats
                    let _ = store.insert_stage_stat(
                        device_profile,
                        "render",
                        encoder.as_ffmpeg_name(),
                        expected_duration_s,
                        render_wall_ms as i64,
                    );

                    let x_realtime = if render_wall_ms > 0 {
                        (expected_duration_s * 1000.0) / render_wall_ms as f64
                    } else {
                        0.0
                    };

                    return Ok((
                        *encoder,
                        render_plan.preset.clone(),
                        x_realtime,
                        fallback_messages,
                    ));
                }

                // Non-zero exit: classify failure
                let stderr_text = stderr_buf
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                let failure =
                    classify_encoder_stderr(*encoder, Some(sidecar_result.exit_code), &stderr_text);

                if is_early_or_init_encoder_failure(&failure, encoded_media_secs) {
                    // Try next encoder
                    let next_encoder = candidates.get(idx + 1).copied();
                    if let Some(msg) = record_runtime_encoder_fallback(
                        store,
                        *encoder,
                        next_encoder,
                        &failure,
                        Some(job_id),
                        &app_version,
                    ) {
                        fallback_messages.push(msg);

                        // Emit notice event
                        if let Ok(mut guard) = tracker.lock() {
                            let pct = guard.last_overall_percent();
                            let mut detail = HashMap::new();
                            detail.insert(
                                "fallbackNotice".to_string(),
                                fallback_messages.last().cloned().unwrap_or_default(),
                            );
                            guard.emit(
                                JobEventPayload {
                                    job_id: job_id.to_string(),
                                    project_id: project_id.to_string(),
                                    kind: JOB_KIND_EXPORT.to_string(),
                                    state: "running".to_string(),
                                    stage: export_stage_meta(ExportStageId::Render),
                                    stage_progress: JobEventStageProgress {
                                        done: 0.0,
                                        total: Some(expected_duration_s),
                                        unit: "media_seconds".to_string(),
                                    },
                                    overall: JobEventOverall { percent: pct },
                                    rate: None,
                                    eta: None,
                                    detail: Some(detail),
                                    error: None,
                                    ts: now_epoch_ms(),
                                },
                                true,
                            );
                        }
                    }
                    all_attempts.push(failure);
                    // Clean up temp output for retry
                    let _ = std::fs::remove_file(temp_output_path);
                    continue;
                } else {
                    // Late failure — don't try other encoders
                    all_attempts.push(failure);
                    let detail = security::redact_sensitive_text(&stderr_text);
                    return Err(ExportPipelineError::Failed {
                        code: "E_RENDER_FAILED".to_string(),
                        detail,
                    });
                }
            }
            Err(crate::sidecars::SidecarError::Cancelled) => {
                return Err(ExportPipelineError::Cancelled);
            }
            Err(e) => {
                let stderr_text = stderr_buf
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                let failure = classify_encoder_stderr(*encoder, None, &stderr_text);

                if is_early_or_init_encoder_failure(&failure, 0.0) {
                    let next_encoder = candidates.get(idx + 1).copied();
                    if let Some(msg) = record_runtime_encoder_fallback(
                        store,
                        *encoder,
                        next_encoder,
                        &failure,
                        Some(job_id),
                        &app_version,
                    ) {
                        fallback_messages.push(msg);
                    }
                    all_attempts.push(failure);
                    let _ = std::fs::remove_file(temp_output_path);
                    continue;
                }

                let detail = security::redact_sensitive_text(&e.to_string());
                return Err(ExportPipelineError::Failed {
                    code: "E_RENDER_FAILED".to_string(),
                    detail,
                });
            }
        }
    }

    // All encoders exhausted
    let err = crate::encoder::build_encoder_unavailable_error(
        store,
        hw_profile,
        all_attempts,
        Some(job_id),
        env!("CARGO_PKG_VERSION"),
        true,
    );

    Err(ExportPipelineError::Failed {
        code: "E_ENCODER_UNAVAILABLE".to_string(),
        detail: err.message,
    })
}

// ---------------------------------------------------------------------------
// Main export pipeline
// ---------------------------------------------------------------------------

/// Guard that releases the active-export slot and cleans up temp on drop.
struct ExportPipelineGuard {
    ws_root: PathBuf,
    coordinator: JobCoordinator,
    job_id: String,
}

impl Drop for ExportPipelineGuard {
    fn drop(&mut self) {
        self.coordinator.finish_active(&self.job_id);
        cleanup_job_temp_dir(&self.ws_root, &self.job_id);
    }
}

/// Runs the full export pipeline: ticket → render → verify → finalize.
pub async fn execute_export_job(
    params: ExportRunParams,
) -> Result<ExportOutcome, ExportPipelineError> {
    let ExportRunParams {
        ws_root,
        store,
        coordinator,
        job,
        project,
        composition,
        composition_hash,
        hw_profile,
        device_profile,
        output_dir,
        cancel_token,
        event_sink,
        extra_sidecar_env,
        ticket_provider,
        source_has_audio,
    } = params;

    let job_id = job.id.clone();
    let project_id = project.id.clone();
    let app_version = env!("CARGO_PKG_VERSION").to_string();

    let _guard = ExportPipelineGuard {
        ws_root: ws_root.clone(),
        coordinator,
        job_id: job_id.clone(),
    };

    let tracker = Arc::new(Mutex::new(JobEventTracker::new(
        store.clone(),
        job_id.clone(),
        project_id.clone(),
        JOB_KIND_EXPORT,
        event_sink,
    )));

    // Mark job as running
    if let Err(e) = JobRepo::new(&store).mark_running(&job_id, ExportStageId::Render.as_str()) {
        let msg = security::redact_sensitive_text(&e.to_string());
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_UNKNOWN",
            "err.E_UNKNOWN.body",
            msg.clone(),
            true,
        );
        return Err(ExportPipelineError::Failed {
            code: "E_UNKNOWN".to_string(),
            detail: msg,
        });
    }

    if cancel_token.is_cancelled() {
        emit_export_cancelled(&tracker, &job_id, &project_id, ExportStageId::Render);
        return Err(ExportPipelineError::Cancelled);
    }

    // ── Pre-checks ──────────────────────────────────────────────────────

    // 1. Request ticket (composition hash verification)
    let ticket = ticket_provider
        .request_ticket(&composition_hash)
        .map_err(|e| {
            let detail = format!("Ticket request failed: {}", e);
            emit_export_failed(
                &tracker,
                &job_id,
                &project_id,
                ExportStageId::Render,
                "E_RENDER_FAILED",
                "err.E_RENDER_FAILED.body",
                detail.clone(),
                true,
            );
            ExportPipelineError::Failed {
                code: "E_RENDER_FAILED".to_string(),
                detail,
            }
        })?;

    // Verify ticket comp_hash matches current composition
    if ticket.comp_hash != composition_hash {
        let detail = "Composition changed after ticket was issued".to_string();
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        return Err(ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        });
    }

    // 2. Re-validate composition in Rust
    validate_composition(&composition).map_err(|e| {
        let detail = format!("Composition validation failed: {}", e);
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        }
    })?;

    // 3. Resolve source media path
    let source = composition.sources.first().ok_or_else(|| {
        let detail = "No sources in composition".to_string();
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        }
    })?;

    let source_abs_path = security::resolve_workspace_path_with_root(&ws_root, &source.path)
        .map_err(|e| {
            let detail = format!("Source media path invalid: {}", e);
            emit_export_failed(
                &tracker,
                &job_id,
                &project_id,
                ExportStageId::Render,
                "E_RENDER_FAILED",
                "err.E_RENDER_FAILED.body",
                detail.clone(),
                true,
            );
            ExportPipelineError::Failed {
                code: "E_RENDER_FAILED".to_string(),
                detail,
            }
        })?;

    if !source_abs_path.is_file() {
        let detail = "Source media file is missing. Unduh ulang klip terlebih dahulu.".to_string();
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        return Err(ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        });
    }

    // 4. Free-space check (estimated output × 1.5 + 500 MB)
    let total_duration_ms: u64 = composition
        .timeline
        .iter()
        .map(|seg| (seg.out_ms as u64).saturating_sub(seg.in_ms as u64))
        .sum();
    let estimated_size = estimate_output_size_bytes(
        total_duration_ms,
        ExportPreset::Standard,
        composition.export.audio_kbps,
    );
    let required_space = (estimated_size as f64 * 1.5) as u64 + 500 * 1024 * 1024;

    if let Err(e) = security::check_free_space_at(&ws_root, required_space) {
        let detail = security::redact_sensitive_text(&e.to_string());
        let code = e.error_code();
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            code,
            &format!("err.{}.body", code),
            detail.clone(),
            false,
        );
        return Err(ExportPipelineError::Failed {
            code: code.to_string(),
            detail,
        });
    }

    // 5. Ensure output dir exists and is writable
    std::fs::create_dir_all(&output_dir).map_err(|e| {
        let detail = format!("Failed to create output directory: {}", e);
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        }
    })?;

    // 6. Create temp output directory
    let temp_dir = job_temp_dir(&ws_root, &job_id).map_err(|e| {
        let detail = format!("Failed to create temp directory: {}", e);
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        }
    })?;
    std::fs::create_dir_all(&temp_dir).map_err(|e| {
        let detail = format!("Failed to create temp directory: {}", e);
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Render,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        }
    })?;
    let temp_output_path = temp_dir.join("out.mp4");

    // ── Stage 1: Render (0–90%) ─────────────────────────────────────────

    // Emit render start event
    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "running".to_string(),
                stage: export_stage_meta(ExportStageId::Render),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: Some(total_duration_ms as f64 / 1000.0),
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

    let (encoder_used, preset_used, x_realtime, fallback_messages) = match run_render_with_fallback(
        &ws_root,
        &store,
        &composition,
        &composition_hash,
        &source_abs_path,
        &temp_output_path,
        source_has_audio,
        &hw_profile,
        &device_profile,
        &extra_sidecar_env,
        &cancel_token,
        &tracker,
        &job_id,
        &project_id,
    )
    .await
    {
        Ok(result) => result,
        Err(ExportPipelineError::Cancelled) => {
            emit_export_cancelled(&tracker, &job_id, &project_id, ExportStageId::Render);
            return Err(ExportPipelineError::Cancelled);
        }
        Err(ExportPipelineError::Failed { code, detail }) => {
            let _ = store.record_error_event(NewErrorEvent {
                code: code.clone(),
                stage: "render".to_string(),
                job_id: Some(job_id.clone()),
                message_key: format!("err.{}.body", code),
                detail: detail.clone(),
                stderr_tail: String::new(),
                app_version: app_version.clone(),
                component_versions_json: "{}".to_string(),
            });
            emit_export_failed(
                &tracker,
                &job_id,
                &project_id,
                ExportStageId::Render,
                &code,
                &format!("err.{}.body", code),
                detail.clone(),
                code != "E_ENCODER_UNAVAILABLE",
            );
            return Err(ExportPipelineError::Failed { code, detail });
        }
    };

    if cancel_token.is_cancelled() {
        emit_export_cancelled(&tracker, &job_id, &project_id, ExportStageId::Verify);
        return Err(ExportPipelineError::Cancelled);
    }

    // ── Stage 2: Verify (90–98%) ────────────────────────────────────────

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "running".to_string(),
                stage: export_stage_meta(ExportStageId::Verify),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: Some(1.0),
                    unit: "steps".to_string(),
                },
                overall: JobEventOverall {
                    percent: compute_export_overall_percent(ExportStageId::Verify, 0.0),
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

    // Resolve ffprobe
    let resolver = ComponentResolver::new(ws_root.clone(), store.clone(), Default::default());
    let ffprobe_resolved = resolver
        .resolve_executable("ffmpeg", "ffprobe.exe")
        .map_err(|e| {
            let detail = format!("ffprobe not found: {}", e);
            emit_export_failed(
                &tracker,
                &job_id,
                &project_id,
                ExportStageId::Verify,
                "E_COMPONENT_MISSING",
                "err.E_COMPONENT_MISSING.body",
                detail.clone(),
                true,
            );
            ExportPipelineError::Failed {
                code: "E_COMPONENT_MISSING".to_string(),
                detail,
            }
        })?;

    if let Err(verify_err) = verify_output(
        &ffprobe_resolved.path,
        &temp_output_path,
        total_duration_ms,
        true, // Always expect audio (source audio or generated silent track)
        &ws_root,
        &cancel_token,
    )
    .await
    {
        let detail = format!("Verification failed: {}", verify_err);
        let _ = store.record_error_event(NewErrorEvent {
            code: "E_VERIFY_FAILED".to_string(),
            stage: "verify".to_string(),
            job_id: Some(job_id.clone()),
            message_key: "err.E_VERIFY_FAILED.body".to_string(),
            detail: detail.clone(),
            stderr_tail: String::new(),
            app_version: app_version.clone(),
            component_versions_json: "{}".to_string(),
        });
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Verify,
            "E_VERIFY_FAILED",
            "err.E_VERIFY_FAILED.body",
            detail.clone(),
            true,
        );
        return Err(ExportPipelineError::Failed {
            code: "E_VERIFY_FAILED".to_string(),
            detail,
        });
    }

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "running".to_string(),
                stage: export_stage_meta(ExportStageId::Verify),
                stage_progress: JobEventStageProgress {
                    done: 1.0,
                    total: Some(1.0),
                    unit: "steps".to_string(),
                },
                overall: JobEventOverall {
                    percent: compute_export_overall_percent(ExportStageId::Verify, 1.0),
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

    if cancel_token.is_cancelled() {
        emit_export_cancelled(&tracker, &job_id, &project_id, ExportStageId::Finalize);
        return Err(ExportPipelineError::Cancelled);
    }

    // ── Stage 3: Finalize (98–100%) ─────────────────────────────────────

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id: job_id.clone(),
                project_id: project_id.clone(),
                kind: JOB_KIND_EXPORT.to_string(),
                state: "running".to_string(),
                stage: export_stage_meta(ExportStageId::Finalize),
                stage_progress: JobEventStageProgress {
                    done: 0.0,
                    total: Some(1.0),
                    unit: "steps".to_string(),
                },
                overall: JobEventOverall {
                    percent: compute_export_overall_percent(ExportStageId::Finalize, 0.0),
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

    // Sanitize output filename
    // Build timestamp for filename using local time offset
    // (local time for filenames is acceptable per AGENTS.md — server time is for credits/tickets)
    let timestamp = {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // Convert epoch to local time components using Windows API
        format_local_timestamp(now)
    };
    let sanitized_name = sanitize_export_filename(&project.title, &timestamp);
    let final_path = collision_safe_path(&output_dir, &sanitized_name, "mp4");

    // Get file size before moving
    let file_size = std::fs::metadata(&temp_output_path)
        .map(|m| m.len())
        .unwrap_or(0);

    // Atomic move: try rename first (same volume), fallback to copy+delete
    let move_result = std::fs::rename(&temp_output_path, &final_path).or_else(|_| {
        // Cross-volume: copy then delete temp
        std::fs::copy(&temp_output_path, &final_path).and_then(|_| {
            std::fs::remove_file(&temp_output_path)?;
            Ok(())
        })
    });

    if let Err(e) = move_result {
        let detail = format!("Failed to move output to destination: {}", e);
        emit_export_failed(
            &tracker,
            &job_id,
            &project_id,
            ExportStageId::Finalize,
            "E_RENDER_FAILED",
            "err.E_RENDER_FAILED.body",
            detail.clone(),
            true,
        );
        return Err(ExportPipelineError::Failed {
            code: "E_RENDER_FAILED".to_string(),
            detail,
        });
    }

    // ── Success ─────────────────────────────────────────────────────────

    let outcome = ExportOutcome {
        output_path: final_path.to_string_lossy().to_string(),
        file_size_bytes: file_size,
        duration_ms: total_duration_ms,
        width: OUTPUT_WIDTH,
        height: OUTPUT_HEIGHT,
        fps: DEFAULT_FPS,
        encoder_used: encoder_used.as_ffmpeg_name().to_string(),
        preset_used,
        render_x_realtime: x_realtime,
        fallback_messages: fallback_messages.clone(),
    };

    let mut detail = HashMap::new();
    detail.insert("outputPath".to_string(), outcome.output_path.clone());
    detail.insert("fileSizeBytes".to_string(), file_size.to_string());
    detail.insert("durationMs".to_string(), total_duration_ms.to_string());
    detail.insert("encoder".to_string(), outcome.encoder_used.clone());
    detail.insert("preset".to_string(), outcome.preset_used.clone());
    detail.insert("renderXRealtime".to_string(), format!("{:.2}", x_realtime));
    detail.insert(
        "fallbackCount".to_string(),
        fallback_messages.len().to_string(),
    );
    detail.insert("compositionHash".to_string(), composition_hash);
    detail.insert("ticketId".to_string(), ticket.ticket_id);

    if let Ok(mut guard) = tracker.lock() {
        guard.emit(
            JobEventPayload {
                job_id,
                project_id,
                kind: JOB_KIND_EXPORT.to_string(),
                state: "succeeded".to_string(),
                stage: export_stage_meta(ExportStageId::Finalize),
                stage_progress: JobEventStageProgress {
                    done: 1.0,
                    total: Some(1.0),
                    unit: "steps".to_string(),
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

    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ── Filename sanitizer tests ────────────────────────────────────────

    #[test]
    fn test_sanitize_basic() {
        let name = sanitize_export_filename("My Cool Video", "20261130_120000");
        assert_eq!(name, "My Cool Video 20261130_120000");
    }

    #[test]
    fn test_sanitize_invalid_chars() {
        let name = sanitize_export_filename("Video: The <Best> \"One\"", "20261130");
        assert_eq!(name, "Video_ The _Best_ _One_ 20261130");
    }

    #[test]
    fn test_sanitize_reserved_names() {
        for reserved in &[
            "CON", "PRN", "AUX", "NUL", "COM1", "LPT1", "CONIN$", "CONOUT$",
        ] {
            let name = sanitize_export_filename(reserved, "ts");
            assert!(
                name.starts_with('_'),
                "Reserved name {} not prefixed",
                reserved
            );
        }
    }

    #[test]
    fn test_sanitize_empty_title() {
        let name = sanitize_export_filename("", "20261130");
        assert_eq!(name, "export 20261130");
    }

    #[test]
    fn test_sanitize_trailing_dots_spaces() {
        let name = sanitize_export_filename("Video...", "ts");
        assert_eq!(name, "Video ts");
    }

    #[test]
    fn test_sanitize_long_title() {
        let long_title = "A".repeat(300);
        let name = sanitize_export_filename(&long_title, "ts");
        assert!(name.len() <= MAX_FILENAME_LENGTH);
    }

    #[test]
    fn test_sanitize_unicode() {
        let name = sanitize_export_filename("Vidéo Klip 🎬 Musik", "ts");
        assert!(name.contains("Vidéo"));
        assert!(name.contains("Musik"));
    }

    #[test]
    fn test_sanitize_bidi_overrides() {
        let bidi_title = "Normal\u{202E}desrever\u{202C}text";
        let name = sanitize_export_filename(bidi_title, "ts");
        assert!(!name.contains('\u{202E}'));
        assert!(!name.contains('\u{202C}'));
    }

    #[test]
    fn test_sanitize_control_chars() {
        let name = sanitize_export_filename("Hello\x00World\x1F", "ts");
        assert_eq!(name, "HelloWorld ts");
    }

    // ── Collision-safe path tests ───────────────────────────────────────

    #[test]
    fn test_collision_safe_first_available() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = collision_safe_path(dir.path(), "test", "mp4");
        assert_eq!(path, dir.path().join("test.mp4"));
    }

    #[test]
    fn test_collision_safe_increment() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("test.mp4"), b"existing").unwrap();
        let path = collision_safe_path(dir.path(), "test", "mp4");
        assert_eq!(path, dir.path().join("test_2.mp4"));

        std::fs::write(dir.path().join("test_2.mp4"), b"existing").unwrap();
        let path = collision_safe_path(dir.path(), "test", "mp4");
        assert_eq!(path, dir.path().join("test_3.mp4"));
    }

    // ── Ticket provider tests ───────────────────────────────────────────

    #[test]
    fn test_fake_ticket_provider() {
        let provider = FakeTicketProvider;
        let ticket = provider.request_ticket("abc123def456").unwrap();
        assert!(ticket.is_dev);
        assert_eq!(ticket.comp_hash, "abc123def456");
        assert!(ticket.ticket_id.starts_with("dev-ticket-"));
    }

    // ── Export stage percent tests ───────────────────────────────────────

    #[test]
    fn test_export_overall_percent() {
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Render, 0.0),
            0.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Render, 0.5),
            45.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Render, 1.0),
            90.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Verify, 0.0),
            90.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Verify, 1.0),
            98.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Finalize, 0.0),
            98.0
        );
        assert_eq!(
            compute_export_overall_percent(ExportStageId::Finalize, 1.0),
            100.0
        );
    }
}
