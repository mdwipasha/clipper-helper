# Manual E2E Acceptance Checklist (M1.1 – M1.8)

Use this manual checklist to validate the full desktop application on a clean or developer Windows 10/11 machine alongside the automated CI suite.

---

## 1. Startup, Storage & Components (M1.1d-lite)

1. Launch the desktop app for the first time on a clean workspace.
   - **Expected:** Workspace directory initializes cleanly (`clipper.db`, `bin/`, `models/`, `cache/`, `projects/`), hardware defaults show RAM-selected speech model (`small-q5_1` for `>= 8 GB` RAM, `base` otherwise), and DataRoot can be moved in **Komponen / Pengaturan** if `C:` is low.
2. Open **Komponen** and install `ffmpeg`, `yt-dlp`, `qjs`, `whisper-cli`, and the active Whisper model.
   - **Expected:** Progress percentages, speed, and ETA display continuously; status flips to **Terpasang** after SHA-256 + capability verification.
3. Delete one sidecar file (e.g. `whisper-cli.exe`) and retry an operation using it.
   - **Expected:** Explicit `E_COMPONENT_MISSING` banner with antivirus hint and **Perbaiki (Repair)** action (no raw stack traces).

## 2. URL Intake & Probe Classification (M1.2)

1. Paste a valid YouTube VOD URL (`youtube.com/watch?v=...`, `youtu.be/...`, `m.youtube.com/...`) -> click **Periksa**.
   - **Expected:** Metadata card displays title, channel, duration, and preview availability cleanly (`Control` / HTML escaped).
2. Test malformed URL, private/members-only/deleted video, and an ongoing livestream.
   - **Expected:** Distinct Indonesian error banners (`E_YT_URL_INVALID`, `E_YT_UNAVAILABLE.<reason>`, `E_YT_LIVE_NOT_ENDED`) without proceeding to range picker.

## 3. Preview Bridge & Range Picker (M1.3)

1. Open **Pilih Rentang** on an embeddable VOD.
   - **Expected:** YouTube player loads inside hosted bridge (`clipper-bridge.vercel.app`), scrubs smoothly, playhead timer updates continuously, and `Tetapkan Mulai` / `Tetapkan Selesai` + `±1s / ±5s` nudges work.
2. Test loop playback on the selected range and exceed `max_range_seconds` (`300 s`).
   - **Expected:** Loop restarts at range start; over-limit disables **Lanjut ke Unduh** with duration warning.
3. Toggle **Force timecode-only** (Dev Panel) or load an `embed_disabled` video.
   - **Expected:** Clean switch to *"Pratinjau tidak tersedia untuk video ini"* with manual timecode inputs, **Buka video di browser**, and download time estimate.

## 4. Generate Pipeline & Crash Recovery (M1.4)

1. Click **Lanjut ke Unduh** (`generate`).
   - **Expected:** Operation panel renders `probe -> download -> (prepare_preview if VP9/AV1) -> build`, speed/ETA updates, and editor opens automatically upon completion.
2. Cancel mid-download on another clip -> confirm **Lanjut berhenti**.
   - **Expected:** Child processes terminate immediately; no stray `yt-dlp`/`ffmpeg` processes remain in Task Manager; Retry restarts cleanly.
3. Force-close the app during a job -> relaunch.
   - **Expected:** Crashed job shows **Terhenti / Ulangi** (`interrupted`), leftover `cache/tmp/<job_id>` folder is cleaned, and crash notice appears in **Diagnostik**.

## 5. Editor Trim & 9:16 Fill Crop (M1.5)

1. Scrub the timeline, step frames (`←` / `→`), set `I` / `O` handles, drag the crop box, and zoom.
   - **Expected:** 9:16 crop overlay stays clamped inside bounds, undo (`Ctrl+Z`) / redo (`Ctrl+Y`) restore exact trim & crop states across ≥ 10 steps, and status switches `Menyimpan...` -> `Tersimpan` within ~1 s.
2. Reload the app and reopen the project.
   - **Expected:** Saved trim, crop rect, and filmstrip thumbnails load identically.

## 6. Local Captions (M1.6)

1. After trimming to a ~20–30 s spoken clip, open the **Caption** tab.
   - **Expected:** Pre-start time estimate range shows (e.g. `~35–65 dtk`); clicking **Buat caption otomatis** runs `extract_audio -> transcribe -> map` with ETA & **Batal**.
2. Start captions and click **Batal** mid-transcribe.
   - **Expected:** Whisper terminates immediately; trim handles, crop controls, and playback remain responsive (never blocked).
3. Re-run captions to completion -> verify words list & one-time explicit-words editing hint.
   - **Expected:** Clicking any word seeks video; inline text edit, `±50 ms` nudge, split (`+`/`|`), delete, and preset switches (`Bersih`, `Tebal`, `Kotak`, fonts `Montserrat`/`Poppins`/`Inter`/`Anton`, uppercase toggle, `word_highlight` / `phrase` / `none`) update the live 9:16 CSS overlay immediately.
4. Click **Pratinjau akurat** at a timestamp with words.
   - **Expected:** Renders a real 5 s FFmpeg + libass clip showing exact visual parity (position inside safe zone, font, highlight/fade timing).
5. Shrink the trim range inward -> check Caption status.
   - **Expected:** Captions stay **`ready`** without re-transcribing; trimmed-out words disappear and existing word edits survive.
6. Extend the trim range outside transcribed coverage.
   - **Expected:** **`stale`** banner appears with **Buat ulang** action.

## 7. Render, Export & Sync Visual Spot-Check (M1.7 & M1.8)

1. Click **Ekspor** -> inspect confirmation dialog (`folder`, estimated size, estimated time, active encoder, beta notice) -> click **Mulai Ekspor**.
   - **Expected:** Editor controls lock cleanly while `render -> verify -> finalize` runs; file saves atomically in `%USERPROFILE%\Videos\ClipperHelper\` with sanitized name and appears in Export History (**Buka Folder**, **Putar**).
2. Spot-check the exported `.mp4` in a player (`VLC` / `Movies & TV`):
   - **Visual caption check:** Inspect 5 words near the start, middle, and end — text matches your edits, stays inside safe margins, and tracks speech timing without drift.
   - **Fixture sync check:** Inspect `docs/benchmarks/M1.8-sync.md` and step frames on a rendered `fixture_a_avsync` clip in a media player: white/yellow 2-frame flashes align directly with beep onsets.
3. Re-export immediately without changes or after caption style tweak.
   - **Expected:** Output preserves every caption edit identically.

## 8. Offline Diagnostics (M1.1d-lite & M1.8)

1. Open **Diagnostik**, add a brief note (include a fake path like `C:\Users\NamaAsli\secret.txt` to test redaction), and click **Salin laporan** or **Simpan laporan (.txt)**.
   - **Expected:** Report contains hardware/OS, WebView2 version, components, `### Preview`, `### Caption` (showing `runs`, `words_total`, `edited/deleted/inserted/nudges`, `edit_rate%`, `model`, `rtf`, `dtw_ratio`, `timingSource` mix — **zero** transcript words or video URLs!), redacts `NamaAsli` to `%USERPROFILE%`, and makes zero network requests.
