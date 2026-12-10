//! Application and component updater, resumable downloader, and integrity verification
//! (ARCHITECTURE §4, §9, §13; PROGRESS_AND_ETA §4–§5, §8; SECURITY §7–§10).

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use tokio_util::sync::CancellationToken;

use crate::manifest::{self, ComponentManifest, ComponentManifestEntry, ManifestPublicKey};
use crate::net::{
    create_secure_client, create_secure_client_with_options, map_reqwest_error,
    validate_download_url, validate_download_url_internal, NetError,
};
use crate::security;

/// Lock tracking in-progress downloads to prevent duplicate concurrent transfers of the same component.
static DOWNLOADING_COMPONENTS: LazyLock<Arc<Mutex<HashSet<String>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashSet::new())));

/// Progress event emitted during component download.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DownloadProgress {
    pub component: String,
    pub stage: String, // "download"
    pub unit: String,  // "bytes"
    pub completed_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub rate_bps: f64,
    pub eta_seconds: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug)]
struct PartMeta {
    etag: Option<String>,
    bytes: u64,
}

/// Computes the estimated extracted size for a component.
pub fn calculate_extracted_size(entry: &ComponentManifestEntry) -> u64 {
    if entry.archive == "zip" {
        if !entry.files.is_empty() {
            entry.files.iter().map(|f| f.size_bytes).sum()
        } else {
            // Default 2.5x estimate for zip compression
            entry.size_bytes.saturating_mul(5) / 2
        }
    } else {
        entry.size_bytes
    }
}

/// Downloads and verifies a component file or archive against its manifest entry
/// (trying primary `entry.url` then `entry.mirrors` on transient HTTP/network failures).
pub async fn download_and_verify_component<F>(
    entry: &ComponentManifestEntry,
    dest_path: &Path,
    on_progress: F,
    cancel_token: Option<&CancellationToken>,
) -> Result<(), NetError>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    #[cfg(debug_assertions)]
    let allow_loopback = true;
    #[cfg(not(debug_assertions))]
    let allow_loopback = false;

    download_and_verify_component_internal(
        entry,
        dest_path,
        on_progress,
        cancel_token,
        allow_loopback,
    )
    .await
}

async fn download_and_verify_component_internal<F>(
    entry: &ComponentManifestEntry,
    dest_path: &Path,
    on_progress: F,
    cancel_token: Option<&CancellationToken>,
    allow_loopback: bool,
) -> Result<(), NetError>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    // 1. Acquire per-component concurrency lock
    {
        let mut lock = DOWNLOADING_COMPONENTS
            .lock()
            .map_err(|_| NetError::Io("Download mutex poisoned".to_string()))?;
        if !lock.insert(entry.component.clone()) {
            return Err(NetError::AlreadyDownloading(entry.component.clone()));
        }
    }

    // Ensure lock is released upon exit
    struct LockGuard(String);
    impl Drop for LockGuard {
        fn drop(&mut self) {
            if let Ok(mut lock) = DOWNLOADING_COMPONENTS.lock() {
                lock.remove(&self.0);
            }
        }
    }
    let _guard = LockGuard(entry.component.clone());

    // 2. Validate primary URL and all fallback mirrors up front
    let mut candidate_urls = Vec::with_capacity(1 + entry.mirrors.len());
    candidate_urls.push(validate_download_url_internal(&entry.url, allow_loopback)?);
    for mirror in &entry.mirrors {
        candidate_urls.push(validate_download_url_internal(mirror, allow_loopback)?);
    }

    // 3. Pre-flight disk space check (downloaded size + extracted size)
    let required_space = entry
        .size_bytes
        .saturating_add(calculate_extracted_size(entry));
    let check_dir = dest_path.parent().unwrap_or(dest_path);
    if let Err(err) = security::check_free_space_at(check_dir, required_space) {
        match err {
            security::SecurityError::DiskFull { .. } => {
                return Err(NetError::DiskFull(err.to_string()));
            }
            security::SecurityError::DiskLow { .. } => {
                return Err(NetError::DiskLow(err.to_string()));
            }
            _ => return Err(NetError::Io(err.to_string())),
        }
    }

    // 4. File paths: target, .part, and .part.meta
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| NetError::Io(e.to_string()))?;
    }

    let part_path: PathBuf = format!("{}.part", dest_path.display()).into();
    let meta_path: PathBuf = format!("{}.part.meta", dest_path.display()).into();

    let mut existing_len: u64 = 0;
    let mut saved_etag: Option<String> = None;
    let mut hasher = Sha256::new();

    if part_path.exists() {
        if let Ok(meta_bytes) = std::fs::read_to_string(&meta_path) {
            if let Ok(meta) = serde_json::from_str::<PartMeta>(&meta_bytes) {
                saved_etag = meta.etag;
            }
        }

        if let Ok(meta_info) = std::fs::metadata(&part_path) {
            let len = meta_info.len();
            if len > 0 && len < entry.size_bytes {
                existing_len = len;
                // Hash existing prefix from disk
                if let Ok(mut f) = File::open(&part_path) {
                    let mut buf = [0u8; 65536];
                    let mut read_total = 0;
                    while read_total < existing_len {
                        let to_read =
                            std::cmp::min(buf.len() as u64, existing_len - read_total) as usize;
                        if let Ok(n) = f.read(&mut buf[..to_read]) {
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                            read_total += n as u64;
                        } else {
                            break;
                        }
                    }
                    if read_total != existing_len {
                        // File read error: reset
                        existing_len = 0;
                        hasher = Sha256::new();
                    }
                }
            }
        }
    }

    // 5. Build request with retry, Range resume, and ordered mirror fallback
    let client = create_secure_client_with_options(allow_loopback)?;
    let mut response_opt = None;
    let mut last_err: Option<NetError> = None;

    for candidate_url in &candidate_urls {
        let mut attempts = 0;
        let mut got_response = None;
        let mut candidate_err: Option<NetError> = None;

        while attempts < 3 {
            attempts += 1;
            let mut req = client.get(candidate_url.clone());

            if existing_len > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={}-", existing_len));
                if let Some(ref et) = saved_etag {
                    req = req.header(reqwest::header::IF_RANGE, et.clone());
                }
            }

            match req.send().await {
                Ok(resp) => {
                    if resp.status().is_server_error() && attempts < 3 {
                        tokio::time::sleep(Duration::from_millis(500 * (1 << (attempts - 1))))
                            .await;
                        continue;
                    }
                    got_response = Some(resp);
                    break;
                }
                Err(e) => {
                    if attempts < 3 {
                        tokio::time::sleep(Duration::from_millis(500 * (1 << (attempts - 1))))
                            .await;
                        continue;
                    }
                    candidate_err = Some(map_reqwest_error(e));
                }
            }
        }

        if let Some(resp) = got_response {
            let st = resp.status();
            if st == reqwest::StatusCode::PARTIAL_CONTENT || st.is_success() {
                response_opt = Some(resp);
                break;
            }
            candidate_err = Some(NetError::HttpError(st.as_u16(), st.to_string()));
        }

        if let Some(err) = candidate_err {
            tracing::warn!(
                "Component download source {} failed ({}); trying next mirror if configured",
                candidate_url.host_str().unwrap_or("<host>"),
                err
            );
            last_err = Some(err);
        }
    }

    let response = match response_opt {
        Some(resp) => resp,
        None => {
            return Err(last_err
                .unwrap_or_else(|| NetError::Offline("All download sources failed".to_string())))
        }
    };
    let status = response.status();
    let mut file: File;
    let mut completed_bytes: u64;

    if status == reqwest::StatusCode::PARTIAL_CONTENT && existing_len > 0 {
        // Resuming: open in append mode
        file = OpenOptions::new()
            .append(true)
            .open(&part_path)
            .map_err(|e| NetError::Io(e.to_string()))?;
        completed_bytes = existing_len;
    } else if status.is_success() {
        // Full content or server reset: open in create/truncate mode
        file = File::create(&part_path).map_err(|e| NetError::Io(e.to_string()))?;
        hasher = Sha256::new();
        completed_bytes = 0;
    } else {
        return Err(NetError::HttpError(status.as_u16(), status.to_string()));
    }

    // Extract ETag
    let new_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let meta = PartMeta {
        etag: new_etag,
        bytes: completed_bytes,
    };
    if let Ok(meta_json) = serde_json::to_string(&meta) {
        let _ = std::fs::write(&meta_path, meta_json);
    }

    // 6. Streaming loop with progress & rate calculation
    let mut stream = response.bytes_stream();
    let start_time = Instant::now();
    let mut last_progress_emit = Instant::now();
    let mut last_heartbeat = Instant::now();

    let mut smoothed_rate = 0.0;
    let mut last_bytes = completed_bytes;
    let mut last_rate_calc = Instant::now();

    while let Some(chunk_res) = stream.next().await {
        if let Some(token) = cancel_token {
            if token.is_cancelled() {
                let _ = file.flush();
                return Err(NetError::Cancelled);
            }
        }

        let chunk = chunk_res.map_err(map_reqwest_error)?;
        let chunk_len = chunk.len() as u64;

        // Strict size check: abort if streamed bytes exceed declared size
        if completed_bytes.saturating_add(chunk_len) > entry.size_bytes {
            return Err(NetError::SizeExceeded {
                actual: completed_bytes.saturating_add(chunk_len),
                declared: entry.size_bytes,
            });
        }

        file.write_all(&chunk)
            .map_err(|e| NetError::Io(e.to_string()))?;
        hasher.update(&chunk);
        completed_bytes += chunk_len;

        // EWMA Rate & ETA Calculation
        let now = Instant::now();
        let elapsed_since_rate = now.duration_since(last_rate_calc).as_secs_f64();
        if elapsed_since_rate >= 0.25 {
            let instant_rate = (completed_bytes - last_bytes) as f64 / elapsed_since_rate;
            if smoothed_rate <= 0.0 {
                smoothed_rate = instant_rate;
            } else {
                smoothed_rate = 0.25 * instant_rate + 0.75 * smoothed_rate;
            }
            last_bytes = completed_bytes;
            last_rate_calc = now;
        }

        let eta_seconds = if smoothed_rate > 0.0 {
            Some((entry.size_bytes.saturating_sub(completed_bytes)) as f64 / smoothed_rate)
        } else {
            None
        };

        let percent = if entry.size_bytes > 0 {
            (completed_bytes as f64 / entry.size_bytes as f64) * 100.0
        } else {
            100.0
        };

        // Emit progress if >= 200ms or 2-second heartbeat
        let is_heartbeat = now.duration_since(last_heartbeat) >= Duration::from_secs(2);
        if now.duration_since(last_progress_emit) >= Duration::from_millis(200) || is_heartbeat {
            on_progress(DownloadProgress {
                component: entry.component.clone(),
                stage: "download".to_string(),
                unit: "bytes".to_string(),
                completed_bytes,
                total_bytes: entry.size_bytes,
                percent,
                rate_bps: smoothed_rate,
                eta_seconds,
            });
            last_progress_emit = now;
            if is_heartbeat {
                last_heartbeat = now;
            }
        }
    }

    file.flush().map_err(|e| NetError::Io(e.to_string()))?;

    // 7. Verify size
    if completed_bytes != entry.size_bytes {
        return Err(NetError::SizeMismatch {
            actual: completed_bytes,
            declared: entry.size_bytes,
        });
    }

    // 8. Verify streaming SHA-256
    let calculated_sha = hex::encode(hasher.finalize());
    if !calculated_sha.eq_ignore_ascii_case(&entry.sha256) {
        let _ = std::fs::remove_file(&part_path);
        let _ = std::fs::remove_file(&meta_path);
        return Err(NetError::VerificationFailed(
            entry.component.clone(),
            entry.sha256.clone(),
            calculated_sha,
        ));
    }

    // 9. Atomic finish: rename .part to destination
    if dest_path.exists() {
        let _ = std::fs::remove_file(dest_path);
    }
    std::fs::rename(&part_path, dest_path).map_err(|e| NetError::Io(e.to_string()))?;
    let _ = std::fs::remove_file(&meta_path);

    // Final 100% progress
    let total_elapsed = start_time.elapsed().as_secs_f64();
    let final_rate = if total_elapsed > 0.0 {
        completed_bytes as f64 / total_elapsed
    } else {
        smoothed_rate
    };

    on_progress(DownloadProgress {
        component: entry.component.clone(),
        stage: "download".to_string(),
        unit: "bytes".to_string(),
        completed_bytes,
        total_bytes: entry.size_bytes,
        percent: 100.0,
        rate_bps: final_rate,
        eta_seconds: Some(0.0),
    });

    Ok(())
}

/// Fetches the manifest and its detached signature from remote URLs, validates them,
/// and updates the sequence number in the database.
pub async fn fetch_and_verify_manifest(
    manifest_url: &str,
    sig_url: &str,
    app_version: &str,
    store: &crate::store::LocalStore,
    extra_keys: Option<&[ManifestPublicKey]>,
) -> Result<ComponentManifest, NetError> {
    let client = create_secure_client()?;

    let valid_manifest_url = validate_download_url(manifest_url)?;
    let valid_sig_url = validate_download_url(sig_url)?;

    let manifest_resp = client
        .get(valid_manifest_url)
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !manifest_resp.status().is_success() {
        return Err(NetError::HttpError(
            manifest_resp.status().as_u16(),
            manifest_resp.status().to_string(),
        ));
    }
    let manifest_bytes = manifest_resp.bytes().await.map_err(map_reqwest_error)?;

    let sig_resp = client
        .get(valid_sig_url)
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !sig_resp.status().is_success() {
        return Err(NetError::HttpError(
            sig_resp.status().as_u16(),
            sig_resp.status().to_string(),
        ));
    }
    let sig_bytes = sig_resp.bytes().await.map_err(map_reqwest_error)?;

    manifest::verify_and_accept_manifest(
        &manifest_bytes,
        &sig_bytes,
        app_version,
        store,
        extra_keys,
    )
    .map_err(|e| match e {
        manifest::ManifestError::SequenceRollback {
            received,
            last_accepted,
        } => NetError::ManifestStale {
            received,
            floor: last_accepted,
        },
        other => NetError::ManifestInvalid(other.to_string()),
    })
}

#[cfg(test)]
async fn fetch_and_verify_manifest_internal(
    manifest_url: &str,
    sig_url: &str,
    app_version: &str,
    store: &crate::store::LocalStore,
    extra_keys: Option<&[ManifestPublicKey]>,
    allow_loopback: bool,
) -> Result<ComponentManifest, NetError> {
    let client = create_secure_client_with_options(allow_loopback)?;
    let valid_manifest_url = validate_download_url_internal(manifest_url, allow_loopback)?;
    let valid_sig_url = validate_download_url_internal(sig_url, allow_loopback)?;

    let manifest_resp = client
        .get(valid_manifest_url)
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !manifest_resp.status().is_success() {
        return Err(NetError::HttpError(
            manifest_resp.status().as_u16(),
            manifest_resp.status().to_string(),
        ));
    }
    let manifest_bytes = manifest_resp.bytes().await.map_err(map_reqwest_error)?;

    let sig_resp = client
        .get(valid_sig_url)
        .send()
        .await
        .map_err(map_reqwest_error)?;
    if !sig_resp.status().is_success() {
        return Err(NetError::HttpError(
            sig_resp.status().as_u16(),
            sig_resp.status().to_string(),
        ));
    }
    let sig_bytes = sig_resp.bytes().await.map_err(map_reqwest_error)?;

    manifest::verify_and_accept_manifest(
        &manifest_bytes,
        &sig_bytes,
        app_version,
        store,
        extra_keys,
    )
    .map_err(|e| match e {
        manifest::ManifestError::SequenceRollback {
            received,
            last_accepted,
        } => NetError::ManifestStale {
            received,
            floor: last_accepted,
        },
        other => NetError::ManifestInvalid(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::ArchiveLimits;
    use crate::capabilities::{CapabilityReport, CapabilityStatus};
    use crate::installer::{install_verified_artifact_with_options, InUseRegistry};
    use ed25519_dalek::{Signer, SigningKey};
    use std::io::{BufRead, BufReader, Write as IoWrite};
    use std::process::{Child, Command, Stdio};

    struct StaticServerGuard {
        child: Child,
        url: String,
    }

    impl StaticServerGuard {
        fn start(root_dir: &Path) -> Self {
            let script =
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/src/dev-server.js");
            let script = dunce::canonicalize(&script).expect("canonicalize dev-server.js");
            let mut child = Command::new("node")
                .arg(script)
                .arg("--port")
                .arg("0")
                .arg("--root")
                .arg(root_dir)
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn dev-server.js");
            let stdout = child.stdout.take().expect("capture stdout");
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read SERVER_READY");
            let url = line
                .strip_prefix("SERVER_READY: ")
                .expect("SERVER_READY line")
                .trim()
                .to_string();
            Self { child, url }
        }
    }

    impl Drop for StaticServerGuard {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[tokio::test]
    async fn test_release_profile_sign_host_fetch_verify_install_pipeline() {
        let tmp = tempfile::TempDir::new().unwrap();
        let host_dir = tmp.path().join("host");
        let ws_root = tmp.path().join("ws");
        std::fs::create_dir_all(&host_dir).unwrap();
        std::fs::create_dir_all(&ws_root).unwrap();

        // Build deterministic component ZIP archive (e.g. qjs-bundle.zip)
        let zip_path = host_dir.join("qjs-mirror.zip");
        let bin_bytes = b"MZ-beta0-mirror-verified-payload";
        let bin_sha = hex::encode(Sha256::digest(bin_bytes));
        {
            let file = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("qjs.exe", opts).unwrap();
            zw.write_all(bin_bytes).unwrap();
            zw.finish().unwrap();
        }
        let zip_bytes = std::fs::read(&zip_path).unwrap();
        let zip_sha = hex::encode(Sha256::digest(&zip_bytes));

        let server = StaticServerGuard::start(&host_dir);
        let missing_primary_url = format!("{}/missing-upstream-qjs.zip", server.url);
        let working_mirror_url = format!("{}/qjs-mirror.zip", server.url);

        // Sign channel="beta" manifest with a production-style keypair
        let signing_key = SigningKey::from_bytes(&[0x55u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().as_bytes());
        let test_keys = [ManifestPublicKey {
            kid: "manifest-active-rel-e2e",
            public_key_hex: Box::leak(pub_hex.into_boxed_str()),
        }];

        let manifest_obj = serde_json::json!({
            "schema": 1,
            "sequence": 42,
            "generated_at": "2026-12-03T12:00:00Z",
            "channel": "beta",
            "components": [
                {
                    "component": "qjs",
                    "version": "v0.18.0",
                    "platform": "windows-x86_64",
                    "url": missing_primary_url,
                    "mirrors": [working_mirror_url],
                    "size_bytes": zip_bytes.len() as u64,
                    "sha256": zip_sha,
                    "archive": "zip",
                    "files": [
                        {
                            "path": "qjs.exe",
                            "sha256": bin_sha,
                            "size_bytes": bin_bytes.len() as u64
                        }
                    ],
                    "min_app_version": "0.1.0-beta.1",
                    "max_app_version": null,
                    "rollout_percent": 100
                }
            ]
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest_obj).unwrap();
        let sig_hex = hex::encode(signing_key.sign(&manifest_bytes).to_bytes());
        let sig_bytes = format!(
            r#"{{"kid":"manifest-active-rel-e2e","signature":"{}"}}"#,
            sig_hex
        );

        let manifest_file = host_dir.join("manifest.json");
        let sig_file = host_dir.join("manifest.json.sig");
        std::fs::write(&manifest_file, &manifest_bytes).unwrap();
        std::fs::write(&sig_file, sig_bytes).unwrap();

        let store = crate::store::LocalStore::open(&ws_root.join("klypwise.db")).unwrap();

        // In release builds, public validate_download_url refuses plain HTTP loopback URLs.
        #[cfg(not(debug_assertions))]
        assert!(matches!(
            validate_download_url(&format!("{}/manifest.json", server.url)),
            Err(NetError::HttpsRequired(_))
        ));

        // 1. Fetch + verify manifest via static host
        let manifest = fetch_and_verify_manifest_internal(
            &format!("{}/manifest.json", server.url),
            &format!("{}/manifest.json.sig", server.url),
            "0.1.0-beta.1",
            &store,
            Some(&test_keys),
            true,
        )
        .await
        .expect("fetch & verify beta manifest");
        assert_eq!(manifest.channel, "beta");
        assert_eq!(manifest.sequence, 42);
        assert_eq!(store.get_manifest_sequence().unwrap(), 42);

        // 2. Download with automatic fallback from 404 primary URL -> mirror URL
        let dl_dest = ws_root.join("downloads").join("qjs.zip");
        download_and_verify_component_internal(
            &manifest.components[0],
            &dl_dest,
            |_| {},
            None,
            true,
        )
        .await
        .expect("mirror fallback download and SHA-256 verification");
        assert!(dl_dest.is_file());

        // 3. Extract + promote + persist installed component
        let in_use = InUseRegistry::default();
        let outcome = install_verified_artifact_with_options(
            &ws_root,
            &store,
            &in_use,
            &manifest.components[0],
            manifest.sequence,
            &dl_dest,
            &ArchiveLimits::default(),
            Some(500_000_000),
            Some(|comp: String, _dir: PathBuf, ver: String| {
                Box::pin(async move {
                    Ok(CapabilityReport {
                        component: comp,
                        version: ver,
                        mode: "strict".to_string(),
                        status: CapabilityStatus::Pass,
                        checked_at: 1,
                        reported_version: Some("v0.18.0".into()),
                        reasons: vec![],
                        warnings: vec![],
                        ffmpeg: None,
                    })
                })
            }),
        )
        .await
        .expect("install component cleanly");

        assert!(ws_root.join("bin/qjs/v0.18.0/qjs.exe").is_file());
        assert_eq!(
            store.get_current_component("qjs").unwrap().unwrap().version,
            "v0.18.0"
        );
        assert!(outcome.install_path.join("install.json").is_file());
    }

    #[tokio::test]
    async fn test_release_profile_offline_first_launch_bundled_components_ready() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws_root = crate::security::ensure_workspace_with_root(tmp.path()).unwrap();
        let store = crate::store::LocalStore::open(&ws_root.join("klypwise.db")).unwrap();
        let in_use = InUseRegistry::new();

        // Populate bundled seed directory inside simulated install root (with zero network access)
        let res_dir = tmp.path().join("install_dir");
        for (comp, ver, bins) in [
            ("yt-dlp", "2026.03.17", vec!["yt-dlp.exe"]),
            ("qjs", "v0.18.0", vec!["qjs.exe"]),
            ("ffmpeg", "n9.0.2", vec!["ffmpeg.exe", "ffprobe.exe"]),
            ("whisper-cli", "1.8.4", vec!["whisper-cli.exe"]),
        ] {
            let dir = res_dir
                .join("resources")
                .join("components")
                .join(comp)
                .join(ver);
            std::fs::create_dir_all(&dir).unwrap();
            for bin in bins {
                std::fs::write(dir.join(bin), format!("seed-{}-{}", comp, bin)).unwrap();
            }
        }
        std::fs::create_dir_all(res_dir.join("resources").join("models")).unwrap();
        std::fs::write(
            res_dir.join("resources/models/ggml-small-q5_1.bin"),
            b"seed-model-small-q5_1",
        )
        .unwrap();

        let required_bundled = vec![
            "yt-dlp".to_string(),
            "qjs".to_string(),
            "ffmpeg".to_string(),
            "whisper-cli".to_string(),
            "ggml-small-q5_1.bin".to_string(),
        ];
        let bmanifest = crate::bundled_manifest::scan_bundled_resources_tree(
            &res_dir.join("resources"),
            "beta-release-offline",
            &required_bundled,
        )
        .unwrap();

        let cap_ok = |comp: String, _dir: PathBuf, ver: String| async move {
            Ok(CapabilityReport {
                component: comp,
                version: ver,
                mode: "strict".to_string(),
                status: CapabilityStatus::Pass,
                checked_at: 1,
                reported_version: Some("ok".into()),
                reasons: vec![],
                warnings: vec![],
                ffmpeg: None,
            })
        };

        let outcomes = crate::installer::ensure_bundled_components_verified_with_options(
            &ws_root,
            &store,
            &res_dir,
            &bmanifest,
            Some(cap_ok),
        )
        .await;
        assert_eq!(outcomes.len(), 5);
        assert!(outcomes.iter().all(|o| o.intact));

        let resolver = crate::resolver::ComponentResolver::with_bundled(
            ws_root,
            store.clone(),
            in_use,
            Some(res_dir),
            Some(bmanifest),
        );
        let diag = resolver.diagnostics_snapshot().unwrap();
        for name in &required_bundled {
            let item = diag
                .components
                .iter()
                .find(|c| &c.component == name)
                .expect("bundled component present");
            assert_eq!(item.active_source, "bundled");
            assert!(item.current_version.is_some());
        }
        assert!(!crate::bundled_manifest::auto_component_update_check_enabled(&store));
    }
}
