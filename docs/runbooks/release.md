# Release & Offline Manifest Key Runbook (Beta 0+)

> **Audience:** Maintainer performing releases and component manifest updates.  
> **Security invariant:** CI and GitHub Actions **never** hold manifest or code-signing private keys. Every component manifest is signed offline on the maintainer's PC (`AGENTS.md`, `SECURITY §8 / §10`).

---

## 1. Initial Offline Key Ceremony (`manifest-active` + `manifest-next`)

Perform this once on a trusted, encrypted workstation directory **strictly outside** the git repository (and outside cloud-synced folders such as OneDrive):

```powershell
# 1. Create an external key directory (refused automatically if inside the git repo)
$keyDir = "$env:USERPROFILE\ClipperHelper-Keys"

# 2. Generate manifest-active + manifest-next Ed25519 keypairs
node tools/src/keygen.js --out-dir $keyDir
```

What `keygen.js` does:
- Generates two independent Ed25519 keypairs: `manifest-active` and `manifest-next`.
- Writes `<kid>.priv.hex` (`0o600` + Windows `icacls` restricted exclusively to the current OS user) and `<kid>.pub.hex`.
- Prints **only** the public keys and file paths to stdout (never prints private key material).

### Embedding Public Keys in the Desktop Build
Copy the printed 64-hex public keys (`manifest-active` and `manifest-next`) into `apps/desktop/src-tauri/src/manifest.rs` under `PRODUCTION_MANIFEST_KEYS` (or pass `CLIPPER_MANIFEST_ACTIVE_PUB_HEX` / `CLIPPER_MANIFEST_NEXT_PUB_HEX` at release build time), then commit ONLY the **public** hex values.

---

## 2. Two Encrypted Backups

Store copies of `manifest-active.priv.hex` and `manifest-next.priv.hex` in **at least two independent encrypted locations**:
1. **Offline hardware backup:** Encrypted USB drive (BitLocker To Go or VeraCrypt container with a strong passphrase), stored physically separately from the workstation.
2. **Encrypted vault backup:** Dedicated encrypted password manager attachment or age/7z-AES-256 encrypted archive with keys kept in offline vault recovery notes.

---

## 3. Routine Key Rotation (`manifest-active` -> `manifest-next`)

1. Ensure the currently shipped desktop binary (`clipper-helper-desktop.exe`) already embeds both `manifest-active` and `manifest-next` public keys.
2. Sign the next manifest (`sequence = N + 1`) using `manifest-next.priv.hex` via `node tools/src/build-beta-manifest.js`.
3. Verify existing clients accept the new manifest seamlessly.
4. Generate a fresh standby `manifest-next` keypair offline (`node tools/src/keygen.js --out-dir <new-dir> --kid manifest-next`), promote the previous `manifest-next` public key into `manifest-active` in `manifest.rs`, embed the new `manifest-next` public key, and ship an app release.

---

## 4. Incident Response: Suspected Private Key Leak

If `manifest-active.priv.hex` is ever exposed, lost, or suspected compromised:
1. **Immediate freeze & switch:** Sign an emergency manifest (`sequence = current + 1`) using `manifest-next.priv.hex` pointing strictly to verified pinned hashes.
2. **Ship emergency desktop update:**
   - Remove the compromised key from `PRODUCTION_MANIFEST_KEYS` in `apps/desktop/src-tauri/src/manifest.rs`.
   - Generate a replacement `manifest-next` pair offline and update `manifest.rs`.
   - Raise `CLIPPER_MIN_MANIFEST_SEQUENCE` above every historical sequence signed by the leaked key (`docs/ARCHITECTURE.md §13`).
   - Increment `min_app_version` / notify beta testers to install the updated build immediately so older binaries stop accepting manifests from the revoked key.
3. Audit released `clipper-helper-releases` tag assets and GitHub audit logs.

---

## 5. Placeholder Brand Assets to Replace Before GA

The Beta 0 build ships clean geometric placeholder artwork generated from a source SVG. Before public/GA launch, replace:
- `apps/desktop/src-tauri/icons/app-icon.svg` and regenerated desktop icons (`32x32.png`, `64x64.png`, `128x128.png`, `128x128@2x.png`, `icon.png`, `icon.ico`, `icon.icns`) with final brand designer artwork (`pnpm --filter @clipper-helper/desktop tauri icon <final-svg>`).
- Optional NSIS installer wizard/header bitmaps (not bundled in Beta 0).
- `bundle.publisher` and copyright legal entity name in `apps/desktop/src-tauri/tauri.conf.json` once registered / Authenticode EV certificate is issued.
