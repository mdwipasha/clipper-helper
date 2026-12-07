# Clipper Helper (working title)

A Windows desktop app that turns a YouTube livestream VOD into a campaign-ready vertical (9:16) clip in minutes.

> Paste a VOD link → preview → pick a time range → **Generate** (download + transcript + captions) → edit with a campaign template → pass the campaign checklist → **Export**.

Built for clippers who take part in clipping campaigns (Motionklip-style programs). Indonesian-first: UI language, IDR pricing, local payment methods.

## Status

**M1.9 Bundled Self-Contained Installer (`0.1.0-beta.1`) implemented on branch `m1.9`** (stacked on `beta0`, CI run `https://github.com/mdwipasha/clipper-helper/actions/runs/47082603501`; PR merge order & bases: `m1.7` → `main`, `m1.6` → `main`, `m1.8` → `main`, `beta0` → `main`, then retarget & merge `m1.9` → `main`): includes M1.0–M1.8 core local pipeline plus self-contained offline-first NSIS packaging via `tauri.bundled.conf.json` (`yt-dlp`, `qjs`, LGPL shared `ffmpeg`+`ffprobe`, `whisper-cli`, `ggml-small-q5_1.bin` bundled in `<install_dir>\resources\`, `licenses\` next to `.exe`, compile-time SHA-256 `bundled-components.json`, 3-tier resolver `custom` → `downloaded` → `bundled`, SQLite capability cache, offline Repair, optional `"Pembaruan komponen"` UI, explicit `1080×1920` export verification, one-time first-run notice, and **Tentang** page). Measured sizes: **`249.64 MiB`** installer / **`390.85 MiB`** installed footprint (default without `ggml-base.bin`), or **`372.36 MiB`** / **`531.94 MiB`** with `--include-base-model` (`+122.72 MiB` installer / `+141.09 MiB` footprint). **Next: friend feedback → M2.** When code and docs disagree, fix one of them **in the same PR**.

## Getting started (Windows 10/11 x64)

### Prerequisites
- **Node.js**: v20+ LTS or v22+
- **pnpm**: v9+ or v11+ (`npm install -g pnpm`)
- **Rust**: stable MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) with components `rustfmt`, `clippy` and Visual Studio C++ Build Tools
- **WebView2**: pre-installed on Windows 10 (1803+) and Windows 11

### Setup & Development
```powershell
# 1. Install workspace dependencies
pnpm install

# 2. Run the desktop app in development mode (launches Vite + Tauri 2 window)
pnpm tauri dev

# 3. Build workspace packages & run all TypeScript unit tests + security guard
pnpm run build
pnpm test

# 4. Build fake-sidecar helper, run Rust unit tests, and check clippy
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml -p fake-sidecar
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings

# 5. Run typecheck and linting
pnpm run typecheck
pnpm run lint
```

### Debug Dev Panel (Development Only)
When running in development mode (`pnpm tauri dev`), the app renders an internal collapsible debug panel showcasing:
- **SQLite Store & Workspace**: Displays current schema version (from `PRAGMA user_version`) and canonical workspace root.
- **Sidecar Supervisor**: Interactive runner for `fake-sidecar` across test modes (`progress`, `sleep`, `exit-code`, `invalid-utf8`, `grandchild`, `flood`) showing live stdout, execution time, and Windows Job Object process tree termination.
- **Security Invariant**: Dev commands and UI components are strictly gated behind `#[cfg(debug_assertions)]` and `import.meta.env.DEV`, excluded from production release builds, and enforced by `tools/security-guard.test.ts`.

### Reporting Problems (Local Diagnostics)
During beta/MVP, no telemetry or crash data is uploaded automatically over the network. To report an issue:
1. Open the **Diagnostik** tab in the app (or click **Salin laporan** on the unexpected-exit banner if the app previously crashed).
2. Type what you were doing in *"Apa yang sedang kamu lakukan?"* (optional) and verify the exact preview.
3. Click **Salin laporan** (copies `≤ 100 KB` plain text/Markdown with a `CH-XXXX-XXXX` report ID) or **Simpan sebagai file .txt** (`≤ 1 MB`), and paste it to support.
- **Privacy & redaction:** Windows usernames/profile paths, emails, JWT/Bearer tokens, secrets/API keys, URL query strings/fragments, IP addresses, machine GUIDs/serials, and license keys are scrubbed across rotating log files (`<DataRoot>/logs/`, max 7 days / 20 MB), `error_events` (max 30 days / 500 rows), crash records, and the exported report. Video/audio content, transcripts, and full URLs are never included.

### Dependency Policy
- **Exact pins & lockfiles:** Dependencies in `package.json` and `Cargo.toml` are pinned to exact versions with `pnpm-lock.yaml` and `Cargo.lock` committed (enforced by `tools/security-guard.test.ts`). Every new dependency requires a short PR justification and permissive licensing (`MIT`/`Apache-2.0`/`BSD`/`ISC`, never GPL sidecars without a recorded decision per `ARCHITECTURE §15`).
- **Manual-only Tauri-family upgrades:** `tauri`, `tauri-*`, `@tauri-apps/*`, `wry`, `tao`, `specta`, and `tauri-specta` are ignored by Dependabot and **never bumped ad-hoc inside unrelated PRs**. Tauri-family upgrades are manual and must be done in a dedicated PR that bumps all Tauri JS + Rust packages together as a coordinated set, runs the full automated suite (format, lint, typecheck, Vitest + security guard, Rust fmt/clippy/debug+release tests, real-binary capability tests, release build + smoke test), and passes a manual desktop smoke test. CI enforces JS ↔ Rust `major.minor` parity as a hard gate while reporting upstream outdated Tauri packages non-failingly to the job summary and `tauri-outdated-report` artifact.
- **Dependabot cadence:** `npm`, `cargo`, and `github-actions` run monthly, grouped, with `open-pull-requests-limit: 3`.

## Release process (M1.9 / Beta 0 self-contained unsigned packaging)

1. **Key ceremony (offline on maintainer PC, once per rotation):** run `node tools/src/keygen.js --out-dir <EXTERNAL_DIR>` to generate `manifest-active` and `manifest-next` keys outside the repo; set public keys cleanly per [docs/runbooks/release.md](docs/runbooks/release.md). Private keys never enter Git or GitHub Actions.
2. **Bundled seed resources & optional manifest updates:** run `node tools/src/fetch-pinned-components.js --bundled-resources` (verified by pinned SHA-256) to populate git-ignored `apps/desktop/src-tauri/resources/{components,models,licenses}/` (default: `yt-dlp`, `qjs`, LGPL `ffmpeg`, `whisper-cli`, `ggml-small-q5_1.bin`; `ggml-base.bin` only on `--include-base-model`, Silero VAD omitted). Optional updates and FFmpeg source/LGPL mirrors use `clipper-helper-releases` per [docs/runbooks/hosting.md](docs/runbooks/hosting.md) (`build-beta-manifest.js`, `verify-manifest-urls.js`).
3. **Draft bundled NSIS installer (`release.yml`):** trigger **Build Unsigned Beta Release (Bundled NSIS)** via `workflow_dispatch` (no secrets needed). It populates bundled seed resources, compiles the unsigned per-user NSIS installer with overlay `apps/desktop/src-tauri/tauri.bundled.conf.json` (`downloadBootstrapper` for WebView2), runs `tools/smoke-bundled-installer.ps1` (size budget check, silent install `/S`, bundled tree & `licenses/` check, silent uninstall), checks private-key scans, generates `SHA256SUMS.txt` alongside `tools/verify-installer.ps1`, and uploads everything to a **Draft** GitHub Release (`249.64 MiB` installer / `390.85 MiB` installed footprint without `base`; `+122.72 MiB` / `+141.09 MiB` with `ggml-base.bin`).
4. **Verification:** run the acceptance steps in [docs/qa/BETA0_CHECKLIST.md](docs/qa/BETA0_CHECKLIST.md) (offline first launch in [tools/beta0-sandbox.wsb](tools/beta0-sandbox.wsb), online clip test in [tools/beta0-sandbox-online.wsb](tools/beta0-sandbox-online.wsb), plus host PC) and share [docs/qa/BETA_GUIDE_ID.md](docs/qa/BETA_GUIDE_ID.md) with testers.

## Read order

| # | File | What it answers |
|---|------|-----------------|
| 1 | [AGENTS.md](AGENTS.md) | Rules every AI agent / contributor must follow |
| 2 | [docs/PRD.md](docs/PRD.md) | What we build, for whom, what is in/out of scope |
| 3 | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the system is built and why; scalability; licensing |
| 4 | [docs/DATA_MODEL.md](docs/DATA_MODEL.md) | Server schema, RLS, SQL functions, local SQLite, JSON schemas |
| 5 | [docs/SECURITY.md](docs/SECURITY.md) | Threat model, credit/payment security, hardening, test cases |
| 6 | [docs/PROGRESS_AND_ETA.md](docs/PROGRESS_AND_ETA.md) | Progress + time-estimate UX contract, error catalog |
| 7 | [docs/ROADMAP.md](docs/ROADMAP.md) | Milestones, spikes, definition of done, test strategy |
| 8 | [docs/ADMIN_DASHBOARD.md](docs/ADMIN_DASHBOARD.md) | Future web dashboard + what to prepare now |

## Decision log

| ID | Decision | Why |
|----|----------|-----|
| D-01 | Desktop-first, **Windows 10/11 x64 only** for MVP | Processing runs on the user's machine → near-zero compute cost, no uploading of multi-GB files. macOS later (see ARCHITECTURE §19). |
| D-02 | **Tauri 2** shell, React + TypeScript + Tailwind UI, **Rust core**, sidecar binaries | Small installer, same web stack the team already uses, security-critical logic stays in compiled Rust. |
| D-03 | **YouTube VOD only** for MVP, behind a `SourceProvider` interface | Where most livestreams are watched today; interface keeps other platforms cheap to add. |
| D-04 | **Credits are spent at export only.** Generate, editing and re-export are free | Matches user value: you pay for a finished clip. |
| D-05 | Free and paid export quality is **identical**; tiers differ only in **daily credits** (free = 3/day) | Product decision. AI features may become paid differentiators later. |
| D-06 | Paid tier = **30-day pass, one-time payment** (no auto-renew) via **Midtrans**; credit packs later | Avoids recurring-billing complexity and fits local payment habits. |
| D-07 | Daily credits reset **00:00 WIB**, no rollover; computed from the ledger, no cron | Simple, race-free, config-driven. |
| D-08 | Free re-export via an **entitlement** bound to source video + time segments (± tolerance) | Honors "re-edit is free" without letting one credit cover many different clips. |
| D-09 | **No automatic refunds.** Failed/cancelled exports are retried free via the entitlement; admins can adjust | Removes refund-abuse paths. |
| D-10 | **Supabase (Singapore)** is authoritative for auth, plans, credits, payments. App verifies **signed export tickets** | Server owns money; client never trusted. |
| D-11 | **LGPLv3 BtbN shared FFmpeg build + hardware encoders only** (`h264_nvenc` → `h264_qsv` → `h264_amf` → `h264_mf`); `libopenh264` and `x264` unapproved | Licensing safety and patent caution (see ARCHITECTURE §15, docs/compliance/FFMPEG.md). |
| D-12 | **yt-dlp + QuickJS-NG JS runtime** as downloader, updated independently via a signed manifest | YouTube breaks extractors often; the downloader must be hot-updatable. QuickJS-NG (MIT, 1.87 MB) chosen in S1; Deno may ship later as a fallback via signed manifest. |
| D-13 | Preview via **official YouTube embed through the hosted bridge** (`https://clipper-bridge.vercel.app`, production Vercel deployment; move to owned domain before launch in M5) with **timecode-only fallback mode**; direct embed and loopback bridge NOT pursued for MVP; storyboard scrubber moved to post-MVP; verified in spike S2 | Compliant preview without downloading the full VOD. |
| D-14 | A versioned **Composition JSON** is the single source of truth for preview and render | Guarantees preview == export; testable. |
| D-15 | Every long operation must show **stage, progress and time estimate** | Product requirement; see PROGRESS_AND_ETA.md. |
| D-16 | Admin web dashboard later; until then **manual plan grants via an SQL function** | Lets friends/beta users get the paid tier immediately. |
| D-17 | Docs and code in English; UI **Indonesian-first**, i18n-ready | Agents work better in English; users are Indonesian. |

## Target repo layout

```
clipper-helper/
├─ AGENTS.md
├─ README.md
├─ docs/
├─ apps/
│  ├─ desktop/          # Tauri 2: src/ (React UI), src-tauri/ (Rust core)
│  ├─ web/              # Astro: landing, legal pages, payment-finish page (later: account portal)
│  └─ admin/            # FUTURE: admin dashboard
├─ packages/
│  ├─ shared/           # zod schemas, TS types: composition, template, ticket, error codes
│  ├─ rules-engine/     # pure TS campaign-rule evaluator (no I/O)
│  └─ i18n/             # Indonesian (default) + English strings
├─ supabase/
│  ├─ migrations/       # forward-only SQL
│  ├─ functions/        # Edge Functions (Deno)
│  └─ tests/            # pgTAP + function tests
└─ tools/               # release scripts, manifest signer, benchmark harness
```

## Glossary

| Term | Meaning |
|------|---------|
| VOD | Recorded livestream available on demand |
| Range | The start–end window the user selects from the VOD (max 10 min by default) |
| Generate | Free pipeline: download range → audio → transcript → initial composition |
| Composition | JSON describing the clip (segments, layout, captions, overlays, audio) |
| Template | Campaign preset: format, caption style, branding, post text, rules |
| Credit | Unit consumed by an export that is not covered by an entitlement |
| Entitlement | Server record that a user already paid for specific segments of a source video |
| Export ticket | Short-lived, server-signed permission to render one composition |
| Pass | 30-day paid plan with a higher daily credit allowance |
| Sidecar | External binary shipped/managed by the app (yt-dlp, FFmpeg, whisper.cpp, QuickJS-NG) |
