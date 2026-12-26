//! Pinned `AsamK/signal-cli v0.14.10` runtime asset descriptors, host compatibility checks,
//! and launch command resolution (`Spec 010.7`).
//!
//! - Detects musl/Alpine Linux hosts lacking a system glibc dynamic linker BEFORE attempting the
//!   ~198 MB runtime download and fails fast with `signal_glibc_required`.
//! - Uses `ManagedRuntimeCache` for mandatory HTTPS + exact size + SHA-256 verification of the
//!   unmodified upstream `signal-cli`, Eclipse Temurin JRE 25, and optional Linux `libsignal_jni.so`.
//! - Supports explicit `SIGNAL_CLI_PATH` overrides for tests and custom environments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use botseat_core::CoreError;
use serde::Deserialize;

use crate::manifest::RuntimeAssetPin;
use crate::package_cache::ManagedRuntimeCache;

const RELEASE_JSON: &str = include_str!("../../../plugins/signal/release.json");

pub const RECOMMENDED_SIGNAL_CLI_VERSION: &str = "0.14.10";
pub const SIGNAL_GLIBC_REQUIRED_CODE: &str = "signal_glibc_required";

const GLIBC_LD_PATHS_X64: &[&str] = &[
    "/lib64/ld-linux-x86-64.so.2",
    "/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
];
const GLIBC_LD_PATHS_ARM64: &[&str] = &[
    "/lib/ld-linux-aarch64.so.1",
    "/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignalReleaseManifest {
    runtime_version: String,
    assets: Vec<RuntimeAssetPin>,
}

static SIGNAL_RELEASE: LazyLock<SignalReleaseManifest> = LazyLock::new(|| {
    serde_json::from_str(RELEASE_JSON).expect("embedded signal release.json must be valid")
});

/// Return the pinned upstream `signal-cli` version string (`0.14.10`).
pub fn recommended_signal_cli_version() -> &'static str {
    &SIGNAL_RELEASE.runtime_version
}

/// Return the pinned `RuntimeAssetPin` list declared on the built-in `signal` plugin manifest.
pub fn signal_runtime_assets() -> Vec<RuntimeAssetPin> {
    SIGNAL_RELEASE.assets.clone()
}

/// Pure platform compatibility check: returns true on Linux x86_64/aarch64 when no system glibc
/// dynamic linker exists (for example, the default `alpine:3.21` musl worker image).
pub fn is_musl_without_glibc_for(os: &str, arch: &str, system_glibc_ld_exists: bool) -> bool {
    os == "linux" && matches!(arch, "x86_64" | "aarch64") && !system_glibc_ld_exists
}

/// Inspect the current host OS and dynamic linker paths to detect musl Linux without glibc.
pub fn is_musl_without_glibc() -> bool {
    let ld_paths: &[&str] = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => GLIBC_LD_PATHS_X64,
        ("linux", "aarch64") => GLIBC_LD_PATHS_ARM64,
        _ => return false,
    };
    let exists = ld_paths.iter().any(|p| Path::new(p).exists());
    is_musl_without_glibc_for(std::env::consts::OS, std::env::consts::ARCH, exists)
}

fn signal_glibc_required_error() -> CoreError {
    CoreError::unavailable(
        SIGNAL_GLIBC_REQUIRED_CODE,
        "Signal's pinned Temurin JRE and libsignal runtime require a glibc Linux host or macOS arm64. This Alpine/musl container lacks a system glibc loader; run BotSeat on a glibc Linux host or macOS arm64, or configure a compatible SIGNAL_CLI_PATH.",
    )
}

fn lookup_signal_env_value(
    key: &str,
    spec_env: Option<&BTreeMap<String, String>>,
    host_env: &BTreeMap<String, String>,
) -> Option<String> {
    spec_env
        .and_then(|m| m.get(key))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            host_env
                .get(key)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned)
}

fn validate_signal_cli_executable_path(path: &Path) -> Result<(), CoreError> {
    if !path.is_absolute() {
        return Err(CoreError::validation(
            "signal_cli_path_invalid",
            "SIGNAL_CLI_PATH must be an absolute path to an executable.",
        ));
    }
    let meta = std::fs::metadata(path).map_err(|err| {
        CoreError::validation(
            "signal_cli_path_invalid",
            format!(
                "SIGNAL_CLI_PATH '{}' does not exist or is inaccessible: {err}",
                path.display()
            ),
        )
    })?;
    if !meta.is_file() {
        return Err(CoreError::validation(
            "signal_cli_path_invalid",
            format!(
                "SIGNAL_CLI_PATH '{}' must point to a regular executable file, not a directory.",
                path.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(CoreError::validation(
                "signal_cli_path_invalid",
                format!(
                    "SIGNAL_CLI_PATH '{}' is not executable (missing execute permission).",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Extract a non-empty `SIGNAL_CLI_PATH` escape-hatch override (plus optional `JAVA_HOME`) from
/// trusted server-injected `spec_env` or operator `host_env` (NEVER from user-writable
/// `conn.config`).
///
/// Returning `Ok(Some(overrides))` tells callers to skip both the musl/glibc host gate and the
/// ~198 MB managed runtime download, and inject those entries into child `spec.env` so they
/// survive `PersistentConnectorSupervisor`'s `env_clear()`.
pub fn resolve_signal_cli_override_env(
    spec_env: Option<&BTreeMap<String, String>>,
    host_env: &BTreeMap<String, String>,
) -> Result<Option<BTreeMap<String, String>>, CoreError> {
    let Some(cli_path) = lookup_signal_env_value("SIGNAL_CLI_PATH", spec_env, host_env) else {
        return Ok(None);
    };
    validate_signal_cli_executable_path(Path::new(&cli_path))?;
    let mut out = BTreeMap::new();
    out.insert("SIGNAL_CLI_PATH".to_owned(), cli_path);
    if let Some(java_home) = lookup_signal_env_value("JAVA_HOME", spec_env, host_env) {
        out.insert("JAVA_HOME".to_owned(), java_home);
    }
    Ok(Some(out))
}

/// Fail fast with `signal_glibc_required` BEFORE downloading ~198 MB of glibc runtime assets
/// when running inside a musl Linux container without a custom `SIGNAL_CLI_PATH`.
pub fn ensure_signal_host_compatible(env_map: &BTreeMap<String, String>) -> Result<(), CoreError> {
    if env_map
        .get("SIGNAL_CLI_PATH")
        .map(|s| s.trim())
        .is_some_and(|s| !s.is_empty())
    {
        return Ok(());
    }
    if is_musl_without_glibc() {
        return Err(signal_glibc_required_error());
    }
    Ok(())
}

/// Shared Server/Worker resolver for Signal's runtime environment:
/// 1. When `SIGNAL_CLI_PATH` is set (in trusted `spec_env` or operator `host_env`), validates
///    that it points to an existing executable file, skips the musl/glibc check AND skips
///    `ManagedRuntimeCache::resolve`, returning `SIGNAL_CLI_PATH` (+ optional `JAVA_HOME`) so it
///    survives `env_clear()`.
/// 2. Otherwise checks `host_is_musl_without_glibc` and fails fast with `signal_glibc_required`.
/// 3. Unless `skip_ephemeral_https_download` is set (PG17 test harness), resolves pinned assets
///    via `ManagedRuntimeCache`.
pub async fn resolve_signal_managed_runtime_env_with_host_check(
    plugin_state_root: &Path,
    runtime_assets: &[RuntimeAssetPin],
    spec_env: Option<&BTreeMap<String, String>>,
    host_env: &BTreeMap<String, String>,
    host_is_musl_without_glibc: bool,
    skip_ephemeral_https_download: bool,
) -> Result<BTreeMap<String, String>, CoreError> {
    if let Some(overrides) = resolve_signal_cli_override_env(spec_env, host_env)? {
        return Ok(overrides);
    }
    if host_is_musl_without_glibc {
        return Err(signal_glibc_required_error());
    }
    if skip_ephemeral_https_download {
        return Ok(BTreeMap::new());
    }
    let cache = ManagedRuntimeCache::from_state_root(plugin_state_root);
    cache.resolve(runtime_assets).await
}

/// Production entry point using the live host's `is_musl_without_glibc()` probe.
pub async fn resolve_signal_managed_runtime_env(
    plugin_state_root: &Path,
    runtime_assets: &[RuntimeAssetPin],
    spec_env: Option<&BTreeMap<String, String>>,
    skip_ephemeral_https_download: bool,
) -> Result<BTreeMap<String, String>, CoreError> {
    let host_env: BTreeMap<String, String> = std::env::vars().collect();
    resolve_signal_managed_runtime_env_with_host_check(
        plugin_state_root,
        runtime_assets,
        spec_env,
        &host_env,
        is_musl_without_glibc(),
        skip_ephemeral_https_download,
    )
    .await
}

/// Concrete launch specification for spawning `signal-cli jsonRpc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalLaunchSpec {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Resolve how to execute `signal-cli` from environment variables or on-demand `ManagedRuntimeCache`.
///
/// Priority:
/// 1. Explicit `SIGNAL_CLI_PATH` (must be an absolute path; used by tests and custom installs).
/// 2. Host glibc check (`ensure_signal_host_compatible`) BEFORE downloading ~198 MB assets.
/// 3. Pre-resolved `BOTSEAT_RUNTIME_SIGNAL_CLI` (+ optional `BOTSEAT_RUNTIME_JAVA` / `BOTSEAT_RUNTIME_LIBSIGNAL`).
/// 4. On-demand download & SHA-256 verification via `ManagedRuntimeCache::from_state_root(state_root)`.
pub async fn resolve_signal_launch_spec(
    env_map: &BTreeMap<String, String>,
    plugin_state_root: &Path,
) -> Result<SignalLaunchSpec, CoreError> {
    if let Some(custom) = env_map
        .get("SIGNAL_CLI_PATH")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(custom);
        validate_signal_cli_executable_path(&path)?;
        let mut child_env = BTreeMap::new();
        if let Some(jh) = env_map
            .get("JAVA_HOME")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            child_env.insert("JAVA_HOME".to_owned(), jh.to_owned());
        }
        if let Some(lib_path) = env_map
            .get("BOTSEAT_RUNTIME_LIBSIGNAL")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            && let Some(parent) = Path::new(lib_path).parent()
        {
            child_env.insert(
                "JAVA_OPTS".to_owned(),
                format!("-Djava.library.path={}", parent.display()),
            );
        }
        return Ok(SignalLaunchSpec {
            program: path,
            prefix_args: Vec::new(),
            env: child_env,
        });
    }

    ensure_signal_host_compatible(env_map)?;

    let mut signal_cli_path = env_map
        .get("BOTSEAT_RUNTIME_SIGNAL_CLI")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let mut java_path = env_map
        .get("BOTSEAT_RUNTIME_JAVA")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let mut libsignal_path = env_map
        .get("BOTSEAT_RUNTIME_LIBSIGNAL")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if signal_cli_path.is_none() {
        let cache = ManagedRuntimeCache::from_state_root(plugin_state_root);
        let resolved = cache.resolve(&signal_runtime_assets()).await?;
        signal_cli_path = resolved.get("BOTSEAT_RUNTIME_SIGNAL_CLI").cloned();
        if java_path.is_none() {
            java_path = resolved.get("BOTSEAT_RUNTIME_JAVA").cloned();
        }
        if libsignal_path.is_none() {
            libsignal_path = resolved.get("BOTSEAT_RUNTIME_LIBSIGNAL").cloned();
        }
    }

    let Some(cli_str) = signal_cli_path else {
        return Err(CoreError::unavailable(
            "signal_runtime_missing",
            "Signal managed runtime is not installed yet. Reconnect from plugin settings.",
        ));
    };
    let cli_path = PathBuf::from(&cli_str);
    if !cli_path.is_absolute() {
        return Err(CoreError::validation(
            "signal_cli_path_invalid",
            "Resolved signal-cli executable path must be absolute.",
        ));
    }

    build_launch_spec_from_paths(
        &cli_path,
        java_path.as_deref().map(Path::new),
        libsignal_path.as_deref().map(Path::new),
        env_map.get("JAVA_HOME").map(String::as_str),
    )
}

pub(crate) fn build_launch_spec_from_paths(
    cli_path: &Path,
    java_path: Option<&Path>,
    libsignal_path: Option<&Path>,
    explicit_java_home: Option<&str>,
) -> Result<SignalLaunchSpec, CoreError> {
    let mut child_env = BTreeMap::new();
    let lib_dir = cli_path
        .parent()
        .and_then(Path::parent)
        .map(|home| home.join("lib"));

    if let Some(java_bin) = java_path {
        if !java_bin.is_absolute() {
            return Err(CoreError::validation(
                "signal_java_path_invalid",
                "Resolved Java executable path must be absolute.",
            ));
        }
        if let Some(java_home) = java_bin.parent().and_then(Path::parent) {
            child_env.insert("JAVA_HOME".to_owned(), java_home.display().to_string());
        }
        if let Some(ref jars_dir) = lib_dir
            && jars_dir.is_dir()
        {
            let mut prefix_args = vec!["--enable-native-access=ALL-UNNAMED".to_owned()];
            if let Some(lib_so) = libsignal_path
                && let Some(parent) = lib_so.parent()
            {
                prefix_args.push(format!("-Djava.library.path={}", parent.display()));
            }
            prefix_args.push("-classpath".to_owned());
            prefix_args.push(format!("{}/*", jars_dir.display()));
            prefix_args.push("org.asamk.signal.Main".to_owned());
            return Ok(SignalLaunchSpec {
                program: java_bin.to_path_buf(),
                prefix_args,
                env: child_env,
            });
        }
    } else if let Some(jh) = explicit_java_home.map(str::trim).filter(|s| !s.is_empty()) {
        child_env.insert("JAVA_HOME".to_owned(), jh.to_owned());
    }

    if let Some(lib_so) = libsignal_path
        && let Some(parent) = lib_so.parent()
    {
        child_env.insert(
            "JAVA_OPTS".to_owned(),
            format!("-Djava.library.path={}", parent.display()),
        );
    }

    Ok(SignalLaunchSpec {
        program: cli_path.to_path_buf(),
        prefix_args: Vec::new(),
        env: child_env,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_release_pins_all_expected_assets_with_valid_sha256() {
        assert_eq!(recommended_signal_cli_version(), "0.14.10");
        let assets = signal_runtime_assets();
        let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["SIGNAL_CLI", "JAVA", "LIBSIGNAL"]);
        for asset in &assets {
            assert!(!asset.sources.is_empty());
            for (platform, src) in &asset.sources {
                assert!(
                    src.url.starts_with("https://"),
                    "{} ({platform}) url must be https",
                    asset.name
                );
                assert_eq!(
                    src.sha256.len(),
                    64,
                    "{} ({platform}) sha256 must be 64 hex chars",
                    asset.name
                );
                assert!(src.max_bytes > 0);
            }
        }
        assert!(assets[2].optional);
    }

    #[test]
    fn musl_detection_flags_linux_without_glibc_and_allows_glibc_and_macos() {
        assert!(is_musl_without_glibc_for("linux", "x86_64", false));
        assert!(is_musl_without_glibc_for("linux", "aarch64", false));
        assert!(!is_musl_without_glibc_for("linux", "x86_64", true));
        assert!(!is_musl_without_glibc_for("linux", "aarch64", true));
        assert!(!is_musl_without_glibc_for("macos", "aarch64", false));
    }

    #[tokio::test]
    async fn custom_signal_cli_path_requires_existing_executable_file() {
        let td = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::new();

        // 1. Relative path -> rejected
        env.insert(
            "SIGNAL_CLI_PATH".to_owned(),
            "relative/signal-cli".to_owned(),
        );
        let err = resolve_signal_launch_spec(&env, td.path())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "signal_cli_path_invalid");
        assert_eq!(
            resolve_signal_cli_override_env(None, &env)
                .unwrap_err()
                .code(),
            "signal_cli_path_invalid"
        );

        // 2. Non-existent absolute path -> rejected
        let missing = td.path().join("does-not-exist");
        env.insert("SIGNAL_CLI_PATH".to_owned(), missing.display().to_string());
        let err = resolve_signal_launch_spec(&env, td.path())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "signal_cli_path_invalid");
        assert_eq!(
            resolve_signal_cli_override_env(None, &env)
                .unwrap_err()
                .code(),
            "signal_cli_path_invalid"
        );

        // 3. Directory path -> rejected
        let dir_path = td.path().join("a-dir");
        std::fs::create_dir_all(&dir_path).unwrap();
        env.insert("SIGNAL_CLI_PATH".to_owned(), dir_path.display().to_string());
        let err = resolve_signal_launch_spec(&env, td.path())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "signal_cli_path_invalid");
        assert_eq!(
            resolve_signal_cli_override_env(None, &env)
                .unwrap_err()
                .code(),
            "signal_cli_path_invalid"
        );

        // 4. Existing file without execute permission (Unix) -> rejected
        let non_exec = td.path().join("non-exec-signal-cli");
        std::fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();
            env.insert("SIGNAL_CLI_PATH".to_owned(), non_exec.display().to_string());
            let err = resolve_signal_launch_spec(&env, td.path())
                .await
                .unwrap_err();
            assert_eq!(err.code(), "signal_cli_path_invalid");
            assert_eq!(
                resolve_signal_cli_override_env(None, &env)
                    .unwrap_err()
                    .code(),
                "signal_cli_path_invalid"
            );
        }

        // 5. Existing executable regular file -> accepted
        let exec_bin = td.path().join("exec-signal-cli");
        std::fs::write(&exec_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exec_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        env.insert("SIGNAL_CLI_PATH".to_owned(), exec_bin.display().to_string());
        let overrides = resolve_signal_cli_override_env(None, &env)
            .unwrap()
            .expect("valid executable override must succeed");
        assert_eq!(
            overrides.get("SIGNAL_CLI_PATH").map(String::as_str),
            Some(exec_bin.to_str().unwrap())
        );
        let spec = resolve_signal_launch_spec(&env, td.path()).await.unwrap();
        assert_eq!(spec.program, exec_bin);
        assert!(spec.prefix_args.is_empty());
    }

    #[tokio::test]
    async fn signal_cli_path_escape_hatch_bypasses_musl_and_download_and_survives_env_clear() {
        use std::fs;
        use std::sync::Arc;

        let td = tempfile::tempdir().unwrap();
        let state_root = td.path().join("plugin-state");
        fs::create_dir_all(&state_root).unwrap();

        let fake_cli = td.path().join("fake-musl-signal-cli.py");
        fs::write(
            &fake_cli,
            r#"#!/usr/bin/env python3
import json, os, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    m = req.get("method")
    if m == "version":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.14.10-musl"}}) + "\n")
    elif m == "listAccounts":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":[]}) + "\n")
    else:
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{}}) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let assets = signal_runtime_assets();

        // 1. Simulated musl WITHOUT SIGNAL_CLI_PATH -> fails fast with signal_glibc_required, zero download
        let err = resolve_signal_managed_runtime_env_with_host_check(
            &state_root,
            &assets,
            None,
            &BTreeMap::new(),
            true,
            false,
        )
        .await
        .expect_err("musl without SIGNAL_CLI_PATH must fail with signal_glibc_required");
        assert_eq!(err.code(), SIGNAL_GLIBC_REQUIRED_CODE);
        assert!(
            !state_root.join("_runtime").exists(),
            "musl fail-fast must not download managed runtime assets"
        );

        // 2. Simulated musl WITH host SIGNAL_CLI_PATH + JAVA_HOME -> succeeds, zero download, preserves env
        let mut host_env = BTreeMap::new();
        host_env.insert("SIGNAL_CLI_PATH".to_owned(), fake_cli.display().to_string());
        host_env.insert("JAVA_HOME".to_owned(), "/opt/musl-jre".to_owned());
        let resolved_host = resolve_signal_managed_runtime_env_with_host_check(
            &state_root,
            &assets,
            None,
            &host_env,
            true,
            false,
        )
        .await
        .expect("SIGNAL_CLI_PATH in host env must bypass musl check and runtime download");
        assert_eq!(
            resolved_host.get("SIGNAL_CLI_PATH").map(String::as_str),
            Some(fake_cli.to_str().unwrap())
        );
        assert_eq!(
            resolved_host.get("JAVA_HOME").map(String::as_str),
            Some("/opt/musl-jre")
        );
        assert!(!state_root.join("_runtime").exists());

        // 3. Verify conn.config.values.SIGNAL_CLI_PATH is stripped out of build_persistent_connector_spec
        let signal_manifest = crate::connectors::find_builtin_manifest("signal").unwrap();
        let signal_conn_def = signal_manifest.connections.first();
        let injected_cfg = serde_json::json!({
            "persistentState": true,
            "values": {
                "SIGNAL_CLI_PATH": fake_cli.display().to_string(),
                "JAVA_HOME": "/opt/untrusted-jre"
            }
        });
        let built_spec = crate::mcp_client::build_persistent_connector_spec(
            uuid::Uuid::new_v4(),
            "signal",
            &injected_cfg,
            signal_conn_def,
        )
        .expect("signal persistent spec");
        assert!(
            !built_spec.env.contains_key("SIGNAL_CLI_PATH"),
            "conn.config.values.SIGNAL_CLI_PATH must never enter spec.env"
        );
        assert!(
            !built_spec.env.contains_key("JAVA_HOME"),
            "conn.config.values.JAVA_HOME must never enter spec.env"
        );
        // Without host env, musl check still rejects rather than honouring user-supplied values
        let err_cfg = resolve_signal_managed_runtime_env_with_host_check(
            &state_root,
            &assets,
            Some(&built_spec.env),
            &BTreeMap::new(),
            true,
            false,
        )
        .await
        .expect_err("untrusted conn.config.values must not bypass musl check");
        assert_eq!(err_cfg.code(), SIGNAL_GLIBC_REQUIRED_CODE);
        assert!(!state_root.join("_runtime").exists());

        // 4. Verify injected SIGNAL_CLI_PATH survives supervisor env_clear() when spawning a child
        let echo_mcp = td.path().join("echo-env-mcp.py");
        fs::write(
            &echo_mcp,
            r#"#!/usr/bin/env python3
import json, os, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        res = {"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"env-check","version":"1"}}
    elif m == "tools/call":
        res = {"content":[{"type":"text","text":json.dumps({"signalCliPath": os.environ.get("SIGNAL_CLI_PATH"), "javaHome": os.environ.get("JAVA_HOME")})}],"isError":False}
    else:
        res = {"tools":[]}
    sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":res}) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&echo_mcp, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let sup = Arc::new(
            crate::supervisor::PersistentConnectorSupervisor::new(
                state_root.clone(),
                td.path().join("plugin-media"),
            )
            .expect("supervisor"),
        );
        let spec = botseat_core::plugin_triggers::PersistentConnectorSpec {
            connection_id: "conn-musl-escape-1".to_owned(),
            plugin_key: "signal".to_owned(),
            command: echo_mcp.display().to_string(),
            args: Vec::new(),
            env: resolved_host,
            secret_env: BTreeMap::new(),
            runtime_generation: 1,
            media_root: None,
            persist_auto_start: true,
        };
        // Ensure child launches cleanly through supervisor's env_clear() and receives SIGNAL_CLI_PATH + JAVA_HOME
        let out = sup
            .invoke(&spec, "check", serde_json::json!({}), Some(5_000))
            .await
            .expect("supervised child must start with injected SIGNAL_CLI_PATH");
        let parsed: serde_json::Value =
            serde_json::from_str(out["content"][0]["text"].as_str().expect("text content"))
                .unwrap();
        assert_eq!(
            parsed["signalCliPath"],
            serde_json::json!(fake_cli.display().to_string())
        );
        assert_eq!(parsed["javaHome"], serde_json::json!("/opt/musl-jre"));
        sup.stop("conn-musl-escape-1", "signal").await.unwrap();
    }
}
