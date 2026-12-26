//! Require system `libopus` via `pkg-config` so `botseat-server` always links real native `libopus`
//! (macOS Homebrew `opus` / Alpine `opus-dev` / Debian `libopus-dev`). Fails hard if missing.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=BOTSEAT_OPUS_STATIC");
    println!("cargo:rerun-if-env-changed=BOTSEAT_OPUS_LIB_DIR");

    let static_opus = std::env::var("BOTSEAT_OPUS_STATIC")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));

    if let Ok(lib_dir) = std::env::var("BOTSEAT_OPUS_LIB_DIR") {
        let lib_dir = lib_dir.trim();
        if !lib_dir.is_empty() {
            println!("cargo:rustc-link-search=native={lib_dir}");
            if static_opus {
                println!("cargo:rustc-link-lib=static=opus");
            } else {
                println!("cargo:rustc-link-lib=opus");
            }
            return;
        }
    }

    let mut args = vec!["--libs"];
    if static_opus {
        args.push("--static");
    }
    args.push("opus");

    let output = Command::new("pkg-config")
        .args(&args)
        .output()
        .expect(
            "Failed to run `pkg-config --libs opus`. Native `libopus` is required to build botseat-server \
             (macOS: `brew install opus pkg-config`, Alpine: `apk add opus-dev pkgconfig`, Debian: `apt install libopus-dev pkg-config`).",
        );

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "Native `libopus` (pkg-config package `opus`) is required to build botseat-server, \
             but `pkg-config --libs opus` failed: {stderr}"
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut found_lib = false;
    let mut saw_search_dir = false;
    for token in stdout.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
            saw_search_dir = true;
        } else if let Some(lib) = token.strip_prefix("-l") {
            if lib == "opus" {
                if static_opus {
                    println!("cargo:rustc-link-lib=static=opus");
                } else {
                    println!("cargo:rustc-link-lib=opus");
                }
                found_lib = true;
            } else {
                println!("cargo:rustc-link-lib={lib}");
            }
        }
    }

    // On Debian/Ubuntu, `pkg-config --libs --static opus` strips system `-L/usr/lib/<arch>-linux-gnu`
    // paths by default, which causes rustc to fail locating `libopus.a` for `static=opus`.
    if (!saw_search_dir || static_opus)
        && let Ok(libdir_out) = Command::new("pkg-config")
            .args(["--variable=libdir", "opus"])
            .output()
        && libdir_out.status.success()
    {
        let libdir = String::from_utf8_lossy(&libdir_out.stdout)
            .trim()
            .to_owned();
        if !libdir.is_empty() {
            println!("cargo:rustc-link-search=native={libdir}");
        }
    }

    if !found_lib {
        panic!(
            "Native `libopus` was not emitted by `pkg-config --libs opus` (stdout: `{stdout}`). \
             Silent fallback is forbidden."
        );
    }
}
