//! Pure-Rust OS-native lightweight sandbox driver (`BOTSEAT_SANDBOX_PROVIDER=os-sandbox`, `Spec 007.2`).
//!
//! Runs Bot shell commands and workspace file operations directly inside the host OS sandbox
//! (Windows `CreateRestrictedToken(WRITE_RESTRICTED)` + NTFS workspace ACE + Job Object;
//! macOS `sandbox-exec` Seatbelt; Linux `bubblewrap`), with zero Docker / WSL2 / Node.js overhead.
//!
//! Capabilities:
//! - `exposes_sandbox_tools()` = `true` (`Shell`, `AwaitShell`, `ReadFile`, `WriteFile`, `ListDir`)
//! - `supports_browser()` = `false` (auto-hidden from static catalog; direct calls return `unavailable`)
//! - `supports_screen()` = `false` (auto-hidden from static catalog; direct calls return `unavailable`)

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::os_sandbox::{
    OsSandboxNetworkMode, OsSandboxNetworkPolicy, OsSandboxPolicy, default_deny_read_paths,
};
use botseat_core::sandbox::{
    DEFAULT_AWAIT_SHELL_BLOCK_MS, MAX_AWAIT_SHELL_BLOCK_MS, SandboxAwaitShellRequest,
    SandboxAwaitShellResponse, SandboxExecRequest, SandboxExecResponse, SandboxFsOp,
    SandboxFsResult, SandboxShellCompletion,
};
use botseat_core::space_env::SandboxProviderKind;
use botseat_os_sandbox::{OsSandboxLauncher, OsSandboxSpawnSpec, SandboxedChild, probe_os_sandbox};
use regex::Regex;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

use crate::sandbox::{AgentHomeStore, SandboxExecutionDriver, SandboxInstanceHandle};

const DEFAULT_FOREGROUND_WAIT_MS: u64 = 30_000;
const OUTPUT_LIMIT_BYTES: usize = 256 * 1024;
const COMPLETION_TAIL_CHARS: usize = 4096;

/// Configuration for `OsSandboxDriver`.
#[derive(Debug, Clone)]
pub struct OsSandboxConfig {
    pub workspace_root: PathBuf,
    pub network: OsSandboxNetworkPolicy,
    pub extra_deny_read_paths: Vec<String>,
    pub memory_limit_bytes: Option<u64>,
    pub default_foreground_wait_ms: u64,
}

impl Default for OsSandboxConfig {
    fn default() -> Self {
        Self {
            workspace_root: std::env::temp_dir().join("botseat-os-sandbox"),
            network: OsSandboxNetworkPolicy::default(),
            extra_deny_read_paths: Vec::new(),
            memory_limit_bytes: None,
            default_foreground_wait_ms: DEFAULT_FOREGROUND_WAIT_MS,
        }
    }
}

impl OsSandboxConfig {
    /// Load configuration from canonical `BOTSEAT_OS_SANDBOX_*` environment variables.
    pub fn from_env() -> Self {
        let mut cfg = Self::default();

        if let Ok(root) = std::env::var("BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT")
            && !root.trim().is_empty()
        {
            cfg.workspace_root = PathBuf::from(root.trim());
        } else if let Ok(asset_dir) = std::env::var("BOTSEAT_ASSET_DIR")
            && !asset_dir.trim().is_empty()
            && let Some(parent) = Path::new(asset_dir.trim()).parent()
        {
            cfg.workspace_root = parent.join("os-sandbox");
        }

        if let Ok(mode_raw) = std::env::var("BOTSEAT_OS_SANDBOX_NETWORK_MODE")
            && let Ok(mode) = OsSandboxNetworkMode::parse(&mode_raw)
        {
            cfg.network.mode = mode;
        }

        if let Ok(domains_raw) = std::env::var("BOTSEAT_OS_SANDBOX_ALLOWED_DOMAINS") {
            cfg.network.allowed_domains = domains_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }

        if let Ok(deny_raw) = std::env::var("BOTSEAT_OS_SANDBOX_DENY_READ_PATHS") {
            cfg.extra_deny_read_paths = deny_raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }

        cfg
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellState {
    Running,
    Completed,
    Failed,
    Killed,
}

impl ShellState {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Killed => "killed",
        }
    }

    const fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }
}

struct ShellJobState {
    shell_id: String,
    bot_id: String,
    run_id: Option<String>,
    channel_id: Option<String>,
    command: String,
    state: ShellState,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    combined: Vec<u8>,
    started_at: Instant,
    elapsed_ms: u64,
    backgrounded: bool,
    notified: bool,
    notify: Arc<Notify>,
    killer: Option<tokio::sync::oneshot::Sender<()>>,
}

/// Cross-platform pure-Rust OS-native sandbox driver.
pub struct OsSandboxDriver {
    config: OsSandboxConfig,
    launcher: OsSandboxLauncher,
    shells: Arc<Mutex<HashMap<String, Arc<Mutex<ShellJobState>>>>>,
}

impl OsSandboxDriver {
    pub fn new(config: OsSandboxConfig) -> Self {
        Self {
            config,
            launcher: OsSandboxLauncher::new(),
            shells: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn from_env() -> Self {
        Self::new(OsSandboxConfig::from_env())
    }

    fn bot_root(&self, bot_id: &str) -> Result<PathBuf, CoreError> {
        let clean = bot_id.trim();
        if clean.is_empty() || clean.contains(['/', '\\', '\0']) || clean == "." || clean == ".." {
            return Err(CoreError::validation(
                "invalid_bot_id",
                format!("Invalid bot_id '{bot_id}' for OS sandbox"),
            ));
        }
        Ok(self.config.workspace_root.join(clean))
    }

    fn bot_workspace_dir(&self, bot_id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.bot_root(bot_id)?.join("workspace"))
    }

    fn build_policy(&self, workspace_dir: &Path) -> OsSandboxPolicy {
        let mut deny_read = default_deny_read_paths();
        for extra in &self.config.extra_deny_read_paths {
            if !deny_read.contains(extra) {
                deny_read.push(extra.clone());
            }
        }
        let mut policy =
            OsSandboxPolicy::for_workspace(workspace_dir.to_string_lossy().to_string());
        policy.deny_read_paths = deny_read;
        policy.network = self.config.network.clone();
        policy.memory_limit_bytes = self.config.memory_limit_bytes;
        policy
    }

    fn resolve_cwd(
        &self,
        workspace_dir: &Path,
        raw_cwd: Option<&str>,
    ) -> Result<PathBuf, CoreError> {
        let Some(raw) = raw_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(workspace_dir.to_path_buf());
        };
        safe_join_workspace(workspace_dir, raw)
    }
}

#[async_trait]
impl SandboxExecutionDriver for OsSandboxDriver {
    fn provider_kind(&self) -> SandboxProviderKind {
        SandboxProviderKind::OsSandbox
    }

    fn supports_browser(&self) -> bool {
        false
    }

    fn supports_screen(&self) -> bool {
        false
    }

    async fn health_status(&self) -> String {
        let report = tokio::task::spawn_blocking(probe_os_sandbox).await.ok();
        if report.is_some_and(|r| r.available) {
            "ready".to_owned()
        } else {
            "unavailable".to_owned()
        }
    }

    async fn provision(
        &self,
        bot_id: &str,
        workspace_revision: u64,
    ) -> Result<SandboxInstanceHandle, CoreError> {
        let bot_root = self.bot_root(bot_id)?;
        let ws = bot_root.join("workspace");
        let tmp = bot_root.join(".botseat-tmp");
        let home = bot_root.join(".botseat-home");
        for dir in [&ws, &tmp, &home] {
            std::fs::create_dir_all(dir).map_err(|e| {
                CoreError::unavailable(
                    "os_sandbox_provision_failed",
                    format!(
                        "Failed creating OS sandbox directory '{}': {e}",
                        dir.display()
                    ),
                )
            })?;
        }
        Ok(SandboxInstanceHandle {
            provider_kind: SandboxProviderKind::OsSandbox,
            provider_ref: format!("os-sandbox:{bot_id}"),
            bot_id: bot_id.to_owned(),
            endpoint_url: None,
            workspace_revision,
        })
    }

    async fn wake(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let _ = self
            .provision(&handle.bot_id, handle.workspace_revision)
            .await?;
        Ok(())
    }

    async fn execute_command(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxExecRequest,
    ) -> Result<SandboxExecResponse, CoreError> {
        let ws = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&ws).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed creating workspace '{}': {e}", ws.display()),
            )
        })?;

        let cwd = self.resolve_cwd(&ws, req.cwd.as_deref())?;
        let policy = self.build_policy(&ws);
        let mut extra_env = BTreeMap::new();
        for (k, v) in &req.env {
            if let Ok(valid_key) = botseat_core::chat::validate_process_secret_name(k) {
                extra_env.insert(valid_key, v.clone());
            }
        }
        let spec = OsSandboxSpawnSpec {
            command: req.command.clone(),
            cwd: Some(cwd),
            extra_env,
            policy,
        };

        let mut child = self.launcher.spawn(&spec).await?;
        let stdout_pipe = child.take_stdout();
        let stderr_pipe = child.take_stderr();

        let shell_id = format!("ossh-{}", Uuid::new_v4().simple());
        let notify = Arc::new(Notify::new());
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();

        let job = Arc::new(Mutex::new(ShellJobState {
            shell_id: shell_id.clone(),
            bot_id: handle.bot_id.clone(),
            run_id: req.run_id.clone(),
            channel_id: req.channel_id.clone(),
            command: req
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&req.command)
                .to_owned(),
            state: ShellState::Running,
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            combined: Vec::new(),
            started_at: Instant::now(),
            elapsed_ms: 0,
            backgrounded: false,
            notified: false,
            notify: Arc::clone(&notify),
            killer: Some(kill_tx),
        }));

        self.shells
            .lock()
            .await
            .insert(shell_id.clone(), Arc::clone(&job));

        spawn_shell_supervisor(Arc::clone(&job), child, stdout_pipe, stderr_pipe, kill_rx);

        let fg_wait_ms = req
            .timeout_ms
            .unwrap_or(self.config.default_foreground_wait_ms)
            .clamp(50, 3_600_000);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(fg_wait_ms);

        loop {
            let notified_fut = notify.notified();
            {
                let g = job.lock().await;
                if g.state.is_terminal() {
                    return Ok(SandboxExecResponse {
                        status: g.state.as_str().to_owned(),
                        shell_id: Some(shell_id),
                        exit_code: g.exit_code,
                        stdout: String::from_utf8_lossy(&g.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&g.stderr).into_owned(),
                    });
                }
            }
            if tokio::time::timeout_at(deadline, notified_fut)
                .await
                .is_err()
            {
                let mut g = job.lock().await;
                if g.state.is_terminal() {
                    return Ok(SandboxExecResponse {
                        status: g.state.as_str().to_owned(),
                        shell_id: Some(shell_id),
                        exit_code: g.exit_code,
                        stdout: String::from_utf8_lossy(&g.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&g.stderr).into_owned(),
                    });
                }
                g.backgrounded = true;
                return Ok(SandboxExecResponse {
                    status: "backgrounded".to_owned(),
                    shell_id: Some(shell_id),
                    exit_code: None,
                    stdout: String::from_utf8_lossy(&g.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&g.stderr).into_owned(),
                });
            }
        }
    }

    async fn await_shell(
        &self,
        handle: &SandboxInstanceHandle,
        req: &SandboxAwaitShellRequest,
    ) -> Result<SandboxAwaitShellResponse, CoreError> {
        let job = {
            let map = self.shells.lock().await;
            map.get(&req.shell_id).cloned()
        }
        .ok_or_else(|| {
            CoreError::not_found(
                "shell_not_found",
                format!("Background shell '{}' not found", req.shell_id),
            )
        })?;

        {
            let g = job.lock().await;
            if g.bot_id != handle.bot_id {
                return Err(CoreError::not_found(
                    "shell_not_found",
                    format!("Background shell '{}' not found for this bot", req.shell_id),
                ));
            }
        }

        let compiled_regex = match req
            .pattern
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(pat) => Some(Regex::new(pat).map_err(|e| {
                CoreError::validation(
                    "invalid_regex_pattern",
                    format!("Invalid regex '{pat}': {e}"),
                )
            })?),
            None => None,
        };

        let wait_ms = req
            .block_until_ms
            .unwrap_or(DEFAULT_AWAIT_SHELL_BLOCK_MS)
            .min(MAX_AWAIT_SHELL_BLOCK_MS);
        let wait_started = Instant::now();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);

        loop {
            let notify = {
                let g = job.lock().await;
                let output = String::from_utf8_lossy(&g.combined).into_owned();
                let regex_hit = compiled_regex
                    .as_ref()
                    .and_then(|re| re.find(&output).map(|m| m.as_str().to_owned()));
                if g.state.is_terminal() || regex_hit.is_some() || wait_ms == 0 {
                    let elapsed = if g.state.is_terminal() {
                        g.elapsed_ms
                    } else {
                        g.started_at.elapsed().as_millis() as u64
                    };
                    return Ok(SandboxAwaitShellResponse {
                        shell_id: g.shell_id.clone(),
                        status: g.state.as_str().to_owned(),
                        exit_code: g.exit_code,
                        output,
                        elapsed_ms: elapsed,
                        waited_ms: wait_started.elapsed().as_millis() as u64,
                        pattern_matched: compiled_regex.as_ref().map(|_| regex_hit.is_some()),
                        regex_match: regex_hit,
                        error: None,
                    });
                }
                Arc::clone(&g.notify)
            };

            if tokio::time::timeout_at(deadline, notify.notified())
                .await
                .is_err()
            {
                let g = job.lock().await;
                let output = String::from_utf8_lossy(&g.combined).into_owned();
                let regex_hit = compiled_regex
                    .as_ref()
                    .and_then(|re| re.find(&output).map(|m| m.as_str().to_owned()));
                let elapsed = if g.state.is_terminal() {
                    g.elapsed_ms
                } else {
                    g.started_at.elapsed().as_millis() as u64
                };
                return Ok(SandboxAwaitShellResponse {
                    shell_id: g.shell_id.clone(),
                    status: g.state.as_str().to_owned(),
                    exit_code: g.exit_code,
                    output,
                    elapsed_ms: elapsed,
                    waited_ms: wait_started.elapsed().as_millis() as u64,
                    pattern_matched: compiled_regex.as_ref().map(|_| regex_hit.is_some()),
                    regex_match: regex_hit,
                    error: None,
                });
            }
        }
    }

    async fn poll_shell_completions(
        &self,
        handle: &SandboxInstanceHandle,
    ) -> Result<Vec<SandboxShellCompletion>, CoreError> {
        let jobs: Vec<Arc<Mutex<ShellJobState>>> = {
            let map = self.shells.lock().await;
            map.values().cloned().collect()
        };
        let mut out = Vec::new();
        for job in jobs {
            let g = job.lock().await;
            if g.bot_id == handle.bot_id && g.backgrounded && g.state.is_terminal() && !g.notified {
                let full = String::from_utf8_lossy(&g.combined);
                let tail = tail_chars(&full, COMPLETION_TAIL_CHARS);
                out.push(SandboxShellCompletion {
                    bot_id: g.bot_id.clone(),
                    run_id: g.run_id.clone(),
                    channel_id: g.channel_id.clone(),
                    shell_id: g.shell_id.clone(),
                    command: Some(g.command.clone()),
                    status: g.state.as_str().to_owned(),
                    exit_code: g.exit_code,
                    output_tail: tail,
                    elapsed_ms: g.elapsed_ms,
                });
            }
        }
        Ok(out)
    }

    async fn ack_shell_completions(
        &self,
        handle: &SandboxInstanceHandle,
        shell_ids: &[String],
    ) -> Result<(), CoreError> {
        let jobs: Vec<Arc<Mutex<ShellJobState>>> = {
            let map = self.shells.lock().await;
            shell_ids
                .iter()
                .filter_map(|id| map.get(id).cloned())
                .collect()
        };
        for job in jobs {
            let mut g = job.lock().await;
            if g.bot_id == handle.bot_id {
                g.notified = true;
            }
        }
        Ok(())
    }

    async fn stop_background_shells(
        &self,
        handle: &SandboxInstanceHandle,
        run_ids: &[String],
    ) -> Result<usize, CoreError> {
        let jobs: Vec<Arc<Mutex<ShellJobState>>> = {
            let map = self.shells.lock().await;
            map.values().cloned().collect()
        };
        let mut stopped = 0usize;
        for job in jobs {
            let mut g = job.lock().await;
            if g.bot_id != handle.bot_id || g.state.is_terminal() {
                continue;
            }
            if !run_ids.is_empty()
                && !g
                    .run_id
                    .as_deref()
                    .is_some_and(|r| run_ids.iter().any(|target| target == r))
            {
                continue;
            }
            g.state = ShellState::Killed;
            g.elapsed_ms = g.started_at.elapsed().as_millis() as u64;
            if let Some(tx) = g.killer.take() {
                let _ = tx.send(());
            }
            g.notify.notify_waiters();
            stopped += 1;
        }
        Ok(stopped)
    }

    async fn fs_op(
        &self,
        handle: &SandboxInstanceHandle,
        op: &SandboxFsOp,
    ) -> Result<SandboxFsResult, CoreError> {
        let base = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&base).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed creating workspace '{}': {e}", base.display()),
            )
        })?;
        match op {
            SandboxFsOp::ReadFile { path } => {
                let target = safe_join_workspace(&base, path)?;
                match std::fs::read(&target) {
                    Ok(bytes) => {
                        if bytes.len() <= MAX_AVATAR_BYTES
                            && let Some(fmt) = sniff_avatar_image(&bytes)
                            && fmt.is_raster()
                        {
                            Ok(SandboxFsResult {
                                ok: true,
                                content: None,
                                content_base64: Some(B64.encode(&bytes)),
                                mime_type: Some(fmt.mime_type().to_owned()),
                                entries: Vec::new(),
                                error: None,
                            })
                        } else {
                            match String::from_utf8(bytes) {
                                Ok(content) => Ok(SandboxFsResult {
                                    ok: true,
                                    content: Some(content),
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: None,
                                }),
                                Err(e) => Ok(SandboxFsResult {
                                    ok: false,
                                    content: None,
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: Some(e.to_string()),
                                }),
                            }
                        }
                    }
                    Err(e) => Ok(SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    }),
                }
            }
            SandboxFsOp::WriteFile { path, content } => {
                let target = safe_join_workspace(&base, path)?;
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        CoreError::unavailable("os_sandbox_fs_failed", e.to_string())
                    })?;
                    ensure_within_workspace(&base, parent)?;
                }
                match std::fs::write(&target, content) {
                    Ok(()) => Ok(SandboxFsResult {
                        ok: true,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: None,
                    }),
                    Err(e) => Ok(SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    }),
                }
            }
            SandboxFsOp::ListDir { path } => {
                let target = safe_join_workspace(&base, path)?;
                let mut entries: Vec<String> = std::fs::read_dir(&target)
                    .map_err(|e| CoreError::unavailable("os_sandbox_fs_failed", e.to_string()))?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect();
                entries.sort();
                Ok(SandboxFsResult {
                    ok: true,
                    content: None,
                    content_base64: None,
                    mime_type: None,
                    entries,
                    error: None,
                })
            }
            SandboxFsOp::Mkdir { path } => {
                let target = safe_join_workspace(&base, path)?;
                std::fs::create_dir_all(&target)
                    .map_err(|e| CoreError::unavailable("os_sandbox_fs_failed", e.to_string()))?;
                ensure_within_workspace(&base, &target)?;
                Ok(SandboxFsResult {
                    ok: true,
                    content: None,
                    content_base64: None,
                    mime_type: None,
                    entries: Vec::new(),
                    error: None,
                })
            }
        }
    }

    async fn read_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CoreError> {
        let base = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&base).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed creating workspace '{}': {e}", base.display()),
            )
        })?;
        let target = safe_join_workspace(&base, path)?;
        let meta = tokio::fs::metadata(&target).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::not_found(
                    "file_not_found",
                    format!("File '{path}' does not exist in sandbox workspace"),
                )
            } else {
                CoreError::unavailable(
                    "os_sandbox_fs_failed",
                    format!("Failed reading metadata for '{path}': {e}"),
                )
            }
        })?;
        if !meta.is_file() {
            return Err(CoreError::validation(
                "invalid_sandbox_file",
                format!("Path '{path}' is not a regular file"),
            ));
        }
        if meta.len() > max_bytes {
            return Err(CoreError::validation(
                "file_too_large",
                format!(
                    "File '{path}' ({} bytes) exceeds the {max_bytes} byte limit",
                    meta.len()
                ),
            ));
        }
        let bytes = tokio::fs::read(&target).await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed reading '{path}': {e}"),
            )
        })?;
        if bytes.len() as u64 > max_bytes {
            return Err(CoreError::validation(
                "file_too_large",
                format!("File '{path}' exceeds the {max_bytes} byte limit"),
            ));
        }
        Ok(bytes)
    }

    async fn write_file_bytes(
        &self,
        handle: &SandboxInstanceHandle,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), CoreError> {
        let base = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&base).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed creating workspace '{}': {e}", base.display()),
            )
        })?;
        let target = safe_join_workspace(&base, path)?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| CoreError::unavailable("os_sandbox_fs_failed", e.to_string()))?;
            ensure_within_workspace(&base, parent)?;
        }
        ensure_within_workspace(&base, &target)?;
        tokio::fs::write(&target, bytes).await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed writing '{path}': {e}"),
            )
        })
    }

    async fn browser_call(
        &self,
        _handle: &SandboxInstanceHandle,
        _tool_name: &str,
        _args: &Value,
    ) -> Result<Value, CoreError> {
        Err(CoreError::unavailable(
            "browser_not_supported",
            "Sandbox provider 'os-sandbox' does not provide a managed cloud browser; add a Docker or cloud computer to enable browser automation",
        ))
    }

    async fn export_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        _local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<botseat_core::sandbox::WorkspaceCheckpoint, CoreError> {
        let ws = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&ws).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed preparing workspace: {e}"),
            )
        })?;
        home_store.save_checkpoint(&handle.bot_id, &ws)
    }

    async fn import_workspace(
        &self,
        handle: &SandboxInstanceHandle,
        _local_workspace_dir: &Path,
        home_store: &AgentHomeStore,
    ) -> Result<Option<botseat_core::sandbox::WorkspaceCheckpoint>, CoreError> {
        let ws = self.bot_workspace_dir(&handle.bot_id)?;
        std::fs::create_dir_all(&ws).map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_fs_failed",
                format!("Failed preparing workspace: {e}"),
            )
        })?;
        home_store.restore_latest(&handle.bot_id, &ws)
    }

    async fn suspend(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let _ = self.stop_background_shells(handle, &[]).await;
        Ok(())
    }

    async fn destroy(&self, handle: &SandboxInstanceHandle) -> Result<(), CoreError> {
        let _ = self.stop_background_shells(handle, &[]).await;
        if let Ok(bot_root) = self.bot_root(&handle.bot_id) {
            let _ = std::fs::remove_dir_all(bot_root.join(".botseat-tmp"));
        }
        Ok(())
    }
}

fn spawn_shell_supervisor(
    job: Arc<Mutex<ShellJobState>>,
    mut child: SandboxedChild,
    stdout_pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    stderr_pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    kill_rx: tokio::sync::oneshot::Receiver<()>,
) {
    let out_job = Arc::clone(&job);
    let out_task = tokio::spawn(async move {
        pump_stream(stdout_pipe, out_job, true).await;
    });

    let err_job = Arc::clone(&job);
    let err_task = tokio::spawn(async move {
        pump_stream(stderr_pipe, err_job, false).await;
    });

    tokio::spawn(async move {
        let wait_result = tokio::select! {
            _ = kill_rx => {
                child.kill_tree().await;
                Err(())
            }
            res = child.wait() => Ok(res),
        };

        let _ = out_task.await;
        let _ = err_task.await;

        let mut g = job.lock().await;
        g.killer = None;
        g.elapsed_ms = g.started_at.elapsed().as_millis() as u64;
        if !g.state.is_terminal() {
            match wait_result {
                Ok(Ok(code)) => {
                    g.exit_code = code;
                    g.state = if code == Some(0) {
                        ShellState::Completed
                    } else {
                        ShellState::Failed
                    };
                }
                Ok(Err(_)) => {
                    g.state = ShellState::Failed;
                }
                Err(()) => {
                    g.state = ShellState::Killed;
                }
            }
        }
        g.notify.notify_waiters();
    });
}

async fn pump_stream(
    pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    job: Arc<Mutex<ShellJobState>>,
    is_stdout: bool,
) {
    let Some(mut reader) = pipe else {
        return;
    };
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut g = job.lock().await;
                let target_buf = if is_stdout {
                    &mut g.stdout
                } else {
                    &mut g.stderr
                };
                append_bounded(target_buf, &chunk[..n], OUTPUT_LIMIT_BYTES);
                append_bounded(&mut g.combined, &chunk[..n], OUTPUT_LIMIT_BYTES);
                g.notify.notify_waiters();
            }
        }
    }
}

fn append_bounded(buf: &mut Vec<u8>, data: &[u8], limit: usize) {
    if buf.len() >= limit {
        return;
    }
    let take = (limit - buf.len()).min(data.len());
    buf.extend_from_slice(&data[..take]);
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_owned()
    } else {
        text.chars().skip(count - max_chars).collect()
    }
}

/// Safely join a caller-supplied relative (or `/workspace/...`) path inside `base` and reject any
/// `..` traversal or symlink escaping outside `base`.
fn safe_join_workspace(base: &Path, raw: &str) -> Result<PathBuf, CoreError> {
    let normalized = if raw == "/workspace" || raw == "." || raw.is_empty() {
        "."
    } else if let Some(stripped) = raw.strip_prefix("/workspace/") {
        stripped
    } else {
        raw
    };
    if normalized.contains('\0') {
        return Err(CoreError::validation(
            "path_traversal_denied",
            "Path must not contain NUL bytes",
        ));
    }
    let rel = Path::new(normalized);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(CoreError::validation(
            "path_traversal_denied",
            format!("Unsafe path '{raw}' outside sandbox workspace"),
        ));
    }

    let joined = base.join(rel);
    ensure_within_workspace(base, &joined)?;
    Ok(joined)
}

fn ensure_within_workspace(base: &Path, target: &Path) -> Result<(), CoreError> {
    let base_canon = std::fs::canonicalize(base).map_err(|e| {
        CoreError::unavailable(
            "os_sandbox_fs_failed",
            format!("Failed canonicalizing workspace '{}': {e}", base.display()),
        )
    })?;

    // Walk up until the deepest existing ancestor, canonicalize it, and verify it resides inside
    // `base_canon` (blocks symlink escapes for both existing targets and newly created files).
    let mut probe = target.to_path_buf();
    loop {
        if probe.exists() || probe.symlink_metadata().is_ok() {
            let resolved = std::fs::canonicalize(&probe).map_err(|_| {
                CoreError::validation(
                    "path_traversal_denied",
                    format!("Broken or escaping symlink at '{}'", probe.display()),
                )
            })?;
            if !resolved.starts_with(&base_canon) {
                return Err(CoreError::validation(
                    "path_traversal_denied",
                    format!(
                        "Path '{}' escapes sandbox workspace via symlink",
                        target.display()
                    ),
                ));
            }
            break;
        }
        if !probe.pop() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::AgentHomeStore;

    #[tokio::test]
    async fn os_sandbox_driver_exec_await_completions_fs_symlink_and_honest_unsupported() {
        let probe = probe_os_sandbox();
        if !probe.available {
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let driver = OsSandboxDriver::new(OsSandboxConfig {
            workspace_root: tmp.path().join("sandboxes"),
            default_foreground_wait_ms: 2_000,
            ..OsSandboxConfig::default()
        });

        assert_eq!(driver.provider_kind(), SandboxProviderKind::OsSandbox);
        assert!(driver.exposes_sandbox_tools());
        assert!(!driver.supports_browser());
        assert!(!driver.supports_screen());
        assert_eq!(driver.health_status().await, "ready");

        let handle = driver.provision("bot-alpha", 1).await.unwrap();

        // 1. Short command completes synchronously
        let res = driver
            .execute_command(
                &handle,
                &SandboxExecRequest {
                    bot_id: "bot-alpha".to_owned(),
                    run_id: Some("run-1".to_owned()),
                    command: "echo os-sandbox-ok".to_owned(),
                    cwd: None,
                    timeout_ms: Some(5_000),
                    channel_id: Some("ch-1".to_owned()),
                    title: None,
                    env: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert_eq!(res.status, "completed");
        assert_eq!(res.exit_code, Some(0));
        assert!(res.stdout.contains("os-sandbox-ok"));

        // 2. Long command backgrounds, await_shell matches regex & waits for completion,
        //    poll/ack completions deduplicate cleanly.
        #[cfg(unix)]
        let bg_cmd = "echo STEP_ONE; sleep 0.4; echo ALL_DONE".to_owned();
        #[cfg(windows)]
        let bg_cmd = "echo STEP_ONE & ping -n 2 127.0.0.1 >nul & echo ALL_DONE".to_owned();
        let bg = driver
            .execute_command(
                &handle,
                &SandboxExecRequest {
                    bot_id: "bot-alpha".to_owned(),
                    run_id: Some("run-2".to_owned()),
                    command: bg_cmd,
                    cwd: None,
                    timeout_ms: Some(100),
                    channel_id: Some("ch-1".to_owned()),
                    title: Some("slow-build".to_owned()),
                    env: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert_eq!(bg.status, "backgrounded");
        let shell_id = bg.shell_id.unwrap();

        let awaited = driver
            .await_shell(
                &handle,
                &SandboxAwaitShellRequest {
                    bot_id: "bot-alpha".to_owned(),
                    shell_id: shell_id.clone(),
                    block_until_ms: Some(5_000),
                    pattern: Some("ALL_DONE".to_owned()),
                },
            )
            .await
            .unwrap();
        assert_eq!(awaited.pattern_matched, Some(true));
        assert_eq!(awaited.regex_match.as_deref(), Some("ALL_DONE"));

        // Wait briefly for process exit and verify poll + ack deduplication
        tokio::time::sleep(Duration::from_millis(200)).await;
        let completions = driver.poll_shell_completions(&handle).await.unwrap();
        assert!(completions.iter().any(|c| c.shell_id == shell_id));
        driver
            .ack_shell_completions(&handle, std::slice::from_ref(&shell_id))
            .await
            .unwrap();
        let after_ack = driver.poll_shell_completions(&handle).await.unwrap();
        assert!(after_ack.is_empty());

        // 3. Safe fs_op with `/workspace/...` prefix and symlink escape guard
        let wr = driver
            .fs_op(
                &handle,
                &SandboxFsOp::WriteFile {
                    path: "/workspace/notes/hello.txt".to_owned(),
                    content: "safe-content".to_owned(),
                },
            )
            .await
            .unwrap();
        assert!(wr.ok);
        let rd = driver
            .fs_op(
                &handle,
                &SandboxFsOp::ReadFile {
                    path: "/workspace/notes/hello.txt".to_owned(),
                },
            )
            .await
            .unwrap();
        assert_eq!(rd.content.as_deref(), Some("safe-content"));

        let trav = driver
            .fs_op(
                &handle,
                &SandboxFsOp::ReadFile {
                    path: "../outside.txt".to_owned(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(trav.code(), "path_traversal_denied");

        #[cfg(unix)]
        {
            let outside_secret = tmp.path().join("outside-secret.txt");
            std::fs::write(&outside_secret, "top-secret").unwrap();
            let link = tmp
                .path()
                .join("sandboxes")
                .join("bot-alpha")
                .join("workspace")
                .join("escape-link");
            std::os::unix::fs::symlink(&outside_secret, &link).unwrap();
            let err = driver
                .fs_op(
                    &handle,
                    &SandboxFsOp::ReadFile {
                        path: "escape-link".to_owned(),
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(err.code(), "path_traversal_denied");
        }

        // 4. Honest unsupported errors for browser and screen
        let b_err = driver
            .browser_call(&handle, "browser_navigate", &serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(b_err.code(), "browser_not_supported");
        let s_err = driver.screen_screenshot(&handle).await.unwrap_err();
        assert_eq!(s_err.code(), "screen_not_supported");

        // 5. Workspace checkpoint export/import via AgentHomeStore
        let store = AgentHomeStore::local(tmp.path().join("home-store")).unwrap();
        let ws_path = tmp
            .path()
            .join("sandboxes")
            .join("bot-alpha")
            .join("workspace");
        let cp = driver
            .export_workspace(&handle, &ws_path, &store)
            .await
            .unwrap();
        assert!(cp.revision >= 1);

        driver.destroy(&handle).await.unwrap();
    }

    #[test]
    fn os_sandbox_static_catalog_hides_browser_and_desktop_categories() {
        use crate::agent_loop::DynamicToolCatalog;

        let driver = OsSandboxDriver::new(OsSandboxConfig::default());
        assert!(driver.exposes_sandbox_tools());
        assert!(!driver.supports_browser());
        assert!(!driver.supports_screen());

        let mut catalog = DynamicToolCatalog::with_defaults();
        if !driver.supports_browser() {
            catalog.remove_lazy_category("browser");
        }
        if !driver.supports_screen() {
            catalog.remove_lazy_category("desktop");
        }
        let cats = catalog.available_categories(driver.exposes_sandbox_tools(), None);
        assert!(cats.iter().any(|(ns, _, _)| ns == "sandbox"));
        assert!(!cats.iter().any(|(ns, _, _)| ns == "browser"));
        assert!(!cats.iter().any(|(ns, _, _)| ns == "desktop"));
    }

    #[tokio::test]
    async fn os_sandbox_binary_file_bytes_roundtrip_and_bounds() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = OsSandboxDriver::new(OsSandboxConfig {
            workspace_root: tmp.path().join("sandboxes"),
            ..OsSandboxConfig::default()
        });
        let handle = driver.provision("bot-bin", 0).await.unwrap();

        // Non-UTF-8 binary payload (PK/ZIP header as in .docx/.xlsx/.pptx)
        let payload: Vec<u8> = vec![0x50, 0x4B, 0x03, 0x04, 0xFF, 0xFE, 0x00, 0x80, 0x42];
        driver
            .write_file_bytes(
                &handle,
                "/workspace/reports/Token用量报告_2026-12-26.docx",
                &payload,
            )
            .await
            .unwrap();

        let read_back = driver
            .read_file_bytes(
                &handle,
                "/workspace/reports/Token用量报告_2026-12-26.docx",
                1024,
            )
            .await
            .unwrap();
        assert_eq!(read_back, payload);

        let too_big = driver
            .read_file_bytes(&handle, "reports/Token用量报告_2026-12-26.docx", 4)
            .await
            .unwrap_err();
        assert_eq!(too_big.code(), "file_too_large");

        let missing = driver
            .read_file_bytes(&handle, "/workspace/missing.docx", 1024)
            .await
            .unwrap_err();
        assert_eq!(missing.code(), "file_not_found");

        let trav = driver
            .write_file_bytes(&handle, "../escape.docx", &payload)
            .await
            .unwrap_err();
        assert_eq!(trav.code(), "path_traversal_denied");
    }
}
