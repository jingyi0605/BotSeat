//! Require system `libopus` via `pkg-config` so `botseat-server` always links real native `libopus`
//! (macOS Homebrew `opus` / Alpine `opus-dev` / Debian `libopus-dev`). Fails hard if missing.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");

    let output = Command::new("pkg-config")
        .args(["--libs", "opus"])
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
    for token in stdout.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if let Some(lib) = token.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
            if lib == "opus" {
                found_lib = true;
            }
        }
    }

    if !found_lib {
        panic!(
            "Native `libopus` was not emitted by `pkg-config --libs opus` (stdout: `{stdout}`). \
             Silent fallback is forbidden."
        );
    }
}
