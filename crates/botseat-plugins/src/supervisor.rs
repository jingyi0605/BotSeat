//! Reusable persistent `stdio` MCP connector supervisor hosted inside `botseat-worker` /
//! `botseat-daemon` (`Spec 010.5`, `FP-101`).
//!
//! Guarantees:
//! - One supervised long-running child process per `connection_id` (zero dependency on `botseat-computer`)
//! - True concurrent JSON-RPC 2.0 multiplexing over stdin/stdout (20s long-poll never blocks tools)
//! - Crash supervision with bounded exponential backoff restart (`1s -> 2s -> 5s -> 10s -> 30s`)
//! - Strict `env_clear()` secret isolation so `DATABASE_URL`, `AUTH_SECRET`, and LLM keys never leak
//! - Private `0700` symlink-free per-account state directory `<plugin_state_root>/<pluginKey>/<accountKey>/`
//!   stored outside `asset_root` so Portable Archive never captures live session keys
//! - Auto-restore across container restarts/upgrades via non-secret `supervisor.json`
//! - Graceful `stop` preserves state; `remove_state` invokes optional `removeTool`, stops child, and deletes state

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::plugin_triggers::{
    PersistentConnectorSpec, PersistentConnectorStatus, plugin_account_key,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot};
use tracing::{info, warn};

use crate::host_gate::DiscoveredMcpTool;
use crate::mcp_client::{McpCallResult, McpClientError, McpInitializeResult, McpTransport};

const SAFE_BASE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    // Windows runtime essentials.
    "SystemRoot",
    "SystemDrive",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "COMSPEC",
    "PATHEXT",
];

const DEFAULT_INVOKE_TIMEOUT_MS: u64 = 45_000;
const MAX_INVOKE_TIMEOUT_MS: u64 = 150_000;
const MAX_DIAG_LINES: usize = 40;
const RESTART_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedSupervisorRecord {
    spec: PersistentConnectorSpec,
    auto_start: bool,
}

type PendingRpcMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct ActiveChild {
    pid: Option<u32>,
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: PendingRpcMap,
    next_id: Arc<AtomicU64>,
    kill_tx: Option<oneshot::Sender<()>>,
    exited_rx: tokio::sync::watch::Receiver<bool>,
    started_at: Instant,
}

struct ManagedInner {
    spec: PersistentConnectorSpec,
    state_dir: PathBuf,
    auto_start: bool,
    stopping: bool,
    child: Option<ActiveChild>,
    restart_count: u64,
    consecutive_failures: u32,
    last_exit_code: Option<i32>,
    last_error: Option<String>,
    diag_lines: VecDeque<String>,
}

struct ManagedConnector {
    inner: Mutex<ManagedInner>,
    /// Serializes process spawn / stop / generation transitions without blocking in-flight RPCs.
    lifecycle_lock: Mutex<()>,
    shutdown_flag: AtomicBool,
    /// True while a supervised restart loop owns recovery of this connector. Exit watchers of
    /// children spawned by that loop must not fork another loop, otherwise failed restarts
    /// multiply loops and flood the log.
    restart_loop_active: AtomicBool,
}

/// Clears `ManagedConnector::restart_loop_active` when the restart loop ends for any reason.
struct RestartLoopGuard {
    managed: Arc<ManagedConnector>,
    armed: bool,
}

impl RestartLoopGuard {
    fn new(managed: Arc<ManagedConnector>) -> Self {
        Self {
            managed,
            armed: true,
        }
    }

    /// Release ownership explicitly (the caller holds `ManagedConnector::inner`, which is also
    /// where exit watchers decide whether to fork a loop, so release and decision cannot interleave).
    fn release(&mut self) {
        if self.armed {
            self.managed
                .restart_loop_active
                .store(false, Ordering::SeqCst);
            self.armed = false;
        }
    }
}

impl Drop for RestartLoopGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Supervisor owning all persistent `stdio` MCP connectors hosted inside `botseat-worker` / `botseat-daemon`.
#[derive(Clone)]
pub struct PersistentConnectorSupervisor {
    plugin_state_root: PathBuf,
    default_media_root: PathBuf,
    connectors: Arc<Mutex<HashMap<String, Arc<ManagedConnector>>>>,
}

static GLOBAL_SUPERVISOR: OnceLock<Arc<PersistentConnectorSupervisor>> = OnceLock::new();

impl PersistentConnectorSupervisor {
    /// Initialize the process-wide `PersistentConnectorSupervisor` (called once on `botseat-daemon`
    /// startup so server routes and worker loops share a single supervisor and child process per account).
    pub fn init_global(
        plugin_state_root: PathBuf,
        default_media_root: PathBuf,
    ) -> Result<Arc<Self>, String> {
        if let Some(existing) = GLOBAL_SUPERVISOR.get() {
            return Ok(Arc::clone(existing));
        }
        let sup = Arc::new(Self::new(plugin_state_root, default_media_root)?);
        let _ = GLOBAL_SUPERVISOR.set(Arc::clone(&sup));
        Ok(GLOBAL_SUPERVISOR.get().map(Arc::clone).unwrap_or(sup))
    }

    /// Return the process-wide `PersistentConnectorSupervisor`, lazily initializing it from
    /// `BOTSEAT_PLUGIN_STATE_DIR` / `WHATSAPP_MEDIA_ROOT` (or sibling of `BOTSEAT_ASSET_DIR`).
    pub fn global() -> Arc<Self> {
        Arc::clone(GLOBAL_SUPERVISOR.get_or_init(|| {
            let asset_root = std::env::var("BOTSEAT_ASSET_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/data/assets"));
            let parent = asset_root
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/data"));
            let state_root = std::env::var("BOTSEAT_PLUGIN_STATE_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| parent.join("plugin-state"));
            let media_root = std::env::var("WHATSAPP_MEDIA_ROOT")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| parent.join("plugin-media"));
            let sup = Self::new(state_root, media_root).unwrap_or_else(|_| {
                Self::new(
                    std::env::temp_dir().join("botseat-plugin-state"),
                    std::env::temp_dir().join("botseat-plugin-media"),
                )
                .expect("temp connector supervisor")
            });
            Arc::new(sup)
        }))
    }

    /// Create a supervisor rooted at `plugin_state_root` (e.g. `/data/plugin-state`) with default
    /// media root `default_media_root` (e.g. `/data/plugin-media`).
    pub fn new(plugin_state_root: PathBuf, default_media_root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&plugin_state_root).map_err(|e| e.to_string())?;
        set_mode_0700(&plugin_state_root)?;
        let _ = fs::create_dir_all(&default_media_root);
        Ok(Self {
            plugin_state_root,
            default_media_root,
            connectors: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn plugin_state_root(&self) -> &Path {
        &self.plugin_state_root
    }

    pub fn default_media_root(&self) -> &Path {
        &self.default_media_root
    }

    /// Compute and validate `<plugin_state_root>/<pluginKey>/<accountKey>/` without symlinks.
    pub fn account_state_dir(
        &self,
        plugin_key: &str,
        connection_id: &str,
    ) -> Result<(String, PathBuf), CoreError> {
        validate_plugin_key(plugin_key)?;
        validate_connection_id(connection_id)?;
        let account_key = plugin_account_key(connection_id);
        let plugin_dir = self.plugin_state_root.join(plugin_key);
        let dir = plugin_dir.join(&account_key);
        Ok((account_key, dir))
    }

    /// Scan persisted `supervisor.json` descriptors on startup and respawn every active connector
    /// so WhatsApp background sync survives container restarts and upgrades without re-linking.
    pub async fn restore_persisted(&self) -> usize {
        let mut restored = 0usize;
        let Ok(plugin_dirs) = fs::read_dir(&self.plugin_state_root) else {
            return 0;
        };
        for plugin_entry in plugin_dirs.flatten() {
            let plugin_path = plugin_entry.path();
            if !plugin_path.is_dir()
                || is_symlink(&plugin_path)
                || plugin_entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with('_'))
            {
                continue;
            }
            let Ok(account_dirs) = fs::read_dir(&plugin_path) else {
                continue;
            };
            for account_entry in account_dirs.flatten() {
                let account_path = account_entry.path();
                if !account_path.is_dir() || is_symlink(&account_path) {
                    continue;
                }
                let rec_path = account_path.join("supervisor.json");
                let Ok(raw) = fs::read_to_string(&rec_path) else {
                    continue;
                };
                let Ok(rec) = serde_json::from_str::<PersistedSupervisorRecord>(&raw) else {
                    continue;
                };
                if !rec.auto_start {
                    continue;
                }
                match self.ensure_started(&rec.spec).await {
                    Ok(_) => {
                        restored += 1;
                        info!(
                            connection_id = %rec.spec.connection_id,
                            plugin_key = %rec.spec.plugin_key,
                            "Restored persistent connector after worker startup"
                        );
                    }
                    Err(err) => {
                        warn!(
                            connection_id = %rec.spec.connection_id,
                            plugin_key = %rec.spec.plugin_key,
                            error = %err,
                            "Failed auto-restoring persistent connector on startup"
                        );
                    }
                }
            }
        }
        restored
    }

    /// Ensure the connector is running and execute `tools/list`.
    pub async fn list_tools(
        &self,
        spec: &PersistentConnectorSpec,
        timeout_ms: Option<u64>,
    ) -> Result<Value, CoreError> {
        let managed = self.ensure_started(spec).await?;
        let timeout = Duration::from_millis(
            timeout_ms
                .unwrap_or(DEFAULT_INVOKE_TIMEOUT_MS)
                .clamp(1_000, MAX_INVOKE_TIMEOUT_MS),
        );
        self.rpc_call(&managed, "tools/list", json!({}), timeout)
            .await
    }

    /// Ensure the connector is running and execute `tools/call`.
    /// Concurrent invocations (e.g. long-poll + normal tools) run in parallel without head-of-line blocking.
    pub async fn invoke(
        &self,
        spec: &PersistentConnectorSpec,
        tool_name: &str,
        arguments: Value,
        timeout_ms: Option<u64>,
    ) -> Result<Value, CoreError> {
        if tool_name.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_tool_name",
                "Tool name must not be empty",
            ));
        }
        let managed = self.ensure_started(spec).await?;
        let timeout = Duration::from_millis(
            timeout_ms
                .unwrap_or(DEFAULT_INVOKE_TIMEOUT_MS)
                .clamp(1_000, MAX_INVOKE_TIMEOUT_MS),
        );
        self.rpc_call(
            &managed,
            "tools/call",
            json!({
                "name": tool_name,
                "arguments": arguments,
            }),
            timeout,
        )
        .await
    }

    /// Inspect live supervisor & state directory status for a connection.
    pub async fn status(
        &self,
        connection_id: &str,
        plugin_key: &str,
    ) -> Result<PersistentConnectorStatus, CoreError> {
        let (account_key, state_dir) = self.account_state_dir(plugin_key, connection_id)?;
        let managed = {
            let map = self.connectors.lock().await;
            map.get(connection_id).cloned()
        };
        if let Some(m) = managed {
            let guard = m.inner.lock().await;
            return Ok(PersistentConnectorStatus {
                connection_id: connection_id.to_owned(),
                plugin_key: plugin_key.to_owned(),
                account_key,
                running: guard.child.is_some(),
                pid: guard.child.as_ref().and_then(|c| c.pid),
                restart_count: guard.restart_count,
                runtime_generation: guard.spec.runtime_generation,
                state_dir_exists: state_dir.is_dir(),
                last_exit_code: guard.last_exit_code,
                last_error: guard.last_error.clone(),
            });
        }
        Ok(PersistentConnectorStatus {
            connection_id: connection_id.to_owned(),
            plugin_key: plugin_key.to_owned(),
            account_key,
            running: false,
            pid: None,
            restart_count: 0,
            runtime_generation: 0,
            state_dir_exists: state_dir.is_dir(),
            last_exit_code: None,
            last_error: None,
        })
    }

    /// Gracefully stop the supervised process and disable auto-start while PRESERVING private state.
    pub async fn stop(&self, connection_id: &str, plugin_key: &str) -> Result<(), CoreError> {
        let (_, state_dir) = self.account_state_dir(plugin_key, connection_id)?;
        let managed = {
            let map = self.connectors.lock().await;
            map.get(connection_id).cloned()
        };
        if let Some(m) = managed {
            let _life = m.lifecycle_lock.lock().await;
            {
                let mut guard = m.inner.lock().await;
                guard.auto_start = false;
                guard.stopping = true;
                let _ = write_supervisor_record(&guard.state_dir, &guard.spec, false);
            }
            stop_child_locked(&m).await;
        } else {
            let rec_path = state_dir.join("supervisor.json");
            if let Ok(raw) = fs::read_to_string(&rec_path)
                && let Ok(mut rec) = serde_json::from_str::<PersistedSupervisorRecord>(&raw)
            {
                rec.auto_start = false;
                let _ = write_supervisor_record(&state_dir, &rec.spec, false);
            }
        }
        Ok(())
    }

    /// Invoke optional `removeTool`, stop the supervised process, and permanently delete the
    /// account's private state directory.
    pub async fn remove_state(
        &self,
        connection_id: &str,
        plugin_key: &str,
        remove_tool: Option<&str>,
        spec: Option<&PersistentConnectorSpec>,
    ) -> Result<bool, CoreError> {
        const REMOVE_TOOL_TIMEOUT: Duration = Duration::from_secs(15);
        let (_, state_dir) = self.account_state_dir(plugin_key, connection_id)?;

        if let Some(tool) = remove_tool.map(str::trim).filter(|s| !s.is_empty()) {
            let existing = {
                let map = self.connectors.lock().await;
                map.get(connection_id).cloned()
            };
            let target_managed = if let Some(m) = existing {
                let has_child = m.inner.lock().await.child.is_some();
                if has_child {
                    Some(m)
                } else if let Some(s) = spec
                    && state_dir.is_dir()
                {
                    tokio::time::timeout(REMOVE_TOOL_TIMEOUT, self.ensure_started(s))
                        .await
                        .ok()
                        .and_then(Result::ok)
                } else {
                    None
                }
            } else if let Some(s) = spec
                && state_dir.is_dir()
            {
                tokio::time::timeout(REMOVE_TOOL_TIMEOUT, self.ensure_started(s))
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                None
            };

            if let Some(m) = target_managed {
                let _ = self
                    .rpc_call(
                        &m,
                        "tools/call",
                        json!({ "name": tool, "arguments": {} }),
                        REMOVE_TOOL_TIMEOUT,
                    )
                    .await;
            }
        }

        let removed_entry = {
            let mut map = self.connectors.lock().await;
            map.remove(connection_id)
        };
        if let Some(m) = removed_entry {
            m.shutdown_flag.store(true, Ordering::SeqCst);
            let _life = m.lifecycle_lock.lock().await;
            {
                let mut guard = m.inner.lock().await;
                guard.auto_start = false;
                guard.stopping = true;
            }
            stop_child_locked(&m).await;
        }

        if state_dir.exists() {
            let plugin_dir = self.plugin_state_root.join(plugin_key);
            if is_symlink(&self.plugin_state_root)
                || is_symlink(&plugin_dir)
                || is_symlink(&state_dir)
            {
                return Err(CoreError::validation(
                    "unsafe_state_dir",
                    "Refusing to remove symlinked connector state directory",
                ));
            }
            fs::remove_dir_all(&state_dir).map_err(|e| {
                CoreError::unavailable(
                    "connector_state_remove_failed",
                    format!("Failed deleting private connector state directory: {e}"),
                )
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Gracefully stop all running connectors on daemon shutdown while keeping
    /// `supervisor.json` (`autoStart`) intact so the next container start restores them.
    pub async fn stop_all(&self) {
        let all: Vec<Arc<ManagedConnector>> = {
            let map = self.connectors.lock().await;
            map.values().cloned().collect()
        };
        for m in all {
            m.shutdown_flag.store(true, Ordering::SeqCst);
            let _life = m.lifecycle_lock.lock().await;
            {
                let mut guard = m.inner.lock().await;
                guard.stopping = true;
            }
            stop_child_locked(&m).await;
        }
    }

    /// Stop all running connectors and delete the entire `<plugin_state_root>/` contents.
    pub async fn stop_and_wipe_all(&self) -> Result<(), String> {
        let all: Vec<Arc<ManagedConnector>> = {
            let mut map = self.connectors.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for m in all {
            m.shutdown_flag.store(true, Ordering::SeqCst);
            let _life = m.lifecycle_lock.lock().await;
            {
                let mut guard = m.inner.lock().await;
                guard.auto_start = false;
                guard.stopping = true;
            }
            stop_child_locked(&m).await;
        }
        if self.plugin_state_root.is_dir() {
            for entry in fs::read_dir(&self.plugin_state_root).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let p = entry.path();
                if p.is_dir() && !is_symlink(&p) {
                    fs::remove_dir_all(&p).map_err(|e| e.to_string())?;
                } else {
                    fs::remove_file(&p).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    async fn ensure_started(
        &self,
        spec: &PersistentConnectorSpec,
    ) -> Result<Arc<ManagedConnector>, CoreError> {
        validate_spec(spec)?;
        let (_account_key, state_dir) =
            self.account_state_dir(&spec.plugin_key, &spec.connection_id)?;

        let managed = {
            let mut map = self.connectors.lock().await;
            map.entry(spec.connection_id.clone())
                .or_insert_with(|| {
                    Arc::new(ManagedConnector {
                        inner: Mutex::new(ManagedInner {
                            spec: spec.clone(),
                            state_dir: state_dir.clone(),
                            auto_start: true,
                            stopping: false,
                            child: None,
                            restart_count: 0,
                            consecutive_failures: 0,
                            last_exit_code: None,
                            last_error: None,
                            diag_lines: VecDeque::new(),
                        }),
                        lifecycle_lock: Mutex::new(()),
                        shutdown_flag: AtomicBool::new(false),
                        restart_loop_active: AtomicBool::new(false),
                    })
                })
                .clone()
        };

        {
            let _life = managed.lifecycle_lock.lock().await;
            let needs_restart = {
                let guard = managed.inner.lock().await;
                guard.child.is_none() || spec_changed(&guard.spec, spec)
            };

            if !needs_restart {
                return Ok(Arc::clone(&managed));
            }

            stop_child_locked(&managed).await;
            prepare_private_state_dir(&self.plugin_state_root, &spec.plugin_key, &state_dir)?;

            {
                let mut guard = managed.inner.lock().await;
                guard.spec = spec.clone();
                guard.auto_start = true;
                guard.stopping = false;
                guard.last_error = None;
                write_supervisor_record(&state_dir, spec, true)?;
            }

            self.spawn_and_initialize(&managed).await?;
        }
        Ok(managed)
    }

    fn spawn_and_initialize<'a>(
        &'a self,
        managed: &'a Arc<ManagedConnector>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), CoreError>> + Send + 'a>>
    {
        Box::pin(async move {
            let (spec, state_dir) = {
                let guard = managed.inner.lock().await;
                (guard.spec.clone(), guard.state_dir.clone())
            };

            if let Some(err) = unsupported_platform_error(
                &spec,
                crate::connectors::whatsapp::release::current_platform_key(),
            ) {
                let mut guard = managed.inner.lock().await;
                guard.last_error = Some(err.message().to_owned());
                return Err(err);
            }

            let (resolved_cmd, resolved_args) =
                resolve_connector_command_and_args(&spec.command, &spec.args);
            let mut cmd = Command::new(&resolved_cmd);
            // Strictly clear worker secrets (`DATABASE_URL`, `AUTH_SECRET`, LLM keys, etc.)
            cmd.env_clear();
            for &key in SAFE_BASE_ENV_KEYS {
                if let Ok(val) = std::env::var(key) {
                    cmd.env(key, val);
                }
            }
            for (k, v) in &spec.env {
                if !is_forbidden_plugin_env_key(k) {
                    cmd.env(k, v);
                }
            }
            let media_root = spec
                .media_root
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| self.default_media_root.clone());
            let runtime_root = self.plugin_state_root.join("_runtime");
            let _ = fs::create_dir_all(&media_root);
            let _ = fs::create_dir_all(&runtime_root);
            cmd.env("BOTSEAT_PLUGIN_ACCOUNT_ID", &spec.connection_id)
                .env("BOTSEAT_PLUGIN_STATE_DIR", &state_dir)
                .env("BOTSEAT_PLUGIN_RUNTIME_DIR", &runtime_root)
                .env("WHATSAPP_MEDIA_ROOT", &media_root)
                .args(&resolved_args)
                .current_dir(&state_dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            #[cfg(target_os = "linux")]
            {
                let parent_pid = std::process::id() as libc::pid_t;
                // SAFETY: only async-signal-safe syscalls (`prctl`, `getppid`, `_exit`) run in pre_exec.
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        if libc::getppid() != parent_pid {
                            libc::_exit(125);
                        }
                        Ok(())
                    });
                }
            }

            let mut child = cmd.spawn().map_err(|e| {
                CoreError::unavailable(
                    "connector_spawn_failed",
                    format!(
                        "Failed spawning persistent connector '{}' ({}): {e}",
                        spec.plugin_key, resolved_cmd
                    ),
                )
            })?;

            let pid = child.id();
            let mut stdin = child.stdin.take().ok_or_else(|| {
                CoreError::unavailable("connector_spawn_failed", "Missing connector stdin")
            })?;
            let stdout = child.stdout.take().ok_or_else(|| {
                CoreError::unavailable("connector_spawn_failed", "Missing connector stdout")
            })?;
            let stderr = child.stderr.take();

            let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
            let pending: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
            let next_id = Arc::new(AtomicU64::new(1));
            let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
            let (exited_tx, exited_rx) = tokio::sync::watch::channel(false);

            tokio::spawn(async move {
                while let Some(mut line) = stdin_rx.recv().await {
                    if !line.ends_with('\n') {
                        line.push('\n');
                    }
                    if stdin.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    if stdin.flush().await.is_err() {
                        break;
                    }
                }
            });

            let pending_reader = Arc::clone(&pending);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    if let Some(id) = val.get("id").and_then(Value::as_u64)
                        && let Some(tx) = pending_reader.lock().await.remove(&id)
                    {
                        let _ = tx.send(Ok(val));
                    }
                }
                let mut map = pending_reader.lock().await;
                for (_, tx) in map.drain() {
                    let _ = tx.send(Err("Persistent connector process exited".to_owned()));
                }
            });

            if let Some(err_stream) = stderr {
                let managed_err = Arc::clone(managed);
                tokio::spawn(async move {
                    let mut lines = BufReader::new(err_stream).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let safe: String = line.chars().take(240).collect();
                        let mut guard = managed_err.inner.lock().await;
                        if guard.diag_lines.len() >= MAX_DIAG_LINES {
                            guard.diag_lines.pop_front();
                        }
                        guard.diag_lines.push_back(safe);
                    }
                });
            }

            let started_at = Instant::now();
            {
                let mut guard = managed.inner.lock().await;
                guard.child = Some(ActiveChild {
                    pid,
                    stdin_tx,
                    pending: Arc::clone(&pending),
                    next_id: Arc::clone(&next_id),
                    kill_tx: Some(kill_tx),
                    exited_rx,
                    started_at,
                });
            }

            let supervisor_clone = self.clone();
            let managed_watch = Arc::clone(managed);
            let pending_watch = Arc::clone(&pending);
            tokio::spawn(async move {
                let exit_code = tokio::select! {
                    status = child.wait() => {
                        status.ok().and_then(|s| s.code())
                    }
                    _ = &mut kill_rx => {
                        terminate_child_gracefully(&mut child).await
                    }
                };

                let _ = exited_tx.send(true);
                {
                    let mut map = pending_watch.lock().await;
                    for (_, tx) in map.drain() {
                        let _ = tx.send(Err("Persistent connector stopped".to_owned()));
                    }
                }

                let should_restart_delay = {
                    let mut guard = managed_watch.inner.lock().await;
                    let was_this_child = guard
                        .child
                        .as_ref()
                        .is_some_and(|c| c.started_at == started_at);
                    if was_this_child {
                        guard.child = None;
                    }
                    guard.last_exit_code = exit_code;

                    if !was_this_child
                        || guard.stopping
                        || !guard.auto_start
                        || managed_watch.shutdown_flag.load(Ordering::SeqCst)
                        || managed_watch
                            .restart_loop_active
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_err()
                    {
                        // Either nothing to restart, or an existing restart loop already owns recovery.
                        None
                    } else {
                        if started_at.elapsed() >= Duration::from_secs(60) {
                            guard.consecutive_failures = 0;
                        }
                        let idx = (guard.consecutive_failures as usize)
                            .min(RESTART_BACKOFF_SECS.len() - 1);
                        let delay = Duration::from_secs(RESTART_BACKOFF_SECS[idx]);
                        guard.consecutive_failures = guard.consecutive_failures.saturating_add(1);
                        guard.restart_count = guard.restart_count.saturating_add(1);
                        guard.last_error = Some(format!(
                            "Connector exited unexpectedly (code={exit_code:?}); restarting"
                        ));
                        Some((
                            delay,
                            guard.spec.connection_id.clone(),
                            guard.spec.plugin_key.clone(),
                        ))
                    }
                };

                if let Some((delay, conn_id, plugin_key)) = should_restart_delay {
                    warn!(
                        connection_id = %conn_id,
                        plugin_key = %plugin_key,
                        delay_secs = delay.as_secs(),
                        "Persistent connector crashed; scheduling supervised restart"
                    );
                    let mut loop_guard = RestartLoopGuard::new(Arc::clone(&managed_watch));
                    let mut next_delay = delay;
                    loop {
                        tokio::time::sleep(next_delay).await;
                        if managed_watch.shutdown_flag.load(Ordering::SeqCst) {
                            return;
                        }
                        let _life = managed_watch.lifecycle_lock.lock().await;
                        let still_wanted = {
                            let guard = managed_watch.inner.lock().await;
                            let wanted =
                                guard.auto_start && !guard.stopping && guard.child.is_none();
                            if !wanted {
                                // Release under the inner lock so a crash of a manually started
                                // child cannot slip in between this check and the release.
                                loop_guard.release();
                            }
                            wanted
                        };
                        if !still_wanted {
                            return;
                        }
                        match supervisor_clone.spawn_and_initialize(&managed_watch).await {
                            Ok(()) => {
                                // The new child may already have crashed while this loop still owned
                                // recovery (its watcher then skipped forking). Decide under the inner
                                // lock so the watcher cannot slip between the check and the release.
                                let mut guard = managed_watch.inner.lock().await;
                                let crashed = guard.child.is_none()
                                    && guard.auto_start
                                    && !guard.stopping
                                    && !managed_watch.shutdown_flag.load(Ordering::SeqCst);
                                if !crashed {
                                    loop_guard.release();
                                    return;
                                }
                                let idx = (guard.consecutive_failures as usize)
                                    .min(RESTART_BACKOFF_SECS.len() - 1);
                                next_delay = Duration::from_secs(RESTART_BACKOFF_SECS[idx]);
                                guard.consecutive_failures =
                                    guard.consecutive_failures.saturating_add(1);
                                guard.restart_count = guard.restart_count.saturating_add(1);
                            }
                            Err(err) if is_permanent_spawn_error(&err) => {
                                let mut guard = managed_watch.inner.lock().await;
                                guard.auto_start = false;
                                guard.last_error = Some(err.message().to_owned());
                                warn!(
                                    connection_id = %conn_id,
                                    plugin_key = %plugin_key,
                                    error = %err,
                                    "Connector cannot run on this host; supervised restart disabled"
                                );
                                return;
                            }
                            Err(err) => {
                                let mut guard = managed_watch.inner.lock().await;
                                guard.last_error = Some(err.message().to_owned());
                                let stderr_tail = guard
                                    .diag_lines
                                    .iter()
                                    .rev()
                                    .take(3)
                                    .rev()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(" | ");
                                let idx = (guard.consecutive_failures as usize)
                                    .min(RESTART_BACKOFF_SECS.len() - 1);
                                next_delay = Duration::from_secs(RESTART_BACKOFF_SECS[idx]);
                                guard.consecutive_failures =
                                    guard.consecutive_failures.saturating_add(1);
                                guard.restart_count = guard.restart_count.saturating_add(1);
                                warn!(
                                    connection_id = %conn_id,
                                    plugin_key = %plugin_key,
                                    error = %err,
                                    stderr_tail = %stderr_tail,
                                    retry_in_secs = next_delay.as_secs(),
                                    "Supervised connector restart failed; retrying after backoff"
                                );
                            }
                        }
                    }
                }
            });

            let init_timeout = if matches!(spec.plugin_key.as_str(), "whatsapp" | "signal") {
                // Allow enough headroom if on-demand runtime download/JVM boot runs on first cold spawn.
                Duration::from_secs(150)
            } else {
                Duration::from_secs(20)
            };
            let init_res = self
                .rpc_call(
                    managed,
                    "initialize",
                    json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": { "name": "botseat-worker", "version": env!("CARGO_PKG_VERSION") }
                    }),
                    init_timeout,
                )
                .await;

            if let Err(err) = init_res {
                {
                    let mut guard = managed.inner.lock().await;
                    guard.last_error = Some(err.message().to_owned());
                }
                stop_child_locked(managed).await;
                return Err(err);
            }

            // MCP 2025-03-26 handshake: send `notifications/initialized` notification (no id).
            if let Some(tx) = {
                let guard = managed.inner.lock().await;
                guard.child.as_ref().map(|c| c.stdin_tx.clone())
            } {
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/initialized",
                    })
                    .to_string(),
                );
            }

            Ok(())
        })
    }

    async fn rpc_call(
        &self,
        managed: &Arc<ManagedConnector>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        let (req_id, stdin_tx, pending, rx) = {
            let guard = managed.inner.lock().await;
            let Some(child) = guard.child.as_ref() else {
                return Err(CoreError::unavailable(
                    "connector_not_running",
                    "Persistent connector process is not running",
                ));
            };
            let req_id = child.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            child.pending.lock().await.insert(req_id, tx);
            (
                req_id,
                child.stdin_tx.clone(),
                Arc::clone(&child.pending),
                rx,
            )
        };

        let payload = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        let encoded = serde_json::to_string(&payload)
            .map_err(|e| CoreError::unavailable("connector_serialize_failed", e.to_string()))?;
        if stdin_tx.send(encoded).is_err() {
            pending.lock().await.remove(&req_id);
            return Err(CoreError::unavailable(
                "connector_stdin_closed",
                "Persistent connector stdin channel closed",
            ));
        }

        let raw_resp = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => val,
            Ok(Ok(Err(reason))) => {
                return Err(CoreError::unavailable("connector_transport_error", reason));
            }
            Ok(Err(_)) => {
                return Err(CoreError::unavailable(
                    "connector_transport_error",
                    "Persistent connector closed before replying",
                ));
            }
            Err(_) => {
                pending.lock().await.remove(&req_id);
                return Err(CoreError::unavailable(
                    "mcp_timeout",
                    format!("Persistent connector '{method}' timed out"),
                ));
            }
        };

        if let Some(err) = raw_resp.get("error") {
            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Unknown connector error");
            if code == -32601 {
                return Err(CoreError::not_found("mcp_method_not_found", msg.to_owned()));
            }
            return Err(CoreError::unavailable(
                "mcp_rpc_error",
                format!("MCP error ({code}): {msg}"),
            ));
        }
        Ok(raw_resp.get("result").cloned().unwrap_or(Value::Null))
    }
}

/// In-process `McpTransport` backed directly by `botseat-worker`'s `PersistentConnectorSupervisor`.
#[derive(Clone)]
pub struct SupervisedConnectorTransport {
    supervisor: Arc<PersistentConnectorSupervisor>,
    spec: PersistentConnectorSpec,
    timeout: Duration,
}

impl SupervisedConnectorTransport {
    pub fn new(
        supervisor: Arc<PersistentConnectorSupervisor>,
        spec: PersistentConnectorSpec,
        timeout: Duration,
    ) -> Self {
        Self {
            supervisor,
            spec,
            timeout,
        }
    }

    pub fn spec(&self) -> &PersistentConnectorSpec {
        &self.spec
    }

    pub async fn call_tool_with_timeout(
        &self,
        tool_name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<McpCallResult, McpClientError> {
        let res = self
            .supervisor
            .invoke(
                &self.spec,
                tool_name,
                arguments,
                Some(timeout.as_millis() as u64),
            )
            .await
            .map_err(map_core_err)?;
        let is_error = res.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let content = res.get("content").cloned().unwrap_or_else(|| res.clone());
        Ok(McpCallResult {
            content,
            is_error,
            raw: res,
        })
    }

    pub async fn status(&self) -> Result<PersistentConnectorStatus, CoreError> {
        self.supervisor
            .status(&self.spec.connection_id, &self.spec.plugin_key)
            .await
    }

    pub async fn stop(&self) -> Result<(), CoreError> {
        self.supervisor
            .stop(&self.spec.connection_id, &self.spec.plugin_key)
            .await
    }

    pub async fn remove_state(&self, remove_tool: Option<&str>) -> Result<bool, CoreError> {
        self.supervisor
            .remove_state(
                &self.spec.connection_id,
                &self.spec.plugin_key,
                remove_tool,
                Some(&self.spec),
            )
            .await
    }
}

fn map_core_err(err: CoreError) -> McpClientError {
    if err.code() == "mcp_method_not_found" {
        return McpClientError::MethodNotFound(err.message().to_owned());
    }
    if err.code() == "mcp_timeout" {
        return McpClientError::Timeout(err.message().to_owned());
    }
    McpClientError::Transport(err.message().to_owned())
}

#[async_trait]
impl McpTransport for SupervisedConnectorTransport {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        let _ = self
            .supervisor
            .list_tools(&self.spec, Some(self.timeout.as_millis() as u64))
            .await
            .map_err(map_core_err)?;
        Ok(McpInitializeResult {
            protocol_version: "2025-03-26".to_owned(),
            server_name: Some(format!("botseat-worker:{}", self.spec.plugin_key)),
            server_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            capabilities: json!({ "tools": {} }),
        })
    }

    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        let mut cursor: Option<String> = None;
        let mut seen_cursors = std::collections::BTreeSet::new();
        let mut pages = 0usize;
        let mut all_tools = Vec::new();
        let mut index_by_name = std::collections::HashMap::<String, usize>::new();
        loop {
            pages += 1;
            if pages > crate::mcp_client::MAX_MCP_TOOL_PAGES {
                return Err(McpClientError::Transport(
                    "MCP server exceeded maximum tools/list pagination pages".to_owned(),
                ));
            }
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let managed = self
                .supervisor
                .ensure_started(&self.spec)
                .await
                .map_err(map_core_err)?;
            let res = self
                .supervisor
                .rpc_call(&managed, "tools/list", params, self.timeout)
                .await
                .map_err(map_core_err)?;
            let (page_tools, next_cursor) = crate::mcp_client::parse_tools_list_page_repaired(res)?;
            for tool in page_tools {
                if let Some(&idx) = index_by_name.get(&tool.name) {
                    all_tools[idx] = tool;
                } else {
                    index_by_name.insert(tool.name.clone(), all_tools.len());
                    all_tools.push(tool);
                }
                if all_tools.len() > crate::mcp_client::MAX_MCP_TOOLS {
                    return Err(McpClientError::Transport(
                        "MCP server exceeded maximum 10,000 tools limit".to_owned(),
                    ));
                }
            }
            match next_cursor {
                Some(next) if !next.is_empty() => {
                    if !seen_cursors.insert(next.clone()) {
                        return Err(McpClientError::Transport(
                            "MCP server returned a repeated tools/list pagination cursor"
                                .to_owned(),
                        ));
                    }
                    cursor = Some(next);
                }
                _ => break,
            }
        }
        Ok(all_tools)
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallResult, McpClientError> {
        let res = self
            .supervisor
            .invoke(
                &self.spec,
                tool_name,
                arguments,
                Some(self.timeout.as_millis() as u64),
            )
            .await
            .map_err(map_core_err)?;
        let is_error = res.get("isError").and_then(Value::as_bool).unwrap_or(false);
        let content = res.get("content").cloned().unwrap_or_else(|| res.clone());
        Ok(McpCallResult {
            content,
            is_error,
            raw: res,
        })
    }
}

async fn stop_child_locked(managed: &Arc<ManagedConnector>) {
    let taken = {
        let mut guard = managed.inner.lock().await;
        guard.child.take()
    };
    let Some(mut active) = taken else {
        return;
    };
    drop(active.stdin_tx);
    if let Some(tx) = active.kill_tx.take() {
        let _ = tx.send(());
    }
    let _ = tokio::time::timeout(Duration::from_secs(7), async {
        while !*active.exited_rx.borrow() {
            if active.exited_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
}

async fn terminate_child_gracefully(child: &mut tokio::process::Child) -> Option<i32> {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: sending SIGTERM to our direct child process PID.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(status)) => status.code(),
        _ => {
            let _ = child.kill().await;
            child.wait().await.ok().and_then(|s| s.code())
        }
    }
}

fn is_forbidden_plugin_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("BOTSEAT_RUNTIME_") {
        return false;
    }
    upper.starts_with("LD_")
        || upper.starts_with("DYLD_")
        || upper.starts_with("BOTSEAT_")
        || upper.starts_with("OUTCOMEGO_")
        || upper.starts_with("WACLI_")
        || matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "TMPDIR"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "NO_PROXY"
                | "DATABASE_URL"
                | "RUST_BACKTRACE"
        )
}

fn spec_changed(a: &PersistentConnectorSpec, b: &PersistentConnectorSpec) -> bool {
    a.runtime_generation != b.runtime_generation
        || a.command != b.command
        || a.args != b.args
        || a.env != b.env
        || a.media_root != b.media_root
}

/// Errors that retrying can never fix (e.g. connector unsupported on this OS/arch).
fn is_permanent_spawn_error(err: &CoreError) -> bool {
    err.code() == "wacli_platform_unsupported"
}

/// Fail fast, with a clear message, when the built-in WhatsApp connector has no pinned `wacli`
/// build for this host (`platform_key == None`) instead of spawning a child that exits immediately.
fn unsupported_platform_error(
    spec: &PersistentConnectorSpec,
    platform_key: Option<&str>,
) -> Option<CoreError> {
    if spec.plugin_key == "whatsapp"
        && spec.command == "botseat-connector"
        && platform_key.is_none()
    {
        return Some(CoreError::unavailable(
            "wacli_platform_unsupported",
            "WhatsApp supports Linux (x64/arm64), macOS (Intel/Apple Silicon) and Windows (x64) only.",
        ));
    }
    None
}

fn resolve_connector_command_and_args(raw: &str, args: &[String]) -> (String, Vec<String>) {
    if raw == "botseat-connector" {
        if let Ok(explicit) = std::env::var("BOTSEAT_CONNECTOR_BIN")
            && !explicit.trim().is_empty()
            && Path::new(&explicit).is_file()
        {
            return (explicit, args.to_vec());
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling =
                    dir.join(format!("botseat-connector{}", std::env::consts::EXE_SUFFIX));
                if sibling.is_file() {
                    return (sibling.display().to_string(), args.to_vec());
                }
            }
            // When running inside `botseat-daemon` (e.g. slim Alpine `worker` container without a
            // separate duplicate `botseat-connector` binary), re-exec `botseat-daemon connector <args...>`.
            if exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "botseat-daemon" || n == "botseat-daemon.exe")
            {
                let mut prefixed = Vec::with_capacity(args.len() + 1);
                prefixed.push("connector".to_owned());
                prefixed.extend(args.iter().cloned());
                return (exe.display().to_string(), prefixed);
            }
        }
        for candidate in [
            "/usr/local/bin/botseat-connector",
            "/usr/lib/botseat/botseat-connector",
        ] {
            if Path::new(candidate).is_file() {
                return (candidate.to_owned(), args.to_vec());
            }
        }
    }
    (raw.to_owned(), args.to_vec())
}

fn validate_plugin_key(key: &str) -> Result<(), CoreError> {
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || !trimmed
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.'))
        || trimmed.starts_with('.')
        || trimmed.contains("..")
    {
        return Err(CoreError::validation(
            "invalid_plugin_key",
            format!("Invalid plugin key '{key}'"),
        ));
    }
    Ok(())
}

fn validate_connection_id(id: &str) -> Result<(), CoreError> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return Err(CoreError::validation(
            "invalid_connection_id",
            format!("Invalid connection ID '{id}'"),
        ));
    }
    Ok(())
}

fn validate_spec(spec: &PersistentConnectorSpec) -> Result<(), CoreError> {
    validate_plugin_key(&spec.plugin_key)?;
    validate_connection_id(&spec.connection_id)?;
    if spec.command.trim().is_empty() {
        return Err(CoreError::validation(
            "invalid_connector_spec",
            "Connector command must not be empty",
        ));
    }
    if spec
        .args
        .iter()
        .any(|a| a.chars().any(|c| c.is_control() || c == '\0'))
    {
        return Err(CoreError::validation(
            "invalid_connector_spec",
            "Connector args must not contain control characters",
        ));
    }
    Ok(())
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn prepare_private_state_dir(
    plugin_state_root: &Path,
    plugin_key: &str,
    account_dir: &Path,
) -> Result<(), CoreError> {
    if is_symlink(plugin_state_root) {
        return Err(CoreError::validation(
            "unsafe_state_dir",
            "Connector state root cannot be a symlink",
        ));
    }
    let plugin_dir = plugin_state_root.join(plugin_key);
    if is_symlink(&plugin_dir) {
        return Err(CoreError::validation(
            "unsafe_state_dir",
            "Plugin state directory cannot be a symlink",
        ));
    }
    fs::create_dir_all(&plugin_dir)
        .map_err(|e| CoreError::unavailable("state_dir_error", e.to_string()))?;
    set_mode_0700(&plugin_dir).map_err(|e| CoreError::unavailable("state_dir_error", e))?;

    if is_symlink(account_dir) {
        return Err(CoreError::validation(
            "unsafe_state_dir",
            "Account state directory cannot be a symlink",
        ));
    }
    fs::create_dir_all(account_dir)
        .map_err(|e| CoreError::unavailable("state_dir_error", e.to_string()))?;
    set_mode_0700(account_dir).map_err(|e| CoreError::unavailable("state_dir_error", e))?;
    Ok(())
}

fn write_supervisor_record(
    state_dir: &Path,
    spec: &PersistentConnectorSpec,
    auto_start: bool,
) -> Result<(), CoreError> {
    let rec = PersistedSupervisorRecord {
        spec: spec.clone(),
        auto_start,
    };
    let bytes = serde_json::to_vec_pretty(&rec)
        .map_err(|e| CoreError::unavailable("state_dir_error", e.to_string()))?;
    let tmp = state_dir.join(format!(
        ".supervisor-{}.tmp",
        botseat_core::new_uuid_v7().simple()
    ));
    fs::write(&tmp, bytes).map_err(|e| CoreError::unavailable("state_dir_error", e.to_string()))?;
    set_mode_0600(&tmp).map_err(|e| CoreError::unavailable("state_dir_error", e))?;
    fs::rename(&tmp, state_dir.join("supervisor.json"))
        .map_err(|e| CoreError::unavailable("state_dir_error", e.to_string()))?;
    Ok(())
}

#[cfg(unix)]
fn set_mode_0700(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn set_mode_0700(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn set_mode_0600(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn set_mode_0600(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn write_mock_stdio_connector(dir: &Path) -> PathBuf {
        let script = dir.join("mock-connector.py");
        let code = r#"#!/usr/bin/env python3
import json, os, sys, threading, time

state_dir = os.environ["BOTSEAT_PLUGIN_STATE_DIR"]
lock = threading.Lock()
pid_file = os.path.join(state_dir, "starts.log")
with open(pid_file, "a") as f:
    f.write(f"{os.getpid()}\n")

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def handle(req):
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": rid, "result": {"tools": [{"name": "ping", "inputSchema": {"type": "object"}}]}})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "slow":
            time.sleep(float(args.get("secs", 0.6)))
            send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "slow-done"}], "isError": False}})
        elif name == "ping":
            leaked = os.environ.get("DATABASE_URL") or os.environ.get("BOTSEAT_AUTH_SECRET") or ""
            send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"pong:{os.getpid()}:{state_dir}:leaked={leaked}"}], "isError": False}})
        elif name == "crash":
            send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "crashing"}], "isError": False}})
            os._exit(42)
        elif name == "remove_account":
            with open(os.path.join(state_dir, "remove_called"), "w") as f:
                f.write("yes")
            send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "removed"}], "isError": False}})
        else:
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown tool"}})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    threading.Thread(target=handle, args=(req,), daemon=True).start()
"#;
        fs::write(&script, code).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }

    fn instant_exit_spec(connection_id: &str) -> PersistentConnectorSpec {
        PersistentConnectorSpec {
            connection_id: connection_id.to_owned(),
            plugin_key: "flaky".to_owned(),
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 1".to_owned()],
            env: BTreeMap::new(),
            runtime_generation: 1,
            media_root: None,
        }
    }

    /// Answers `initialize`, stays up for ~0.5s, then crashes.
    fn init_then_crash_spec(connection_id: &str) -> PersistentConnectorSpec {
        let mut spec = instant_exit_spec(connection_id);
        spec.args = vec![
            "-c".to_owned(),
            r#"read l; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}'; sleep 0.5; exit 1"#
                .to_owned(),
        ];
        spec
    }

    #[tokio::test]
    async fn exit_watcher_does_not_fork_restart_loop_while_one_is_active() {
        let td = tempfile::tempdir().unwrap();
        let sup = PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap();

        // Control: with no active loop, the crash schedules a supervised restart.
        let free = init_then_crash_spec("01960000-0000-7000-8000-0000000000a1");
        sup.ensure_started(&free).await.unwrap();
        // Treated: an active restart loop already owns recovery, so the watcher must stay quiet.
        let owned = init_then_crash_spec("01960000-0000-7000-8000-0000000000a3");
        let managed = sup.ensure_started(&owned).await.unwrap();
        managed.restart_loop_active.store(true, Ordering::SeqCst);

        // Poll (bounded) for the control restart instead of relying on a fixed sleep.
        let mut free_st = sup
            .status(&free.connection_id, &free.plugin_key)
            .await
            .unwrap();
        for _ in 0..50 {
            if free_st.restart_count >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            free_st = sup
                .status(&free.connection_id, &free.plugin_key)
                .await
                .unwrap();
        }
        let owned_st = sup
            .status(&owned.connection_id, &owned.plugin_key)
            .await
            .unwrap();
        assert!(
            free_st.restart_count >= 1,
            "control must schedule a restart"
        );
        assert_eq!(
            owned_st.restart_count, 0,
            "watcher forked a duplicate restart loop"
        );
        sup.stop_all().await;
    }

    #[tokio::test]
    async fn crashing_connector_is_restarted_repeatedly_and_releases_loop_ownership() {
        let td = tempfile::tempdir().unwrap();
        let sup = PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap();
        let spec = init_then_crash_spec("01960000-0000-7000-8000-0000000000a4");
        let managed = sup.ensure_started(&spec).await.unwrap();

        // Every restarted child crashes again; supervision must keep going (1s, 2s, ... backoff)
        // rather than stalling after the first successful restart.
        let mut count = 0;
        for _ in 0..120 {
            count = sup
                .status(&spec.connection_id, &spec.plugin_key)
                .await
                .unwrap()
                .restart_count;
            if count >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(count >= 2, "supervision stalled after restart: {count}");

        // Stopping must end the loop and leave no loop ownership behind.
        sup.stop_all().await;
        for _ in 0..80 {
            if !managed.restart_loop_active.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!managed.restart_loop_active.load(Ordering::SeqCst));
    }

    #[test]
    fn whatsapp_connector_fails_fast_on_unsupported_platform() {
        let mut spec = instant_exit_spec("01960000-0000-7000-8000-0000000000a2");
        spec.plugin_key = "whatsapp".to_owned();
        spec.command = "botseat-connector".to_owned();
        let err = unsupported_platform_error(&spec, None).expect("must fail");
        assert_eq!(err.code(), "wacli_platform_unsupported");
        assert!(is_permanent_spawn_error(&err));
        assert!(unsupported_platform_error(&spec, Some("darwin-arm64")).is_none());
        // Mock connectors using other commands are never gated.
        spec.command = "python3".to_owned();
        assert!(unsupported_platform_error(&spec, None).is_none());
    }

    #[tokio::test]
    async fn persistent_connector_multiplexes_restarts_on_crash_preserves_on_stop_and_wipes_on_remove()
     {
        let td = tempfile::tempdir().unwrap();
        let state_dir = td.path().join("plugin-state");
        let media_dir = td.path().join("plugin-media");
        let script = write_mock_stdio_connector(td.path());

        let sup = Arc::new(
            PersistentConnectorSupervisor::new(state_dir.clone(), media_dir.clone()).unwrap(),
        );
        let spec = PersistentConnectorSpec {
            connection_id: "01960000-0000-7000-8000-000000000099".to_owned(),
            plugin_key: "whatsapp".to_owned(),
            command: "python3".to_owned(),
            args: vec![script.display().to_string()],
            env: BTreeMap::new(),
            runtime_generation: 1,
            media_root: Some(media_dir.display().to_string()),
        };

        // 1. Single long-lived process reused across calls + zero secret env leakage
        let transport = SupervisedConnectorTransport::new(
            Arc::clone(&sup),
            spec.clone(),
            Duration::from_secs(5),
        );
        let r1 = transport.call_tool("ping", json!({})).await.unwrap();
        let r2 = transport.call_tool("ping", json!({})).await.unwrap();
        assert_eq!(r1.content[0]["text"], r2.content[0]["text"]);
        assert!(
            r1.content[0]["text"]
                .as_str()
                .unwrap()
                .ends_with(":leaked=")
        );
        let initial_pid = transport.status().await.unwrap().pid;
        assert!(initial_pid.is_some());

        // 2. Concurrent multiplexing: slow call does NOT block fast ping
        let slow_fut = transport.call_tool("slow", json!({ "secs": 0.6 }));
        let fast_fut = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let t0 = Instant::now();
            let res = transport.call_tool("ping", json!({})).await.unwrap();
            (t0.elapsed(), res)
        };
        let (slow_res, (fast_elapsed, fast_res)) = tokio::join!(slow_fut, fast_fut);
        assert_eq!(slow_res.unwrap().content[0]["text"], "slow-done");
        assert!(fast_elapsed < Duration::from_millis(450));
        assert_eq!(fast_res.content[0]["text"], r1.content[0]["text"]);

        // 3. Crash triggers supervised restart with new PID
        let _ = transport.call_tool("crash", json!({})).await;
        tokio::time::sleep(Duration::from_millis(1600)).await;
        let st_after_crash = transport.status().await.unwrap();
        assert!(st_after_crash.running);
        assert!(st_after_crash.restart_count >= 1);
        assert_ne!(st_after_crash.pid, initial_pid);

        // 4. Stop preserves private state directory
        transport.stop().await.unwrap();
        let st_stopped = transport.status().await.unwrap();
        assert!(!st_stopped.running);
        assert!(st_stopped.state_dir_exists);

        // 5. Restarting supervisor with autoStart restores active connectors
        let _ = transport.call_tool("ping", json!({})).await.unwrap();
        sup.stop_all().await;
        let sup2 =
            PersistentConnectorSupervisor::new(state_dir.clone(), media_dir.clone()).unwrap();
        let restored = sup2.restore_persisted().await;
        assert_eq!(restored, 1);
        let st_restored = sup2.status(&spec.connection_id, "whatsapp").await.unwrap();
        assert!(st_restored.running);

        // 6. Remove state calls remove_account, stops child, and deletes private state directory
        let removed = sup2
            .remove_state(
                &spec.connection_id,
                "whatsapp",
                Some("remove_account"),
                Some(&spec),
            )
            .await
            .unwrap();
        assert!(removed);
        let st_removed = sup2.status(&spec.connection_id, "whatsapp").await.unwrap();
        assert!(!st_removed.running);
        assert!(!st_removed.state_dir_exists);
    }

    #[tokio::test]
    async fn remove_state_transiently_spawns_disconnected_connector_for_remote_unregister() {
        let td = tempfile::tempdir().unwrap();
        let state_dir = td.path().join("plugin-state");
        let media_dir = td.path().join("plugin-media");
        let marker = td.path().join("unregister-called.marker");
        let script = td.path().join("fake-unregister-connector.py");
        let code = format!(
            r#"#!/usr/bin/env python3
import json, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}}
    elif method == "tools/call" and (req.get("params") or {{}}).get("name") == "remove_account":
        with open({marker:?}, "w") as f:
            f.write("unregistered")
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "{{\"removed\": true}}"}}], "isError": False}}}}
    else:
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"content": [], "isError": False}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
            marker = marker.display().to_string()
        );
        fs::write(&script, code).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let sup =
            Arc::new(PersistentConnectorSupervisor::new(state_dir.clone(), media_dir).unwrap());
        let spec = PersistentConnectorSpec {
            connection_id: "01960000-0000-7000-8000-000000000777".to_owned(),
            plugin_key: "signal".to_owned(),
            command: "python3".to_owned(),
            args: vec![script.display().to_string()],
            env: Default::default(),
            runtime_generation: 1,
            media_root: None,
        };
        let (_, acct_dir) = sup
            .account_state_dir("signal", &spec.connection_id)
            .unwrap();
        fs::create_dir_all(&acct_dir).unwrap();
        set_mode_0700(&acct_dir).unwrap();

        // Connector is completely disconnected (never started in this supervisor instance):
        // remove_state MUST transiently spawn it, invoke remove_account, stop it, and wipe acct_dir.
        let removed = sup
            .remove_state(
                &spec.connection_id,
                "signal",
                Some("remove_account"),
                Some(&spec),
            )
            .await
            .unwrap();
        assert!(removed);
        assert!(
            marker.is_file(),
            "remove_account must be invoked even when account is disconnected"
        );
        assert!(!acct_dir.exists());
    }
}
