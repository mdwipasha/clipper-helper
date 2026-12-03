//! Composition rendering: composition → FFmpeg args (ARCHITECTURE §7; docs/benchmarks/S4-render.md).
//!
//! Pure functions that translate a canonical `CompositionV1` JSON into an FFmpeg
//! filtergraph + argument array for export. This module is the SINGLE SOURCE OF TRUTH
//! for the render pipeline — the editor's CSS transform (`cropMath.ts`) must produce
//! visually identical results.
//!
//! Layout `fill` only in M1.7 (blur_fit / split deferred to M2).
//! Captions ASS burn-in integrated via `ass=filename='...':fontsdir='...'` (no fontconfig).
//! Audio normalization OFF in M1.7 (gain-only via `volume` filter).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;

use crate::composition::{
    clamp_safe_offset_y_pct, effective_caption_animation, group_caption_words_into_cues,
    CompositionLayout, CompositionSource, CompositionV1, Rect, TimelineSegment,
};
use crate::encoder::VideoEncoder;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const OUTPUT_WIDTH: u32 = 1080;
pub const OUTPUT_HEIGHT: u32 = 1920;
pub const DEFAULT_FPS: u32 = 30;
pub const DEFAULT_AUDIO_KBPS: u32 = 160;
pub const DEFAULT_AUDIO_SAMPLE_RATE: u32 = 48_000;

/// GOP length in frames (2-second keyframe interval at 30 fps).
pub const GOP_LENGTH: u32 = 60;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq)]
pub struct RenderPlan {
    /// Complete FFmpeg argument array (excluding the binary path itself).
    pub args: Vec<String>,
    /// The video filtergraph string passed to `-filter_complex` or `-vf`.
    pub video_filter_graph: String,
    /// The audio filter string passed to `-af`.
    pub audio_filter: String,
    /// Expected output duration in milliseconds.
    pub expected_duration_ms: u64,
    /// Expected output frame count.
    pub expected_output_frames: u64,
    /// Encoder used.
    pub encoder: String,
    /// Preset used.
    pub preset: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ExportPreset {
    Standard,
    SmallFile,
}

impl ExportPreset {
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "small_file" => ExportPreset::SmallFile,
            _ => ExportPreset::Standard,
        }
    }
}

#[derive(Error, Debug)]
pub enum RenderBuildError {
    #[error("Unsupported layout mode for M1.7: {0}")]
    UnsupportedLayout(String),
    #[error("No timeline segments")]
    EmptyTimeline,
    #[error("Source not found: {0}")]
    SourceNotFound(String),
    #[error("Invalid crop rect")]
    InvalidCrop,
    #[error("Invalid composition: {0}")]
    InvalidComposition(String),
    #[error("Missing or invalid bundled caption font: {0}")]
    MissingFont(String),
    #[error("Invalid caption burn-in configuration: {0}")]
    InvalidCaptions(String),
}

/// Optional ASS subtitle burn-in inputs produced before invoking FFmpeg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionBurnIn {
    pub ass_path: PathBuf,
    pub fonts_dir: PathBuf,
}

/// Computed pixel crop from normalized rect + source dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelCrop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

// ---------------------------------------------------------------------------
// Crop math (parity with cropMath.ts)
// ---------------------------------------------------------------------------

/// Convert normalized crop rect `{x, y, w, h}` in 0..1 of the source frame
/// to integer pixel values, ensuring even dimensions for yuv420p.
pub fn crop_rect_to_pixels(rect: &Rect, source_width: u32, source_height: u32) -> PixelCrop {
    let sw = source_width.max(2) as f64;
    let sh = source_height.max(2) as f64;

    // Round width/height to nearest even pixel (critical when e.g. 0.316406 * 1920 = 607.4995 -> 608)
    let even_max_w = source_width & !1;
    let even_max_h = source_height & !1;
    let w = ((((rect.w * sw) * 0.5).round() as u32).saturating_mul(2))
        .max(2)
        .min(even_max_w.max(2));
    let h = ((((rect.h * sh) * 0.5).round() as u32).saturating_mul(2))
        .max(2)
        .min(even_max_h.max(2));

    let raw_x = (rect.x * sw).round() as u32;
    let raw_y = (rect.y * sh).round() as u32;

    // Clamp position so crop stays inside the frame
    let x = raw_x.min(source_width.saturating_sub(w));
    let y = raw_y.min(source_height.saturating_sub(h));

    PixelCrop { x, y, w, h }
}

/// Computes the effective render upscale factor when scaling a cropped region from
/// `(source_width x source_height)` up to `(output_width x output_height)` (default `1080x1920`).
///
/// Mirrors TypeScript `evaluateCropSourceQuality` in `apps/desktop/src/editor/cropMath.ts`:
/// `max(output_width / crop_w_px, output_height / crop_h_px)` (`<= 1.8` baik, `<= 2.5` sedang, `> 2.5` buram).
/// For an unzoomed 1920x1080 landscape source (`crop = 608x1080`), this equals `1.78x`.
pub fn compute_effective_upscale_factor(
    rect: &Rect,
    source_width: u32,
    source_height: u32,
    output_width: u32,
    output_height: u32,
) -> f64 {
    let pc = crop_rect_to_pixels(rect, source_width, source_height);
    let h_factor = (output_width as f64) / (pc.w as f64);
    let v_factor = (output_height as f64) / (pc.h as f64);
    h_factor.max(v_factor)
}

// ---------------------------------------------------------------------------
// Encoder presets (S4-render.md §4)
// ---------------------------------------------------------------------------

/// Returns encoder-specific arguments for the given encoder × preset combination.
/// Exact flags from docs/benchmarks/S4-render.md §4.
fn encoder_args(encoder: VideoEncoder, preset: ExportPreset) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();

    // Common output container flags
    args.extend([
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_range".into(),
        "tv".into(),
    ]);

    match (encoder, preset) {
        // ---- h264_amf ----
        (VideoEncoder::H264Amf, ExportPreset::Standard) => {
            args.extend([
                "-c:v".into(),
                "h264_amf".into(),
                "-usage".into(),
                "transcoding".into(),
                "-rc".into(),
                "vbr_peak".into(),
                "-b:v".into(),
                "4500k".into(),
                "-maxrate".into(),
                "6000k".into(),
                "-bufsize".into(),
                "9000k".into(),
                "-quality".into(),
                "quality".into(),
                "-profile:v".into(),
                "high".into(),
                "-level".into(),
                "4.2".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        (VideoEncoder::H264Amf, ExportPreset::SmallFile) => {
            args.extend([
                "-c:v".into(),
                "h264_amf".into(),
                "-usage".into(),
                "transcoding".into(),
                "-rc".into(),
                "cbr".into(),
                "-b:v".into(),
                "2500k".into(),
                "-maxrate".into(),
                "2500k".into(),
                "-bufsize".into(),
                "5000k".into(),
                "-profile:v".into(),
                "high".into(),
                "-level".into(),
                "4.2".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        // ---- h264_mf (CRITICAL: no -profile:v) ----
        (VideoEncoder::H264Mf, ExportPreset::Standard) => {
            args.extend([
                "-c:v".into(),
                "h264_mf".into(),
                "-b:v".into(),
                "4500k".into(),
                "-rate_control".into(),
                "pc_vbr".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        (VideoEncoder::H264Mf, ExportPreset::SmallFile) => {
            args.extend([
                "-c:v".into(),
                "h264_mf".into(),
                "-b:v".into(),
                "2500k".into(),
                "-rate_control".into(),
                "cbr".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        // ---- h264_nvenc (UNTESTED / PLACEHOLDER) ----
        (VideoEncoder::H264Nvenc, ExportPreset::Standard) => {
            args.extend([
                "-c:v".into(),
                "h264_nvenc".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                "23".into(),
                "-b:v".into(),
                "4500k".into(),
                "-maxrate".into(),
                "6000k".into(),
                "-bufsize".into(),
                "9000k".into(),
                "-profile:v".into(),
                "high".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        (VideoEncoder::H264Nvenc, ExportPreset::SmallFile) => {
            args.extend([
                "-c:v".into(),
                "h264_nvenc".into(),
                "-rc".into(),
                "cbr".into(),
                "-b:v".into(),
                "2500k".into(),
                "-maxrate".into(),
                "2500k".into(),
                "-bufsize".into(),
                "5000k".into(),
                "-profile:v".into(),
                "high".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        // ---- h264_qsv (UNTESTED / PLACEHOLDER) ----
        (VideoEncoder::H264Qsv, ExportPreset::Standard) => {
            args.extend([
                "-c:v".into(),
                "h264_qsv".into(),
                "-global_quality".into(),
                "23".into(),
                "-b:v".into(),
                "4500k".into(),
                "-maxrate".into(),
                "6000k".into(),
                "-profile:v".into(),
                "high".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
        (VideoEncoder::H264Qsv, ExportPreset::SmallFile) => {
            args.extend([
                "-c:v".into(),
                "h264_qsv".into(),
                "-b:v".into(),
                "2500k".into(),
                "-maxrate".into(),
                "2500k".into(),
                "-bufsize".into(),
                "5000k".into(),
                "-profile:v".into(),
                "high".into(),
                "-g".into(),
                GOP_LENGTH.to_string(),
            ]);
        }
    }

    args
}

// ---------------------------------------------------------------------------
// Windows filter path escaping (S4 §2.4)
// ---------------------------------------------------------------------------

/// Escapes a Windows absolute path for use in FFmpeg filtergraph expressions.
/// Replaces `\` with `/`, escapes `:` as `\:`, and escapes single quotes as `\'`.
pub fn escape_filter_path(path: &str) -> String {
    path.replace('\\', "/")
        .replace(':', r"\:")
        .replace('\'', r"\'")
}

// ---------------------------------------------------------------------------
// Bundled OFL fonts & ASS generation (M1.6 / S4 §3)
// ---------------------------------------------------------------------------

/// Maps allowed bundled OFL font families to exact filenames under `resources/fonts/`.
pub fn bundled_font_filename(font_family: &str) -> Option<&'static str> {
    match font_family {
        "Montserrat" => Some("Montserrat-Bold.ttf"),
        "Poppins" => Some("Poppins-Bold.ttf"),
        "Inter" => Some("Inter-Bold.ttf"),
        "Anton" => Some("Anton-Regular.ttf"),
        _ => None,
    }
}

/// Locates the bundled `fonts` directory (executable resource dir or compile-time `resources/fonts`).
pub fn resolve_bundled_fonts_dir(override_dir: Option<&Path>) -> Result<PathBuf, RenderBuildError> {
    if let Some(dir) = override_dir {
        if dir.is_dir() {
            return Ok(dir.to_path_buf());
        }
        return Err(RenderBuildError::MissingFont(format!(
            "Fonts directory does not exist: {}",
            dir.display()
        )));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("resources").join("fonts"));
            candidates.push(exe_dir.join("fonts"));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("resources").join("fonts"));
            }
        }
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("fonts"),
    );

    for cand in candidates {
        if cand.is_dir() && cand.join("Montserrat-Bold.ttf").is_file() {
            return Ok(cand);
        }
    }

    Err(RenderBuildError::MissingFont(
        "Bundled OFL fonts directory missing (resources/fonts); reinstall or repair application"
            .to_string(),
    ))
}

/// Validates that `font_family` is allowlisted AND its `.ttf` file exists on disk.
/// Fails loudly with `RenderBuildError::MissingFont` (never silent font fallback).
pub fn verify_bundled_font_present(
    fonts_dir: &Path,
    font_family: &str,
) -> Result<PathBuf, RenderBuildError> {
    let filename = bundled_font_filename(font_family).ok_or_else(|| {
        RenderBuildError::MissingFont(format!(
            "Unsupported font family '{}'; allowed: Montserrat, Poppins, Inter, Anton",
            font_family
        ))
    })?;
    let font_path = fonts_dir.join(filename);
    let meta = std::fs::metadata(&font_path).map_err(|e| {
        RenderBuildError::MissingFont(format!(
            "Bundled font '{}' missing at '{}': {}",
            font_family,
            font_path.display(),
            e
        ))
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(RenderBuildError::MissingFont(format!(
            "Bundled font '{}' at '{}' is invalid or empty",
            font_family,
            font_path.display()
        )));
    }
    Ok(font_path)
}

pub fn format_ass_time(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let rem_h = ms % 3_600_000;
    let minutes = rem_h / 60_000;
    let rem_m = rem_h % 60_000;
    let seconds = rem_m / 1_000;
    let centis = (rem_m % 1_000) / 10;
    format!("{}:{:02}:{:02}.{:02}", hours, minutes, seconds, centis)
}

pub fn hex_color_to_ass(hex_color: &str) -> String {
    let cleaned = hex_color.trim().trim_start_matches('#');
    if cleaned.len() == 6 {
        let r = &cleaned[0..2];
        let g = &cleaned[2..4];
        let b = &cleaned[4..6];
        format!("&H00{}{}{}&", b, g, r).to_ascii_uppercase()
    } else if cleaned.len() == 8 {
        let a = &cleaned[0..2];
        let r = &cleaned[2..4];
        let g = &cleaned[4..6];
        let b = &cleaned[6..8];
        format!("&H{}{}{}{}&", a, b, g, r).to_ascii_uppercase()
    } else if cleaned.len() == 3 {
        let mut chars = cleaned.chars();
        let r = chars.next().unwrap_or('F');
        let g = chars.next().unwrap_or('F');
        let b = chars.next().unwrap_or('F');
        format!("&H00{b}{b}{g}{g}{r}{r}&").to_ascii_uppercase()
    } else {
        "&H00FFFFFF&".to_string()
    }
}

/// Escapes untrusted caption word text for safe inclusion inside an ASS `Dialogue` line.
/// Strips carriage returns, neutralizes ASS override braces/backslashes, and normalizes newlines.
pub fn escape_ass_text(raw: &str) -> String {
    let no_emoji = crate::captions::strip_emoji_for_mvp(raw);
    let mut out = String::with_capacity(no_emoji.len() + 8);
    let no_cr = no_emoji.replace("\r\n", "\n").replace('\r', "\n");
    for ch in no_cr.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '{' => out.push_str(r"\{"),
            '}' => out.push_str(r"\}"),
            '\n' => out.push_str(r"\N"),
            c => out.push(c),
        }
    }
    out
}

/// Generates a complete Advanced SubStation Alpha (`v4.00+`) script from `CompositionV1` captions.
/// Enforces bundled font availability, safe-zone clamping, `word_highlight` DTW gating fallback,
/// ASS text escaping, and karaoke tags (`{\k...}`) when `word_highlight` + DTW is active.
pub fn generate_ass_script(
    comp: &CompositionV1,
    fonts_dir: &Path,
) -> Result<String, RenderBuildError> {
    let style = &comp.captions.style;
    verify_bundled_font_present(fonts_dir, &style.font_family)?;

    let primary_color = hex_color_to_ass(&style.color);
    let highlight_color = hex_color_to_ass(&style.highlight_color);
    let outline_color = hex_color_to_ass(&style.outline_color);

    let canvas_w = comp.canvas.width.max(360);
    let canvas_h = comp.canvas.height.max(640);
    let font_size = ((canvas_h as f64) * (style.font_size_pct / 100.0))
        .round()
        .clamp(24.0, 260.0) as u32;
    let bold = if style.weight >= 600 { -1 } else { 0 };
    let outline_px = (style.outline_px.clamp(0.0, 15.0) * 10.0).round() / 10.0;
    let shadow_px = if style.shadow { 2 } else { 0 };
    let border_style = if !style.shadow && style.outline_px >= 7.0 {
        3
    } else {
        1
    };

    let alignment = match style.position_anchor.as_str() {
        "top" => 8,
        "center" => 5,
        _ => 2,
    };
    let clamped_pct = clamp_safe_offset_y_pct(&style.position_anchor, style.offset_y_pct);
    let margin_v = if style.position_anchor == "center" {
        0
    } else {
        ((canvas_h as f64) * (clamped_pct.abs() / 100.0)).round() as i32
    };
    let margin_l = ((canvas_w as f64) * 0.075).round() as u32;
    let margin_r = margin_l;

    let effective_anim = effective_caption_animation(&style.animation, &comp.captions.words);
    let cues = group_caption_words_into_cues(&comp.captions.words, style);

    let mut events = Vec::with_capacity(cues.len());
    for cue in cues {
        let cue_start_ms = cue.t0.max(0.0).round() as u64;
        let cue_end_ms = (cue.t1.max(cue.t0 + 50.0)).round() as u64;
        let start_str = format_ass_time(cue_start_ms);
        let end_str = format_ass_time(cue_end_ms);

        match effective_anim {
            "word_highlight" => {
                let mut line_strings = Vec::with_capacity(cue.lines.len());
                let mut cursor_ms = cue_start_ms;
                for line in &cue.lines {
                    let mut word_parts = Vec::with_capacity(line.words.len());
                    for w in &line.words {
                        let w_start = w.t0.max(cursor_ms as f64).round() as u64;
                        if w_start > cursor_ms {
                            let gap_cs = ((w_start - cursor_ms) / 10).max(1);
                            word_parts.push(format!("{{\\k{}}}", gap_cs));
                        }
                        let w_end = w.t1.max(w_start as f64 + 30.0).round() as u64;
                        let span_ms = (w_end.saturating_sub(w_start)).max(30);
                        let cs = (span_ms / 10).max(1);
                        let escaped = escape_ass_text(&w.text);
                        word_parts.push(format!("{{\\k{}}}{}", cs, escaped));
                        cursor_ms = w_end;
                    }
                    line_strings.push(word_parts.join(" "));
                }
                events.push(format!(
                    "Dialogue: 0,{},{},Karaoke,,0,0,0,,{}",
                    start_str,
                    end_str,
                    line_strings.join(r"\N")
                ));
            }
            "phrase" => {
                let text_lines: Vec<String> =
                    cue.lines.iter().map(|l| escape_ass_text(&l.text)).collect();
                events.push(format!(
                    "Dialogue: 0,{},{},Default,,0,0,0,,{{\\fad(80,40)}}{}",
                    start_str,
                    end_str,
                    text_lines.join(r"\N")
                ));
            }
            _ => {
                let text_lines: Vec<String> =
                    cue.lines.iter().map(|l| escape_ass_text(&l.text)).collect();
                events.push(format!(
                    "Dialogue: 0,{},{},Default,,0,0,0,,{}",
                    start_str,
                    end_str,
                    text_lines.join(r"\N")
                ));
            }
        }
    }

    let script = format!(
        "[Script Info]\n\
; Script generated by ClipperHelper M1.6\n\
Title: ClipperHelper Captions\n\
ScriptType: v4.00+\n\
WrapStyle: 0\n\
ScaledBorderAndShadow: yes\n\
YCbCr Matrix: TV.709\n\
PlayResX: {cw}\n\
PlayResY: {ch}\n\
\n\
[V4+ Styles]\n\
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
Style: Default,{font},{fsize},{primary},{highlight},{outline},&H80000000&,{bold},0,0,0,100,100,0,0,{bstyle},{out_px:.1},{sh_px},{align},{ml},{mr},{mv},1\n\
Style: Karaoke,{font},{fsize},{highlight},{primary},{outline},&H80000000&,{bold},0,0,0,100,100,0,0,{bstyle},{out_px:.1},{sh_px},{align},{ml},{mr},{mv},1\n\
\n\
[Events]\n\
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
{events_block}\n",
        cw = canvas_w,
        ch = canvas_h,
        font = style.font_family,
        fsize = font_size,
        primary = primary_color,
        highlight = highlight_color,
        outline = outline_color,
        bold = bold,
        bstyle = border_style,
        out_px = outline_px,
        sh_px = shadow_px,
        align = alignment,
        ml = margin_l,
        mr = margin_r,
        mv = margin_v,
        events_block = events.join("\n"),
    );

    Ok(script)
}

// ---------------------------------------------------------------------------
// Filter graph builder
// ---------------------------------------------------------------------------

/// Resolves the effective export preset. If `max_file_size_mb` is provided (from template config)
/// and the estimated size at `Standard` exceeds that limit, automatically downgrades to `SmallFile` (2.5 Mbps CBR).
pub fn resolve_export_preset(
    requested: ExportPreset,
    duration_ms: u64,
    audio_kbps: u32,
    max_file_size_mb: Option<f64>,
) -> ExportPreset {
    if requested == ExportPreset::SmallFile {
        return ExportPreset::SmallFile;
    }
    if let Some(limit_mb) = max_file_size_mb {
        if limit_mb.is_finite() && limit_mb > 0.0 {
            let max_bytes = (limit_mb * 1024.0 * 1024.0) as u64;
            let est_standard =
                estimate_output_size_bytes(duration_ms, ExportPreset::Standard, audio_kbps);
            if est_standard > max_bytes {
                return ExportPreset::SmallFile;
            }
        }
    }
    requested
}

/// Builds the video+audio filtergraph for a `fill` layout composition.
/// Audio gain/resample is kept inside `-filter_complex` because FFmpeg rejects
/// combining `-filter_complex` and `-af` on the same output stream.
/// When `ass_burn` is `Some`, appends `,ass=filename='...':fontsdir='...'` AFTER
/// `crop` + `scale` so the caption layer never shifts crop/scale coordinates.
#[allow(clippy::too_many_arguments)]
fn build_fill_filter_graph(
    source: &CompositionSource,
    segments: &[&TimelineSegment],
    crop: &Rect,
    output_fps: u32,
    audio_chain: &str,
    source_has_audio: bool,
    total_duration_ms: u64,
    ass_burn: Option<&CaptionBurnIn>,
) -> Result<String, RenderBuildError> {
    let pc = crop_rect_to_pixels(crop, source.width, source.height);
    let ass_suffix = match ass_burn {
        Some(burn) => format!(
            ",ass=filename='{}':fontsdir='{}'",
            escape_filter_path(&burn.ass_path.to_string_lossy()),
            escape_filter_path(&burn.fonts_dir.to_string_lossy()),
        ),
        None => String::new(),
    };

    let mut filters = Vec::new();

    if segments.len() == 1 {
        // Single segment: simple trim → crop → scale → fps → [ass] → format pipeline
        let seg = segments[0];
        let in_s = seg.in_ms as f64 / 1000.0;
        let out_s = seg.out_ms as f64 / 1000.0;

        let v_chain = format!(
            "[0:v]trim=start={in_s:.3}:end={out_s:.3},setpts=PTS-STARTPTS,\
             crop={cw}:{ch}:{cx}:{cy},\
             scale={ow}:{oh}:flags=lanczos,setsar=1,\
             fps={fps}{ass_suffix},format=yuv420p[vout]",
            in_s = in_s,
            out_s = out_s,
            cw = pc.w,
            ch = pc.h,
            cx = pc.x,
            cy = pc.y,
            ow = OUTPUT_WIDTH,
            oh = OUTPUT_HEIGHT,
            fps = output_fps,
            ass_suffix = ass_suffix,
        );
        filters.push(v_chain);

        if source_has_audio {
            let a_chain = format!(
                "[0:a]atrim=start={in_s:.3}:end={out_s:.3},asetpts=PTS-STARTPTS,{audio_chain}[aout]",
                in_s = in_s, out_s = out_s, audio_chain = audio_chain,
            );
            filters.push(a_chain);
        } else {
            let total_s = total_duration_ms as f64 / 1000.0;
            let a_chain = format!(
                "[1:a]atrim=start=0.000:end={total_s:.3},asetpts=PTS-STARTPTS[aout]",
                total_s = total_s,
            );
            filters.push(a_chain);
        }
    } else if source_has_audio {
        // Multi-segment with source audio: trim each, then concat video+audio
        let n = segments.len();
        let mut concat_inputs = String::new();

        for (i, seg) in segments.iter().enumerate() {
            let in_s = seg.in_ms as f64 / 1000.0;
            let out_s = seg.out_ms as f64 / 1000.0;

            let v_label = format!("v_seg_{}", i);
            let a_label = format!("a_seg_{}", i);

            filters.push(format!(
                "[0:v]trim=start={in_s:.3}:end={out_s:.3},setpts=PTS-STARTPTS[{label}]",
                in_s = in_s,
                out_s = out_s,
                label = v_label,
            ));
            filters.push(format!(
                "[0:a]atrim=start={in_s:.3}:end={out_s:.3},asetpts=PTS-STARTPTS[{label}]",
                in_s = in_s,
                out_s = out_s,
                label = a_label,
            ));

            concat_inputs.push_str(&format!("[{}][{}]", v_label, a_label));
        }

        filters.push(format!(
            "{inputs}concat=n={n}:v=1:a=1[v_timeline][a_timeline]",
            inputs = concat_inputs,
            n = n,
        ));

        filters.push(format!(
            "[v_timeline]crop={cw}:{ch}:{cx}:{cy},\
             scale={ow}:{oh}:flags=lanczos,setsar=1,\
             fps={fps}{ass_suffix},format=yuv420p[vout]",
            cw = pc.w,
            ch = pc.h,
            cx = pc.x,
            cy = pc.y,
            ow = OUTPUT_WIDTH,
            oh = OUTPUT_HEIGHT,
            fps = output_fps,
            ass_suffix = ass_suffix,
        ));
        filters.push(format!("[a_timeline]{}[aout]", audio_chain));
    } else {
        // Multi-segment without source audio: concat video only + silent track
        let n = segments.len();
        let mut concat_v_inputs = String::new();

        for (i, seg) in segments.iter().enumerate() {
            let in_s = seg.in_ms as f64 / 1000.0;
            let out_s = seg.out_ms as f64 / 1000.0;
            let v_label = format!("v_seg_{}", i);

            filters.push(format!(
                "[0:v]trim=start={in_s:.3}:end={out_s:.3},setpts=PTS-STARTPTS[{label}]",
                in_s = in_s,
                out_s = out_s,
                label = v_label,
            ));
            concat_v_inputs.push_str(&format!("[{}]", v_label));
        }

        filters.push(format!(
            "{inputs}concat=n={n}:v=1:a=0[v_timeline]",
            inputs = concat_v_inputs,
            n = n,
        ));
        filters.push(format!(
            "[v_timeline]crop={cw}:{ch}:{cx}:{cy},\
             scale={ow}:{oh}:flags=lanczos,setsar=1,\
             fps={fps}{ass_suffix},format=yuv420p[vout]",
            cw = pc.w,
            ch = pc.h,
            cx = pc.x,
            cy = pc.y,
            ow = OUTPUT_WIDTH,
            oh = OUTPUT_HEIGHT,
            fps = output_fps,
            ass_suffix = ass_suffix,
        ));
        let total_s = total_duration_ms as f64 / 1000.0;
        filters.push(format!(
            "[1:a]atrim=start=0.000:end={total_s:.3},asetpts=PTS-STARTPTS[aout]",
            total_s = total_s,
        ));
    }

    Ok(filters.join(";\n"))
}

/// Builds the audio filter chain (gain only in M1.7; normalization deferred).
fn build_audio_filter(gain_db: f64) -> String {
    let mut parts = Vec::new();
    if gain_db.abs() > 0.01 {
        parts.push(format!("volume={:.1}dB", gain_db));
    }
    // Ensure 48 kHz stereo output
    parts.push("aresample=48000".to_string());
    parts.join(",")
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Input-side seek safety margin in seconds.
/// Must be >= keyframe interval to ensure the trim filter
/// has access to the needed reference frames.
const INPUT_SEEK_MARGIN_S: f64 = 10.0;

/// Builds FFmpeg arguments from a validated `CompositionV1`.
///
/// Returns a `RenderPlan` containing the full argument array, filter graphs,
/// expected duration and frame count.
pub fn build_ffmpeg_args(
    comp: &CompositionV1,
    encoder: VideoEncoder,
    preset: ExportPreset,
    input_path: &Path,
    output_path: &Path,
    source_has_audio: bool,
) -> Result<RenderPlan, RenderBuildError> {
    build_ffmpeg_args_with_limit(
        comp,
        encoder,
        preset,
        input_path,
        output_path,
        source_has_audio,
        None,
    )
}

/// Builds FFmpeg arguments with an optional `max_file_size_mb` limit (auto-selecting
/// `small_file` CBR 2.5 Mbps when `standard` estimate would exceed `max_file_size_mb`).
pub fn build_ffmpeg_args_with_limit(
    comp: &CompositionV1,
    encoder: VideoEncoder,
    preset: ExportPreset,
    input_path: &Path,
    output_path: &Path,
    source_has_audio: bool,
    max_file_size_mb: Option<f64>,
) -> Result<RenderPlan, RenderBuildError> {
    build_ffmpeg_args_with_captions(
        comp,
        encoder,
        preset,
        input_path,
        output_path,
        source_has_audio,
        max_file_size_mb,
        None,
    )
}

/// Builds FFmpeg arguments with optional `max_file_size_mb` AND optional ASS caption burn-in.
/// When `comp.captions.enabled && !comp.captions.words.is_empty()`:
/// - Verifies `caption_burn_in` is provided and its font exists in `fonts_dir` (loud `MissingFont`).
/// - Leaves all filter/crop/encode args identical when captions are disabled or words are empty.
#[allow(clippy::too_many_arguments)]
pub fn build_ffmpeg_args_with_captions(
    comp: &CompositionV1,
    encoder: VideoEncoder,
    preset: ExportPreset,
    input_path: &Path,
    output_path: &Path,
    source_has_audio: bool,
    max_file_size_mb: Option<f64>,
    caption_burn_in: Option<&CaptionBurnIn>,
) -> Result<RenderPlan, RenderBuildError> {
    if comp.timeline.is_empty() {
        return Err(RenderBuildError::EmptyTimeline);
    }

    let needs_captions = comp.captions.enabled && !comp.captions.words.is_empty();
    let effective_burn = if needs_captions {
        let burn = caption_burn_in.ok_or_else(|| {
            RenderBuildError::InvalidCaptions(
                "Captions enabled in composition but no ASS burn-in file was prepared".into(),
            )
        })?;
        verify_bundled_font_present(&burn.fonts_dir, &comp.captions.style.font_family)?;
        Some(burn)
    } else {
        None
    };

    let source = comp
        .sources
        .first()
        .ok_or_else(|| RenderBuildError::SourceNotFound("No sources in composition".into()))?;

    let crop = match &comp.layout {
        CompositionLayout::Fill { crop } => crop,
        CompositionLayout::BlurFit { .. } => {
            return Err(RenderBuildError::UnsupportedLayout("blur_fit".into()));
        }
        CompositionLayout::Split { .. } => {
            return Err(RenderBuildError::UnsupportedLayout("split".into()));
        }
    };

    // Validate crop
    if !crop.w.is_finite() || !crop.h.is_finite() || crop.w <= 0.0 || crop.h <= 0.0 {
        return Err(RenderBuildError::InvalidCrop);
    }

    // Gather segments referencing this source
    let segments: Vec<&TimelineSegment> = comp
        .timeline
        .iter()
        .filter(|seg| seg.source_id == source.id)
        .collect();

    if segments.is_empty() {
        return Err(RenderBuildError::EmptyTimeline);
    }

    // Compute expected output duration & M1.7 export frame rate (30 fps)
    let total_duration_ms: u64 = segments
        .iter()
        .map(|seg| (seg.out_ms as u64).saturating_sub(seg.in_ms as u64))
        .sum();

    let output_fps = DEFAULT_FPS;
    let expected_frames = ((total_duration_ms as f64 / 1000.0) * output_fps as f64).ceil() as u64;

    let audio_kbps = comp.export.audio_kbps.max(64);
    let effective_preset =
        resolve_export_preset(preset, total_duration_ms, audio_kbps, max_file_size_mb);

    // Audio filter chain (embedded inside -filter_complex)
    let audio_filter = build_audio_filter(comp.audio.gain_db);

    // Build the combined video+audio filtergraph
    let video_filter = build_fill_filter_graph(
        source,
        &segments,
        crop,
        output_fps,
        &audio_filter,
        source_has_audio,
        total_duration_ms,
        effective_burn,
    )?;

    // Input-side seek: seek to the earliest segment minus safety margin.
    // `-copyts` preserves source PTS so `trim=start=...:end=...` operates accurately
    // on the source timeline regardless of keyframe alignment.
    let earliest_in_s = segments
        .iter()
        .map(|s| s.in_ms as f64 / 1000.0)
        .fold(f64::MAX, f64::min);
    let seek_s = (earliest_in_s - INPUT_SEEK_MARGIN_S).max(0.0);

    // Build argument array
    let mut args = Vec::new();

    args.extend(["-hide_banner".into(), "-y".into()]);

    // Input-side seek (optimization; `-copyts` keeps original timestamps for filter trim)
    if seek_s > 0.5 {
        args.extend(["-ss".into(), format!("{:.3}", seek_s), "-copyts".into()]);
    }

    args.extend(["-i".into(), input_path.to_string_lossy().to_string()]);

    // If source has no audio, generate a silent audio track
    if !source_has_audio {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!(
                "anullsrc=channel_layout=stereo:sample_rate={}",
                DEFAULT_AUDIO_SAMPLE_RATE
            ),
        ]);
    }

    // Filter complex + output maps
    args.extend(["-filter_complex".into(), video_filter.clone()]);
    args.extend(["-map".into(), "[vout]".into()]);
    args.extend(["-map".into(), "[aout]".into()]);

    // Audio codec (mono sources upmixed to stereo via `-ac 2`)
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", audio_kbps),
        "-ar".into(),
        DEFAULT_AUDIO_SAMPLE_RATE.to_string(),
        "-ac".into(),
        "2".into(),
    ]);

    // Encoder-specific video args
    args.extend(encoder_args(encoder, effective_preset));

    // Pixel format and faststart
    args.extend([
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-movflags".into(),
        "+faststart".into(),
    ]);

    // Progress output
    args.extend(["-progress".into(), "pipe:1".into()]);

    // Output
    args.push(output_path.to_string_lossy().to_string());

    Ok(RenderPlan {
        args,
        video_filter_graph: video_filter,
        audio_filter,
        expected_duration_ms: total_duration_ms,
        expected_output_frames: expected_frames,
        encoder: encoder.as_ffmpeg_name().to_string(),
        preset: match effective_preset {
            ExportPreset::Standard => "standard".to_string(),
            ExportPreset::SmallFile => "small_file".to_string(),
        },
    })
}

/// Estimates the output file size in bytes for a given duration and preset.
pub fn estimate_output_size_bytes(duration_ms: u64, preset: ExportPreset, audio_kbps: u32) -> u64 {
    let duration_s = duration_ms as f64 / 1000.0;
    let video_kbps: f64 = match preset {
        ExportPreset::Standard => 4500.0,
        ExportPreset::SmallFile => 2500.0,
    };
    let total_kbps = video_kbps + audio_kbps as f64;
    // bits = kbps * 1000 * seconds; bytes = bits / 8
    ((total_kbps * 1000.0 * duration_s) / 8.0) as u64
}

// ---------------------------------------------------------------------------
// Filter name registry (for GPL denylist cross-check test)
// ---------------------------------------------------------------------------

/// Returns all FFmpeg filter names that `build_ffmpeg_args` can emit.
/// Used by unit tests to cross-check against the GPL denylist.
pub fn all_emitted_filter_names() -> Vec<&'static str> {
    vec![
        "trim",
        "atrim",
        "setpts",
        "asetpts",
        "crop",
        "scale",
        "setsar",
        "fps",
        "ass",
        "format",
        "concat",
        "anull",
        "volume",
        "aresample",
        "anullsrc", // lavfi source, not a filter per se
    ]
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::*;
    use std::collections::HashSet;

    fn make_test_source(w: u32, h: u32, fps: f64, dur_ms: u32) -> CompositionSource {
        CompositionSource {
            id: "src-1".into(),
            provider: "youtube".into(),
            video_id: "test123".into(),
            path: "cache/test.mp4".into(),
            preview_path: None,
            absolute_start_ms: 0,
            duration_ms: dur_ms,
            width: w,
            height: h,
            fps,
        }
    }

    fn make_test_comp(
        source: CompositionSource,
        segments: Vec<TimelineSegment>,
        crop: Rect,
        canvas_fps: u32,
        gain_db: f64,
    ) -> CompositionV1 {
        CompositionV1 {
            schema_version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            canvas: CompositionCanvas {
                width: 1080,
                height: 1920,
                fps: canvas_fps,
            },
            sources: vec![source],
            timeline: segments,
            layout: CompositionLayout::Fill { crop },
            captions: CompositionCaptions {
                enabled: false,
                status: "none".into(),
                language: "id".into(),
                words: Vec::new(),
                edits: Vec::new(),
                style: default_caption_style(),
            },
            overlays: Vec::new(),
            audio: CompositionAudio {
                gain_db,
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
        }
    }

    // --- Crop parity table (shared with TS cropMath.ts tests) ---

    #[test]
    fn test_crop_rect_to_pixels_parity_table() {
        // Case 1: 1920×1080, default centered 9:16 crop
        let pc = crop_rect_to_pixels(
            &Rect {
                x: 0.341797,
                y: 0.0,
                w: 0.316406,
                h: 1.0,
            },
            1920,
            1080,
        );
        assert_eq!(pc.w, 608); // round(0.316406 * 1920) = 608, already even
        assert_eq!(pc.h, 1080);
        assert_eq!(pc.x, 656); // round(0.341797 * 1920) = 656
        assert_eq!(pc.y, 0);

        // Case 2: 1920×1080, zoomed 2× (smaller rect)
        let pc2 = crop_rect_to_pixels(
            &Rect {
                x: 0.420898,
                y: 0.25,
                w: 0.158203,
                h: 0.5,
            },
            1920,
            1080,
        );
        assert_eq!(pc2.w, 304); // round(0.158203 * 1920) = 304
        assert_eq!(pc2.h, 540);
        assert!(pc2.x + pc2.w <= 1920);
        assert!(pc2.y + pc2.h <= 1080);

        // Case 3: 1280×720 (exact 9:16 inside 16:9: 404.9997 -> 404 even)
        let pc3 = crop_rect_to_pixels(
            &Rect {
                x: 0.341797,
                y: 0.0,
                w: 0.316406,
                h: 1.0,
            },
            1280,
            720,
        );
        assert_eq!(pc3.w, 404);
        assert_eq!(pc3.h, 720);

        // Case 4: 1080×1920 portrait source (already 9:16)
        let pc4 = crop_rect_to_pixels(
            &Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            1080,
            1920,
        );
        assert_eq!(pc4.w, 1080);
        assert_eq!(pc4.h, 1920);
        assert_eq!(pc4.x, 0);
        assert_eq!(pc4.y, 0);

        // Case 5: Non-standard 1366×768 (768 * 9/16 / 1366 = 432 / 1366 ≈ 0.316252)
        let pc5 = crop_rect_to_pixels(
            &Rect {
                x: 0.341874,
                y: 0.0,
                w: 0.316252,
                h: 1.0,
            },
            1366,
            768,
        );
        assert_eq!(pc5.w, 432);
        assert_eq!(pc5.h, 768);
        assert!(pc5.w.is_multiple_of(2), "Width must be even");
        assert!(pc5.h.is_multiple_of(2), "Height must be even");
        assert!(pc5.x + pc5.w <= 1366);
        assert!(pc5.y + pc5.h <= 768);
    }

    // --- Golden snapshot: fill default 1920×1080 ---

    #[test]
    fn test_golden_fill_default_1920x1080() {
        let source = make_test_source(1920, 1080, 60.0, 70_000);
        let crop = Rect {
            x: 0.341797,
            y: 0.0,
            w: 0.316406,
            h: 1.0,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 5000,
            out_ms: 35000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            Path::new("C:\\test\\input.mp4"),
            Path::new("C:\\test\\output.mp4"),
            true,
        )
        .unwrap();

        // Check expected duration
        assert_eq!(plan.expected_duration_ms, 30_000);
        assert_eq!(plan.expected_output_frames, 900); // 30s * 30fps

        // Video filter must contain trim, crop, scale, fps, format
        assert!(plan
            .video_filter_graph
            .contains("trim=start=5.000:end=35.000"));
        assert!(plan.video_filter_graph.contains("crop=608:1080:656:0"));
        assert!(plan
            .video_filter_graph
            .contains("scale=1080:1920:flags=lanczos"));
        assert!(plan.video_filter_graph.contains("fps=30"));
        assert!(plan.video_filter_graph.contains("format=yuv420p"));
        assert!(plan.video_filter_graph.contains("setsar=1"));

        // Check encoder args
        assert!(plan.args.contains(&"h264_amf".to_string()));
        assert!(plan.args.contains(&"vbr_peak".to_string()));
        assert!(plan.args.contains(&"+faststart".to_string()));
        assert!(plan.args.contains(&"bt709".to_string()));

        // Audio codec
        assert!(plan.args.contains(&"aac".to_string()));
        assert!(plan.args.contains(&"48000".to_string()));

        // Input-side seek should be absent (5s - 10s margin = negative → no seek)
        assert!(!plan.args.iter().take(4).any(|a| a == "-ss"));

        // Progress pipe
        assert!(plan.args.contains(&"pipe:1".to_string()));
    }

    // --- Golden: zoomed/panned crop ---

    #[test]
    fn test_golden_zoomed_panned_crop() {
        let source = make_test_source(1920, 1080, 60.0, 120_000);
        let crop = Rect {
            x: 0.1,
            y: 0.2,
            w: 0.158203,
            h: 0.5,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 60000,
            out_ms: 90000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, -3.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Mf,
            ExportPreset::Standard,
            Path::new("C:\\test\\input.mp4"),
            Path::new("C:\\test\\output.mp4"),
            true,
        )
        .unwrap();

        // Input-side seek: 60s - 10s = 50s with -copyts
        assert!(plan.args.contains(&"-ss".to_string()));
        let ss_idx = plan.args.iter().position(|a| a == "-ss").unwrap();
        assert_eq!(plan.args[ss_idx + 1], "50.000");
        assert_eq!(plan.args[ss_idx + 2], "-copyts");

        // h264_mf must NOT have -profile:v
        assert!(!plan.args.contains(&"-profile:v".to_string()));
        assert!(plan.args.contains(&"h264_mf".to_string()));
        assert!(plan.args.contains(&"pc_vbr".to_string()));

        // Audio gain inside -filter_complex (never -af alongside -filter_complex)
        assert!(!plan.args.contains(&"-af".to_string()));
        assert!(plan.audio_filter.contains("volume=-3.0dB"));
        assert!(plan
            .video_filter_graph
            .contains("volume=-3.0dB,aresample=48000"));
    }

    // --- Golden: 30 fps source ---

    #[test]
    fn test_golden_30fps_source() {
        let source = make_test_source(1920, 1080, 30.0, 45_000);
        let crop = Rect {
            x: 0.341797,
            y: 0.0,
            w: 0.316406,
            h: 1.0,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 2000,
            out_ms: 22000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            Path::new("C:\\test\\input30.mp4"),
            Path::new("C:\\test\\out30.mp4"),
            true,
        )
        .unwrap();

        assert_eq!(plan.expected_duration_ms, 20_000);
        assert_eq!(plan.expected_output_frames, 600);
        assert!(plan.video_filter_graph.contains("fps=30"));
        assert!(plan.video_filter_graph.contains("crop=608:1080:656:0"));
    }

    // --- Golden: multi-segment ---

    #[test]
    fn test_golden_multi_segment() {
        let source = make_test_source(1920, 1080, 30.0, 300_000);
        let crop = Rect {
            x: 0.341797,
            y: 0.0,
            w: 0.316406,
            h: 1.0,
        };
        let segs = vec![
            TimelineSegment {
                id: "s1".into(),
                source_id: "src-1".into(),
                in_ms: 10000,
                out_ms: 20000,
            },
            TimelineSegment {
                id: "s2".into(),
                source_id: "src-1".into(),
                in_ms: 100000,
                out_ms: 115000,
            },
        ];
        let comp = make_test_comp(source, segs, crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::SmallFile,
            Path::new("C:\\test\\input.mp4"),
            Path::new("C:\\test\\output.mp4"),
            true,
        )
        .unwrap();

        // 10s + 15s = 25s
        assert_eq!(plan.expected_duration_ms, 25_000);
        assert_eq!(plan.expected_output_frames, 750);

        // Filter must have concat
        assert!(plan.video_filter_graph.contains("concat=n=2:v=1:a=1"));
        assert!(plan.video_filter_graph.contains("v_seg_0"));
        assert!(plan.video_filter_graph.contains("v_seg_1"));
        assert!(plan.video_filter_graph.contains("a_seg_0"));
        assert!(plan.video_filter_graph.contains("a_seg_1"));

        // small_file preset
        assert!(plan.args.contains(&"cbr".to_string()));
        assert!(plan.args.contains(&"2500k".to_string()));
    }

    // --- Golden: 1280×720 source ---

    #[test]
    fn test_golden_1280x720_source() {
        let source = make_test_source(1280, 720, 30.0, 60_000);
        let crop = Rect {
            x: 0.341797,
            y: 0.0,
            w: 0.316406,
            h: 1.0,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 0,
            out_ms: 30000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            Path::new("input.mp4"),
            Path::new("output.mp4"),
            true,
        )
        .unwrap();

        assert!(plan.video_filter_graph.contains("crop=404:720:"));
        assert!(plan.video_filter_graph.contains("scale=1080:1920"));
    }

    // --- Golden: portrait source 1080×1920 ---

    #[test]
    fn test_golden_portrait_source() {
        let source = make_test_source(1080, 1920, 30.0, 60_000);
        let crop = Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 0,
            out_ms: 30000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            Path::new("input.mp4"),
            Path::new("output.mp4"),
            true,
        )
        .unwrap();

        // Full frame → crop 1080×1920
        assert!(plan.video_filter_graph.contains("crop=1080:1920:0:0"));
    }

    // --- Golden: no-audio source ---

    #[test]
    fn test_golden_no_audio_source() {
        let source = make_test_source(1920, 1080, 30.0, 60_000);
        let crop = Rect {
            x: 0.341797,
            y: 0.0,
            w: 0.316406,
            h: 1.0,
        };
        let seg = TimelineSegment {
            id: "s1".into(),
            source_id: "src-1".into(),
            in_ms: 0,
            out_ms: 30000,
        };
        let comp = make_test_comp(source, vec![seg], crop, 30, 0.0);

        let plan = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            Path::new("input.mp4"),
            Path::new("output.mp4"),
            false, // no audio
        )
        .unwrap();

        // Should have anullsrc for silent audio and must NOT reference [0:a]
        assert!(plan
            .args
            .contains(&"anullsrc=channel_layout=stereo:sample_rate=48000".to_string()));
        assert!(!plan.video_filter_graph.contains("[0:a]"));
        assert!(plan
            .video_filter_graph
            .contains("[1:a]atrim=start=0.000:end=30.000"));
        assert!(plan.args.contains(&"[aout]".to_string()));
    }

    // --- Filter denylist + LGPL capability fixture cross-check ---

    #[test]
    fn test_no_emitted_filter_in_gpl_denylist_and_all_in_lgpl_capabilities() {
        let denylist_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../docs/benchmarks/gpl-filters-denylist.txt");
        let lgpl_filters_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/capabilities/ffmpeg_lgpl_filters.txt");

        let deny_content = std::fs::read_to_string(&denylist_path)
            .unwrap_or_else(|_| panic!("Cannot read GPL denylist at {:?}", denylist_path));
        let lgpl_content = std::fs::read_to_string(&lgpl_filters_path).unwrap_or_else(|_| {
            panic!(
                "Cannot read LGPL filters fixture at {:?}",
                lgpl_filters_path
            )
        });

        let denied: HashSet<&str> = deny_content
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.split_whitespace().next().unwrap_or(""))
            .filter(|s| !s.is_empty())
            .collect();

        // Parse filter lines like ` .. crop              V->V       Crop the input video.`
        let lgpl_filters: HashSet<&str> = lgpl_content
            .lines()
            .filter_map(|l| {
                let trimmed = l.trim_start();
                let mut cols = trimmed.split_whitespace();
                let flags = cols.next()?;
                let name = cols.next()?;
                let io = cols.next()?;
                if flags.len() <= 4 && io.contains("->") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();

        let emitted = all_emitted_filter_names();
        for f in &emitted {
            assert!(
                !denied.contains(f),
                "Render builder emits GPL-only filter '{}' which is in the denylist",
                f
            );
            assert!(
                lgpl_filters.contains(f),
                "Render builder emits filter '{}' which is NOT in the pinned LGPL capability fixture",
                f
            );
        }
    }

    #[test]
    fn test_resolve_export_preset_auto_small_file() {
        // 60s at Standard (4660 kbps) = 34.95 MB
        let p_fit = resolve_export_preset(ExportPreset::Standard, 60_000, 160, Some(40.0));
        assert_eq!(p_fit, ExportPreset::Standard);

        let p_exceed = resolve_export_preset(ExportPreset::Standard, 60_000, 160, Some(25.0));
        assert_eq!(p_exceed, ExportPreset::SmallFile);
    }

    // --- Windows path escaping ---

    #[test]
    fn test_escape_filter_path() {
        assert_eq!(
            escape_filter_path(r"C:\Users\Test\videos\clip.mp4"),
            r"C\:/Users/Test/videos/clip.mp4"
        );
        assert_eq!(
            escape_filter_path(r"F:\coding\clipper-helper\output.ass"),
            r"F\:/coding/clipper-helper/output.ass"
        );
    }

    // --- Estimate output size ---

    #[test]
    fn test_estimate_output_size() {
        // 30s at standard (4500 + 160 kbps) = 4660 kbps
        // 4660 * 1000 * 30 / 8 = 17_475_000 bytes
        let size = estimate_output_size_bytes(30_000, ExportPreset::Standard, 160);
        assert_eq!(size, 17_475_000);

        // 60s at small_file (2500 + 160 kbps) = 2660 kbps
        // 2660 * 1000 * 60 / 8 = 19_950_000 bytes
        let size2 = estimate_output_size_bytes(60_000, ExportPreset::SmallFile, 160);
        assert_eq!(size2, 19_950_000);
    }

    // --- Part 5 & 6: ASS captions burn-in, escaping, fonts, and crop parity ---

    #[test]
    fn test_escape_filter_path_spaces_unicode_and_single_quotes() {
        assert_eq!(
            escape_filter_path(r"C:\Users\Joko & Budi\Proyek 'M1'\captions.ass"),
            r"C\:/Users/Joko & Budi/Proyek \'M1\'/captions.ass"
        );
        assert_eq!(
            escape_filter_path(r"D:\Klip\Suara 🔥\fonts"),
            r"D\:/Klip/Suara 🔥/fonts"
        );
    }

    #[test]
    fn test_ass_text_escaping_and_emoji_stripping() {
        let escaped = escape_ass_text("halo {\\pos(0,0)} \\tes\nbaris2🔥");
        assert_eq!(escaped, r"halo \{\\pos(0,0)\} \\tes\Nbaris2");
        assert!(!escaped.contains('🔥'));
    }

    #[test]
    fn test_ass_generation_phrase_vs_word_highlight_dtw_fallback_and_missing_font() {
        let src = make_test_source(1920, 1080, 60.0, 30_000);
        let crop = crate::composition::compute_centered_portrait_crop(1920, 1080);
        let mut comp = make_test_comp(
            src,
            vec![TimelineSegment {
                id: "seg-1".into(),
                source_id: "src-1".into(),
                in_ms: 0,
                out_ms: 10_000,
            }],
            crop,
            30,
            0.0,
        );
        comp.captions.enabled = true;
        comp.captions.status = "ready".into();
        comp.captions.style.animation = "word_highlight".into();
        comp.captions.words = vec![
            crate::composition::CaptionWord {
                id: "w1".into(),
                t0: 200.0,
                t1: 600.0,
                text: "Halo".into(),
                timing_source: "dtw".into(),
            },
            crate::composition::CaptionWord {
                id: "w2".into(),
                t0: 800.0,
                t1: 1200.0,
                text: "semua!".into(),
                timing_source: "dtw".into(),
            },
        ];

        let fonts_dir = resolve_bundled_fonts_dir(None).expect("bundled OFL fonts must exist");

        // 1. DTW words -> Karaoke {\k...} tags
        let ass_dtw = generate_ass_script(&comp, &fonts_dir).unwrap();
        assert!(ass_dtw.contains("PlayResX: 1080"));
        assert!(ass_dtw.contains("PlayResY: 1920"));
        assert!(ass_dtw.contains("Style: Karaoke,Montserrat,"));
        assert!(ass_dtw.contains(r"{\k40}Halo"));
        assert!(ass_dtw.contains(r"{\k20}")); // 200ms inter-word gap
        assert!(ass_dtw.contains(r"{\k40}semua!"));

        // 2. Non-DTW words with animation='word_highlight' MUST fall back cleanly to 'phrase' (no \k)
        comp.captions.words[1].timing_source = "interpolated".into();
        let ass_fallback = generate_ass_script(&comp, &fonts_dir).unwrap();
        assert!(ass_fallback.contains(",Default,,0,0,0,,{\\fad(80,40)}Halo semua!"));
        assert!(!ass_fallback.contains(r"\k"));

        // 3. Missing / disallowed font fails loudly (never silent fallback)
        let missing_dir = tempfile::TempDir::new().unwrap();
        let err_missing = generate_ass_script(&comp, missing_dir.path()).unwrap_err();
        assert!(matches!(err_missing, RenderBuildError::MissingFont(_)));

        comp.captions.style.font_family = "ComicSans".into();
        let err_disallowed = generate_ass_script(&comp, &fonts_dir).unwrap_err();
        assert!(matches!(err_disallowed, RenderBuildError::MissingFont(_)));
    }

    #[test]
    fn test_build_ffmpeg_args_with_captions_preserves_crop_scale_and_disabled_parity() {
        let src = make_test_source(1920, 1080, 60.0, 30_000);
        let crop = crate::composition::compute_centered_portrait_crop(1920, 1080);
        let mut comp = make_test_comp(
            src,
            vec![TimelineSegment {
                id: "seg-1".into(),
                source_id: "src-1".into(),
                in_ms: 5_000,
                out_ms: 15_000,
            }],
            crop,
            30,
            0.0,
        );

        let inp = Path::new(r"C:\ws\in.mp4");
        let outp = Path::new(r"C:\ws\out.mp4");

        // Disabled captions: build_ffmpeg_args and build_ffmpeg_args_with_captions are byte-identical
        let plan_base = build_ffmpeg_args(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            inp,
            outp,
            true,
        )
        .unwrap();
        let plan_with_unused_burn = build_ffmpeg_args_with_captions(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            inp,
            outp,
            true,
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan_base.args, plan_with_unused_burn.args);
        assert!(!plan_base.video_filter_graph.contains("ass=filename="));

        // Enabled captions: injects ass=filename='...':fontsdir='...' WITHOUT altering crop or scale
        comp.captions.enabled = true;
        comp.captions.status = "ready".into();
        comp.captions.words = vec![crate::composition::CaptionWord {
            id: "w1".into(),
            t0: 100.0,
            t1: 500.0,
            text: "Tes".into(),
            timing_source: "dtw".into(),
        }];
        let fonts_dir = resolve_bundled_fonts_dir(None).unwrap();
        let burn = CaptionBurnIn {
            ass_path: PathBuf::from(r"C:\ws\cache\tmp\job1\captions.ass"),
            fonts_dir,
        };
        let plan_cap = build_ffmpeg_args_with_captions(
            &comp,
            VideoEncoder::H264Amf,
            ExportPreset::Standard,
            inp,
            outp,
            true,
            None,
            Some(&burn),
        )
        .unwrap();
        assert!(plan_cap.video_filter_graph.contains(
            "crop=608:1080:656:0,scale=1080:1920:flags=lanczos,setsar=1,fps=30,ass=filename="
        ));
        assert!(plan_cap.video_filter_graph.contains(":fontsdir='"));
    }

    #[test]
    fn test_bundled_font_licenses_and_sha256_manifest() {
        use sha2::{Digest, Sha256};

        let fonts_dir = resolve_bundled_fonts_dir(None).expect("bundled fonts dir must resolve");
        let manifest_path = fonts_dir.join("SHA256SUMS.txt");
        let manifest =
            std::fs::read_to_string(&manifest_path).expect("read resources/fonts/SHA256SUMS.txt");

        let mut expected = std::collections::HashMap::new();
        for line in manifest.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let mut parts = line.split_whitespace();
            let digest = parts.next().expect("sha256 hex");
            let name = parts.next().expect("filename");
            assert_eq!(digest.len(), 64, "invalid digest length for {}", name);
            expected.insert(name.to_string(), digest.to_string());
        }

        let required = [
            ("Montserrat-Bold.ttf", "Montserrat-OFL.txt"),
            ("Poppins-Bold.ttf", "Poppins-OFL.txt"),
            ("Inter-Bold.ttf", "Inter-OFL.txt"),
            ("Anton-Regular.ttf", "Anton-OFL.txt"),
        ];
        assert_eq!(expected.len(), required.len() * 2);

        for (font_file, lic_file) in required {
            let font_bytes =
                std::fs::read(fonts_dir.join(font_file)).expect("read bundled font file");
            let font_sha = hex::encode(Sha256::digest(&font_bytes));
            assert_eq!(
                expected.get(font_file).map(String::as_str),
                Some(font_sha.as_str()),
                "SHA-256 mismatch for {}",
                font_file
            );

            let lic_bytes =
                std::fs::read(fonts_dir.join(lic_file)).expect("read per-family OFL file");
            let lic_sha = hex::encode(Sha256::digest(&lic_bytes));
            assert_eq!(
                expected.get(lic_file).map(String::as_str),
                Some(lic_sha.as_str()),
                "SHA-256 mismatch for {}",
                lic_file
            );

            let lic_str = String::from_utf8_lossy(&lic_bytes);
            assert!(lic_str.contains("SIL OPEN FONT LICENSE Version 1.1"));
            assert!(lic_str.contains(&font_sha));
            assert!(lic_str.contains("Source URL: https://"));
            assert!(lic_str.contains("Version:"));
        }
    }

    #[test]
    fn test_effective_upscale_factor_matches_frontend_thresholds() {
        let crop_1080 = crate::composition::compute_centered_portrait_crop(1920, 1080);
        let factor_1080 = compute_effective_upscale_factor(&crop_1080, 1920, 1080, 1080, 1920);
        assert!(
            (factor_1080 - 1.776).abs() < 0.02,
            "1080p default crop should be ~1.78x (<= 1.8x baik), got {}",
            factor_1080
        );

        let crop_720 = crate::composition::compute_centered_portrait_crop(1280, 720);
        let factor_720 = compute_effective_upscale_factor(&crop_720, 1280, 720, 1080, 1920);
        assert!(
            factor_720 > 2.5,
            "720p default crop (~2.67x) should exceed 2.5x, got {}",
            factor_720
        );
    }
}
