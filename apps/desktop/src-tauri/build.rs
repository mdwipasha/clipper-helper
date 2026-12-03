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
    println!("cargo:rerun-if-env-changed=CLIPPER_MIN_MANIFEST_SEQUENCE");
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());
    let is_release = profile == "release";

    let raw_seq = std::env::var("CLIPPER_MIN_MANIFEST_SEQUENCE").ok();
    let seq: u64 = match raw_seq {
        Some(val) if !val.trim().is_empty() => match val.trim().parse::<u64>() {
            Ok(n) if n >= 1 => n,
            Ok(n) => panic!("CLIPPER_MIN_MANIFEST_SEQUENCE must be >= 1, got {}", n),
            Err(e) => panic!(
                "CLIPPER_MIN_MANIFEST_SEQUENCE must be a positive integer (got '{}'): {}",
                val, e
            ),
        },
        _ => {
            if is_release {
                panic!(
                    "Release builds require CLIPPER_MIN_MANIFEST_SEQUENCE environment variable to be set (>= 1)"
                );
            } else {
                1
            }
        }
    };

    // Valid non-secret placeholder public keys until maintainer replaces them via offline keygen
    let active_pub = read_pubkey_hex(
        "CLIPPER_MANIFEST_ACTIVE_PUB_HEX",
        "aa9af7f3f83b7a4130dd840b45fa762f0e922ee2f8b05d704da089f972900433",
    );
    let next_pub = read_pubkey_hex(
        "CLIPPER_MANIFEST_NEXT_PUB_HEX",
        "461832dd7126377b685c1e46f0b3eee5964afcf3c32bcddfb6060ede7c3c26f3",
    );

    println!("cargo:rustc-env=CLIPPER_MIN_MANIFEST_SEQUENCE={}", seq);
    println!(
        "cargo:rustc-env=CLIPPER_MANIFEST_ACTIVE_PUB_HEX={}",
        active_pub
    );
    println!("cargo:rustc-env=CLIPPER_MANIFEST_NEXT_PUB_HEX={}", next_pub);

    // Release manifest URL (owner config placeholder or explicit URL override)
    println!("cargo:rerun-if-env-changed=CLIPPER_MANIFEST_OWNER");
    println!("cargo:rerun-if-env-changed=CLIPPER_PRODUCTION_MANIFEST_URL");
    let owner = std::env::var("CLIPPER_MANIFEST_OWNER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mdwipasha".to_string());
    let prod_manifest_url = std::env::var("CLIPPER_PRODUCTION_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{}/clipper-helper-releases/releases/download/manifest-beta/manifest.json",
                owner
            )
        });
    println!(
        "cargo:rustc-env=CLIPPER_PRODUCTION_MANIFEST_URL={}",
        prod_manifest_url
    );

    println!("cargo:rerun-if-env-changed=CLIPPER_BETA_GUIDE_URL");
    let beta_guide_url = std::env::var("CLIPPER_BETA_GUIDE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{}/clipper-helper/blob/main/docs/qa/BETA_GUIDE_ID.md",
                owner
            )
        });
    println!("cargo:rustc-env=CLIPPER_BETA_GUIDE_URL={}", beta_guide_url);

    println!("cargo:rerun-if-env-changed=CLIPPER_BUILD_ID");
    println!("cargo:rerun-if-changed=../../../.git/HEAD");
    let build_id = std::env::var("CLIPPER_BUILD_ID")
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
    println!("cargo:rustc-env=CLIPPER_BUILD_ID={}", build_id);

    tauri_build::build();
}
