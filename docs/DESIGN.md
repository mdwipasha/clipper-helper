# Klypwise — Design Brief & Design System

Source of truth for all UI work from M2 onward. The approved mockups are in `design/mockups/` (Beranda, Pilih rentang, Editor, Token). Where this file and a mockup disagree on a measurement, the mockup wins; tell the owner and update this file.

## 1. Product feel

Klypwise helps clippers turn a long livestream into a campaign-ready vertical clip quickly. The interface should feel like a **precise tool**, not a dashboard: dark, calm, dense but breathable, keyboard-friendly, fast.

References (what we borrow): **Linear** (restraint, elegant dark, tidy navigation), **CapCut Desktop** (one editing workspace: preview + tool panel + timeline), **Notion** (organized, flexible information), **Raycast** (speed, compact controls, `Ctrl K`), **Arc** (efficient sidebar, smooth feel).

### Principles
1. **One main task per screen.** The primary action is obvious and there is only one.
2. **Time and numbers are first-class.** Timecodes, durations, sizes and ETAs use the mono font, aligned, never truncated.
3. **Progress is always honest and visible** (stage, percent, ETA, what the user can do).
4. **Keyboard first, mouse friendly.** Every frequent action has a shortcut and appears in the command palette.
5. **Restraint.** The lime accent marks the primary action and the active state only.
6. **Plain Indonesian.** Short sentences; say what happened, what the app did, what to do next.

### Anti-slop rules (reviewers will reject violations)
No gradient washes, glows or glassmorphism; no purple/blue "AI" palette; no emoji as icons; no icon-in-a-circle feature grids; no card-inside-card nesting; no left-border accent cards; no centered marketing hero inside the app; no decorative illustrations; no more than one accent color; no placeholder lorem ipsum (use real project data); no inconsistent radii/spacings (tokens only); no shadows except on floating layers.

## 2. Brand

- Name: **Klypwise**. Mark: bold **K** with a lime **diamond** nested in the notch.
- Vector geometry (viewBox `0 0 296 348`, measured from the supplied artwork; re-trace from the original files in `design/brand/source/` if available):
  - K path: `M0 0H72V123L195 0H296L123 173L296 348H195L72 225V348H0Z`
  - Diamond polygon: `217,109 283,174 217,239 152,174`
- Colors (sampled exact values from `design/brand/source/*.png` and stored in `design/brand/tokens.json`): K on light = near-black `#17191F`; K on dark = off-white `#F4F3EF`; diamond = lime `#A6E56D`; tile fill = `#12131D`.
- App tile: dark rounded square (`#12131D`, radius ≈ 22% of the side), off-white `#F4F3EF` K, lime `#A6E56D` diamond (`design/brand/klypwise-tile.svg`). Use the tile for the app icon, installer and window icon; the bare mark (`design/brand/klypwise-mark.svg`) for the sidebar (22 px) next to the wordmark "Klypwise" (Inter 600, 14 px).
- Minimum sizes: mark 16 px, tile 16 px. Clear space = the diamond's width. Never recolor, outline, add gradients/glows, rotate or stretch.
- Other logo variants (lockups etc.) live in `design/brand/source/`; use them only where the owner approves.

## 3. Tokens (dark is the primary and only shipped theme; structure tokens so a light theme can be added later)

### Color
| Token | Value | Use |
|-------|-------|-----|
| `bg` | `#0D0E11` | window background, inputs inside panels |
| `sidebar` | `#101216` | sidebar, tool rail |
| `surface` | `#14161A` | panels, list rows, cards |
| `raised` | `#1B1E23` | buttons, chips, active nav item |
| `border-subtle` | `#1D2025` | dividers |
| `border` | `#262A31` | input/button borders |
| `text` | `#E8E9EC` | primary text |
| `text-muted` | `#8A8F99` | secondary text, labels |
| `accent` | `#A6E56D` | primary button, active/selected, positive state |
| `accent-weak` | accent at 14–20% alpha | range fills, selection |
| `on-accent` | `#0D0E11` | text on accent |
| `danger` | `#F0716B` (proposed) | errors, destructive |
| `warning` | `#E9B44C` (proposed) | warnings |
| `info` | `#6DB3F2` (proposed) | neutral notices |

Approximate contrast (verify with a unit test): `text-muted` on `bg` ≈ 6:1, on `surface` ≈ 5.6:1; `accent` on `bg` and `on-accent` on `accent` ≈ 13:1. All text must be ≥ 4.5:1 (≥ 3:1 for large text and UI borders that carry meaning).

### Typography
Inter (400/500/600) for UI; JetBrains Mono (400/500) for timecodes, sizes, IDs. Scale (px/line-height): 11/16, 12/16, 13/20 (body), 14/20, 16/24, 20/28, 24/32. Titles 600, labels 500. Tabular numbers on for all numeric UI.
**Fonts are bundled** as local woff2 files (OFL; license files shipped). No Google Fonts or any external request (the CSP forbids it and the app must work offline).

### Spacing, shape, elevation, motion
- 4 px grid: 4, 8, 12, 16, 24, 32, 48, 56.
- Radius: 6 (chips, small inputs), 8 (buttons, inputs), 10–12 (panels, list groups), full only for status dots.
- Control heights: 28 compact, 32 default, 38 form input, 44 hero input.
- Elevation: none by default (use borders). Floating layers only: `0 8px 24px rgba(0,0,0,.4)` + 1 px `border`.
- Motion: 120 ms (hover/press), 180 ms (panels, dialogs), `cubic-bezier(.2,.8,.2,1)`. Respect `prefers-reduced-motion` (replace movement with instant/fade).

## 4. Layout & window
- Minimum window 1024×640. App shell: sidebar 216 px (collapsible to 56 px icon rail, state persisted) + main; header 52 px inside the main area where needed.
- Editor: top bar 52 px, left tool rail 72 px, right inspector 300 px, bottom timeline 150 px (resizable 120–280), center preview with the 9:16 frame.
- Content max widths: lists 900 px, forms 640 px.

## 5. Iconography
One stroke icon set, 1.5 px stroke, 16/20 px: **Lucide** (`lucide-react`, ISC license, exact-pinned, tree-shaken). No filled/emoji icons. Every icon-only button has an accessible name and tooltip.

## 6. Components (all states: default, hover, pressed, focus-visible, disabled, loading, error where relevant)
Button (primary/secondary/ghost/danger; 28/32/40/44), IconButton, Input, **TimecodeInput** (mono, accepts `1:02:03`, `62:03`, `3723`, optional `.s`; ↑/↓ nudge; validates range), Select, Slider (accent fill), Switch, Checkbox, Chip/StatusBadge, Tabs/SegmentedControl, ListRow (thumbnail, title, meta, status, actions), Panel, Dialog (focus trap, Esc closes), Popover/Menu, Tooltip, Toast, **Banner** (error/warning/info with title, plain message, actions, "Salin detail", collapsible "Detail teknis"), **OperationPanel** (stage list ✓/●/○, overall bar, percent, ETA range, rate, Batal), EmptyState, Skeleton, Kbd, **CommandPalette** (`Ctrl K`), Timeline (playhead, in/out handles, handle regions, filmstrip), Player frame, Toolbar.

## 7. Screens
Mocked and approved (see `design/mockups/`): **Beranda** (paste bar + recent projects), **Pilih rentang** (player, range bar, timecode inputs, estimate), **Editor** (tool rail, 9:16 preview with live captions, inspector, timeline, Ekspor). To be mocked before implementation (ask the owner): operation/progress panel, **Hasil klip** (library of exported clips with open/play/delete), template manager and template editor, **Checklist & Ekspor** (rules with ✓/✗/⚠, post-text copy, export dialog), Pembaruan komponen, Diagnostik, Pengaturan, Tentang, first-run notice, empty and error states.
Navigation (sidebar): Proyek, Hasil klip, Template, Pengaturan; system items (Pembaruan komponen, Diagnostik, Tentang) live under Pengaturan. Bottom of the sidebar: component/health dot.

## 8. Interaction & keyboard
Central shortcut registry with conflict detection; each shortcut also appears in the command palette and tooltips. Global: `Ctrl K` palette, `Ctrl N` new project, `Ctrl ,` settings. Editor (contextual): Space, ←/→ frame, Shift+←/→ 1 s, I/O set in/out, Ctrl+Z / Ctrl+Shift+Z, Home/End. Focus ring: 2 px accent outline, 2 px offset; visible on keyboard focus only.

## 9. States
- **Empty:** one sentence of what this is, one primary action, no illustration.
- **Loading:** skeletons that match the final layout; never layout-shift; spinners only for < 1 s waits.
- **Long operations:** OperationPanel with stage, percent, ETA range (rounding rules in PROGRESS_AND_ETA §5), cancel; also a compact activity chip in the header.
- **Errors:** Banner with plain Indonesian, next action, "Salin detail", link to Diagnostik. Network problems are neutral (not red) with Retry.

## 10. Copy & tone (Indonesian)
Use "kamu". Sentence case. Short verbs ("Cek link", "Lanjut ke unduh", "Ekspor"). No exclamation marks, no jargon ("hash", "capability") in the main text. Numbers: `1,2 GB`, `00:05:39,6` style decided by locale formatter; timecodes always `HH:MM:SS.s`. Keep English only for proper names and codes.

## 11. Accessibility
WCAG 2.1 AA contrast, full keyboard operation, visible focus, ARIA roles/labels for custom controls (timeline, sliders, dialogs), `prefers-reduced-motion`, no information by color alone (status chips also carry text/icon), minimum hit target 28 px.

## 12. Implementation notes
- Tokens as CSS variables on `:root` (dark values), mapped into the Tailwind 3.4 theme; no raw hex in components (lint rule).
- UI primitives in `apps/desktop/src/ui/`; screens compose primitives only.
- Debug-only component gallery route showing every component in every state (guarded out of release builds).
- Tests: token contrast test, keyboard/focus tests per primitive, Playwright screenshot tests against the gallery with mocked IPC (baselines per primitive, same OS in CI), i18n lint.
