//! Links native `libopus` into `botseat-mobile-ffi`:
//! - On host targets (macOS/Linux): uses `pkg-config --libs opus` (same as `botseat-server`).
//! - On mobile cross-targets (iOS/Android): links static `libopus.a` from `BOTSEAT_OPUS_LIB_DIR`
//!   when provided; otherwise emits a build warning without fabricating a fake codec.

use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=BOTSEAT_OPUS_LIB_DIR");
    println!("cargo:rustc-check-cfg=cfg(botseat_native_libopus)");

    if let Ok(lib_dir) = env::var("BOTSEAT_OPUS_LIB_DIR") {
        let trimmed = lib_dir.trim();
        if !trimmed.is_empty() {
            println!("cargo:rustc-link-search=native={trimmed}");
            println!("cargo:rustc-link-lib=static=opus");
            println!("cargo:rustc-cfg=botseat_native_libopus");
            return;
        }
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(target_os.as_str(), "ios" | "android") {
        println!(
            "cargo:warning=BOTSEAT_OPUS_LIB_DIR is not set for target_os={target_os}; \
             native libopus codec will report voice_codec_unavailable at runtime until static libopus.a is supplied."
        );
        return;
    }

    let Ok(output) = Command::new("pkg-config").args(["--libs", "opus"]).output() else {
        println!("cargo:warning=pkg-config not found; libopus unavailable for botseat-mobile-ffi");
        return;
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        println!("cargo:warning=pkg-config --libs opus failed: {stderr}");
        return;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut found = false;
    for token in stdout.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if let Some(lib) = token.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
            if lib == "opus" {
                found = true;
            }
        }
    }
    if found {
        println!("cargo:rustc-cfg=botseat_native_libopus");
    }
}
