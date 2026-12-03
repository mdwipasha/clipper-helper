# Component Hosting & Beta Manifest Runbook (`clipper-helper-releases`)

> **Public Asset Repository:** `https://github.com/<owner>/clipper-helper-releases` (create this as a **public** GitHub repository under your GitHub account before distributing Beta 0 installers).  
> **Release-build manifest endpoint:** `https://github.com/<owner>/clipper-helper-releases/releases/download/manifest-beta/manifest.json`  
> *(Default owner is configured at compile time in `apps/desktop/src-tauri/build.rs` via `CLIPPER_MANIFEST_OWNER`, or overridden via `CLIPPER_PRODUCTION_MANIFEST_URL` / HTTPS allowlisted `CLIPPER_MANIFEST_URL`.)*

---

## 1. Per-Component Hosting Strategy

| Component | Version | Hosting Mode | Exact URL Target | LGPL / License Note |
|---|---|---|---|---|
| **ffmpeg** (BtbN LGPLv3 Shared) | `n9.0.2-58-g8c7ef49002-20261119` | **MIRROR** in `<owner>/clipper-helper-releases` | `https://github.com/<owner>/clipper-helper-releases/releases/download/ffmpeg-n9.0.2-20261119/ffmpeg.zip` (+ optional upstream BtbN archive mirror) | BtbN autobuild assets roll off retention. Mirroring our trimmed `ffmpeg.zip` alongside the matching source tarball, `BUILDCONF.txt`, and license texts satisfies LGPLv3 §6(a) availability. |
| **yt-dlp** | `2026.10.26` | **UPSTREAM** (no re-hosting) | `https://github.com/yt-dlp/yt-dlp/releases/download/2026.10.26/yt-dlp.exe` | Pinned exact tag URL + SHA-256 (`f5389d...7d`). |
| **qjs** (QuickJS-NG) | `v0.18.0` | **UPSTREAM** (no re-hosting) | `https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe` | Pinned exact tag URL + SHA-256 (`ff0339...c7`). |
| **whisper-cli** (whisper.cpp) | `1.9.5` (`b5454`) | **UPSTREAM** (no re-hosting) | `https://github.com/ggml-org/whisper.cpp/releases/download/b5454/whisper-bin-x64.zip` | Pinned exact tag ZIP + SHA-256 (`6ba69e...cb`) + all 41 member file hashes (`Release/...`). |
| **ggml-silero-v6.2.0.bin** | `silero-v6.2.0-2aa269b7` | **UPSTREAM** (no re-hosting) | `https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin` | Redirects via HuggingFace CDN (`*.cdn.hf.co`, allowlisted in `net.rs`) with pinned SHA-256. |
| **ggml-base.bin** | `whisper-base-60ed5bc3` | **UPSTREAM** (no re-hosting) | `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin` | Fallback/low-RAM model; pinned SHA-256 (`60ed5b...fe`). |
| **ggml-small-q5_1.bin** | `whisper-small-q5_1-ae85e4a9` | **UPSTREAM** (no re-hosting) | `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin` | Default `>= 8 GB RAM` model; pinned SHA-256 (`ae85e4...bb`). |

---

## 2. Building & Signing the Beta Manifest Locally

1. Ensure you have already completed `docs/runbooks/release.md` so `manifest-active.priv.hex` exists strictly outside the git repo.
2. Run the Beta manifest builder (prompts interactively for `--key` if omitted):

```powershell
node tools/src/build-beta-manifest.js `
  --owner <your-github-username> `
  --sequence 1 `
  --key "$env:USERPROFILE\ClipperHelper-Keys\manifest-active.priv.hex" `
  --out-dir "$env:TEMP\clipper-beta-upload"
```

When bumping later, pass `--prev-manifest <path-to-old-manifest.json>` instead of `--sequence` so sequence auto-increments to `N + 1`.

---

## 3. Uploading Assets to `clipper-helper-releases`

The builder writes two ready-to-upload folders inside `--out-dir`:

1. **FFmpeg LGPL Mirror Release (`ffmpeg-n9.0.2-20261119` tag in `<owner>/clipper-helper-releases`):**
   Upload everything in `<out-dir>/ffmpeg-release/`:
   - `ffmpeg.zip` (trimmed runtime package verified against `ffmpeg.zip` SHA-256 in `manifest.json`)
   - `ffmpeg-n9.0.2-58-g8c7ef49002-source.tar.xz` (exact corresponding FFmpeg source tarball downloaded or mirrored per `docs/compliance/FFMPEG.md`)
   - `BUILDCONF.txt`, `COPYING.LGPLv3`, `COPYING.GPLv3`, `SOURCE_OFFER.txt`, `THIRD_PARTY_NOTICES.md`, `SHA256SUMS.txt`
2. **Beta Manifest Release (`manifest-beta` tag in `<owner>/clipper-helper-releases`):**
   Upload everything in `<out-dir>/manifest-beta/`:
   - `manifest.json`
   - `manifest.json.sig`
   - `SHA256SUMS.txt`

> **Critical:** Upload `manifest.json` cleanly as binary without editing whitespace/CRLF afterward — Ed25519 verifies the **exact bytes** signed offline.

---

## 4. Verifying Reachability & Checksums (Local & CI)

Before announcing or shipping a manifest update:

```powershell
# Verify all URLs and mirrors inside your generated beta manifest via full streaming SHA-256:
node tools/src/verify-manifest-urls.js --manifest "$env:TEMP\clipper-beta-upload\manifest-beta\manifest.json"

# Quick check of pinned upstream URLs + sizes (or without --head-only for full SHA-256 stream check):
node tools/src/verify-manifest-urls.js --upstream-pinned --head-only
```

---

## 5. Manifest URL Overrides (Development / Staging / Forks)

- **Default Release build:** `https://github.com/<owner>/clipper-helper-releases/releases/download/manifest-beta/manifest.json` (compiled into `DEFAULT_PRODUCTION_MANIFEST_URL`).
- **Build-time fork/owner override:** set `CLIPPER_MANIFEST_OWNER=<fork_owner>` or `CLIPPER_PRODUCTION_MANIFEST_URL=https://github.com/.../manifest.json` before `cargo build --release`.
- **Runtime env override (Release):** set `CLIPPER_MANIFEST_URL=https://...` (strictly HTTPS + allowlisted host in `net.rs`; UI override remains disabled in release builds).
- **Debug builds (`pnpm tauri dev`):** defaults to `http://127.0.0.1:8080/real/manifest.json` and exposes both `CLIPPER_MANIFEST_URL` and the UI debug override input.
