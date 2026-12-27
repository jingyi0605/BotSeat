pub mod installation;
pub mod redaction;
pub mod system_proxy;
pub mod windows_drives;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use zeroize::Zeroizing;

use crate::downloader::{
    DownloadProgress, VerifiedDownloader, canonical_cli_asset_name, normalize_release_tag,
    resolve_official_release_base_url,
};
use crate::error::{DesktopError, DesktopResult};
use crate::prefs::{DesktopPrefsPatch, PrefsStore};
use crate::window::{MAIN_WINDOW_LABEL, ensure_main_window};

use self::installation::{
    can_manage_local_installation, expected_core_services_for_sandbox, validate_local_service_name,
    validate_sandbox_provider,
};
use self::redaction::SecretRedactor;
use self::system_proxy::{DetectedSystemProxy, detect_system_proxy};
use self::windows_drives::{
    DriveCandidate, canonical_cli_default_dir, canonical_pointer_path, list_storage_drives,
    read_installation_location, write_installation_location,
};

pub const DEFAULT_LOCAL_API_PORT: u16 = 8787;
pub const LOCAL_DEPLOY_PROGRESS_EVENT: &str = "local-deploy:progress";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalInstallMeta {
    pub installed: bool,
    pub api_port: u16,
    pub sandbox_provider: String,
    pub engine: String,
    pub install_dir: String,
    pub updated_at_ms: u64,
}

impl Default for LocalInstallMeta {
    fn default() -> Self {
        Self {
            installed: false,
            api_port: DEFAULT_LOCAL_API_PORT,
            sandbox_provider: "os-sandbox".to_string(),
            engine: "native".to_string(),
            install_dir: String::new(),
            updated_at_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDeployStatus {
    pub cli_available: bool,
    pub cli_path: String,
    pub installed: bool,
    pub api_port: u16,
    pub sandbox_provider: String,
    pub engine: String,
    pub install_dir: String,
    pub drives: Vec<DriveCandidate>,
    pub busy: bool,
    pub expected_core_services: Vec<String>,
    pub has_pending_resume: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnginePreflightSnapshot {
    pub cli_available: bool,
    pub cli_path: String,
    pub cpu_cores: usize,
    pub total_memory_bytes: u64,
    pub free_disk_bytes: u64,
    pub default_port_available: bool,
    pub default_install_dir: String,
    pub drives: Vec<DriveCandidate>,
    pub has_pending_resume: bool,
    pub external_engine: Option<serde_json::Value>,
    pub managed_engine: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliVersionReconcileStatus {
    pub cli_available: bool,
    pub installed_version: Option<String>,
    pub expected_version: String,
    pub needs_reconcile: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDeployStartRequest {
    pub engine: String,
    pub api_port: u16,
    pub sandbox_provider: String,
    pub owner_username: String,
    pub owner_password: String,
    pub install_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SshAuthRequest {
    Agent,
    #[serde(rename_all = "camelCase")]
    Key {
        key_path: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    Password {
        password: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshDiscoverRequest {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub username: String,
    pub auth: SshAuthRequest,
    #[serde(default)]
    pub remote_dir: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMigrateStartRequest {
    #[serde(flatten)]
    pub target: MigrationTarget,
    /// `"local"` or `"ssh"`
    pub source_kind: String,
    pub source_install_dir: Option<String>,
    pub source_compose_project: Option<String>,
    pub ssh: Option<SshDiscoverRequest>,
    #[serde(default = "default_true")]
    pub stop_source_services: bool,
    #[serde(default = "default_true")]
    pub copy_workspace: bool,
    #[serde(default = "default_true")]
    pub copy_agent_data: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum MigrationTarget {
    Connected {
        target_url: String,
        setup_code: Option<String>,
        /// One-time ticket from the signed-in owner; the import replaces all server data.
        #[serde(default)]
        upload_ticket: Option<String>,
    },
    Deploy {
        engine: String,
        api_port: u16,
        sandbox_provider: String,
        install_dir: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDeployProgressEvent {
    pub deploy_id: String,
    pub kind: String,
    pub stage: Option<String>,
    pub message: String,
    pub percent: Option<f64>,
    pub error_code: Option<String>,
    pub error_field: Option<String>,
    pub action: Option<String>,
    pub payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCommandOutcome {
    pub ok: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub json: Option<serde_json::Value>,
}

/// Strictly aligned with `crates/botseat-cli/src/commands/proxy.rs::LocalProxyUpdate`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfigRequest {
    /// `"off"` | `"manual"` | `"system"`
    pub mode: String,
    #[serde(default = "default_proxy_protocol")]
    pub protocol: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    /// Omitted when unchanged so CLI preserves saved password; never sends empty `""` unintentionally.
    pub password: Option<String>,
    #[serde(default)]
    pub clear_password: bool,
    pub no_proxy: Option<String>,
    #[serde(default = "default_true")]
    pub apply_to_containers: bool,
    #[serde(default = "default_true")]
    pub apply_to_docker_daemon: bool,
}

fn default_proxy_protocol() -> String {
    "http".to_string()
}

fn default_true() -> bool {
    true
}

/// Strictly aligned with `crates/botseat-cli/src/args.rs::ResourcesSubcommand::Set`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesSetRequest {
    /// Docker memory string, e.g. `"4g"` or `"4096m"`
    pub computer_memory: Option<String>,
    /// Docker memory string, e.g. `"3g"` or `"3072m"`
    pub desktop_memory: Option<String>,
    /// Cores string, e.g. `"2"` / `"2.5"` / `"unlimited"`
    pub computer_cpu: Option<String>,
    pub worker_concurrency: Option<u32>,
    /// Engine VM memory string, e.g. `"8g"`
    pub engine_memory: Option<String>,
    pub engine_cpu: Option<u32>,
    #[serde(default)]
    pub apply_wslconfig: bool,
    #[serde(default)]
    pub restart_wsl: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAutostartStatus {
    pub enabled: bool,
    pub minimized_to_tray: bool,
    pub supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundPrefsView {
    pub stop_service_on_quit: bool,
}

#[derive(Debug, Default)]
struct ActiveDeployHandle {
    deploy_id: Option<String>,
    cancel_file: Option<PathBuf>,
    pid: Option<u32>,
}

pub struct LocalDeployManager {
    app_data_dir: PathBuf,
    cli_override: Option<PathBuf>,
    mutation_lock: Arc<AsyncMutex<()>>,
    active: Arc<Mutex<ActiveDeployHandle>>,
}

impl LocalDeployManager {
    pub fn new(app_data_dir: PathBuf, cli_override: Option<PathBuf>) -> Self {
        Self {
            app_data_dir,
            cli_override,
            mutation_lock: Arc::new(AsyncMutex::new(())),
            active: Arc::new(Mutex::new(ActiveDeployHandle::default())),
        }
    }

    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        let env_cli = std::env::var_os("BOTSEAT_CLI_PATH").map(PathBuf::from);
        Self::new(base_dir, env_cli)
    }

    pub fn app_data_dir(&self) -> &Path {
        &self.app_data_dir
    }

    pub fn pointer_path(&self) -> PathBuf {
        canonical_pointer_path()
    }

    pub fn meta_path(&self) -> PathBuf {
        self.app_data_dir.join("local-install.json")
    }

    /// Standalone CLI path decoupled from the desktop app bundle (Spec 012 §4.1):
    /// macOS/Linux `~/.local/bin/botseat`, Windows `%LOCALAPPDATA%\BotSeat\bin\botseat.exe`.
    pub fn managed_cli_path(&self) -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            canonical_cli_default_dir().join("bin").join("botseat.exe")
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(home) = std::env::var("HOME") {
                if !home.trim().is_empty() {
                    return PathBuf::from(home)
                        .join(".local")
                        .join("bin")
                        .join("botseat");
                }
            }
            self.app_data_dir.join("bin").join("botseat")
        }
    }

    pub fn resolve_cli_path(&self) -> (PathBuf, bool) {
        if let Some(ref custom) = self.cli_override {
            let exists = custom.is_file();
            return (custom.clone(), exists);
        }
        let managed = self.managed_cli_path();
        if managed.is_file() {
            return (managed, true);
        }
        if let Some(in_path) = find_binary_in_path("botseat") {
            return (in_path, true);
        }
        (managed, false)
    }

    pub fn load_meta(&self) -> LocalInstallMeta {
        let mut meta = fs::read_to_string(self.meta_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<LocalInstallMeta>(&raw).ok())
            .unwrap_or_default();
        if meta.install_dir.is_empty() {
            if let Some(ptr) = read_installation_location(&self.pointer_path()) {
                meta.install_dir = ptr.directory;
            } else {
                meta.install_dir = canonical_cli_default_dir().to_string_lossy().into_owned();
            }
        }
        // Also detect an existing CLI installation manifest directly on disk so tray/settings stay synced
        let manifest_path = Path::new(&meta.install_dir).join("installation.json");
        if !meta.installed && manifest_path.is_file() {
            meta.installed = true;
        }
        meta
    }

    pub fn resolved_install_dir(&self) -> PathBuf {
        let meta = self.load_meta();
        if !meta.install_dir.trim().is_empty() {
            PathBuf::from(meta.install_dir)
        } else {
            canonical_cli_default_dir()
        }
    }

    pub fn has_pending_resume(&self) -> bool {
        self.resolved_install_dir()
            .join("deploy-state.json")
            .is_file()
    }

    pub fn save_meta(&self, meta: &LocalInstallMeta) -> DesktopResult<()> {
        let path = self.meta_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                DesktopError::storage(format!("Failed to create local meta dir: {e}"))
            })?;
        }
        let tmp = path.with_extension("json.next");
        let json = serde_json::to_vec_pretty(meta)
            .map_err(|e| DesktopError::storage(format!("Failed to serialize local meta: {e}")))?;
        {
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts
                .open(&tmp)
                .map_err(|e| DesktopError::storage(format!("Failed to write local meta: {e}")))?;
            f.write_all(&json)
                .map_err(|e| DesktopError::storage(format!("Failed to write local meta: {e}")))?;
            f.sync_all()
                .map_err(|e| DesktopError::storage(format!("Failed to fsync local meta: {e}")))?;
        }
        fs::rename(&tmp, &path)
            .map_err(|e| DesktopError::storage(format!("Failed to commit local meta: {e}")))?;
        Ok(())
    }

    pub fn clear_meta(&self) {
        let _ = fs::remove_file(self.meta_path());
    }

    pub fn is_busy(&self) -> bool {
        self.mutation_lock.try_lock().is_err()
    }

    pub fn try_acquire_mutation_lock(&self) -> DesktopResult<tokio::sync::OwnedMutexGuard<()>> {
        self.mutation_lock.clone().try_lock_owned().map_err(|_| {
            DesktopError::new(
                "BUSY",
                "Another local deployment or service operation is already in progress",
            )
        })
    }

    pub fn verify_loopback_target(&self, server_url: &str) -> DesktopResult<LocalInstallMeta> {
        let meta = self.load_meta();
        let expected_port = if meta.api_port == 0 {
            DEFAULT_LOCAL_API_PORT
        } else {
            meta.api_port
        };
        if !can_manage_local_installation(server_url, expected_port) {
            return Err(DesktopError::new(
                "LOCAL_SERVER_REQUIRED",
                format!(
                    "Local service management requires loopback server on port {expected_port}"
                ),
            ));
        }
        Ok(meta)
    }

    pub fn status(&self) -> LocalDeployStatus {
        let (cli_path, cli_available) = self.resolve_cli_path();
        let meta = self.load_meta();
        let default_dir = canonical_cli_default_dir();
        let drives = list_storage_drives(&default_dir);
        let expected_core_services = expected_core_services_for_sandbox(&meta.sandbox_provider)
            .into_iter()
            .map(String::from)
            .collect();
        let has_pending_resume = Path::new(&meta.install_dir)
            .join("deploy-state.json")
            .is_file();
        LocalDeployStatus {
            cli_available,
            cli_path: cli_path.to_string_lossy().into_owned(),
            installed: meta.installed,
            api_port: meta.api_port,
            sandbox_provider: meta.sandbox_provider,
            engine: meta.engine,
            install_dir: meta.install_dir,
            drives,
            busy: self.is_busy(),
            expected_core_services,
            has_pending_resume,
        }
    }

    /// Executes a `botseat` CLI subcommand, automatically prepending `--dir <install_dir>` when
    /// a non-empty installation directory is active, passing secrets strictly via zeroized stdin,
    /// scrubbing stdout/stderr via `SecretRedactor`, and running in its own Unix process group
    /// so cancellation terminates the entire process tree cleanly.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_cli(
        &self,
        args: &[String],
        stdin_payload: Option<Zeroizing<String>>,
        secrets: Vec<Zeroizing<String>>,
        extra_env: HashMap<String, String>,
        timeout: Duration,
        deploy_cancel: Option<(String, PathBuf)>,
        mut on_progress: Option<Box<dyn FnMut(LocalDeployProgressEvent) + Send>>,
    ) -> DesktopResult<CliCommandOutcome> {
        let (cli_path, available) = self.resolve_cli_path();
        if !available {
            return Err(DesktopError::new(
                "CLI_NOT_FOUND",
                format!(
                    "BotSeat CLI binary was not found at '{}'. Download or install botseat CLI first.",
                    cli_path.display()
                ),
            ));
        }

        let redactor = SecretRedactor::from_secrets(secrets.iter().map(|s| s.as_str()));
        let deploy_id = deploy_cancel
            .as_ref()
            .map(|(id, _)| id.clone())
            .unwrap_or_default();

        // Prepend `--dir <install_dir>` unless caller explicitly passed `--dir`
        let mut full_args: Vec<String> = Vec::with_capacity(args.len() + 2);
        if !args.iter().any(|a| a == "--dir") {
            let dir = self.resolved_install_dir();
            if !dir.as_os_str().is_empty() {
                full_args.push("--dir".to_string());
                full_args.push(dir.to_string_lossy().into_owned());
            }
        }
        full_args.extend(args.iter().cloned());

        let mut cmd = Command::new(&cli_path);
        cmd.args(&full_args)
            .stdin(if stdin_payload.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        for (k, v) in &extra_env {
            cmd.env(k, v);
        }
        if let Some((_, ref cf)) = deploy_cancel {
            cmd.env("BOTSEAT_BOOTSTRAP_CANCEL_FILE", cf);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| DesktopError::internal(format!("Failed to spawn botseat CLI: {e}")))?;

        if let Some((ref id, ref cf)) = deploy_cancel {
            if let Ok(mut guard) = self.active.lock() {
                guard.deploy_id = Some(id.clone());
                guard.cancel_file = Some(cf.clone());
                guard.pid = child.id();
            }
        }

        if let Some(payload) = stdin_payload {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(payload.as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
        }

        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| DesktopError::internal("Failed to capture CLI stdout"))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| DesktopError::internal("Failed to capture CLI stderr"))?;

        let read_fut = async {
            let mut stdout_reader = BufReader::new(stdout_pipe).lines();
            let mut stderr_reader = BufReader::new(stderr_pipe).lines();

            let mut stdout_lines = Vec::new();
            let mut stderr_lines = Vec::new();
            let mut stdout_done = false;
            let mut stderr_done = false;

            while !stdout_done || !stderr_done {
                tokio::select! {
                    line = stdout_reader.next_line(), if !stdout_done => {
                        match line {
                            Ok(Some(raw)) => {
                                let safe = redactor.redact(&raw);
                                if let Some(ref mut cb) = on_progress {
                                    if let Some(ev) = parse_ndjson_progress(&deploy_id, &safe) {
                                        cb(ev);
                                    }
                                }
                                stdout_lines.push(safe);
                            }
                            _ => stdout_done = true,
                        }
                    }
                    line = stderr_reader.next_line(), if !stderr_done => {
                        match line {
                            Ok(Some(raw)) => {
                                let safe = redactor.redact(&raw);
                                if let Some(ref mut cb) = on_progress {
                                    cb(LocalDeployProgressEvent {
                                        deploy_id: deploy_id.clone(),
                                        kind: "log".to_string(),
                                        stage: None,
                                        message: safe.clone(),
                                        percent: None,
                                        error_code: None,
                                        error_field: None,
                                        action: None,
                                        payload: None,
                                    });
                                }
                                stderr_lines.push(safe);
                            }
                            _ => stderr_done = true,
                        }
                    }
                }
            }

            let status = child
                .wait()
                .await
                .map_err(|e| DesktopError::internal(format!("Failed waiting on CLI: {e}")))?;
            Ok::<_, DesktopError>((status, stdout_lines.join("\n"), stderr_lines.join("\n")))
        };

        let result = tokio::time::timeout(timeout, read_fut).await;

        if let Ok(mut guard) = self.active.lock() {
            if let Some(cf) = guard.cancel_file.take() {
                let _ = fs::remove_file(cf);
            }
            guard.deploy_id = None;
            guard.pid = None;
        }

        match result {
            Ok(Ok((status, stdout, stderr))) => {
                let exit_code = status.code().unwrap_or(-1);
                let json = parse_last_json_value(&stdout);
                Ok(CliCommandOutcome {
                    ok: status.success(),
                    exit_code,
                    stdout,
                    stderr,
                    json,
                })
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                if let Some(pid) = child.id() {
                    terminate_process_tree(pid).await;
                }
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                Err(DesktopError::new(
                    "CLI_TIMEOUT",
                    format!("BotSeat CLI command timed out after {}s", timeout.as_secs()),
                ))
            }
        }
    }

    /// Requests graceful cancellation via `BOTSEAT_BOOTSTRAP_CANCEL_FILE`,
    /// then escalates to killing the entire process group / process tree if still alive.
    pub async fn cancel_active_deploy(
        &self,
        expected_deploy_id: Option<&str>,
        grace: Duration,
    ) -> DesktopResult<bool> {
        let (cancel_file, pid) = {
            let guard = self
                .active
                .lock()
                .map_err(|_| DesktopError::internal("Active deploy lock poisoned"))?;
            if let Some(wanted) = expected_deploy_id {
                if guard.deploy_id.as_deref() != Some(wanted) {
                    return Ok(false);
                }
            }
            (guard.cancel_file.clone(), guard.pid)
        };

        let Some(cf) = cancel_file else {
            return Ok(false);
        };

        if let Some(parent) = cf.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&cf, b"cancel\n");

        if let Some(child_pid) = pid {
            tokio::time::sleep(grace).await;
            let still_same = self
                .active
                .lock()
                .ok()
                .and_then(|g| g.pid)
                .is_some_and(|p| p == child_pid);
            if still_same {
                terminate_process_tree(child_pid).await;
            }
        }
        Ok(true)
    }
}

/// Builds strict CLI arguments for `botseat resources set ... --json --yes`
/// matching `crates/botseat-cli/src/args.rs::ResourcesSubcommand::Set` (P0-1).
pub fn build_resources_set_args(req: &ResourcesSetRequest) -> DesktopResult<Vec<String>> {
    let mut args = vec!["resources".to_string(), "set".to_string()];
    let mut any_field = false;

    if let Some(ref mem) = req.computer_memory {
        let trimmed = mem.trim();
        if !trimmed.is_empty() {
            args.push("--computer-memory".to_string());
            args.push(trimmed.to_string());
            any_field = true;
        }
    }
    if let Some(ref dmem) = req.desktop_memory {
        let trimmed = dmem.trim();
        if !trimmed.is_empty() {
            args.push("--desktop-memory".to_string());
            args.push(trimmed.to_string());
            any_field = true;
        }
    }
    if let Some(ref cpu) = req.computer_cpu {
        let trimmed = cpu.trim();
        if !trimmed.is_empty() {
            args.push("--computer-cpu".to_string());
            args.push(trimmed.to_string());
            any_field = true;
        }
    }
    if let Some(conc) = req.worker_concurrency {
        if !(1..=64).contains(&conc) {
            return Err(DesktopError::invalid_input(
                "workerConcurrency must be between 1 and 64",
            ));
        }
        args.push("--worker-concurrency".to_string());
        args.push(conc.to_string());
        any_field = true;
    }
    if let Some(ref emem) = req.engine_memory {
        let trimmed = emem.trim();
        if !trimmed.is_empty() {
            args.push("--engine-memory".to_string());
            args.push(trimmed.to_string());
            any_field = true;
        }
    }
    if let Some(ecpu) = req.engine_cpu {
        if !(1..=128).contains(&ecpu) {
            return Err(DesktopError::invalid_input(
                "engineCpu must be between 1 and 128",
            ));
        }
        args.push("--engine-cpu".to_string());
        args.push(ecpu.to_string());
        any_field = true;
    }
    if req.apply_wslconfig {
        args.push("--apply-wslconfig".to_string());
    }
    if req.restart_wsl {
        args.push("--restart-wsl".to_string());
    }

    if !any_field {
        return Err(DesktopError::invalid_input(
            "At least one resource quota field must be provided",
        ));
    }

    args.push("--json".to_string());
    args.push("--yes".to_string());
    Ok(args)
}

/// Builds strict stdin JSON for `botseat proxy set|test --config-stdin`
/// matching `crates/botseat-cli/src/commands/proxy.rs::LocalProxyUpdate` (P0-2):
/// - Required `mode: "off" | "manual" | "system"`
/// - Preserves original host (CLI performs container-side loopback remapping itself;
///   host-side `proxy test` connects directly to `127.0.0.1`!)
/// - Omits `password` completely when not explicitly supplied so CLI keeps existing saved password
pub fn build_proxy_stdin_payload(
    req: &ProxyConfigRequest,
) -> DesktopResult<(Zeroizing<String>, Vec<Zeroizing<String>>)> {
    let mode = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "off" | "manual" | "system") {
        return Err(DesktopError::invalid_input(
            "Proxy mode must be off, manual, or system",
        ));
    }
    let protocol = req.protocol.trim().to_ascii_lowercase();
    if !matches!(protocol.as_str(), "http" | "https" | "socks5") {
        return Err(DesktopError::invalid_input(
            "Proxy protocol must be http, https, or socks5",
        ));
    }

    let host = req
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let port = req.port.filter(|p| *p > 0);

    if mode != "off" && (host.is_none() || port.is_none()) {
        return Err(DesktopError::invalid_input(
            "Proxy host and port are required when proxy mode is manual or system",
        ));
    }

    let mut obj = serde_json::Map::new();
    obj.insert("schemaVersion".to_string(), serde_json::json!(1));
    obj.insert("mode".to_string(), serde_json::json!(mode));
    obj.insert("protocol".to_string(), serde_json::json!(protocol));
    if let Some(h) = host {
        obj.insert("host".to_string(), serde_json::json!(h));
    }
    if let Some(p) = port {
        obj.insert("port".to_string(), serde_json::json!(p));
    }
    if let Some(u) = req
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert("username".to_string(), serde_json::json!(u));
    }

    let mut secrets = Vec::new();
    if let Some(ref pwd) = req.password {
        if !pwd.is_empty() {
            obj.insert("password".to_string(), serde_json::json!(pwd));
            secrets.push(Zeroizing::new(pwd.clone()));
        }
    }
    obj.insert(
        "clearPassword".to_string(),
        serde_json::json!(req.clear_password),
    );
    if let Some(np) = req
        .no_proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert("noProxy".to_string(), serde_json::json!(np));
    }
    obj.insert(
        "applyToContainers".to_string(),
        serde_json::json!(req.apply_to_containers),
    );
    obj.insert(
        "applyToDockerDaemon".to_string(),
        serde_json::json!(req.apply_to_docker_daemon),
    );

    let payload = serde_json::to_string(&serde_json::Value::Object(obj))
        .map_err(|e| DesktopError::internal(format!("Failed to encode proxy config: {e}")))?;
    Ok((Zeroizing::new(payload), secrets))
}

fn find_binary_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(target_os = "windows")]
    let file_name = format!("{name}.exe");
    #[cfg(not(target_os = "windows"))]
    let file_name = name.to_string();

    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&file_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn parse_ndjson_progress(deploy_id: &str, line: &str) -> Option<LocalDeployProgressEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return Some(LocalDeployProgressEvent {
            deploy_id: deploy_id.to_string(),
            kind: "log".to_string(),
            stage: None,
            message: trimmed.to_string(),
            percent: None,
            error_code: None,
            error_field: None,
            action: None,
            payload: None,
        });
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let kind = val
        .get("type")
        .or_else(|| val.get("kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("log")
        .to_string();
    let stage = val.get("stage").and_then(|v| v.as_str()).map(String::from);
    let message = val
        .get("message")
        .or_else(|| val.get("detail"))
        .and_then(|v| v.as_str())
        .unwrap_or(trimmed)
        .to_string();
    let percent = val.get("percent").and_then(|v| v.as_f64());
    let error_code = val
        .get("code")
        .or_else(|| val.get("error").and_then(|e| e.get("code")))
        .and_then(|v| v.as_str())
        .map(String::from);
    let error_field = val
        .get("field")
        .or_else(|| val.get("error").and_then(|e| e.get("field")))
        .and_then(|v| v.as_str())
        .map(String::from);
    let action = val.get("action").and_then(|v| v.as_str()).map(String::from);
    Some(LocalDeployProgressEvent {
        deploy_id: deploy_id.to_string(),
        kind,
        stage,
        message,
        percent,
        error_code,
        error_field,
        action,
        payload: Some(val),
    })
}

fn parse_last_json_value(stdout: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        return Some(v);
    }
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                return Some(v);
            }
        }
    }
    None
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn terminate_process_tree(pid: u32) {
    #[cfg(unix)]
    {
        // Because `cmd.process_group(0)` places child in its own PGID == pid,
        // signaling `-pid` cleanly terminates the entire child process tree
        // without blocking a Tokio worker thread.
        unsafe {
            let pgid = -(pid as libc::pid_t);
            libc::kill(pgid, libc::SIGTERM);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        unsafe {
            let pgid = -(pid as libc::pid_t);
            libc::kill(pgid, libc::SIGKILL);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await;
    }
}

/// Detects host physical memory and free disk space on the target install volume (Req 6.1).
pub fn detect_host_memory_and_disk(target_dir: &Path) -> (u64, u64) {
    (
        detect_total_memory_bytes(),
        detect_free_disk_bytes(target_dir),
    )
}

fn detect_total_memory_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    {
        let mut mib = [libc::CTL_HW, libc::HW_MEMSIZE];
        let mut mem_bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                (&mut mem_bytes as *mut u64).cast::<libc::c_void>(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 {
            return mem_bytes;
        }
        0
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = fs::read_to_string("/proc/meminfo") {
            for line in raw.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb_str) = rest.split_whitespace().next() {
                        if let Ok(kb) = kb_str.parse::<u64>() {
                            return kb.saturating_mul(1024);
                        }
                    }
                }
            }
        }
        0
    }
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
            return status.ullTotalPhys;
        }
        0
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        0
    }
}

fn detect_free_disk_bytes(target_dir: &Path) -> u64 {
    let mut probe = target_dir.to_path_buf();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent.to_path_buf();
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        if let Ok(c_path) = CString::new(probe.as_os_str().as_bytes()) {
            let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0 {
                return u64::from(stat.f_bavail).saturating_mul(stat.f_frsize);
            }
        }
        0
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::PCWSTR;
        let path_w: Vec<u16> = OsStr::new(&probe)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_avail: u64 = 0;
        if unsafe {
            GetDiskFreeSpaceExW(PCWSTR(path_w.as_ptr()), Some(&mut free_avail), None, None)
        }
        .is_ok()
        {
            return free_avail;
        }
        0
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = probe;
        0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SimpleSemver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl SimpleSemver {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let without_build = trimmed.split('+').next()?.trim();
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => {
                if p.is_empty() {
                    return None;
                }
                (c, Some(p.to_string()))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease: pre,
        })
    }
}

impl Ord for SimpleSemver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let a_ids: Vec<&str> = a.split('.').collect();
                    let b_ids: Vec<&str> = b.split('.').collect();
                    for (ai, bi) in a_ids.iter().zip(b_ids.iter()) {
                        let ord = match (ai.parse::<u64>(), bi.parse::<u64>()) {
                            (Ok(an), Ok(bn)) => an.cmp(&bn),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => ai.cmp(bi),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    a_ids.len().cmp(&b_ids.len())
                }
            },
            ord => ord,
        }
    }
}

impl PartialOrd for SimpleSemver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses `botseat --version` stdout (e.g. `"botseat 0.1.0"`, `"botseat version 0.1.0"`,
/// or `"v0.1.0"`) into a validated semver string. Requires the character after an optional
/// leading `v`/`V` to be an ASCII digit so words like `"version"` are skipped cleanly.
pub fn parse_cli_version_output(raw: &str) -> Option<String> {
    let first_line = raw.lines().next()?.trim();
    for part in first_line.split_whitespace() {
        let candidate = part.strip_prefix(['v', 'V']).unwrap_or(part);
        if !candidate.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        if SimpleSemver::parse(candidate).is_some() {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Returns `true` ONLY when the installed standalone `botseat` CLI semver is strictly older
/// than the running desktop version (`installed < expected`). Never silently downgrades a newer
/// CLI that the user already upgraded via `botseat update` (Req 6.5).
pub fn cli_version_needs_reconcile(installed: Option<&str>, desktop_version: &str) -> bool {
    let Some(expected) = SimpleSemver::parse(desktop_version) else {
        return false;
    };
    let Some(actual) = installed.and_then(SimpleSemver::parse) else {
        return false;
    };
    actual < expected
}

fn emit_progress(app: &AppHandle, event: LocalDeployProgressEvent) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, LOCAL_DEPLOY_PROGRESS_EVENT, event);
}

#[cfg(target_os = "macos")]
fn desktop_autostart_plist_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join("Library/LaunchAgents/dev.botseat.desktop.plist"))
}

fn get_desktop_autostart_status() -> DesktopAutostartStatus {
    #[cfg(target_os = "macos")]
    {
        if let Some(plist) = desktop_autostart_plist_path() {
            if let Ok(raw) = fs::read_to_string(plist) {
                return DesktopAutostartStatus {
                    enabled: true,
                    minimized_to_tray: raw.contains("--minimized"),
                    supported: true,
                };
            }
            return DesktopAutostartStatus {
                enabled: false,
                minimized_to_tray: false,
                supported: true,
            };
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "BotSeatDesktop",
            ])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                return DesktopAutostartStatus {
                    enabled: true,
                    minimized_to_tray: text.contains("--minimized"),
                    supported: true,
                };
            }
        }
        return DesktopAutostartStatus {
            enabled: false,
            minimized_to_tray: false,
            supported: true,
        };
    }
    DesktopAutostartStatus {
        enabled: false,
        minimized_to_tray: false,
        supported: false,
    }
}

fn set_desktop_autostart_status(
    enabled: bool,
    minimized_to_tray: bool,
) -> DesktopResult<DesktopAutostartStatus> {
    let exe = std::env::current_exe()
        .map_err(|e| DesktopError::internal(format!("Failed to resolve current exe: {e}")))?
        .to_string_lossy()
        .into_owned();

    #[cfg(target_os = "macos")]
    {
        let plist = desktop_autostart_plist_path()
            .ok_or_else(|| DesktopError::internal("HOME directory is unavailable"))?;
        if enabled {
            if let Some(parent) = plist.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    DesktopError::storage(format!("Failed to create LaunchAgents dir: {e}"))
                })?;
            }
            let min_arg = if minimized_to_tray {
                "<string>--minimized</string>"
            } else {
                ""
            };
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.botseat.desktop</string>
  <key>ProgramArguments</key><array><string>{exe}</string>{min_arg}</array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#
            );
            fs::write(&plist, xml)
                .map_err(|e| DesktopError::storage(format!("Failed to write LaunchAgent: {e}")))?;
        } else if plist.is_file() {
            let _ = fs::remove_file(&plist);
        }
        Ok(DesktopAutostartStatus {
            enabled,
            minimized_to_tray: enabled && minimized_to_tray,
            supported: true,
        })
    }

    #[cfg(target_os = "windows")]
    {
        if enabled {
            let val = if minimized_to_tray {
                format!("\"{exe}\" --minimized")
            } else {
                format!("\"{exe}\"")
            };
            let status = std::process::Command::new("reg")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "BotSeatDesktop",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &val,
                    "/f",
                ])
                .status()
                .map_err(|e| DesktopError::internal(format!("Failed to update Run key: {e}")))?;
            if !status.success() {
                return Err(DesktopError::internal("reg add failed"));
            }
        } else {
            let _ = std::process::Command::new("reg")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "BotSeatDesktop",
                    "/f",
                ])
                .status();
        }
        return Ok(DesktopAutostartStatus {
            enabled,
            minimized_to_tray: enabled && minimized_to_tray,
            supported: true,
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (exe, enabled, minimized_to_tray);
        Ok(DesktopAutostartStatus {
            enabled: false,
            minimized_to_tray: false,
            supported: false,
        })
    }
}

// ---------- Tauri Commands (all strictly main-window only) ----------

#[tauri::command]
pub async fn local_deploy_status(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
) -> DesktopResult<LocalDeployStatus> {
    ensure_main_window(&window, "local_deploy_status")?;
    Ok(manager.status())
}

#[tauri::command]
pub async fn local_deploy_engines(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    api_port: Option<u16>,
    include_container_engines: Option<bool>,
) -> DesktopResult<EnginePreflightSnapshot> {
    ensure_main_window(&window, "local_deploy_engines")?;
    let (cli_path, cli_available) = manager.resolve_cli_path();
    let default_dir = canonical_cli_default_dir();
    let port_to_check = api_port.unwrap_or(DEFAULT_LOCAL_API_PORT);
    let default_port_available = StdTcpListener::bind(("127.0.0.1", port_to_check)).is_ok();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let (drives, (total_memory_bytes, free_disk_bytes)) = tokio::task::spawn_blocking({
        let d = default_dir.clone();
        move || {
            let drives = list_storage_drives(&d);
            let mem_disk = detect_host_memory_and_disk(&d);
            (drives, mem_disk)
        }
    })
    .await
    .unwrap_or_else(|_| (Vec::new(), (0, 0)));

    // Spec 007.2 Property 1: Do NOT invoke `docker` / `limactl` / `wsl.exe` when opening the
    // wizard in default container-free native mode; only probe container engines when requested.
    let probe_containers = include_container_engines.unwrap_or(false);
    let (external_engine, managed_engine) = if cli_available && probe_containers {
        let ext = manager
            .run_cli(
                &[
                    "engine".into(),
                    "status".into(),
                    "--json".into(),
                    "--engine".into(),
                    "external".into(),
                ],
                None,
                Vec::new(),
                HashMap::new(),
                Duration::from_secs(10),
                None,
                None,
            )
            .await
            .ok()
            .and_then(|r| r.json);
        let mng = manager
            .run_cli(
                &[
                    "engine".into(),
                    "status".into(),
                    "--json".into(),
                    "--engine".into(),
                    "managed".into(),
                ],
                None,
                Vec::new(),
                HashMap::new(),
                Duration::from_secs(10),
                None,
                None,
            )
            .await
            .ok()
            .and_then(|r| r.json);
        (ext, mng)
    } else {
        (None, None)
    };

    Ok(EnginePreflightSnapshot {
        cli_available,
        cli_path: cli_path.to_string_lossy().into_owned(),
        cpu_cores,
        total_memory_bytes,
        free_disk_bytes,
        default_port_available,
        default_install_dir: default_dir.to_string_lossy().into_owned(),
        drives,
        has_pending_resume: manager.has_pending_resume(),
        external_engine,
        managed_engine,
    })
}

#[tauri::command]
pub async fn local_deploy_drives(window: WebviewWindow) -> DesktopResult<Vec<DriveCandidate>> {
    ensure_main_window(&window, "local_deploy_drives")?;
    let default_dir = canonical_cli_default_dir();
    tokio::task::spawn_blocking(move || list_storage_drives(&default_dir))
        .await
        .map_err(|e| DesktopError::internal(format!("Drive enumeration failed: {e}")))
}

#[tauri::command]
pub async fn local_deploy_set_location(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    install_dir: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "local_deploy_set_location")?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let pointer = manager.pointer_path();
    tokio::task::spawn_blocking(move || write_installation_location(&pointer, &install_dir))
        .await
        .map_err(|e| DesktopError::internal(format!("Pointer write task failed: {e}")))?
}

/// Host-controlled verified download of the standalone `botseat` CLI binary (Spec 012 Task 5.1,
/// aligned with Spec 003.1 `.github/workflows/cli-release.yml`).
/// The renderer can ONLY pass the desired release `version` (defaults to desktop app version);
/// the host fetches official `SHA256SUMS` + `SHA256SUMS.sigstore.json` (or `.sig` if
/// `BOTSEAT_RELEASE_PUBKEY_HEX` is explicitly configured) and verifies cryptographically before
/// atomic replacement — never accepting untrusted keys or URLs.
#[tauri::command]
pub async fn local_deploy_ensure_cli(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    version: Option<String>,
) -> DesktopResult<String> {
    ensure_main_window(&window, "local_deploy_ensure_cli")?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let raw_version = version
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| app.package_info().version.to_string());
    let release_version = normalize_release_tag(&raw_version)?;
    let asset_name = canonical_cli_asset_name();
    let dest = manager.managed_cli_path();
    let cache_dir = app
        .path()
        .app_cache_dir()
        .unwrap_or_else(|_| manager.app_data_dir().join("cache"));

    let release_base_url = resolve_official_release_base_url()?;
    let downloader = VerifiedDownloader::for_official_releases(cache_dir)?;
    let deploy_id = uuid::Uuid::new_v4().to_string();
    let app_clone = app.clone();
    let deploy_id_clone = deploy_id.clone();

    let result = downloader
        .download_signed_release_asset(
            &release_base_url,
            &release_version,
            asset_name,
            dest,
            true,
            move |p: DownloadProgress| {
                let pct = p
                    .total_bytes
                    .filter(|t| *t > 0)
                    .map(|t| (p.downloaded_bytes as f64 / t as f64) * 100.0);
                emit_progress(
                    &app_clone,
                    LocalDeployProgressEvent {
                        deploy_id: deploy_id_clone.clone(),
                        kind: "download".to_string(),
                        stage: Some("cli-download".to_string()),
                        message: format!("Downloaded {} bytes", p.downloaded_bytes),
                        percent: pct,
                        error_code: None,
                        error_field: None,
                        action: None,
                        payload: serde_json::to_value(&p).ok(),
                    },
                );
            },
        )
        .await?;

    Ok(result.destination.to_string_lossy().into_owned())
}

/// Checks whether the installed standalone `botseat` CLI version matches the running desktop version
/// so post-self-update CLI reconciliation can be offered/triggered (Spec 012 Req 6.5).
#[tauri::command]
pub async fn local_deploy_cli_reconcile_status(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
) -> DesktopResult<CliVersionReconcileStatus> {
    ensure_main_window(&window, "local_deploy_cli_reconcile_status")?;
    let expected_version = app.package_info().version.to_string();
    let (cli_path, cli_available) = manager.resolve_cli_path();
    if !cli_available {
        return Ok(CliVersionReconcileStatus {
            cli_available: false,
            installed_version: None,
            expected_version,
            needs_reconcile: false,
        });
    }

    let out = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new(&cli_path)
            .arg("--version")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);

    let installed_version = out
        .filter(|o| o.status.success())
        .and_then(|o| parse_cli_version_output(&String::from_utf8_lossy(&o.stdout)));
    let needs_reconcile =
        cli_version_needs_reconcile(installed_version.as_deref(), &expected_version);

    Ok(CliVersionReconcileStatus {
        cli_available: true,
        installed_version,
        expected_version,
        needs_reconcile,
    })
}

/// Reconciles (upgrades/syncs) the standalone `botseat` CLI binary to match the current desktop
/// version through `VerifiedDownloader` (Spec 012 Req 6.5).
#[tauri::command]
pub async fn local_deploy_reconcile_cli(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
) -> DesktopResult<String> {
    ensure_main_window(&window, "local_deploy_reconcile_cli")?;
    let expected = format!("v{}", app.package_info().version);
    local_deploy_ensure_cli(window, app, manager, Some(expected)).await
}

#[tauri::command]
pub async fn local_deploy_start(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    request: LocalDeployStartRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_deploy_start")?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let engine = request.engine.trim().to_ascii_lowercase();
    if !matches!(engine.as_str(), "auto" | "native" | "external" | "managed") {
        return Err(DesktopError::invalid_input(
            "Engine must be auto, native, external, or managed",
        ));
    }
    let sandbox = validate_sandbox_provider(&request.sandbox_provider)?;
    if request.api_port < 1024 {
        return Err(DesktopError::invalid_input(
            "API port must be between 1024 and 65535",
        ));
    }
    if request.owner_username.trim().is_empty() || request.owner_password.len() < 8 {
        return Err(DesktopError::invalid_input(
            "Owner username and password (>= 8 chars) are required",
        ));
    }

    let owner_pwd = Zeroizing::new(request.owner_password);
    let target_dir = request
        .install_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| canonical_cli_default_dir().to_string_lossy().into_owned());

    #[cfg(target_os = "windows")]
    write_installation_location(&manager.pointer_path(), &target_dir)?;

    let stdin_json = Zeroizing::new(
        serde_json::json!({
            "schemaVersion": 1,
            "owner": {
                "username": request.owner_username.trim(),
                "password": owner_pwd.as_str(),
            }
        })
        .to_string(),
    );

    let args = vec![
        "--dir".to_string(),
        target_dir.clone(),
        "bootstrap".to_string(),
        "--json-progress".to_string(),
        "--engine".to_string(),
        engine.clone(),
        "--api-port".to_string(),
        request.api_port.to_string(),
        "--sandbox".to_string(),
        sandbox.clone(),
    ];

    let deploy_id = uuid::Uuid::new_v4().to_string();
    let cancel_file = manager
        .app_data_dir()
        .join(format!("cancel-{deploy_id}.flag"));
    let app_clone = app.clone();
    let outcome = manager
        .run_cli(
            &args,
            Some(stdin_json),
            vec![owner_pwd],
            HashMap::new(),
            Duration::from_secs(900),
            Some((deploy_id, cancel_file)),
            Some(Box::new(move |ev| emit_progress(&app_clone, ev))),
        )
        .await?;

    if outcome.ok {
        manager.save_meta(&LocalInstallMeta {
            installed: true,
            api_port: request.api_port,
            sandbox_provider: sandbox,
            engine,
            install_dir: target_dir,
            updated_at_ms: now_unix_ms(),
        })?;
        crate::tray::schedule_tray_refresh(app);
    }

    Ok(outcome)
}

#[tauri::command]
pub async fn local_deploy_cancel(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    deploy_id: Option<String>,
) -> DesktopResult<bool> {
    ensure_main_window(&window, "local_deploy_cancel")?;
    manager
        .cancel_active_deploy(deploy_id.as_deref(), Duration::from_secs(3))
        .await
}

fn validate_ssh_discover_request(
    req: &SshDiscoverRequest,
) -> DesktopResult<(Zeroizing<String>, Vec<Zeroizing<String>>)> {
    let host = req.host.trim();
    if host.is_empty()
        || host.len() > 255
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(DesktopError::invalid_input("Invalid SSH host address"));
    }
    let user = req.username.trim();
    if user.is_empty()
        || user.len() > 128
        || user.starts_with('-')
        || user.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(DesktopError::invalid_input("Invalid SSH username"));
    }
    if req.port == 0 {
        return Err(DesktopError::invalid_input("Invalid SSH port"));
    }

    let mut secrets = Vec::new();
    match &req.auth {
        SshAuthRequest::Agent => {}
        SshAuthRequest::Key {
            key_path,
            passphrase,
        } => {
            if key_path.trim().is_empty() {
                return Err(DesktopError::invalid_input(
                    "SSH private key path is required",
                ));
            }
            if let Some(pp) = passphrase.as_deref().filter(|s| !s.is_empty()) {
                secrets.push(Zeroizing::new(pp.to_string()));
            }
        }
        SshAuthRequest::Password { password } => {
            if password.is_empty() {
                return Err(DesktopError::invalid_input("SSH password is required"));
            }
            secrets.push(Zeroizing::new(password.clone()));
        }
    }

    let json_text = serde_json::to_string(req)
        .map_err(|e| DesktopError::internal(format!("Failed to encode SSH payload: {e}")))?;
    Ok((Zeroizing::new(json_text), secrets))
}

#[tauri::command]
pub async fn local_migrate_discover_local(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    source_dir: Option<String>,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_migrate_discover_local")?;
    let mut args = vec!["migrate".to_string(), "discover".to_string()];
    if let Some(dir) = source_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--source-dir".to_string());
        args.push(dir.to_string());
    }
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(30),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_migrate_discover_ssh(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    request: SshDiscoverRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_migrate_discover_ssh")?;
    let (stdin_json, secrets) = validate_ssh_discover_request(&request)?;
    let args = vec![
        "migrate".to_string(),
        "discover".to_string(),
        "--ssh-stdin".to_string(),
    ];
    manager
        .run_cli(
            &args,
            Some(stdin_json),
            secrets,
            HashMap::new(),
            Duration::from_secs(45),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_migrate_start(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    request: LocalMigrateStartRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_migrate_start")?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let source_kind = request.source_kind.trim().to_ascii_lowercase();
    if !matches!(source_kind.as_str(), "local" | "ssh") {
        return Err(DesktopError::invalid_input(
            "Migration sourceKind must be local or ssh",
        ));
    }

    let mut secrets = Vec::new();
    if source_kind == "ssh" {
        let ssh = request
            .ssh
            .as_ref()
            .ok_or_else(|| DesktopError::invalid_input("SSH details are required"))?;
        let (_, ssh_secrets) = validate_ssh_discover_request(ssh)?;
        secrets.extend(ssh_secrets);
    } else if request
        .source_install_dir
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
        && request
            .source_compose_project
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        return Err(DesktopError::invalid_input(
            "Select a local OutcomeGo instance before migrating",
        ));
    }

    let mut input = serde_json::json!({
        "schemaVersion": 1,
        "migration": {
            "sourceKind": source_kind,
            "installDir": request.source_install_dir,
            "composeProject": request.source_compose_project,
            "ssh": request.ssh,
            "stopSourceServices": request.stop_source_services,
            "copyWorkspace": request.copy_workspace,
            "copyAgentData": request.copy_agent_data,
        }
    });
    let (args, local_meta) = match request.target {
        MigrationTarget::Connected {
            target_url,
            setup_code,
            upload_ticket,
        } => {
            input["targetUrl"] = target_url.into();
            if let Some(code) = setup_code {
                input["setupCode"] = code.clone().into();
                secrets.push(Zeroizing::new(code));
            }
            if let Some(ticket) = upload_ticket {
                input["uploadTicket"] = ticket.clone().into();
                secrets.push(Zeroizing::new(ticket));
            }
            (vec!["migrate".to_string(), "push".to_string()], None)
        }
        MigrationTarget::Deploy {
            engine,
            api_port,
            sandbox_provider,
            install_dir,
        } => {
            let engine = engine.trim().to_ascii_lowercase();
            if !matches!(engine.as_str(), "auto" | "native" | "external" | "managed") {
                return Err(DesktopError::invalid_input(
                    "Engine must be auto, native, external, or managed",
                ));
            }
            let sandbox = validate_sandbox_provider(&sandbox_provider)?;
            if api_port < 1024 {
                return Err(DesktopError::invalid_input(
                    "API port must be between 1024 and 65535",
                ));
            }
            let target_dir = install_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| canonical_cli_default_dir().to_string_lossy().into_owned());
            #[cfg(target_os = "windows")]
            write_installation_location(&manager.pointer_path(), &target_dir)?;
            let args = vec![
                "--dir".to_string(),
                target_dir.clone(),
                "bootstrap".to_string(),
                "--json-progress".to_string(),
                "--engine".to_string(),
                engine.clone(),
                "--api-port".to_string(),
                api_port.to_string(),
                "--sandbox".to_string(),
                sandbox.clone(),
            ];
            (
                args,
                Some(LocalInstallMeta {
                    installed: true,
                    api_port,
                    sandbox_provider: sandbox,
                    engine,
                    install_dir: target_dir,
                    updated_at_ms: now_unix_ms(),
                }),
            )
        }
    };
    let stdin_json = Zeroizing::new(input.to_string());
    drop(input);

    let deploy_id = uuid::Uuid::new_v4().to_string();
    let cancel_file = manager
        .app_data_dir()
        .join(format!("cancel-{deploy_id}.flag"));
    let app_clone = app.clone();
    let outcome = manager
        .run_cli(
            &args,
            Some(stdin_json),
            secrets,
            HashMap::new(),
            Duration::from_secs(1800),
            Some((deploy_id, cancel_file)),
            Some(Box::new(move |ev| emit_progress(&app_clone, ev))),
        )
        .await?;

    if let Some(mut meta) = local_meta.filter(|_| outcome.ok) {
        meta.updated_at_ms = now_unix_ms();
        manager.save_meta(&meta)?;
        crate::tray::schedule_tray_refresh(app);
    }

    Ok(outcome)
}

#[tauri::command]
pub async fn local_server_enable_wsl(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_enable_wsl")?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let args = vec![
        "engine".to_string(),
        "enable-wsl".to_string(),
        "--yes".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_status(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_status")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = vec!["status".to_string(), "--json".to_string()];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(15),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_containers(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_containers")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = vec![
        "containers".to_string(),
        "--json".to_string(),
        "--stats".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(20),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_lifecycle(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    action: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_lifecycle")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let normalized = action.trim().to_ascii_lowercase();
    let args = match normalized.as_str() {
        "start" => vec!["start".to_string()],
        "stop" => vec!["stop".to_string()],
        "restart" => vec![
            "restart".to_string(),
            "--json".to_string(),
            "--yes".to_string(),
        ],
        _ => {
            return Err(DesktopError::invalid_input(
                "Lifecycle action must be start, stop, or restart",
            ));
        }
    };

    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await?;
    crate::tray::schedule_tray_refresh(app);
    Ok(outcome)
}

#[tauri::command]
pub async fn local_server_restart_service(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    service: String,
    is_enterprise: bool,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_restart_service")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let safe_service = validate_local_service_name(&service, is_enterprise)?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let args = vec![
        "restart".to_string(),
        safe_service,
        "--json".to_string(),
        "--yes".to_string(),
    ];
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await?;
    crate::tray::schedule_tray_refresh(app);
    Ok(outcome)
}

#[tauri::command]
pub async fn local_server_logs(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    service: String,
    tail: u32,
    is_enterprise: bool,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_logs")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let safe_service = validate_local_service_name(&service, is_enterprise)?;
    let clamped_tail = tail.clamp(10, 1000);

    let args = vec![
        "logs".to_string(),
        safe_service,
        "--tail".to_string(),
        clamped_tail.to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(30),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_resources_get(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_resources_get")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = vec![
        "resources".to_string(),
        "status".to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(15),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_resources_set(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    request: ResourcesSetRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_resources_set")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let args = build_resources_set_args(&request)?;

    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_proxy_get(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_proxy_get")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = vec![
        "proxy".to_string(),
        "status".to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(15),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_proxy_set(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    request: ProxyConfigRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_proxy_set")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let (payload, secrets) = build_proxy_stdin_payload(&request)?;

    let args = vec![
        "proxy".to_string(),
        "set".to_string(),
        "--config-stdin".to_string(),
        "--yes".to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            Some(payload),
            secrets,
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_proxy_test(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    request: ProxyConfigRequest,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_proxy_test")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let (payload, secrets) = build_proxy_stdin_payload(&request)?;

    let args = vec![
        "proxy".to_string(),
        "test".to_string(),
        "--config-stdin".to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            Some(payload),
            secrets,
            HashMap::new(),
            Duration::from_secs(30),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn system_proxy_detect(window: WebviewWindow) -> DesktopResult<DetectedSystemProxy> {
    ensure_main_window(&window, "system_proxy_detect")?;
    tokio::task::spawn_blocking(detect_system_proxy)
        .await
        .map_err(|e| DesktopError::internal(format!("System proxy detection failed: {e}")))
}

#[tauri::command]
pub async fn local_server_autostart_get(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_autostart_get")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = vec![
        "autostart".to_string(),
        "status".to_string(),
        "--json".to_string(),
    ];
    manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(15),
            None,
            None,
        )
        .await
}

#[tauri::command]
pub async fn local_server_autostart_set(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    enabled: bool,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_autostart_set")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let args = vec![
        "autostart".to_string(),
        "set".to_string(),
        "--enabled".to_string(),
        if enabled { "true" } else { "false" }.to_string(),
        "--json".to_string(),
    ];
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(30),
            None,
            None,
        )
        .await?;
    crate::tray::schedule_tray_refresh(app);
    Ok(outcome)
}

#[tauri::command]
pub async fn desktop_autostart_get(window: WebviewWindow) -> DesktopResult<DesktopAutostartStatus> {
    ensure_main_window(&window, "desktop_autostart_get")?;
    tokio::task::spawn_blocking(get_desktop_autostart_status)
        .await
        .map_err(|e| DesktopError::internal(format!("Autostart query failed: {e}")))
}

#[tauri::command]
pub async fn desktop_autostart_set(
    window: WebviewWindow,
    enabled: bool,
    minimized_to_tray: bool,
) -> DesktopResult<DesktopAutostartStatus> {
    ensure_main_window(&window, "desktop_autostart_set")?;
    tokio::task::spawn_blocking(move || set_desktop_autostart_status(enabled, minimized_to_tray))
        .await
        .map_err(|e| DesktopError::internal(format!("Autostart update failed: {e}")))?
}

#[tauri::command]
pub async fn background_prefs_get(
    window: WebviewWindow,
    prefs: State<'_, PrefsStore>,
) -> DesktopResult<BackgroundPrefsView> {
    ensure_main_window(&window, "background_prefs_get")?;
    Ok(BackgroundPrefsView {
        stop_service_on_quit: prefs.get().stop_service_on_quit,
    })
}

#[tauri::command]
pub async fn background_prefs_set(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    stop_service_on_quit: bool,
) -> DesktopResult<BackgroundPrefsView> {
    ensure_main_window(&window, "background_prefs_set")?;
    let updated = prefs.update(DesktopPrefsPatch {
        stop_service_on_quit: Some(stop_service_on_quit),
        ..Default::default()
    })?;
    crate::tray::schedule_tray_refresh(app);
    Ok(BackgroundPrefsView {
        stop_service_on_quit: updated.stop_service_on_quit,
    })
}

#[tauri::command]
pub async fn local_server_uninstall(
    window: WebviewWindow,
    app: AppHandle,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    purge: bool,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_uninstall")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;

    let mut args = vec!["uninstall".to_string(), "--yes".to_string()];
    if purge {
        args.push("--purge".to_string());
    }
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(180),
            None,
            None,
        )
        .await?;
    if outcome.ok {
        manager.clear_meta();
        crate::tray::schedule_tray_refresh(app);
    }
    Ok(outcome)
}

#[tauri::command]
pub async fn local_server_export_diagnostics(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<String> {
    ensure_main_window(&window, "local_server_export_diagnostics")?;
    let _meta = manager.verify_loopback_target(&server_url)?;

    // Doctor includes a 40s inference probe in Spec 003; allow 90s so it never times out prematurely
    let doctor = manager
        .run_cli(
            &["doctor".to_string()],
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(90),
            None,
            None,
        )
        .await?;
    let status = manager
        .run_cli(
            &["status".to_string(), "--json".to_string()],
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(20),
            None,
            None,
        )
        .await?;

    let redactor = SecretRedactor::from_secrets(Vec::<String>::new());
    let combined = format!(
        "=== BotSeat Local Diagnostics ===\n[doctor exit={}]\n{}\n{}\n\n[status exit={}]\n{}\n{}",
        doctor.exit_code,
        doctor.stdout,
        doctor.stderr,
        status.exit_code,
        status.stdout,
        status.stderr
    );
    Ok(redactor.redact(&combined))
}

#[cfg(test)]
mod tests {
    use super::system_proxy::{
        parse_macos_scutil_proxy, parse_windows_registry_proxy, remap_loopback_proxy_host,
    };
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn migration_target_preserves_the_selected_destination() {
        let parse = |value| {
            serde_json::from_value::<LocalMigrateStartRequest>(value)
                .unwrap()
                .target
        };
        let connected = parse(serde_json::json!({
            "sourceKind":"local", "targetUrl":"https://example.org", "setupCode":"code"
        }));
        assert!(
            matches!(connected, MigrationTarget::Connected { target_url, setup_code, upload_ticket: None }
            if target_url == "https://example.org" && setup_code.as_deref() == Some("code"))
        );
        let replace = parse(serde_json::json!({
            "sourceKind":"ssh", "targetUrl":"http://10.0.0.5:8787", "uploadTicket":"ticket"
        }));
        assert!(
            matches!(replace, MigrationTarget::Connected { setup_code: None, upload_ticket, .. }
            if upload_ticket.as_deref() == Some("ticket"))
        );
        let deploy = parse(serde_json::json!({
            "sourceKind":"local", "engine":"native", "apiPort":8787, "sandboxProvider":"os-sandbox"
        }));
        assert!(matches!(
            deploy,
            MigrationTarget::Deploy { api_port: 8787, .. }
        ));
    }

    #[test]
    fn loopback_guard_allows_only_matching_loopback_port() {
        assert!(can_manage_local_installation("http://127.0.0.1:8787", 8787));
        assert!(can_manage_local_installation(
            "http://localhost:8787/",
            8787
        ));
        assert!(can_manage_local_installation("http://[::1]:8787/api", 8787));
        assert!(!can_manage_local_installation(
            "http://127.0.0.1:9999",
            8787
        ));
        assert!(!can_manage_local_installation(
            "https://botseat.example.com:8787",
            8787
        ));
    }

    #[test]
    fn resources_set_builds_exact_spec003_cli_flags() {
        let args = build_resources_set_args(&ResourcesSetRequest {
            computer_memory: Some("6g".into()),
            desktop_memory: Some("4g".into()),
            computer_cpu: Some("2.5".into()),
            worker_concurrency: Some(8),
            engine_memory: Some("10g".into()),
            engine_cpu: Some(6),
            apply_wslconfig: true,
            restart_wsl: false,
        })
        .unwrap();
        assert_eq!(
            args,
            vec![
                "resources",
                "set",
                "--computer-memory",
                "6g",
                "--desktop-memory",
                "4g",
                "--computer-cpu",
                "2.5",
                "--worker-concurrency",
                "8",
                "--engine-memory",
                "10g",
                "--engine-cpu",
                "6",
                "--apply-wslconfig",
                "--json",
                "--yes"
            ]
        );
    }

    #[test]
    fn proxy_stdin_payload_matches_cli_contract_and_preserves_host_and_omits_empty_password() {
        let (raw, secrets) = build_proxy_stdin_payload(&ProxyConfigRequest {
            mode: "manual".into(),
            protocol: "http".into(),
            host: Some("127.0.0.1".into()),
            port: Some(7890),
            username: Some("alice".into()),
            password: None,
            clear_password: false,
            no_proxy: Some("corp.internal".into()),
            apply_to_containers: true,
            apply_to_docker_daemon: true,
        })
        .unwrap();
        assert!(secrets.is_empty());
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["mode"], "manual");
        assert_eq!(val["host"], "127.0.0.1"); // Host preserved for host-side `proxy test`!
        assert_eq!(val["port"], 7890);
        assert!(val.get("password").is_none()); // Omitted so CLI retains existing password!
        assert_eq!(val["clearPassword"], false);
        assert_eq!(val["applyToContainers"], true);
        assert_eq!(val["applyToDockerDaemon"], true);
    }

    #[test]
    fn service_allowlist_blocks_voice_local_in_enterprise_only() {
        assert_eq!(
            validate_local_service_name("worker", false).unwrap(),
            "worker"
        );
        assert_eq!(
            validate_local_service_name("voice-local", false).unwrap(),
            "voice-local"
        );
        let err = validate_local_service_name("voice-local", true).unwrap_err();
        assert_eq!(err.code, "ENTERPRISE_POLICY_BLOCKED");
    }

    #[test]
    fn secret_redactor_masks_env_and_json_structured_secrets() {
        let secret = "S3cr3t!Pass@2026";
        let redactor = SecretRedactor::from_secrets([secret]);
        let input = concat!(
            r#"{"DATABASE_URL":"postgres://u:dbpass@127.0.0.1/db","ownerPassword":"jsonpwd","CUSTOM_KEY":"k-999"} "#,
            "raw=S3cr3t!Pass@2026 url=S3cr3t%21Pass%402026 ",
            "Authorization: Bearer eyJhbGciOi.secret.token ",
            "proxy=http://alice:mypwd@127.0.0.1:7890"
        );
        let out = redactor.redact(input);
        assert!(!out.contains("S3cr3t!Pass@2026"));
        assert!(!out.contains("S3cr3t%21Pass%402026"));
        assert!(!out.contains("dbpass"));
        assert!(!out.contains("jsonpwd"));
        assert!(!out.contains("k-999"));
        assert!(!out.contains("eyJhbGciOi"));
        assert!(!out.contains("mypwd"));
    }

    #[test]
    fn system_proxy_parsers_and_installation_pointer_contract() {
        let scutil =
            "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 7890\n  HTTPSProxy : 127.0.0.1\n}";
        let parsed = parse_macos_scutil_proxy(scutil);
        assert!(parsed.enabled);
        assert_eq!(parsed.port, 7890);

        let win = parse_windows_registry_proxy(true, "http=127.0.0.1:10809", "<local>");
        assert!(win.enabled);
        assert_eq!(win.port, 10809);
        assert_eq!(
            remap_loopback_proxy_host("127.0.0.1"),
            "host.docker.internal"
        );

        let dir = tempdir().unwrap();
        let ptr = dir.path().join("installation-location.json");
        let sample_dir = if cfg!(windows) {
            r"C:\BotSeat"
        } else {
            "/tmp/botseat-home"
        };
        write_installation_location(&ptr, sample_dir).unwrap();
        let loaded = read_installation_location(&ptr).unwrap();
        assert_eq!(loaded.directory, sample_dir);
    }

    #[tokio::test]
    async fn serial_mutation_lock_returns_busy_under_contention() {
        let dir = tempdir().unwrap();
        let mgr = LocalDeployManager::new(dir.path().to_path_buf(), None);
        let _guard1 = mgr.try_acquire_mutation_lock().unwrap();
        assert!(mgr.is_busy());
        assert_eq!(mgr.try_acquire_mutation_lock().unwrap_err().code, "BUSY");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_runner_passes_secret_via_stdin_and_redacts_output() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let script_path = dir.path().join("mock-botseat.sh");
        let script = "#!/bin/sh\nread stdin_line\necho \"{\\\"type\\\":\\\"stage\\\",\\\"stage\\\":\\\"init\\\",\\\"message\\\":\\\"Starting with $stdin_line\\\"}\"\necho \"{\\\"ok\\\":true}\"\n";
        fs::write(&script_path, script).unwrap();
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = LocalDeployManager::new(dir.path().to_path_buf(), Some(script_path));
        let secret = "UltraSecretOwnerPwd99!";
        let stdin_json = Zeroizing::new(format!(
            r#"{{"schemaVersion":1,"owner":{{"username":"admin","password":"{secret}"}}}}"#
        ));

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_c = events.clone();
        let outcome = mgr
            .run_cli(
                &["bootstrap".into()],
                Some(stdin_json),
                vec![Zeroizing::new(secret.to_string())],
                HashMap::new(),
                Duration::from_secs(10),
                Some(("dep-1".into(), dir.path().join("cancel.flag"))),
                Some(Box::new(move |ev| events_c.lock().unwrap().push(ev))),
            )
            .await
            .unwrap();

        assert!(outcome.ok);
        assert!(!outcome.stdout.contains(secret));
        let collected = events.lock().unwrap();
        assert_eq!(collected[0].deploy_id, "dep-1");
        assert!(!collected[0].message.contains(secret));
    }

    #[test]
    fn detects_host_ram_and_free_disk_and_cli_version_reconcile() {
        let (mem, disk) = detect_host_memory_and_disk(&std::env::temp_dir());
        assert!(mem > 0, "expected positive host RAM bytes");
        assert!(disk > 0, "expected positive free disk bytes");

        assert_eq!(
            parse_cli_version_output("botseat 0.1.0\n").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            parse_cli_version_output("botseat version 0.1.0\n").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(parse_cli_version_output("v0.2.3").as_deref(), Some("0.2.3"));
        assert_eq!(parse_cli_version_output("botseat version unknown"), None);
        assert_eq!(parse_cli_version_output("vxyz"), None);
        assert_eq!(parse_cli_version_output("1.2"), None);
        assert_eq!(parse_cli_version_output(""), None);

        // Older installed CLI needs upgrade
        assert!(cli_version_needs_reconcile(Some("0.1.0"), "0.2.0"));
        assert!(cli_version_needs_reconcile(Some("0.2.0-beta.1"), "0.2.0"));
        // Equal versions do not need reconcile
        assert!(!cli_version_needs_reconcile(Some("v0.2.0"), "0.2.0"));
        // Newer installed CLI (e.g. user ran `botseat update`) must NEVER be downgraded
        assert!(!cli_version_needs_reconcile(Some("0.3.0"), "0.2.0"));
        assert!(!cli_version_needs_reconcile(Some("v0.2.1"), "0.2.0"));
        assert!(!cli_version_needs_reconcile(Some("0.2.0"), "0.2.0-beta.1"));
        // Missing or garbage fails safe (no silent overwrite)
        assert!(!cli_version_needs_reconcile(None, "0.2.0"));
        assert!(!cli_version_needs_reconcile(Some("garbage"), "0.2.0"));
    }

    #[test]
    fn validates_ssh_discover_request_and_extracts_redaction_secrets() {
        let valid_pw = SshDiscoverRequest {
            host: "10.0.0.8".to_string(),
            port: 2222,
            username: "ubuntu".to_string(),
            auth: SshAuthRequest::Password {
                password: "SshSecretPassword!42".to_string(),
            },
            remote_dir: Some("/srv/outcomego".to_string()),
        };
        let (json_text, secrets) = validate_ssh_discover_request(&valid_pw).unwrap();
        assert_eq!(secrets.len(), 1);
        assert_eq!(secrets[0].as_str(), "SshSecretPassword!42");
        let parsed: serde_json::Value = serde_json::from_str(json_text.as_str()).unwrap();
        assert_eq!(parsed["host"], "10.0.0.8");
        assert_eq!(parsed["port"], 2222);
        assert_eq!(parsed["auth"]["kind"], "password");

        let valid_key = SshDiscoverRequest {
            host: "server.example.com".to_string(),
            port: 22,
            username: "root".to_string(),
            auth: SshAuthRequest::Key {
                key_path: "~/.ssh/id_ed25519".to_string(),
                passphrase: Some("KeyPassphrase#9".to_string()),
            },
            remote_dir: None,
        };
        let (_, key_secrets) = validate_ssh_discover_request(&valid_key).unwrap();
        assert_eq!(key_secrets.len(), 1);
        assert_eq!(key_secrets[0].as_str(), "KeyPassphrase#9");

        // Reject option injection in host / username and empty password
        let bad_host = SshDiscoverRequest {
            host: "-oProxyCommand=id".to_string(),
            port: 22,
            username: "ubuntu".to_string(),
            auth: SshAuthRequest::Agent,
            remote_dir: None,
        };
        assert!(validate_ssh_discover_request(&bad_host).is_err());

        let empty_pw = SshDiscoverRequest {
            host: "10.0.0.8".to_string(),
            port: 22,
            username: "ubuntu".to_string(),
            auth: SshAuthRequest::Password {
                password: String::new(),
            },
            remote_dir: None,
        };
        assert!(validate_ssh_discover_request(&empty_pw).is_err());
    }
}
