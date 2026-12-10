//! Build-time embedded seed manifest and integrity verification for bundled installer resources
//! (ARCHITECTURE §9, §13; SECURITY §9).
//!
//! In bundled installers, `build.rs` hashes `resources/components/<component>/<version>/...` and
//! `resources/models/<file>` into `$OUT_DIR/bundled-components.json` compiled directly into the
//! binary (`include_str!`). At runtime, components resolve directly from `<install_dir>/resources/`
//! without copying ~400 MB into `%LOCALAPPDATA%`.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::capabilities::CapabilityReport;

/// Default build-time bundled component list (configured via `KLYPWISE_BUNDLED_COMPONENTS`).
pub const BUILT_BUNDLED_COMPONENTS_CSV: &str = env!("KLYPWISE_BUNDLED_COMPONENTS");

/// Runtime toggle for background startup manifest polling (disabled until release channel is live).
pub const AUTO_COMPONENT_UPDATE_CHECK: bool = matches!(
    env!("KLYPWISE_AUTO_COMPONENT_UPDATE_CHECK").as_bytes(),
    b"true"
);

/// Raw JSON embedded at compile time from `$OUT_DIR/bundled-components.json`.
pub const EMBEDDED_BUNDLED_MANIFEST_JSON: &str =
    include_str!(concat!(env!("OUT_DIR"), "/bundled-components.json"));

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundledFileEntry {
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundledComponentEntry {
    pub component: String,
    pub version: String,
    pub kind: String, // "bin" | "model"
    /// Relative path under the Tauri resource root (e.g. `resources/components/ffmpeg/<ver>` or `resources/models`).
    pub rel_root: String,
    pub files: Vec<BundledFileEntry>,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundledComponentsManifest {
    pub schema: u32,
    pub build_id: String,
    pub bundled_config: Vec<String>,
    pub components: Vec<BundledComponentEntry>,
}

/// Cached quick-verify file stamps persisted in SQLite settings (`bundled_verify_cache_v1:<comp>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundledVerifyCacheRecord {
    pub build_id: String,
    pub install_path_sha256: String,
    pub version: String,
    pub file_stamps: BTreeMap<String, BundledFileStamp>,
    pub verified_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundledFileStamp {
    pub size_bytes: u64,
    pub mtime_secs: u64,
    #[serde(default)]
    pub mtime_nanos: u32,
}

/// Cached one-time capability check result for a bundled component, keyed by `build_id` + hashed install path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundledCapCacheRecord {
    pub build_id: String,
    pub install_path_sha256: String,
    pub version: String,
    pub capability_report: CapabilityReport,
    pub verified_at_secs: u64,
}

static PARSED_EMBEDDED: LazyLock<BundledComponentsManifest> = LazyLock::new(|| {
    serde_json::from_str(EMBEDDED_BUNDLED_MANIFEST_JSON).unwrap_or(BundledComponentsManifest {
        schema: 1,
        build_id: env!("KLYPWISE_BUILD_ID").to_string(),
        bundled_config: Vec::new(),
        components: Vec::new(),
    })
});

static PROCESS_RESOURCE_BASE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Registers the Tauri application resource directory once during app startup.
pub fn register_process_resource_base_dir(dir: PathBuf) {
    let _ = PROCESS_RESOURCE_BASE_DIR.set(dir);
}

/// Resolves the bundled resource root:
/// 1) `KLYPWISE_BUNDLED_RESOURCES_DIR` env override (tests/smoke verification)
/// 2) Registered Tauri resource base dir (`<install_dir>`)
/// 3) Executable directory if `resources/components` or `resources/models` exists nearby.
pub fn resolve_process_resource_base_dir() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("KLYPWISE_BUNDLED_RESOURCES_DIR") {
        let p = PathBuf::from(env_dir);
        if !p.as_os_str().is_empty() && p.is_dir() {
            return Some(p);
        }
    }
    if let Some(reg) = PROCESS_RESOURCE_BASE_DIR.get() {
        if reg.is_dir() {
            return Some(reg.clone());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let res = parent.join("resources");
            if res.join("components").is_dir() || res.join("models").is_dir() {
                return Some(parent.to_path_buf());
            }
        }
    }
    None
}

/// Returns the compile-time embedded bundled components manifest.
pub fn embedded_bundled_manifest() -> &'static BundledComponentsManifest {
    &PARSED_EMBEDDED
}

pub fn auto_component_update_check_enabled(store: &crate::store::LocalStore) -> bool {
    if let Ok(Some(v)) = store.get_setting("auto_component_update_check") {
        let trimmed = v.trim();
        if trimmed == "true" {
            return true;
        }
        if trimmed == "false" {
            return false;
        }
    }
    AUTO_COMPONENT_UPDATE_CHECK
}

/// Computes a non-PII SHA-256 digest of a canonical install directory path for SQLite cache keying.
pub fn hash_install_path(install_dir: &Path) -> String {
    let norm = install_dir
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    hex::encode(Sha256::digest(norm.as_bytes()))
}

pub fn parse_bundled_config_list(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub fn file_mtime_stamp(path: &Path) -> (u64, u32) {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0))
}

pub fn load_verify_cache(
    store: &crate::store::LocalStore,
    component: &str,
) -> Option<BundledVerifyCacheRecord> {
    let key = format!("bundled_verify_cache_v1:{}", component);
    store
        .get_setting(&key)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<BundledVerifyCacheRecord>(&raw).ok())
}

pub fn save_verify_cache(
    store: &crate::store::LocalStore,
    component: &str,
    rec: &BundledVerifyCacheRecord,
) {
    let key = format!("bundled_verify_cache_v1:{}", component);
    if let Ok(json) = serde_json::to_string(rec) {
        let _ = store.set_setting(&key, &json);
    }
}

pub fn load_cap_cache(
    store: &crate::store::LocalStore,
    component: &str,
) -> Option<BundledCapCacheRecord> {
    let key = format!("bundled_cap_cache_v1:{}", component);
    store
        .get_setting(&key)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<BundledCapCacheRecord>(&raw).ok())
}

pub fn save_cap_cache(
    store: &crate::store::LocalStore,
    component: &str,
    rec: &BundledCapCacheRecord,
) {
    let key = format!("bundled_cap_cache_v1:{}", component);
    if let Ok(json) = serde_json::to_string(rec) {
        let _ = store.set_setting(&key, &json);
    }
}

pub fn clear_component_caches(store: &crate::store::LocalStore, component: &str) {
    let _ = store.delete_setting(&format!("bundled_verify_cache_v1:{}", component));
    let _ = store.delete_setting(&format!("bundled_cap_cache_v1:{}", component));
}

pub fn resolve_bundled_entry_exe(
    resource_base_dir: &Path,
    entry: &BundledComponentEntry,
    exe: &str,
) -> PathBuf {
    let base_dir = resolve_bundled_entry_dir(resource_base_dir, entry);
    let direct = base_dir.join(exe);
    if direct.is_file() {
        return direct;
    }
    if entry.component == "whisper-cli" && exe.eq_ignore_ascii_case("whisper-cli.exe") {
        let nested = base_dir.join("Release").join(exe);
        if nested.is_file() {
            return nested;
        }
    }
    direct
}

pub fn compute_sha256_and_size(path: &Path) -> Result<(String, u64), std::io::Error> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total: u64 = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn collect_relative_files_sorted(
    root: &Path,
    sub: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), std::io::Error> {
    if !sub.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(sub)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let p = entry.path();
        if p.is_dir() {
            collect_relative_files_sorted(root, &p, out)?;
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    Ok(())
}

/// Deterministically scans `resources_root` (`components/<comp>/<ver>/...` and `models/<file>`)
/// producing the exact `BundledComponentsManifest` shape emitted by `build.rs`.
pub fn scan_bundled_resources_tree(
    resources_root: &Path,
    build_id: &str,
    configured_components: &[String],
) -> Result<BundledComponentsManifest, std::io::Error> {
    let mut entries: Vec<BundledComponentEntry> = Vec::new();
    let configured_set: std::collections::HashSet<&str> =
        configured_components.iter().map(String::as_str).collect();

    let comps_dir = resources_root.join("components");
    if comps_dir.is_dir() {
        let mut comp_dirs: Vec<_> = fs::read_dir(&comps_dir)?.filter_map(Result::ok).collect();
        comp_dirs.sort_by_key(|e| e.file_name());
        for comp_entry in comp_dirs {
            if !comp_entry.path().is_dir() {
                continue;
            }
            let comp_name = comp_entry.file_name().to_string_lossy().to_string();
            if !configured_set.is_empty() && !configured_set.contains(comp_name.as_str()) {
                continue;
            }
            let mut ver_dirs: Vec<_> = fs::read_dir(comp_entry.path())?
                .filter_map(Result::ok)
                .collect();
            ver_dirs.sort_by_key(|e| e.file_name());
            for ver_entry in ver_dirs {
                let ver_path = ver_entry.path();
                if !ver_path.is_dir() {
                    continue;
                }
                let version = ver_entry.file_name().to_string_lossy().to_string();
                let mut rel_files = Vec::new();
                collect_relative_files_sorted(&ver_path, &ver_path, &mut rel_files)?;
                rel_files.sort();
                let mut files = Vec::new();
                let mut total_size = 0u64;
                for rel in rel_files {
                    let abs = ver_path.join(&rel);
                    let (sha256, size_bytes) = compute_sha256_and_size(&abs)?;
                    let rel_posix = rel.to_string_lossy().replace('\\', "/");
                    total_size = total_size.saturating_add(size_bytes);
                    files.push(BundledFileEntry {
                        path: rel_posix,
                        sha256,
                        size_bytes,
                    });
                }
                if !files.is_empty() {
                    entries.push(BundledComponentEntry {
                        component: comp_name.clone(),
                        version: version.clone(),
                        kind: "bin".to_string(),
                        rel_root: format!("resources/components/{}/{}", comp_name, version),
                        files,
                        total_size_bytes: total_size,
                    });
                }
            }
        }
    }

    let models_dir = resources_root.join("models");
    if models_dir.is_dir() {
        let mut model_files: Vec<_> = fs::read_dir(&models_dir)?.filter_map(Result::ok).collect();
        model_files.sort_by_key(|e| e.file_name());
        for m_entry in model_files {
            let m_path = m_entry.path();
            if !m_path.is_file() {
                continue;
            }
            let fname = m_entry.file_name().to_string_lossy().to_string();
            if fname.starts_with('.') || !fname.ends_with(".bin") {
                continue;
            }
            if !configured_set.is_empty() && !configured_set.contains(fname.as_str()) {
                continue;
            }
            let (sha256, size_bytes) = compute_sha256_and_size(&m_path)?;
            let version = format!(
                "{}-{}",
                fname.trim_end_matches(".bin"),
                &sha256[..8.min(sha256.len())]
            );
            entries.push(BundledComponentEntry {
                component: fname.clone(),
                version,
                kind: "model".to_string(),
                rel_root: "resources/models".to_string(),
                files: vec![BundledFileEntry {
                    path: fname,
                    sha256,
                    size_bytes,
                }],
                total_size_bytes: size_bytes,
            });
        }
    }

    entries.sort_by(|a, b| {
        a.component
            .cmp(&b.component)
            .then(a.version.cmp(&b.version))
    });

    Ok(BundledComponentsManifest {
        schema: 1,
        build_id: build_id.to_string(),
        bundled_config: configured_components.to_vec(),
        components: entries,
    })
}

/// Resolves the directory containing a bundled entry (`<resource_base>/resources/components/...` or `models`).
pub fn resolve_bundled_entry_dir(
    resource_base_dir: &Path,
    entry: &BundledComponentEntry,
) -> PathBuf {
    resource_base_dir.join(Path::new(&entry.rel_root.replace('/', "\\")))
}

/// Verifies a bundled seed entry against `entry.files`:
/// - `quick` (`full_hash == false`): existence + size + optional cached mtime check against `(build_id, install_path_sha256)`; if any mtime mismatches cached stamp or no cache exists, falls back to full SHA-256 verification before updating the cache.
/// - `full` (`full_hash == true`): checks existence, exact size, and full streaming SHA-256 of every file.
pub fn verify_bundled_entry(
    resource_base_dir: &Path,
    entry: &BundledComponentEntry,
    full_hash: bool,
    cached: Option<&BundledVerifyCacheRecord>,
    build_id: &str,
    install_path_sha256: &str,
) -> Result<(bool, BTreeMap<String, BundledFileStamp>), String> {
    if entry.files.is_empty() {
        return Err(format!(
            "Bundled entry '{}' has no file records",
            entry.component
        ));
    }

    let base_dir = resolve_bundled_entry_dir(resource_base_dir, entry);
    if !base_dir.is_dir() {
        return Err(format!(
            "Bundled resource directory missing for '{}': {}",
            entry.component,
            base_dir.display()
        ));
    }

    let cache_hit = !full_hash
        && cached.is_some_and(|c| {
            c.build_id == build_id
                && c.install_path_sha256 == install_path_sha256
                && c.version == entry.version
                && c.file_stamps.len() == entry.files.len()
        });

    let mut need_full_hash = full_hash || !cache_hit;
    let mut new_stamps: BTreeMap<String, BundledFileStamp> = BTreeMap::new();
    let cached_map: HashMap<&str, &BundledFileStamp> = cached
        .map(|c| c.file_stamps.iter().map(|(k, v)| (k.as_str(), v)).collect())
        .unwrap_or_default();

    for f in &entry.files {
        let p = base_dir.join(Path::new(&f.path.replace('/', "\\")));
        let meta = fs::metadata(&p).map_err(|_| {
            format!(
                "Bundled file missing for '{}': '{}' (antivirus may have removed or quarantined it)",
                entry.component, f.path
            )
        })?;
        if !meta.is_file() {
            return Err(format!("Expected bundled file at '{}'", p.display()));
        }
        if meta.len() != f.size_bytes {
            return Err(format!(
                "Bundled file '{}' size mismatch (expected {}, got {})",
                f.path,
                f.size_bytes,
                meta.len()
            ));
        }
        let (mtime_secs, mtime_nanos) = file_mtime_stamp(&p);
        if cache_hit {
            match cached_map.get(f.path.as_str()) {
                Some(stamp)
                    if stamp.size_bytes == meta.len()
                        && stamp.mtime_secs == mtime_secs
                        && stamp.mtime_nanos == mtime_nanos => {}
                _ => {
                    need_full_hash = true;
                }
            }
        }
        new_stamps.insert(
            f.path.clone(),
            BundledFileStamp {
                size_bytes: meta.len(),
                mtime_secs,
                mtime_nanos,
            },
        );
    }

    if need_full_hash {
        for f in &entry.files {
            let p = base_dir.join(Path::new(&f.path.replace('/', "\\")));
            let (sha, sz) = compute_sha256_and_size(&p)
                .map_err(|e| format!("Failed hashing bundled '{}': {}", f.path, e))?;
            if sz != f.size_bytes || !sha.eq_ignore_ascii_case(&f.sha256) {
                return Err(format!(
                    "Bundled file '{}' SHA-256 mismatch (expected {}, got {})",
                    f.path, f.sha256, sha
                ));
            }
        }
    }

    Ok((need_full_hash, new_stamps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_embedded_bundled_manifest_matches_resources_tree() {
        let embedded = embedded_bundled_manifest();
        assert_eq!(embedded.schema, 1);

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let resources_dir = manifest_dir.join("resources");
        let configured = parse_bundled_config_list(BUILT_BUNDLED_COMPONENTS_CSV);
        let live_scan =
            scan_bundled_resources_tree(&resources_dir, &embedded.build_id, &configured).unwrap();

        assert_eq!(
            embedded.components, live_scan.components,
            "Embedded bundled-components.json must match live src-tauri/resources/ tree"
        );
    }

    #[test]
    fn test_verify_bundled_entry_quick_cache_and_tamper_detection() {
        let tmp = tempfile::TempDir::new().unwrap();
        let res_root = tmp.path().join("resources");
        let tool_dir = res_root.join("components").join("qjs").join("v0.18.0");
        fs::create_dir_all(&tool_dir).unwrap();
        let qjs_path = tool_dir.join("qjs.exe");
        fs::write(&qjs_path, b"valid-qjs-binary-payload").unwrap();

        let configured = vec!["qjs".to_string()];
        let scanned = scan_bundled_resources_tree(&res_root, "build-test", &configured).unwrap();
        assert_eq!(scanned.components.len(), 1);
        let entry = &scanned.components[0];
        let install_hash = hash_install_path(tmp.path());

        // First quick check runs full hash (cold cache) and populates stamps
        let (did_full, stamps) =
            verify_bundled_entry(tmp.path(), entry, false, None, "build-test", &install_hash)
                .unwrap();
        assert!(did_full);

        let cache_rec = BundledVerifyCacheRecord {
            build_id: "build-test".to_string(),
            install_path_sha256: install_hash.clone(),
            version: entry.version.clone(),
            file_stamps: stamps,
            verified_at_secs: 1_700_000_000,
        };

        // Warm quick check skips full hash when size + mtime + build_id + path match
        let (did_full_warm, _) = verify_bundled_entry(
            tmp.path(),
            entry,
            false,
            Some(&cache_rec),
            "build-test",
            &install_hash,
        )
        .unwrap();
        assert!(!did_full_warm);

        // Tamper 1 byte of equal length -> detected under full hash (or mtime invalidation / Repair)
        let mut tampered = b"Xalid-qjs-binary-payload".to_vec();
        assert_eq!(tampered.len(), b"valid-qjs-binary-payload".len());
        fs::write(&qjs_path, &tampered).unwrap();
        let err = verify_bundled_entry(
            tmp.path(),
            entry,
            true,
            Some(&cache_rec),
            "build-test",
            &install_hash,
        )
        .unwrap_err();
        assert!(err.contains("SHA-256 mismatch"));

        // Truncate/size mismatch -> immediately caught even with warm quick check
        tampered.pop();
        fs::write(&qjs_path, &tampered).unwrap();
        let err_sz = verify_bundled_entry(
            tmp.path(),
            entry,
            false,
            Some(&cache_rec),
            "build-test",
            &install_hash,
        )
        .unwrap_err();
        assert!(err_sz.contains("size mismatch"));
    }
}
