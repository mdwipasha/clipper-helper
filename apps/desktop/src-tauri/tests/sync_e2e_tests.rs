//! Milestone M1.8 — Deterministic A/V & Caption Sync + CI-Capable End-to-End Pipeline Tests.
//!
//! Uses only pinned LGPL FFmpeg filters (`testsrc2`, `drawbox`, `aevalsrc`, `color`, `anullsrc`,
//! `signalstats`, `ssim`) generated at runtime under `target/` (never committed as binary media).
//!
//! Run locally with:
//!   cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --test sync_e2e_tests -- --nocapture
//! In CI (after `node tools/src/fetch-pinned-components.js --skip-models`):
//!   CLIPPER_REQUIRE_REAL_COMPONENTS=1 cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --test sync_e2e_tests

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use clipper_helper_desktop_lib::archive::ArchiveLimits;
use clipper_helper_desktop_lib::captions::{
    persist_transcript_artifact, SourceTranscript, SourceTranscriptWord, TranscriptDiagnostics,
};
use clipper_helper_desktop_lib::composition::{
    canonicalize_and_hash, caption_style_for_preset, compute_centered_portrait_crop,
    default_caption_style, write_project_composition_file, AudioNormalizeConfig,
    CaptionStylePreset, CompositionAudio, CompositionCanvas, CompositionCaptions,
    CompositionExportConfig, CompositionLayout, CompositionSource, CompositionV1, Rect,
    TimelineSegment,
};
use clipper_helper_desktop_lib::export_pipeline::{
    execute_export_job, ExportRunParams, FakeTicketProvider,
};
use clipper_helper_desktop_lib::hardware::{probe_hardware_profile, HardwareProfile};
use clipper_helper_desktop_lib::installer::{
    install_verified_artifact_with_options, DefaultCapCheckHook, InUseRegistry,
};
use clipper_helper_desktop_lib::jobs::{JobCoordinator, StartJobDisposition};
use clipper_helper_desktop_lib::manifest::ComponentManifest;
use clipper_helper_desktop_lib::probe::{PreviewMode, ProbeInfo};
use clipper_helper_desktop_lib::render::{
    crop_rect_to_pixels, generate_ass_script, resolve_bundled_fonts_dir,
};
use clipper_helper_desktop_lib::resolver::{
    SETTING_CUSTOM_FFMPEG_PATH, SETTING_CUSTOM_FFMPEG_WARNING,
};
use clipper_helper_desktop_lib::security;
use clipper_helper_desktop_lib::store::{LocalStore, ProjectRecord, ProjectRepo};
use clipper_helper_desktop_lib::url_intake;
use serde_json::Value;
use tempfile::TempDir;

#[derive(Debug, Clone)]
struct SharedFixtures {
    ffmpeg_exe: PathBuf,
    ffprobe_exe: PathBuf,
    _bin_dir_holder: Option<PathBuf>,
    _fixtures_dir: PathBuf,
    _encoder: String,
    avsync_path: PathBuf,
    preroll_path: PathBuf,
    words_video_path: PathBuf,
    noaudio_path: PathBuf,
    mono_path: PathBuf,
    novideo_path: PathBuf,
    hd720_path: PathBuf,
    portrait_path: PathBuf,
}

static SHARED_FIXTURES: OnceLock<Option<SharedFixtures>> = OnceLock::new();

fn target_tmp_parent() -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("m18_tmp");
    let _ = fs::create_dir_all(&p);
    p
}

fn new_temp_dir_on_target(prefix: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(target_tmp_parent())
        .expect("create TempDir in target/m18_tmp")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run_ffmpeg_sync(ffmpeg_exe: &Path, args: &[&str]) {
    let out = Command::new(ffmpeg_exe)
        .arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .args(args)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg {:?} failed (exit {:?}): {}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn detect_working_encoder(ffmpeg_exe: &Path) -> String {
    for enc in ["h264_nvenc", "h264_qsv", "h264_amf", "h264_mf"] {
        let ok = Command::new(ffmpeg_exe)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30:d=0.1",
                "-frames:v",
                "2",
                "-c:v",
                enc,
                "-f",
                "null",
                "-",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return enc.to_string();
        }
    }
    panic!("No working H.264 encoder available in pinned FFmpeg");
}

fn fixture_encode_args(enc: &str) -> Vec<&'static str> {
    match enc {
        "h264_mf" => vec![
            "-c:v", "h264_mf", "-b:v", "4500k", "-g", "30", "-pix_fmt", "yuv420p",
        ],
        "h264_amf" => vec![
            "-c:v",
            "h264_amf",
            "-usage",
            "transcoding",
            "-quality",
            "speed",
            "-b:v",
            "4500k",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
        ],
        "h264_nvenc" => vec![
            "-c:v",
            "h264_nvenc",
            "-b:v",
            "4500k",
            "-profile:v",
            "high",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
        ],
        _ => vec![
            "-c:v",
            "h264_qsv",
            "-b:v",
            "4500k",
            "-profile:v",
            "high",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
        ],
    }
}

fn resolve_or_extract_pinned_ffmpeg() -> Option<(PathBuf, PathBuf, Option<PathBuf>)> {
    let root = repo_root();
    let real_dir = root.join("tools/dev-fixtures/real");
    let manifest_path = real_dir.join("manifest.json");
    let required = std::env::var("CLIPPER_REQUIRE_REAL_COMPONENTS").as_deref() == Ok("1");

    if manifest_path.is_file() {
        let raw = fs::read_to_string(&manifest_path).ok()?;
        let manifest: ComponentManifest = serde_json::from_str(&raw).ok()?;
        let ff_entry = manifest
            .components
            .iter()
            .find(|c| c.component == "ffmpeg")?
            .clone();
        let rel = ff_entry.url.split_once("/real/")?.1.replace('/', "\\");
        let payload = real_dir.join(rel);
        if payload.is_file() {
            let install_root = target_tmp_parent().join("pinned_ffmpeg_ws");
            let ff_ver = ff_entry.version.clone();
            if let Some(res) = std::thread::spawn(move || {
                let ws = security::ensure_workspace_with_root(&install_root).expect("ensure ws");
                let store = LocalStore::open(&ws.join("clipper.db")).expect("open sqlite");
                let in_use = InUseRegistry::new();
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio rt");
                let no_hook: Option<DefaultCapCheckHook> = None;
                let _ = rt
                    .block_on(install_verified_artifact_with_options(
                        &ws,
                        &store,
                        &in_use,
                        &ff_entry,
                        manifest.sequence,
                        &payload,
                        &ArchiveLimits::default(),
                        None,
                        no_hook,
                    ))
                    .expect("install pinned ffmpeg into shared sync dir");
                let bin_dir = ws.join(format!("bin/ffmpeg/{}", ff_ver));
                let ff = bin_dir.join("ffmpeg.exe");
                let fp = bin_dir.join("ffprobe.exe");
                (ff, fp, install_root)
            })
            .join()
            .ok()
            .filter(|(ff, fp, _)| ff.is_file() && fp.is_file())
            .map(|(ff, fp, root_p)| (ff, fp, Some(root_p)))
            {
                return Some(res);
            }
        }
    }

    if let Ok(custom_dir) = std::env::var("CLIPPER_LIVE_FFMPEG_DIR") {
        let p = PathBuf::from(custom_dir);
        let ff = p.join("ffmpeg.exe");
        let fp = p.join("ffprobe.exe");
        if ff.is_file() && fp.is_file() {
            return Some((ff, fp, None));
        }
    }

    let spike_dir = root.join(
        "spikes/s5-ffmpeg/bin/ffmpeg-release-shared/ffmpeg-n9.0.2-58-g8c7ef49002-win64-lgpl-shared-9.0/bin",
    );
    let ff = spike_dir.join("ffmpeg.exe");
    let fp = spike_dir.join("ffprobe.exe");
    if ff.is_file() && fp.is_file() {
        return Some((ff, fp, None));
    }

    if required {
        panic!(
            "CLIPPER_REQUIRE_REAL_COMPONENTS=1 but pinned FFmpeg was not found under '{}'",
            manifest_path.display()
        );
    }
    None
}

fn ensure_shared_fixtures() -> Option<&'static SharedFixtures> {
    SHARED_FIXTURES
        .get_or_init(|| {
            let (ffmpeg_exe, ffprobe_exe, bin_holder) = resolve_or_extract_pinned_ffmpeg()?;
            let fixtures_dir = target_tmp_parent().join("m18_fixtures");
            let _ = fs::create_dir_all(&fixtures_dir);
            let encoder = detect_working_encoder(&ffmpeg_exe);
            let enc = fixture_encode_args(&encoder);

            let avsync_path = fixtures_dir.join("fixture_a_avsync.mp4");
            let preroll_path = fixtures_dir.join("fixture_a_preroll.mp4");
            let words_video_path = fixtures_dir.join("fixture_b_words.mp4");
            let novideo_path = fixtures_dir.join("fixture_c_novideo.mp4");
            let noaudio_path = fixtures_dir.join("fixture_c_noaudio.mp4");
            let mono_path = fixtures_dir.join("fixture_c_mono.mp4");
            let hd720_path = fixtures_dir.join("fixture_d_720p30.mp4");
            let portrait_path = fixtures_dir.join("fixture_d_portrait1080x1920.mp4");

            // Regenerate cleanly once per run (Fixture A = 60 s 1080p60)
            let avsync_vf = "drawbox=x=0:y=0:w=iw:h=ih:color=white@1:t=fill:enable='lt(mod(n,60),2)*gte(mod(n,300),2)',drawbox=x=0:y=0:w=iw:h=ih:color=yellow@1:t=fill:enable='lt(mod(n,300),2)'";
            let avsync_af = "aevalsrc=exprs='0.8*lt(mod(t,1),0.05)*if(lt(mod(t,5),0.05),sin(2*PI*2000*t),sin(2*PI*1000*t))':s=48000:c=stereo:d=60";
            let avsync_s = avsync_path.to_string_lossy().to_string();
            let mut args_a = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=1920x1080:r=60:d=60",
                "-f",
                "lavfi",
                "-i",
                avsync_af,
                "-vf",
                avsync_vf,
            ];
            args_a.extend_from_slice(&enc);
            args_a.extend_from_slice(&["-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart", &avsync_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_a);

            // Copy-mode slice from 1.250s (mid-GOP) -> negative PTS KD_ pre-roll packets
            let pre_s = preroll_path.to_string_lossy().to_string();
            run_ffmpeg_sync(
                &ffmpeg_exe,
                &["-ss", "1.250", "-i", &avsync_s, "-t", "10.000", "-c", "copy", &pre_s],
            );

            // Fixture B: black 1080p30 + silent stereo audio (10s)
            let wb_s = words_video_path.to_string_lossy().to_string();
            let mut args_b = vec![
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=1920x1080:r=30:d=10",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo:d=10",
            ];
            args_b.extend_from_slice(&enc);
            args_b.extend_from_slice(&["-c:a", "aac", "-b:a", "128k", "-shortest", "-movflags", "+faststart", &wb_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_b);

            // Fixture C: audio-only
            let nv_s = novideo_path.to_string_lossy().to_string();
            run_ffmpeg_sync(
                &ffmpeg_exe,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=1000:sample_rate=48000:duration=4",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    &nv_s,
                ],
            );

            // Fixture C: no-audio video
            let na_s = noaudio_path.to_string_lossy().to_string();
            let mut args_na = vec!["-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=4"];
            args_na.extend_from_slice(&enc);
            args_na.extend_from_slice(&["-an", "-movflags", "+faststart", &na_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_na);

            // Fixture C: mono video + audio
            let mono_s = mono_path.to_string_lossy().to_string();
            let mut args_mono = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=1920x1080:r=30:d=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=4",
            ];
            args_mono.extend_from_slice(&enc);
            args_mono.extend_from_slice(&["-ac", "1", "-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart", &mono_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_mono);

            // Fixture D: 1280x720@30
            let hd_s = hd720_path.to_string_lossy().to_string();
            let mut args_hd = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=1280x720:r=30:d=4",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo:d=4",
            ];
            args_hd.extend_from_slice(&enc);
            args_hd.extend_from_slice(&["-c:a", "aac", "-b:a", "128k", "-shortest", "-movflags", "+faststart", &hd_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_hd);

            // Fixture D: 1080x1920@30 portrait
            let pt_s = portrait_path.to_string_lossy().to_string();
            let mut args_pt = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=1080x1920:r=30:d=4",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo:d=4",
            ];
            args_pt.extend_from_slice(&enc);
            args_pt.extend_from_slice(&["-c:a", "aac", "-b:a", "128k", "-shortest", "-movflags", "+faststart", &pt_s]);
            run_ffmpeg_sync(&ffmpeg_exe, &args_pt);

            eprintln!(
                "[M1.8_FIXTURES] ready in '{}' using encoder={}",
                fixtures_dir.display(),
                encoder
            );

            Some(SharedFixtures {
                ffmpeg_exe,
                ffprobe_exe,
                _bin_dir_holder: bin_holder,
                _fixtures_dir: fixtures_dir,
                _encoder: encoder,
                avsync_path,
                preroll_path,
                words_video_path,
                noaudio_path,
                mono_path,
                novideo_path,
                hd720_path,
                portrait_path,
            })
        })
        .as_ref()
}

#[allow(clippy::too_many_arguments)]
fn setup_real_ffmpeg_workspace(
    prefix: &str,
    fx: &SharedFixtures,
    src_file: &Path,
    src_w: u32,
    src_h: u32,
    src_fps: f64,
    src_dur_ms: u32,
    segments: Vec<(u32, u32)>,
) -> (
    TempDir,
    PathBuf,
    LocalStore,
    ProjectRecord,
    CompositionV1,
    JobCoordinator,
    HardwareProfile,
) {
    let tmp = new_temp_dir_on_target(prefix);
    let ws = security::ensure_workspace_with_root(tmp.path()).expect("init workspace");
    let store = LocalStore::open(&ws.join("clipper.db")).expect("open db");
    store
        .set_setting(SETTING_CUSTOM_FFMPEG_PATH, &fx.ffmpeg_exe.to_string_lossy())
        .unwrap();
    store
        .set_setting(SETTING_CUSTOM_FFMPEG_WARNING, "true")
        .unwrap();

    let src_rel = "cache/fixtures/source.mp4".to_string();
    let dst = ws.join(&src_rel);
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::copy(src_file, &dst).unwrap();

    let parsed =
        url_intake::parse_youtube_url("https://www.youtube.com/watch?v=aqz-KE-bpKQ").unwrap();
    let info = ProbeInfo {
        id: "aqz-KE-bpKQ".into(),
        title: "M18 Sync Fixture".into(),
        channel: "QA".into(),
        duration_seconds: (src_dur_ms / 1000).max(1),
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

    let timeline: Vec<TimelineSegment> = segments
        .into_iter()
        .enumerate()
        .map(|(i, (in_ms, out_ms))| TimelineSegment {
            id: format!("seg-{}", i + 1),
            source_id: "src-1".into(),
            in_ms,
            out_ms,
        })
        .collect();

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
            duration_ms: src_dur_ms,
            width: src_w,
            height: src_h,
            fps: src_fps,
        }],
        timeline,
        layout: CompositionLayout::Fill {
            crop: compute_centered_portrait_crop(src_w, src_h),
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
    let hw = probe_hardware_profile();
    let coordinator = JobCoordinator::new();
    (tmp, ws, store, proj, comp, coordinator, hw)
}

#[allow(clippy::too_many_arguments)]
async fn run_real_export(
    ws: &Path,
    store: &LocalStore,
    coordinator: &JobCoordinator,
    proj: &ProjectRecord,
    comp: &CompositionV1,
    hw: &HardwareProfile,
    job_tag: &str,
    source_has_audio: bool,
) -> PathBuf {
    let (cjson, chash) = canonicalize_and_hash(comp).unwrap();
    write_project_composition_file(ws, &proj.id, &cjson).unwrap();
    let updated_proj = ProjectRepo::new(store)
        .save_composition(&proj.id, &cjson, &chash, "edited")
        .unwrap();

    let (job, tok) = match coordinator.begin_export(store, &proj.id, job_tag).unwrap() {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started export job"),
    };

    let out = execute_export_job(ExportRunParams {
        ws_root: ws.to_path_buf(),
        store: store.clone(),
        coordinator: coordinator.clone(),
        job,
        project: updated_proj,
        composition: comp.clone(),
        composition_hash: chash,
        hw_profile: hw.clone(),
        device_profile: hw.device_profile_key(),
        output_dir: ws.join("exports"),
        free_space_override: Some(10 * 1024 * 1024 * 1024),
        cancel_token: tok,
        event_sink: Arc::new(|_| {}),
        extra_sidecar_env: vec![],
        ticket_provider: Box::new(FakeTicketProvider),
        source_has_audio,
    })
    .await
    .expect("real FFmpeg export must succeed");
    PathBuf::from(out.output_path)
}

#[derive(Debug, Clone)]
struct FrameSignal {
    _frame_idx: usize,
    pts_s: f64,
    yavg: f64,
    ymax: f64,
    uavg: f64,
}

fn measure_signalstats(
    ffmpeg_exe: &Path,
    video_path: &Path,
    crop_filter: Option<&str>,
) -> Vec<FrameSignal> {
    let vf = match crop_filter {
        Some(c) => format!("{},signalstats,metadata=mode=print:file=-", c),
        None => "signalstats,metadata=mode=print:file=-".to_string(),
    };
    let out = Command::new(ffmpeg_exe)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            &video_path.to_string_lossy(),
            "-vf",
            &vf,
            "-f",
            "null",
            "-",
        ])
        .output()
        .expect("run signalstats");
    assert!(
        out.status.success(),
        "signalstats failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let txt = String::from_utf8_lossy(&out.stdout);
    let mut frames = Vec::new();
    let mut cur_pts: Option<f64> = None;
    let mut cur_yavg: Option<f64> = None;
    let mut cur_ymax: Option<f64> = None;
    let mut cur_uavg: Option<f64> = None;
    let mut idx = 0usize;

    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with("frame:") {
            if let (Some(pts), Some(ya), Some(ym), Some(ua)) =
                (cur_pts, cur_yavg, cur_ymax, cur_uavg)
            {
                frames.push(FrameSignal {
                    _frame_idx: idx,
                    pts_s: pts,
                    yavg: ya,
                    ymax: ym,
                    uavg: ua,
                });
                idx += 1;
            }
            cur_pts = l
                .split_whitespace()
                .find_map(|tok| tok.strip_prefix("pts_time:")?.parse::<f64>().ok());
            cur_yavg = None;
            cur_ymax = None;
            cur_uavg = None;
        } else if let Some(v) = l.strip_prefix("lavfi.signalstats.YAVG=") {
            cur_yavg = v.parse().ok();
        } else if let Some(v) = l.strip_prefix("lavfi.signalstats.YMAX=") {
            cur_ymax = v.parse().ok();
        } else if let Some(v) = l.strip_prefix("lavfi.signalstats.UAVG=") {
            cur_uavg = v.parse().ok();
        }
    }
    if let (Some(pts), Some(ya), Some(ym), Some(ua)) = (cur_pts, cur_yavg, cur_ymax, cur_uavg) {
        frames.push(FrameSignal {
            _frame_idx: idx,
            pts_s: pts,
            yavg: ya,
            ymax: ym,
            uavg: ua,
        });
    }
    frames
}

#[derive(Debug, Clone)]
struct FlashOnset {
    pts_s: f64,
    is_yellow_5s: bool,
}

fn detect_flashes(frames: &[FrameSignal]) -> Vec<FlashOnset> {
    let mut flashes = Vec::new();
    let mut in_flash = false;
    for f in frames {
        let is_bright = f.yavg > 175.0;
        if is_bright && !in_flash {
            flashes.push(FlashOnset {
                pts_s: f.pts_s,
                is_yellow_5s: f.uavg < 75.0,
            });
            in_flash = true;
        } else if !is_bright {
            in_flash = false;
        }
    }
    flashes
}

#[derive(Debug, Clone)]
struct BeepOnset {
    onset_s: f64,
    is_2khz: bool,
}

fn goertzel_mag(samples: &[f64], sample_rate: f64, freq: f64) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * freq / sample_rate;
    let coeff = 2.0 * omega.cos();
    let mut q1 = 0.0;
    let mut q2 = 0.0;
    for &x in samples {
        let q0 = coeff * q1 - q2 + x;
        q2 = q1;
        q1 = q0;
    }
    (q1 * q1 + q2 * q2 - coeff * q1 * q2).sqrt()
}

fn detect_audio_beeps(ffmpeg_exe: &Path, media_path: &Path) -> Vec<BeepOnset> {
    let out = Command::new(ffmpeg_exe)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            &media_path.to_string_lossy(),
            "-ac",
            "1",
            "-ar",
            "48000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .output()
        .expect("decode pcm audio");
    assert!(out.status.success(), "pcm decode failed");

    let samples: Vec<f64> = out
        .stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
        .collect();

    // 5 ms RMS windows (240 samples @ 48 kHz) for fine onset accuracy
    let win = 240usize;
    let mut beeps = Vec::new();
    let mut cooldown_until = 0usize;
    let mut i = 0usize;
    while i + win <= samples.len() {
        if i < cooldown_until {
            i += win;
            continue;
        }
        let rms = (samples[i..i + win].iter().map(|s| s * s).sum::<f64>() / win as f64).sqrt();
        if rms > 0.06 {
            // Refine to first loud sample inside this 5 ms block (envelope threshold)
            let mut onset_sample = i;
            for (offset, &val) in samples[i..i + win].iter().enumerate() {
                if val.abs() > 0.08 {
                    onset_sample = i + offset;
                    break;
                }
            }
            let pitch_end = (onset_sample + 2400).min(samples.len()); // 50 ms window
            let slice = &samples[onset_sample..pitch_end];
            let e1k = goertzel_mag(slice, 48000.0, 1000.0);
            let e2k = goertzel_mag(slice, 48000.0, 2000.0);
            beeps.push(BeepOnset {
                onset_s: onset_sample as f64 / 48000.0,
                is_2khz: e2k > e1k,
            });
            cooldown_until = onset_sample + 20_000; // >= 416 ms gap between integer-second beeps
            i = cooldown_until;
        } else {
            i += win;
        }
    }
    beeps
}

fn ffprobe_video_frame_count_and_durations(
    ffprobe_exe: &Path,
    path: &Path,
) -> (u64, f64, f64, Option<u32>) {
    let out = Command::new(ffprobe_exe)
        .args([
            "-v",
            "error",
            "-count_frames",
            "-show_entries",
            "stream=codec_type,nb_read_frames,duration,channels:format=duration",
            "-of",
            "json",
            &path.to_string_lossy(),
        ])
        .output()
        .expect("ffprobe output");
    assert!(out.status.success(), "ffprobe failed");
    let v: Value = serde_json::from_slice(&out.stdout).expect("parse ffprobe json");
    let streams = v["streams"].as_array().expect("streams array");
    let v_stream = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .expect("video stream");
    let frames = v_stream["nb_read_frames"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let v_dur = v_stream["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| v["format"]["duration"].as_str()?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let a_stream = streams.iter().find(|s| s["codec_type"] == "audio");
    let a_dur = a_stream
        .and_then(|s| s["duration"].as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(v_dur);
    let channels = a_stream
        .and_then(|s| s["channels"].as_u64())
        .map(|c| c as u32);
    (frames, v_dur, a_dur, channels)
}

fn ssim_two_frames(ffmpeg_exe: &Path, img_a: &Path, img_b: &Path) -> f64 {
    let out = Command::new(ffmpeg_exe)
        .args([
            "-hide_banner",
            "-i",
            &img_a.to_string_lossy(),
            "-i",
            &img_b.to_string_lossy(),
            "-lavfi",
            "ssim",
            "-f",
            "null",
            "-",
        ])
        .output()
        .expect("ffmpeg ssim");
    assert!(out.status.success(), "ssim failed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    for tok in stderr.split_whitespace() {
        if let Some(val) = tok.strip_prefix("All:") {
            if let Ok(n) = val.parse::<f64>() {
                return n;
            }
        }
    }
    panic!("SSIM All score not found in stderr:\n{}", stderr);
}

#[tokio::test]
async fn test_sync_1_trim_fill_av_alignment_5_in_points() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    // 5 distinct In points including integer keyframes, 0.5 s, 5s yellow/2kHz marker, and sub-second non-keyframes
    let cases: &[(u32, u32)] = &[
        (2_000, 6_000),
        (5_000, 9_000),
        (1_500, 5_500),
        (12_750, 16_750),
        (27_400, 31_400),
    ];

    let mut all_signed_ms: Vec<f64> = Vec::new();
    let mut best_frame0_ssims: Vec<f64> = Vec::new();

    for (idx, &(in_ms, out_ms)) in cases.iter().enumerate() {
        let (tmp, ws, store, proj, comp, coordinator, hw) = setup_real_ffmpeg_workspace(
            "m18_s1_",
            fx,
            &fx.avsync_path,
            1920,
            1080,
            60.0,
            40_000,
            vec![(in_ms, out_ms)],
        );
        let exported = run_real_export(
            &ws,
            &store,
            &coordinator,
            &proj,
            &comp,
            &hw,
            &format!("sync1_{}", idx),
            true,
        )
        .await;

        let sigs = measure_signalstats(&fx.ffmpeg_exe, &exported, None);
        let flashes = detect_flashes(&sigs);
        let beeps = detect_audio_beeps(&fx.ffmpeg_exe, &exported);

        assert!(!flashes.is_empty(), "In={} ms produced zero flashes", in_ms);
        assert_eq!(
            flashes.len(),
            beeps.len(),
            "In={} ms flash/beep count mismatch: {:?} vs {:?}",
            in_ms,
            flashes,
            beeps
        );

        for (fl, bp) in flashes.iter().zip(beeps.iter()) {
            let signed_ms = (fl.pts_s - bp.onset_s) * 1000.0;
            assert!(
                signed_ms.abs() <= 33.4,
                "In={} ms |video-audio|={} ms exceeded 1 frame (33.3 ms): flash={:.4}s beep={:.4}s",
                in_ms,
                signed_ms.abs(),
                fl.pts_s,
                bp.onset_s
            );
            assert_eq!(
                fl.is_yellow_5s, bp.is_2khz,
                "5s yellow flash and 2 kHz pitch marker must match at out={:.3}s (In={} ms)",
                fl.pts_s, in_ms
            );
            all_signed_ms.push(signed_ms);
        }

        // Verify frame count == expected ± 1 at 30 fps
        let (frames, _, _, _) = ffprobe_video_frame_count_and_durations(&fx.ffprobe_exe, &exported);
        let expected_frames = ((out_ms - in_ms) as f64 / 1000.0 * 30.0).round() as i64;
        assert!(
            (frames as i64 - expected_frames).abs() <= 1,
            "In={} frame count {} != expected {} ± 1",
            in_ms,
            frames,
            expected_frames
        );

        // Verify exported frame 0 matches source cropped at In (±1 frame = ±33.3ms)
        let exp0 = tmp.path().join("exp0.png");
        run_ffmpeg_sync(
            &fx.ffmpeg_exe,
            &[
                "-i",
                &exported.to_string_lossy(),
                "-frames:v",
                "1",
                &exp0.to_string_lossy(),
            ],
        );
        let pc = crop_rect_to_pixels(&compute_centered_portrait_crop(1920, 1080), 1920, 1080);
        let ref_vf = format!(
            "crop={}:{}:{}:{},scale=1080:1920:flags=lanczos",
            pc.w, pc.h, pc.x, pc.y
        );
        let mut max_ssim = 0.0f64;
        for delta_ms in [-33i64, 0, 33] {
            let t_ms = (in_ms as i64 + delta_ms).max(0);
            let ref_png = tmp.path().join(format!("ref_{}.png", delta_ms));
            let ss_str = format!("{:.3}", t_ms as f64 / 1000.0);
            run_ffmpeg_sync(
                &fx.ffmpeg_exe,
                &[
                    "-ss",
                    &ss_str,
                    "-i",
                    &fx.avsync_path.to_string_lossy(),
                    "-vf",
                    &ref_vf,
                    "-frames:v",
                    "1",
                    &ref_png.to_string_lossy(),
                ],
            );
            max_ssim = max_ssim.max(ssim_two_frames(&fx.ffmpeg_exe, &ref_png, &exp0));
        }
        assert!(
            max_ssim >= 0.90,
            "In={} frame 0 SSIM against In ±33ms too low: {:.4}",
            in_ms,
            max_ssim
        );
        best_frame0_ssims.push(max_ssim);
    }

    let min_ms = all_signed_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let max_ms = all_signed_ms
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let mut abs_sorted: Vec<f64> = all_signed_ms.iter().map(|v| v.abs()).collect();
    abs_sorted.sort_by(|a, b| a.total_cmp(b));
    let med_abs = abs_sorted[abs_sorted.len() / 2];
    eprintln!(
        "[M1.8_SYNC_1] samples={} signed_ms=(min={:+.2}, max={:+.2}) abs_median={:.2}ms frame0_ssim_min={:.4}",
        all_signed_ms.len(),
        min_ms,
        max_ms,
        med_abs,
        best_frame0_ssims.iter().copied().fold(f64::INFINITY, f64::min)
    );
}

#[tokio::test]
async fn test_sync_2_multi_segment_jump_cut() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    let (_tmp, ws, store, proj, comp, coordinator, hw) = setup_real_ffmpeg_workspace(
        "m18_s2_",
        fx,
        &fx.avsync_path,
        1920,
        1080,
        60.0,
        40_000,
        vec![(2_000, 5_000), (15_000, 19_000)],
    );
    let exported = run_real_export(
        &ws,
        &store,
        &coordinator,
        &proj,
        &comp,
        &hw,
        "sync2_jump",
        true,
    )
    .await;

    let (frames, v_dur, a_dur, _) =
        ffprobe_video_frame_count_and_durations(&fx.ffprobe_exe, &exported);
    assert!(
        (frames as i64 - 210).abs() <= 1,
        "expected ~210 frames, got {}",
        frames
    );
    assert!(
        (v_dur - 7.0).abs() <= 0.08,
        "expected ~7.0s, got {:.3}",
        v_dur
    );
    assert!(
        (a_dur - v_dur).abs() <= 0.04,
        "A/V dur diff {:.4}",
        (a_dur - v_dur).abs()
    );

    let flashes = detect_flashes(&measure_signalstats(&fx.ffmpeg_exe, &exported, None));
    let beeps = detect_audio_beeps(&fx.ffmpeg_exe, &exported);
    assert_eq!(flashes.len(), 7);
    assert_eq!(beeps.len(), 7);
    // Cut at t_out=3.0s hits src=15s -> yellow/2kHz flash!
    assert!(flashes[3].is_yellow_5s && beeps[3].is_2khz);

    let mut max_abs_ms = 0.0f64;
    for (fl, bp) in flashes.iter().zip(beeps.iter()) {
        let diff_ms = (fl.pts_s - bp.onset_s).abs() * 1000.0;
        assert!(diff_ms <= 33.4, "jump-cut sync drift {:.2}ms", diff_ms);
        max_abs_ms = max_abs_ms.max(diff_ms);
    }
    eprintln!(
        "[M1.8_SYNC_2] jump_cut flashes=7 max_abs_av_ms={:.2}",
        max_abs_ms
    );
}

#[tokio::test]
async fn test_sync_3_negative_preroll_handles_absolute_start_mapping() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    // Confirm preroll fixture really has negative PTS KD_ packets (copy-mode style)
    let pkt_out = Command::new(&fx.ffprobe_exe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,flags",
            "-read_intervals",
            "%+#8",
            "-of",
            "csv=p=0",
            &fx.preroll_path.to_string_lossy(),
        ])
        .output()
        .expect("ffprobe packets");
    let pkt_txt = String::from_utf8_lossy(&pkt_out.stdout);
    assert!(
        pkt_txt.contains("-") && pkt_txt.contains("KD_"),
        "Expected negative KD_ pre-roll packets in fixture, got:\n{}",
        pkt_txt
    );

    // Handle cut starts at source 1_250 ms; trim in_ms=250 ms -> source 1_500..5_500 ms!
    let (_tmp, ws, store, proj, mut comp, coordinator, hw) = setup_real_ffmpeg_workspace(
        "m18_s3_",
        fx,
        &fx.preroll_path,
        1920,
        1080,
        60.0,
        10_000,
        vec![(250, 4_250)],
    );
    comp.sources[0].absolute_start_ms = 1_250;
    let exported = run_real_export(
        &ws,
        &store,
        &coordinator,
        &proj,
        &comp,
        &hw,
        "sync3_preroll",
        true,
    )
    .await;

    let flashes = detect_flashes(&measure_signalstats(&fx.ffmpeg_exe, &exported, None));
    let beeps = detect_audio_beeps(&fx.ffmpeg_exe, &exported);
    assert_eq!(
        flashes.len(),
        4,
        "expected 4 flashes at 0.5, 1.5, 2.5, 3.5s"
    );
    assert_eq!(beeps.len(), 4);

    let expected_t = [0.5, 1.5, 2.5, 3.5];
    let mut max_phase_err_ms = 0.0f64;
    let mut max_av_err_ms = 0.0f64;
    for (i, ((fl, bp), &exp_s)) in flashes
        .iter()
        .zip(beeps.iter())
        .zip(expected_t.iter())
        .enumerate()
    {
        let phase_err_ms = (fl.pts_s - exp_s).abs() * 1000.0;
        let av_err_ms = (fl.pts_s - bp.onset_s).abs() * 1000.0;
        assert!(
            phase_err_ms <= 34.0,
            "flash[{}] expected {:.3}s got {:.3}s (err {:.1}ms)",
            i,
            exp_s,
            fl.pts_s,
            phase_err_ms
        );
        assert!(av_err_ms <= 33.4);
        max_phase_err_ms = max_phase_err_ms.max(phase_err_ms);
        max_av_err_ms = max_av_err_ms.max(av_err_ms);
    }
    // 4th flash corresponds to t_src=5.000s (yellow + 2kHz)
    assert!(flashes[3].is_yellow_5s && beeps[3].is_2khz);
    eprintln!(
        "[M1.8_SYNC_3] preroll_kd_verified=true max_phase_err_ms={:.2} max_av_err_ms={:.2}",
        max_phase_err_ms, max_av_err_ms
    );
}

#[tokio::test]
async fn test_sync_4_caption_timing_luminance_and_dtw_fallback() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    // High-contrast center style: white primary (#FFFFFF) vs bright cyan highlight (#00FFFF) on black video
    let mut high_contrast = caption_style_for_preset(CaptionStylePreset::Tebal);
    high_contrast.font_size_pct = 8.0;
    high_contrast.position_anchor = "center".into();
    high_contrast.offset_y_pct = 0.0;
    high_contrast.color = "#FFFFFF".into();
    high_contrast.highlight_color = "#0044FF".into();
    high_contrast.outline_color = "#000000".into();
    high_contrast.outline_px = 0.0;
    high_contrast.shadow = false;
    high_contrast.animation = "word_highlight".into();

    // Part A: DTW segment [500..4_000], words [1000..1500, 1500..2100, 2100..2800] -> output [500..1000, 1000..1600, 1600..2300]
    let (tmp_a, ws_a, store_a, proj_a, mut comp_a, coord_a, hw_a) = setup_real_ffmpeg_workspace(
        "m18_s4a_",
        fx,
        &fx.words_video_path,
        1920,
        1080,
        30.0,
        10_000,
        vec![(500, 4_000)],
    );
    let transcript = SourceTranscript {
        schema_version: 1,
        project_id: proj_a.id.clone(),
        source_id: "src-1".into(),
        model: "small-q5_1".into(),
        language: "id".into(),
        dtw_preset: Some("small".into()),
        cache_key: "fixture-b".into(),
        coverage: vec![[0, 10_000]],
        words: vec![
            SourceTranscriptWord {
                id: "d1".into(),
                t0: 1_000,
                t1: 1_500,
                text: "HALO".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "d2".into(),
                t0: 1_500,
                t1: 2_100,
                text: "TEMAN".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "d3".into(),
                t0: 2_100,
                t1: 2_800,
                text: "SEMUA".into(),
                timing_source: "dtw".into(),
            },
            SourceTranscriptWord {
                id: "i1".into(),
                t0: 5_000,
                t1: 5_600,
                text: "FALLBACK".into(),
                timing_source: "interpolated".into(),
            },
            SourceTranscriptWord {
                id: "i2".into(),
                t0: 5_600,
                t1: 6_200,
                text: "FRASA".into(),
                timing_source: "interpolated".into(),
            },
        ],
        diagnostics: TranscriptDiagnostics {
            total_text_tokens: 5,
            dtw_valid_tokens: 3,
            dtw_ratio: 0.6,
            dtw_self_check_passed: false,
            blocklist_removed: 0,
            loops_collapsed: 0,
            measured_rtf: 0.5,
            downgrade_suggested: false,
        },
        created_at: 1_700_000_000.0,
    };
    persist_transcript_artifact(&ws_a, &store_a, &transcript).unwrap();
    comp_a.captions.enabled = true;
    comp_a.captions.style = high_contrast.clone();
    clipper_helper_desktop_lib::composition::sync_composition_captions_from_transcript(
        &mut comp_a,
        Some(&transcript),
    );
    let fonts_dir = resolve_bundled_fonts_dir(None).unwrap();
    let ass_dtw = generate_ass_script(&comp_a, &fonts_dir).unwrap();
    assert!(
        ass_dtw.contains(r"\k"),
        "DTW word_highlight must emit karaoke tags"
    );

    let exp_a = run_real_export(
        &ws_a,
        &store_a,
        &coord_a,
        &proj_a,
        &comp_a,
        &hw_a,
        "sync4_dtw",
        true,
    )
    .await;
    let sig_a = measure_signalstats(&fx.ffmpeg_exe, &exp_a, Some("crop=960:500:60:710"));
    let first_on_a = sig_a
        .iter()
        .find(|f| f.ymax > 40.0)
        .expect("caption visible in DTW clip")
        .pts_s;
    let last_on_a = sig_a
        .iter()
        .rev()
        .find(|f| f.ymax > 40.0)
        .expect("caption visible")
        .pts_s;
    assert!(
        (first_on_a - 0.500).abs() <= 0.035,
        "DTW cue onset {:.3}s != 0.500s ± 33ms",
        first_on_a
    );
    assert!(
        (last_on_a - 2.267).abs() <= 0.067,
        "DTW cue end {:.3}s != ~2.267s",
        last_on_a
    );
    // Check karaoke highlight shifts luminance/chroma between word 0 (0.6-0.9s) and word 2 (1.8-2.1s)
    let y_early: f64 = sig_a
        .iter()
        .filter(|f| (0.60..=0.90).contains(&f.pts_s))
        .map(|f| f.yavg)
        .sum();
    let y_late: f64 = sig_a
        .iter()
        .filter(|f| (1.75..=2.05).contains(&f.pts_s))
        .map(|f| f.yavg)
        .sum();
    assert!(
        (y_late - y_early).abs() > 0.2,
        "Expected karaoke highlight brightness shift between words (early={:.2} late={:.2})",
        y_early,
        y_late
    );
    drop(tmp_a);

    // Part B: Non-DTW interpolated segment [4_500..7_500] -> output [500..1700], word_highlight must fall back to phrase!
    let (_tmp_b, ws_b, store_b, proj_b, mut comp_b, coord_b, hw_b) = setup_real_ffmpeg_workspace(
        "m18_s4b_",
        fx,
        &fx.words_video_path,
        1920,
        1080,
        30.0,
        10_000,
        vec![(4_500, 7_500)],
    );
    comp_b.captions.enabled = true;
    comp_b.captions.style = high_contrast;
    clipper_helper_desktop_lib::composition::sync_composition_captions_from_transcript(
        &mut comp_b,
        Some(&transcript),
    );
    let ass_nondtw = generate_ass_script(&comp_b, &fonts_dir).unwrap();
    assert!(
        !ass_nondtw.contains(r"\k") && ass_nondtw.contains(r"\fad("),
        "Non-DTW words must fall back from word_highlight to phrase"
    );

    let exp_b = run_real_export(
        &ws_b,
        &store_b,
        &coord_b,
        &proj_b,
        &comp_b,
        &hw_b,
        "sync4_nondtw",
        true,
    )
    .await;
    let sig_b = measure_signalstats(&fx.ffmpeg_exe, &exp_b, Some("crop=960:500:60:710"));
    let first_on_b = sig_b
        .iter()
        .find(|f| f.ymax > 40.0)
        .expect("non-DTW caption visible")
        .pts_s;
    let last_on_b = sig_b
        .iter()
        .rev()
        .find(|f| f.ymax > 40.0)
        .expect("non-DTW caption visible")
        .pts_s;
    assert!(
        (first_on_b - 0.500).abs() <= 0.035,
        "Non-DTW cue onset {:.3}s != 0.500s ± 33ms",
        first_on_b
    );
    assert!(
        (last_on_b - 1.667).abs() <= 0.067,
        "Non-DTW cue end {:.3}s != ~1.667s",
        last_on_b
    );
    eprintln!(
        "[M1.8_SYNC_4] dtw_onset={:.3}s (err={:+.1}ms) end={:.3}s | nondtw_onset={:.3}s (err={:+.1}ms) end={:.3}s",
        first_on_a,
        (first_on_a - 0.5) * 1000.0,
        last_on_a,
        first_on_b,
        (first_on_b - 0.5) * 1000.0,
        last_on_b
    );
}

#[tokio::test]
async fn test_sync_5_crop_parity_ssim_and_fixture_d_resolutions() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    let crops: &[(&str, Rect)] = &[
        ("default", compute_centered_portrait_crop(1920, 1080)),
        (
            "zoomed",
            Rect {
                x: 0.42,
                y: 0.20,
                w: 0.16,
                h: 0.50,
            },
        ),
        (
            "panned",
            Rect {
                x: 0.05,
                y: 0.00,
                w: 0.3164,
                h: 1.0,
            },
        ),
    ];

    let mut min_ssim = 1.0f64;
    for (name, rect) in crops {
        let (tmp, ws, store, proj, mut comp, coordinator, hw) = setup_real_ffmpeg_workspace(
            "m18_s5_",
            fx,
            &fx.avsync_path,
            1920,
            1080,
            60.0,
            40_000,
            vec![(2_300, 3_800)],
        );
        comp.layout = CompositionLayout::Fill { crop: rect.clone() };
        let exported = run_real_export(
            &ws,
            &store,
            &coordinator,
            &proj,
            &comp,
            &hw,
            &format!("crop_{}", name),
            true,
        )
        .await;

        let exp_png = tmp.path().join("exp.png");
        let ref_png = tmp.path().join("ref.png");
        run_ffmpeg_sync(
            &fx.ffmpeg_exe,
            &[
                "-i",
                &exported.to_string_lossy(),
                "-frames:v",
                "1",
                &exp_png.to_string_lossy(),
            ],
        );
        let pc = crop_rect_to_pixels(rect, 1920, 1080);
        let ref_vf = format!(
            "crop={}:{}:{}:{},scale=1080:1920:flags=lanczos",
            pc.w, pc.h, pc.x, pc.y
        );
        run_ffmpeg_sync(
            &fx.ffmpeg_exe,
            &[
                "-ss",
                "2.300",
                "-i",
                &fx.avsync_path.to_string_lossy(),
                "-vf",
                &ref_vf,
                "-frames:v",
                "1",
                &ref_png.to_string_lossy(),
            ],
        );
        let ssim = ssim_two_frames(&fx.ffmpeg_exe, &ref_png, &exp_png);
        assert!(ssim >= 0.95, "Crop '{}' SSIM {:.4} < 0.95", name, ssim);
        min_ssim = min_ssim.min(ssim);
    }

    // Fixture D resolutions (1280x720@30 and 1080x1920@30 portrait)
    for (tag, path, w, h) in [
        ("720p30", &fx.hd720_path, 1280u32, 720u32),
        ("portrait", &fx.portrait_path, 1080u32, 1920u32),
    ] {
        let (_tmp, ws, store, proj, comp, coordinator, hw) =
            setup_real_ffmpeg_workspace("m18_d_", fx, path, w, h, 30.0, 4_000, vec![(500, 2_500)]);
        let exported =
            run_real_export(&ws, &store, &coordinator, &proj, &comp, &hw, tag, true).await;
        let (frames, _, _, _) = ffprobe_video_frame_count_and_durations(&fx.ffprobe_exe, &exported);
        assert!((frames as i64 - 60).abs() <= 1, "{} frames {}", tag, frames);
    }
    eprintln!(
        "[M1.8_SYNC_5] crop_3_cases_min_ssim={:.4} fixture_d=ok",
        min_ssim
    );
}

#[tokio::test]
async fn test_sync_6_audio_edge_cases() {
    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    // (a) Mono upmix to stereo & +6 dB gain verification
    let (_tmp1, ws1, store1, proj1, comp1, coord1, hw1) = setup_real_ffmpeg_workspace(
        "m18_s6a0_",
        fx,
        &fx.mono_path,
        1920,
        1080,
        30.0,
        4_000,
        vec![(500, 3_000)],
    );
    let out_0db = run_real_export(
        &ws1, &store1, &coord1, &proj1, &comp1, &hw1, "mono_0db", true,
    )
    .await;
    let (_, vd0, ad0, ch0) = ffprobe_video_frame_count_and_durations(&fx.ffprobe_exe, &out_0db);
    assert_eq!(ch0, Some(2), "mono must upmix to stereo");
    assert!(
        (ad0 - vd0).abs() <= 0.030,
        "A/V len mismatch {:.4}s",
        (ad0 - vd0).abs()
    );

    let (_tmp2, ws2, store2, proj2, mut comp2, coord2, hw2) = setup_real_ffmpeg_workspace(
        "m18_s6a6_",
        fx,
        &fx.mono_path,
        1920,
        1080,
        30.0,
        4_000,
        vec![(500, 3_000)],
    );
    comp2.audio.gain_db = 6.0;
    let out_6db = run_real_export(
        &ws2, &store2, &coord2, &proj2, &comp2, &hw2, "mono_6db", true,
    )
    .await;

    let compute_rms = |p: &Path| -> f64 {
        let out = Command::new(&fx.ffmpeg_exe)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &p.to_string_lossy(),
                "-ac",
                "1",
                "-ar",
                "48000",
                "-f",
                "s16le",
                "pipe:1",
            ])
            .output()
            .unwrap();
        let samples: Vec<f64> = out
            .stdout
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0)
            .collect();
        (samples.iter().map(|s| s * s).sum::<f64>() / samples.len().max(1) as f64).sqrt()
    };
    let ratio = compute_rms(&out_6db) / compute_rms(&out_0db).max(1e-6);
    assert!(
        ratio > 1.75 && ratio < 2.25,
        "+6 dB gain RMS ratio expected ~2.0, got {:.3}",
        ratio
    );

    // (b) No-audio video source -> synthesizes silent stereo AAC matching video duration
    let (_tmp3, ws3, store3, proj3, comp3, coord3, hw3) = setup_real_ffmpeg_workspace(
        "m18_s6na_",
        fx,
        &fx.noaudio_path,
        1920,
        1080,
        30.0,
        4_000,
        vec![(500, 2_500)],
    );
    let out_noaud = run_real_export(
        &ws3, &store3, &coord3, &proj3, &comp3, &hw3, "no_audio", false,
    )
    .await;
    let (_, vd_na, ad_na, ch_na) =
        ffprobe_video_frame_count_and_durations(&fx.ffprobe_exe, &out_noaud);
    assert_eq!(ch_na, Some(2));
    assert!((ad_na - vd_na).abs() <= 0.030);

    // (c) Verify novideo fixture is valid audio input (>0 samples)
    let nv_beeps = Command::new(&fx.ffprobe_exe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,sample_rate",
            "-of",
            "json",
            &fx.novideo_path.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(nv_beeps.status.success());
    let nv_json: Value = serde_json::from_slice(&nv_beeps.stdout).unwrap();
    assert_eq!(nv_json["streams"][0]["codec_type"], "audio");

    eprintln!(
        "[M1.8_SYNC_6] mono_upmix=2 gain_ratio={:.3} av_len_diff_ms={:.2}",
        ratio,
        (ad0 - vd0).abs() * 1000.0
    );
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn test_e2e_full_pipeline_fixture_import_captions_export_and_failures() {
    use clipper_helper_desktop_lib::archive::ExtractedFileRecord;
    use clipper_helper_desktop_lib::captions::{
        execute_captions_job, load_project_transcript, CaptionsRunParams,
    };
    use clipper_helper_desktop_lib::export_pipeline::ExportPipelineError;
    use clipper_helper_desktop_lib::installer::{
        model_receipt_path, reconcile_startup, InstallReceipt,
    };
    use clipper_helper_desktop_lib::jobs::{
        compute_captions_idempotency_key, compute_export_idempotency_key, JobEventPayload,
    };
    use clipper_helper_desktop_lib::store::JobRepo;
    use sha2::{Digest, Sha256};
    use std::sync::Mutex;

    let Some(fx) = ensure_shared_fixtures() else {
        return;
    };

    let fake_bin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("debug")
        .join("fake-sidecar.exe");
    assert!(
        fake_bin.is_file(),
        "Build fake-sidecar first: {:?}",
        fake_bin
    );
    let fake_bytes = fs::read(&fake_bin).unwrap();
    let fake_sha = hex::encode(Sha256::digest(&fake_bytes));

    let tmp = new_temp_dir_on_target("m18_e2e_");
    let ws = security::ensure_workspace_with_root(tmp.path()).unwrap();
    let store = LocalStore::open(&ws.join("clipper.db")).unwrap();
    let in_use = InUseRegistry::new();

    // Register real FFmpeg + fake whisper-cli + fake model in workspace
    store
        .set_setting(SETTING_CUSTOM_FFMPEG_PATH, &fx.ffmpeg_exe.to_string_lossy())
        .unwrap();
    store
        .set_setting(SETTING_CUSTOM_FFMPEG_WARNING, "true")
        .unwrap();

    let w_dir = ws.join("bin/whisper-cli/1.9.5");
    fs::create_dir_all(&w_dir).unwrap();
    fs::copy(&fake_bin, w_dir.join("whisper-cli.exe")).unwrap();
    let w_files = vec![ExtractedFileRecord {
        path: "whisper-cli.exe".into(),
        sha256: fake_sha,
        size_bytes: fake_bytes.len() as u64,
    }];
    let w_files_json = serde_json::to_string(&w_files).unwrap();
    fs::write(
        w_dir.join("install.json"),
        serde_json::to_vec(&InstallReceipt {
            schema: 1,
            component: "whisper-cli".into(),
            version: "1.9.5".into(),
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
            "1.9.5",
            "bin",
            "bin/whisper-cli/1.9.5",
            1,
            &w_files_json,
            None,
            1_700_000_000,
        )
        .unwrap();

    let models_dir = ws.join("models");
    fs::create_dir_all(&models_dir).unwrap();
    let m_bytes = b"fake-small-q5-weights";
    let m_sha = hex::encode(Sha256::digest(m_bytes));
    fs::write(models_dir.join("ggml-small-q5_1.bin"), m_bytes).unwrap();
    let m_files = vec![ExtractedFileRecord {
        path: "ggml-small-q5_1.bin".into(),
        sha256: m_sha,
        size_bytes: m_bytes.len() as u64,
    }];
    let m_files_json = serde_json::to_string(&m_files).unwrap();
    fs::write(
        model_receipt_path(&models_dir, "ggml-small-q5_1.bin"),
        serde_json::to_vec(&InstallReceipt {
            schema: 1,
            component: "ggml-small-q5_1.bin".into(),
            version: "1.0.0".into(),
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
            "1.0.0",
            "model",
            "models",
            1,
            &m_files_json,
            None,
            1_700_000_000,
        )
        .unwrap();

    // 1. Debug-only import fixture project (bypasses YouTube)
    let imported = clipper_helper_desktop_lib::dev_commands::import_fixture_project_inner(
        &ws,
        &store,
        &in_use,
        &fx.avsync_path,
        Some("E2E Fixture Clip"),
        Some(2_000),
        Some(6_000),
    )
    .await
    .expect("import_fixture_project_inner must succeed");

    let proj = ProjectRepo::new(&store)
        .get(&imported.project_id)
        .unwrap()
        .unwrap();
    let comp: CompositionV1 = serde_json::from_str(&imported.composition_json).unwrap();
    let hw = probe_hardware_profile();
    let dev_prof = hw.device_profile_key();
    let coordinator = JobCoordinator::new();

    // 2. Run captions job (fake whisper canned JSON)
    let cap_events = Arc::new(Mutex::new(Vec::<JobEventPayload>::new()));
    let cap_ev_sink = cap_events.clone();
    let cap_key =
        compute_captions_idempotency_key(&proj.id, &imported.comp_hash, "small-q5_1", "id");
    let (cap_job, cap_tok) = match coordinator
        .begin_captions(&store, &proj.id, &cap_key)
        .unwrap()
    {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started captions job"),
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
        event_sink: Arc::new(move |ev| cap_ev_sink.lock().unwrap().push(ev)),
        extra_sidecar_env: vec![("CLIPPER_FAKE_WHISPER_SCENARIO".into(), "success".into())],
        stall_timeout_override: None,
    })
    .await
    .expect("captions job must succeed");
    assert!(cap_out.word_count > 0);
    assert!(load_project_transcript(&ws, &store, &proj.id)
        .unwrap()
        .is_some());
    {
        let evs = cap_events.lock().unwrap();
        let mut last_pct = -1.0f64;
        for ev in evs.iter() {
            assert!(
                ev.overall.percent >= last_pct - 0.01,
                "captions overall percent must be monotonic"
            );
            last_pct = ev.overall.percent;
        }
        assert_eq!(evs.last().map(|e| e.state.as_str()), Some("succeeded"));
    }

    // 3. Export with REAL pinned FFmpeg + burned captions
    let updated_json = ProjectRepo::new(&store)
        .get_composition_json(&proj.id)
        .unwrap()
        .unwrap();
    let updated_comp: CompositionV1 = serde_json::from_str(&updated_json).unwrap();
    assert_eq!(updated_comp.captions.status, "ready");
    let (_, updated_hash) = canonicalize_and_hash(&updated_comp).unwrap();

    let exp_events = Arc::new(Mutex::new(Vec::<JobEventPayload>::new()));
    let exp_ev_sink = exp_events.clone();
    let exp_key = compute_export_idempotency_key(&proj.id, &updated_hash);
    let (exp_job, exp_tok) = match coordinator
        .begin_export(&store, &proj.id, &exp_key)
        .unwrap()
    {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started export job"),
    };
    let exp_job_id = exp_job.id.clone();
    let exp_out = execute_export_job(ExportRunParams {
        ws_root: ws.clone(),
        store: store.clone(),
        coordinator: coordinator.clone(),
        job: exp_job,
        project: ProjectRepo::new(&store).get(&proj.id).unwrap().unwrap(),
        composition: updated_comp.clone(),
        composition_hash: updated_hash.clone(),
        hw_profile: hw.clone(),
        device_profile: dev_prof.clone(),
        output_dir: ws.join("exports"),
        free_space_override: Some(10 * 1024 * 1024 * 1024),
        cancel_token: exp_tok,
        event_sink: Arc::new(move |ev| exp_ev_sink.lock().unwrap().push(ev)),
        extra_sidecar_env: vec![],
        ticket_provider: Box::new(FakeTicketProvider),
        source_has_audio: true,
    })
    .await
    .expect("E2E real FFmpeg export must succeed");

    assert!(Path::new(&exp_out.output_path).is_file());
    assert!(
        !ws.join("cache/tmp").join(&exp_job_id).exists(),
        "export temp directory must be cleaned up"
    );
    let jobs_hist = JobRepo::new(&store).list_for_project(&proj.id, 20).unwrap();
    assert!(jobs_hist
        .iter()
        .any(|j| j.kind == "export" && j.status == "succeeded"));
    {
        let evs = exp_events.lock().unwrap();
        let mut last_pct = -1.0f64;
        for ev in evs.iter() {
            assert!(
                ev.overall.percent >= last_pct - 0.01,
                "export overall percent must be monotonic"
            );
            last_pct = ev.overall.percent;
        }
        assert_eq!(evs.last().map(|e| e.state.as_str()), Some("succeeded"));
    }

    // 4a. Failure injection: disk-low pre-flight blocks without running FFmpeg
    let (dl_job, dl_tok) = match coordinator
        .begin_export(&store, &proj.id, "e2e-disklow")
        .unwrap()
    {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started"),
    };
    let dl_err = execute_export_job(ExportRunParams {
        ws_root: ws.clone(),
        store: store.clone(),
        coordinator: coordinator.clone(),
        job: dl_job,
        project: ProjectRepo::new(&store).get(&proj.id).unwrap().unwrap(),
        composition: updated_comp.clone(),
        composition_hash: updated_hash.clone(),
        hw_profile: hw.clone(),
        device_profile: dev_prof.clone(),
        output_dir: ws.join("exports"),
        free_space_override: Some(100_000_000),
        cancel_token: dl_tok,
        event_sink: Arc::new(|_| {}),
        extra_sidecar_env: vec![],
        ticket_provider: Box::new(FakeTicketProvider),
        source_has_audio: true,
    })
    .await
    .unwrap_err();
    assert!(matches!(dl_err, ExportPipelineError::Failed { ref code, .. } if code == "E_DISK_LOW"));

    // 4b. Failure injection: cancel mid-render kills sidecar cleanly and leaves zero partial output
    let cancel_out_dir = ws.join("exports_cancelled");
    let (can_job, can_tok) = match coordinator
        .begin_export(&store, &proj.id, "e2e-cancel")
        .unwrap()
    {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started"),
    };
    let can_tok_trig = can_tok.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        can_tok_trig.cancel();
    });
    let can_err = execute_export_job(ExportRunParams {
        ws_root: ws.clone(),
        store: store.clone(),
        coordinator: coordinator.clone(),
        job: can_job,
        project: ProjectRepo::new(&store).get(&proj.id).unwrap().unwrap(),
        composition: updated_comp.clone(),
        composition_hash: updated_hash.clone(),
        hw_profile: hw.clone(),
        device_profile: dev_prof.clone(),
        output_dir: cancel_out_dir.clone(),
        free_space_override: Some(10 * 1024 * 1024 * 1024),
        cancel_token: can_tok,
        event_sink: Arc::new(|_| {}),
        extra_sidecar_env: vec![],
        ticket_provider: Box::new(FakeTicketProvider),
        source_has_audio: true,
    })
    .await
    .unwrap_err();
    assert!(matches!(can_err, ExportPipelineError::Cancelled));
    assert!(!cancel_out_dir.exists() || fs::read_dir(&cancel_out_dir).unwrap().count() == 0);

    // 4c. Failure injection: crash reconciliation marks running job interrupted and cleans cache/tmp/<job>
    let (crash_job, _) = match coordinator
        .begin_export(&store, &proj.id, "e2e-crash")
        .unwrap()
    {
        StartJobDisposition::Started { job, token } => (job, token),
        _ => panic!("expected Started crash job"),
    };
    JobRepo::new(&store)
        .mark_running(&crash_job.id, "render")
        .unwrap();
    coordinator.finish_active(&crash_job.id);
    let crash_tmp = ws.join("cache/tmp").join(&crash_job.id);
    fs::create_dir_all(&crash_tmp).unwrap();
    fs::write(crash_tmp.join("partial.mp4"), b"partial").unwrap();
    let report = JobCoordinator::reconcile_startup(&ws, &store);
    assert!(report
        .interrupted_job_ids
        .iter()
        .any(|r| r == &crash_job.id));
    assert!(!crash_tmp.exists());
    let _ = reconcile_startup(&ws, &store).unwrap();
    assert_eq!(
        JobRepo::new(&store)
            .get(&crash_job.id)
            .unwrap()
            .unwrap()
            .status,
        "interrupted"
    );

    // 4d. Failure injection: early encoder fallback using seeded failing candidate
    let _ = store.set_setting(
        clipper_helper_desktop_lib::encoder::SETTING_PREFERRED_ENCODER,
        "h264_nvenc",
    );
    let _ = store.set_setting(
        clipper_helper_desktop_lib::encoder::SETTING_ENCODER_FINGERPRINT,
        &hw.fingerprint,
    );
    let has_nvidia = hw
        .gpus
        .iter()
        .any(|g| g.name.to_ascii_lowercase().contains("nvidia"));
    if !has_nvidia {
        let (fb_job, fb_tok) = match coordinator
            .begin_export(&store, &proj.id, "e2e-fallback")
            .unwrap()
        {
            StartJobDisposition::Started { job, token } => (job, token),
            _ => panic!("expected Started"),
        };
        let fb_out = execute_export_job(ExportRunParams {
            ws_root: ws.clone(),
            store: store.clone(),
            coordinator: coordinator.clone(),
            job: fb_job,
            project: ProjectRepo::new(&store).get(&proj.id).unwrap().unwrap(),
            composition: updated_comp,
            composition_hash: updated_hash,
            hw_profile: hw,
            device_profile: dev_prof,
            output_dir: ws.join("exports_fb"),
            free_space_override: Some(10 * 1024 * 1024 * 1024),
            cancel_token: fb_tok,
            event_sink: Arc::new(|_| {}),
            extra_sidecar_env: vec![],
            ticket_provider: Box::new(FakeTicketProvider),
            source_has_audio: true,
        })
        .await
        .expect("real encoder fallback from h264_nvenc should succeed");
        assert_ne!(fb_out.encoder_used, "h264_nvenc");
        assert!(!fb_out.fallback_messages.is_empty());
    }
}
