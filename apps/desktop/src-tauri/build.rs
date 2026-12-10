fn read_pubkey_hex(env_name: &str, default_hex: &str) -> String {
    println!("cargo:rerun-if-env-changed={}", env_name);
    let val = std::env::var(env_name).unwrap_or_else(|_| default_hex.to_string());
    let trimmed = val.trim().to_string();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        panic!("{} must be a 64-char Ed25519 hex public key", env_name);
    }
    trimmed.to_ascii_lowercase()
}

fn main() {
    println!("cargo:rerun-if-env-changed=KLYPWISE_MIN_MANIFEST_SEQUENCE");
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    let is_release = profile == "release";

    let raw_seq = std::env::var("KLYPWISE_MIN_MANIFEST_SEQUENCE").ok();
    let seq: u64 = match raw_seq {
        Some(val) if !val.trim().is_empty() => match val.trim().parse::<u64>() {
            Ok(n) if n >= 1 => n,
            Ok(n) => panic!("KLYPWISE_MIN_MANIFEST_SEQUENCE must be >= 1, got {}", n),
            Err(e) => panic!(
                "KLYPWISE_MIN_MANIFEST_SEQUENCE must be a positive integer (got '{}'): {}",
                val, e
            ),
        },
        _ => {
            if is_release {
                panic!(
                    "Release builds require KLYPWISE_MIN_MANIFEST_SEQUENCE environment variable to be set (>= 1)"
                );
            } else {
                1
            }
        }
    };

    // Valid non-secret placeholder public keys until maintainer replaces them via offline keygen
    let active_pub = read_pubkey_hex(
        "KLYPWISE_MANIFEST_ACTIVE_PUB_HEX",
        "aa9af7f3f83b7a4130dd840b45fa762f0e922ee2f8b05d704da089f972900433",
    );
    let next_pub = read_pubkey_hex(
        "KLYPWISE_MANIFEST_NEXT_PUB_HEX",
        "461832dd7126377b685c1e46f0b3eee5964afcf3c32bcddfb6060ede7c3c26f3",
    );

    println!("cargo:rustc-env=KLYPWISE_MIN_MANIFEST_SEQUENCE={}", seq);
    println!(
        "cargo:rustc-env=KLYPWISE_MANIFEST_ACTIVE_PUB_HEX={}",
        active_pub
    );
    println!(
        "cargo:rustc-env=KLYPWISE_MANIFEST_NEXT_PUB_HEX={}",
        next_pub
    );

    // Release manifest URL (owner config placeholder or explicit URL override)
    println!("cargo:rerun-if-env-changed=KLYPWISE_MANIFEST_OWNER");
    println!("cargo:rerun-if-env-changed=KLYPWISE_PRODUCTION_MANIFEST_URL");
    let owner = std::env::var("KLYPWISE_MANIFEST_OWNER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mdwipasha".to_string());
    let prod_manifest_url = std::env::var("KLYPWISE_PRODUCTION_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{}/klypwise-releases/releases/download/manifest-beta/manifest.json",
                owner
            )
        });
    println!(
        "cargo:rustc-env=KLYPWISE_PRODUCTION_MANIFEST_URL={}",
        prod_manifest_url
    );

    println!("cargo:rerun-if-env-changed=KLYPWISE_BETA_GUIDE_URL");
    let beta_guide_url = std::env::var("KLYPWISE_BETA_GUIDE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{}/klypwise/blob/main/docs/qa/BETA_GUIDE_ID.md",
                owner
            )
        });
    println!("cargo:rustc-env=KLYPWISE_BETA_GUIDE_URL={}", beta_guide_url);

    println!("cargo:rerun-if-env-changed=KLYPWISE_BUILD_ID");
    println!("cargo:rerun-if-changed=../../../.git/HEAD");
    let build_id = std::env::var("KLYPWISE_BUILD_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("git")
                .args(["rev-parse", "--short=10", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "local".to_string());
    println!("cargo:rustc-env=KLYPWISE_BUILD_ID={}", build_id);

    println!("cargo:rerun-if-env-changed=KLYPWISE_BUNDLED_COMPONENTS");
    let bundled_csv = std::env::var("KLYPWISE_BUNDLED_COMPONENTS")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "yt-dlp,qjs,ffmpeg,whisper-cli,ggml-small-q5_1.bin".to_string());
    println!(
        "cargo:rustc-env=KLYPWISE_BUNDLED_COMPONENTS={}",
        bundled_csv
    );

    println!("cargo:rerun-if-env-changed=KLYPWISE_AUTO_COMPONENT_UPDATE_CHECK");
    let auto_update = std::env::var("KLYPWISE_AUTO_COMPONENT_UPDATE_CHECK")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s == "true" || s == "false")
        .unwrap_or_else(|| "false".to_string());
    println!(
        "cargo:rustc-env=KLYPWISE_AUTO_COMPONENT_UPDATE_CHECK={}",
        auto_update
    );

    println!("cargo:rerun-if-changed=resources/components");
    println!("cargo:rerun-if-changed=resources/models");

    emit_bundled_manifest_json(&build_id, &bundled_csv);

    tauri_build::build();
}

#[derive(serde::Serialize)]
struct BuildBundledFileEntry {
    path: String,
    sha256: String,
    size_bytes: u64,
}

#[derive(serde::Serialize)]
struct BuildBundledComponentEntry {
    component: String,
    version: String,
    kind: String,
    rel_root: String,
    files: Vec<BuildBundledFileEntry>,
    total_size_bytes: u64,
}

#[derive(serde::Serialize)]
struct BuildBundledManifest {
    schema: u32,
    build_id: String,
    bundled_config: Vec<String>,
    components: Vec<BuildBundledComponentEntry>,
}

fn build_sha256_and_size(path: &std::path::Path) -> Result<(String, u64), std::io::Error> {
    use sha2::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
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

fn collect_build_files(
    root: &std::path::Path,
    sub: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
) {
    if !sub.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(sub) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let p = entry.path();
        println!("cargo:rerun-if-changed={}", p.display());
        if p.is_dir() {
            collect_build_files(root, &p, out);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

fn emit_bundled_manifest_json(build_id: &str, bundled_csv: &str) {
    let manifest_dir = std::path::PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"),
    );
    let resources_dir = manifest_dir.join("resources");
    let configured: Vec<String> = bundled_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    let configured_set: std::collections::HashSet<&str> =
        configured.iter().map(String::as_str).collect();

    let mut entries: Vec<BuildBundledComponentEntry> = Vec::new();

    let comps_dir = resources_dir.join("components");
    if comps_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&comps_dir) {
            let mut comp_dirs: Vec<_> = rd.filter_map(Result::ok).collect();
            comp_dirs.sort_by_key(|e| e.file_name());
            for comp_entry in comp_dirs {
                if !comp_entry.path().is_dir() {
                    continue;
                }
                let comp_name = comp_entry.file_name().to_string_lossy().to_string();
                if !configured_set.is_empty() && !configured_set.contains(comp_name.as_str()) {
                    continue;
                }
                if let Ok(vrd) = std::fs::read_dir(comp_entry.path()) {
                    let mut ver_dirs: Vec<_> = vrd.filter_map(Result::ok).collect();
                    ver_dirs.sort_by_key(|e| e.file_name());
                    for ver_entry in ver_dirs {
                        let ver_path = ver_entry.path();
                        if !ver_path.is_dir() {
                            continue;
                        }
                        let version = ver_entry.file_name().to_string_lossy().to_string();
                        let mut rel_files = Vec::new();
                        collect_build_files(&ver_path, &ver_path, &mut rel_files);
                        rel_files.sort();
                        let mut files = Vec::new();
                        let mut total_size = 0u64;
                        for rel in rel_files {
                            let abs = ver_path.join(&rel);
                            let (sha256, size_bytes) = build_sha256_and_size(&abs)
                                .unwrap_or_else(|e| panic!("Hash {:?}: {}", abs, e));
                            let rel_posix = rel.to_string_lossy().replace('\\', "/");
                            total_size = total_size.saturating_add(size_bytes);
                            files.push(BuildBundledFileEntry {
                                path: rel_posix,
                                sha256,
                                size_bytes,
                            });
                        }
                        if !files.is_empty() {
                            entries.push(BuildBundledComponentEntry {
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
        }
    }

    let models_dir = resources_dir.join("models");
    if models_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&models_dir) {
            let mut m_entries: Vec<_> = rd.filter_map(Result::ok).collect();
            m_entries.sort_by_key(|e| e.file_name());
            for m_entry in m_entries {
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
                println!("cargo:rerun-if-changed={}", m_path.display());
                let (sha256, size_bytes) = build_sha256_and_size(&m_path)
                    .unwrap_or_else(|e| panic!("Hash {:?}: {}", m_path, e));
                let version = format!(
                    "{}-{}",
                    fname.trim_end_matches(".bin"),
                    &sha256[..8.min(sha256.len())]
                );
                entries.push(BuildBundledComponentEntry {
                    component: fname.clone(),
                    version,
                    kind: "model".to_string(),
                    rel_root: "resources/models".to_string(),
                    files: vec![BuildBundledFileEntry {
                        path: fname,
                        sha256,
                        size_bytes,
                    }],
                    total_size_bytes: size_bytes,
                });
            }
        }
    }

    entries.sort_by(|a, b| {
        a.component
            .cmp(&b.component)
            .then(a.version.cmp(&b.version))
    });

    let manifest = BuildBundledManifest {
        schema: 1,
        build_id: build_id.to_string(),
        bundled_config: configured,
        components: entries,
    };

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR missing"));
    let out_path = out_dir.join("bundled-components.json");
    let json = serde_json::to_string_pretty(&manifest).expect("Serialize bundled manifest");
    std::fs::write(out_path, json).expect("Write bundled-components.json");
}
