//! Unified async launcher and child process handle for OS-native sandboxed commands (`Spec 007.2`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use botseat_core::CoreError;
use botseat_core::os_sandbox::{
    OsSandboxNetworkMode, OsSandboxPolicy, ResolvedSandboxPaths, build_scrubbed_env,
};
use tokio::io::AsyncRead;
use tracing::debug;

use crate::proxy::{OsSandboxNetworkProxy, ProxyHandle};

/// Specification for launching a command inside the OS-native sandbox.
#[derive(Debug, Clone)]
pub struct OsSandboxSpawnSpec {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub extra_env: BTreeMap<String, String>,
    pub policy: OsSandboxPolicy,
}

/// Prepared workspace directories, resolved canonical paths, and scrubbed environment shared by
/// all platform backends.
pub(crate) struct PreparedSandbox {
    pub paths: ResolvedSandboxPaths,
    pub env: BTreeMap<String, String>,
    pub proxy: Option<ProxyHandle>,
}

/// Handle to a running OS-sandboxed process tree with async stdout/stderr pipes and automatic
/// RAII cleanup of temp profiles, proxy handles, and OS job/process groups.
pub struct SandboxedChild {
    pub(crate) stdout: Option<Box<dyn AsyncRead + Unpin + Send>>,
    pub(crate) stderr: Option<Box<dyn AsyncRead + Unpin + Send>>,
    pub(crate) backend: crate::platform::PlatformChild,
    pub(crate) _proxy: Option<ProxyHandle>,
}

impl SandboxedChild {
    pub fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
        self.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
        self.stderr.take()
    }

    /// Wait for the sandboxed root process to exit and return its exit code (if available).
    pub async fn wait(&mut self) -> Result<Option<i32>, CoreError> {
        self.backend.wait().await
    }

    /// Immediately terminate the entire sandboxed process tree (Unix process group / Windows Job).
    pub async fn kill_tree(&mut self) {
        self.backend.kill_tree().await;
    }
}

/// Cross-platform OS-native sandbox launcher.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSandboxLauncher;

impl OsSandboxLauncher {
    pub fn new() -> Self {
        Self
    }

    /// Validate policy, initialize sandbox workspace scratch directories, start the optional local
    /// proxy when requested, and spawn the isolated child process.
    ///
    /// Fail-Closed invariant: NEVER falls back to unrestricted host execution on failure.
    pub async fn spawn(&self, spec: &OsSandboxSpawnSpec) -> Result<SandboxedChild, CoreError> {
        if spec.command.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_shell_command",
                "Shell command must not be empty",
            ));
        }
        spec.policy.validate()?;

        let start_proxy_for_deny_all = cfg!(target_os = "windows");
        let prepared = prepare_sandbox(spec, start_proxy_for_deny_all).await?;

        debug!(
            platform = std::env::consts::OS,
            network_mode = spec.policy.network.mode.as_str(),
            workspace = %prepared.paths.workspace_dir,
            proxy_active = prepared.proxy.is_some(),
            "Spawning process inside OS-native sandbox"
        );

        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::spawn(spec, prepared)
        }
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::spawn(spec, prepared)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::spawn(spec, prepared)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = prepared;
            Err(CoreError::unavailable(
                "os_sandbox_unavailable",
                format!(
                    "OS '{}' does not have a supported OS-native sandbox backend",
                    std::env::consts::OS
                ),
            ))
        }
    }
}

async fn prepare_sandbox(
    spec: &OsSandboxSpawnSpec,
    start_proxy_for_deny_all: bool,
) -> Result<PreparedSandbox, CoreError> {
    let ws_raw = PathBuf::from(spec.policy.workspace_dir.trim());
    std::fs::create_dir_all(&ws_raw).map_err(|e| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!(
                "Failed to create sandbox workspace '{}': {e}",
                ws_raw.display()
            ),
        )
    })?;
    let ws_canon = canonicalize_or_clean(&ws_raw)?;

    // Place `.botseat-tmp` and `.botseat-home` sibling to `workspace/` when inside a bot sandbox
    // container folder, or directly under the workspace root if the caller passed a standalone dir.
    let scratch_parent = ws_canon
        .file_name()
        .is_some_and(|n| n == "workspace")
        .then(|| ws_canon.parent())
        .flatten()
        .unwrap_or(&ws_canon);
    let tmp_dir = scratch_parent.join(".botseat-tmp");
    let home_dir = scratch_parent.join(".botseat-home");
    for d in [&tmp_dir, &home_dir] {
        std::fs::create_dir_all(d).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!(
                    "Failed to create sandbox scratch dir '{}': {e}",
                    d.display()
                ),
            )
        })?;
    }
    let tmp_canon = canonicalize_or_clean(&tmp_dir)?;
    let home_canon = canonicalize_or_clean(&home_dir)?;

    let mut extra_writable = Vec::with_capacity(spec.policy.extra_writable_dirs.len());
    for dir in &spec.policy.extra_writable_dirs {
        let p = PathBuf::from(dir.trim());
        std::fs::create_dir_all(&p).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed to create extra writable dir '{}': {e}", p.display()),
            )
        })?;
        extra_writable.push(path_to_string(&canonicalize_or_clean(&p)?));
    }

    // Expand `~/` deny-read entries against the REAL host user home BEFORE overriding HOME.
    let host_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let mut deny_read_paths = Vec::new();
    for raw in &spec.policy.deny_read_paths {
        let trimmed = raw.trim();
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            let Some(ref hh) = host_home else {
                continue;
            };
            hh.join(rest)
        } else if trimmed == "~" {
            let Some(ref hh) = host_home else {
                continue;
            };
            hh.clone()
        } else {
            PathBuf::from(trimmed)
        };
        let resolved = canonicalize_existing_or_parent(&expanded);
        deny_read_paths.push(path_to_string(&resolved));
    }

    let mut mandatory_deny_write_paths = Vec::new();
    for rel in &spec.policy.mandatory_deny_write_names {
        let trimmed = rel.trim();
        if trimmed.is_empty() {
            continue;
        }
        for base in [&ws_canon, &home_canon] {
            let candidate = base.join(trimmed);
            mandatory_deny_write_paths
                .push(path_to_string(&canonicalize_existing_or_parent(&candidate)));
        }
    }

    let cwd_path = match &spec.cwd {
        Some(c) if !c.as_os_str().is_empty() => {
            if c.is_absolute() {
                canonicalize_existing_or_parent(c)
            } else {
                canonicalize_existing_or_parent(&ws_canon.join(c))
            }
        }
        _ => ws_canon.clone(),
    };

    // Start optional local pure-Rust proxy only when required by policy.
    let proxy =
        OsSandboxNetworkProxy::start_if_needed(&spec.policy.network, start_proxy_for_deny_all)
            .await?;

    let is_windows = cfg!(target_os = "windows");
    let host_env: Vec<(String, String)> = std::env::vars().collect();
    let mut env = build_scrubbed_env(&host_env, &spec.policy.inherit_env_allowlist, is_windows);

    // Redirect user home and temp locations into sandbox scratch directories.
    let tmp_str = path_to_string(&tmp_canon);
    let home_str = path_to_string(&home_canon);
    if is_windows {
        let appdata = home_canon.join("AppData").join("Roaming");
        let local_appdata = home_canon.join("AppData").join("Local");
        let _ = std::fs::create_dir_all(&appdata);
        let _ = std::fs::create_dir_all(&local_appdata);
        env.insert("USERPROFILE".to_owned(), home_str.clone());
        env.insert("HOME".to_owned(), home_str);
        env.insert("TEMP".to_owned(), tmp_str.clone());
        env.insert("TMP".to_owned(), tmp_str);
        env.insert("APPDATA".to_owned(), path_to_string(&appdata));
        env.insert("LOCALAPPDATA".to_owned(), path_to_string(&local_appdata));
    } else {
        let xdg_cfg = home_canon.join(".config");
        let xdg_cache = home_canon.join(".cache");
        let xdg_data = home_canon.join(".local").join("share");
        let _ = std::fs::create_dir_all(&xdg_cfg);
        let _ = std::fs::create_dir_all(&xdg_cache);
        let _ = std::fs::create_dir_all(&xdg_data);
        env.insert("HOME".to_owned(), home_str);
        env.insert("TMPDIR".to_owned(), tmp_str);
        env.insert("XDG_CONFIG_HOME".to_owned(), path_to_string(&xdg_cfg));
        env.insert("XDG_CACHE_HOME".to_owned(), path_to_string(&xdg_cache));
        env.insert("XDG_DATA_HOME".to_owned(), path_to_string(&xdg_data));
    }

    // Apply explicit non-secret caller env overrides, then enforce proxy env on top so caller
    // cannot accidentally override proxy routing.
    for (k, v) in &spec.extra_env {
        env.insert(k.clone(), v.clone());
    }

    if let Some(ref handle) = proxy {
        let http_url = handle.http_proxy_url();
        let socks_url = handle.socks5_proxy_url();
        env.insert("HTTP_PROXY".to_owned(), http_url.clone());
        env.insert("http_proxy".to_owned(), http_url.clone());
        env.insert("HTTPS_PROXY".to_owned(), http_url.clone());
        env.insert("https_proxy".to_owned(), http_url);
        env.insert("ALL_PROXY".to_owned(), socks_url.clone());
        env.insert("all_proxy".to_owned(), socks_url);
        if spec.policy.network.mode == OsSandboxNetworkMode::Allowlist {
            env.insert("NO_PROXY".to_owned(), String::new());
            env.insert("no_proxy".to_owned(), String::new());
        }
    } else if spec.policy.network.mode == OsSandboxNetworkMode::Unrestricted {
        // Ensure zero proxy leakage when unrestricted.
    }

    Ok(PreparedSandbox {
        paths: ResolvedSandboxPaths {
            workspace_dir: path_to_string(&ws_canon),
            sandbox_tmp_dir: path_to_string(&tmp_canon),
            sandbox_home_dir: path_to_string(&home_canon),
            extra_writable_dirs: extra_writable,
            deny_read_paths,
            mandatory_deny_write_paths,
            cwd: path_to_string(&cwd_path),
        },
        env,
        proxy,
    })
}

fn canonicalize_or_clean(path: &Path) -> Result<PathBuf, CoreError> {
    let canon = std::fs::canonicalize(path).map_err(|e| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!("Failed to canonicalize '{}': {e}", path.display()),
        )
    })?;
    Ok(strip_win_verbatim_prefix(canon))
}

fn canonicalize_existing_or_parent(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return strip_win_verbatim_prefix(c);
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(pc) = std::fs::canonicalize(parent)
    {
        return strip_win_verbatim_prefix(pc).join(name);
    }
    path.to_path_buf()
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
