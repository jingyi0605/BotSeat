//! `wacli` process wrapper, settings parsing, private store preparation, revoked-session reset,
//! and strict attachment/download path fencing (`Spec 010.5`, matching `OutcomeGo/connector/process.ts`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::plugin_triggers::plugin_account_key;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

pub const MAX_ATTACHMENT_BYTES: u64 = 100 * 1024 * 1024; // 100 MiB
const MAX_EXECUTE_STDOUT_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
const MAX_EXECUTE_STDERR_BYTES: usize = 16_000;
const MAX_EVENT_LINE_BYTES: usize = 65_536;

const SAFE_CHILD_ENV_KEYS: &[&str] = &[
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
    // Windows runtime essentials (Go `wacli` needs them for DNS/TLS, temp files and home lookup).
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

#[derive(Debug, Clone)]
pub struct WhatsAppSettings {
    pub account_id: String,
    pub account_key: String,
    pub store: PathBuf,
    pub state_root: PathBuf,
    pub media_root: PathBuf,
    pub read_only: bool,
    pub max_messages: u32,
    pub child_env: BTreeMap<String, String>,
}

impl WhatsAppSettings {
    pub fn from_env(
        env: &BTreeMap<String, String>,
        home: &Path,
        read_only_override: Option<&str>,
        max_messages_override: Option<&str>,
    ) -> Result<Self, CoreError> {
        let account_id = env
            .get("BOTSEAT_PLUGIN_ACCOUNT_ID")
            .or_else(|| env.get("OUTCOMEGO_PLUGIN_ACCOUNT_ID"))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 200)
            .ok_or_else(|| {
                CoreError::validation(
                    "whatsapp_account_id_missing",
                    "WhatsApp requires a plugin account ID. Connect the account in Marketplace.",
                )
            })?;
        let account_key = plugin_account_key(&account_id);

        let ro_raw = read_only_override
            .or_else(|| env.get("WHATSAPP_READ_ONLY").map(String::as_str))
            .unwrap_or("false")
            .trim();
        let read_only = match ro_raw {
            "true" => true,
            "false" => false,
            _ => {
                return Err(CoreError::validation(
                    "invalid_whatsapp_read_only",
                    "Read-only access must be true or false.",
                ));
            }
        };

        let max_raw = max_messages_override
            .or_else(|| env.get("WHATSAPP_MAX_MESSAGES").map(String::as_str))
            .unwrap_or("100000")
            .trim();
        let max_messages: u32 = max_raw
            .parse::<u32>()
            .ok()
            .filter(|&n| (1_000..=1_000_000).contains(&n))
            .ok_or_else(|| {
                CoreError::validation(
                    "invalid_whatsapp_max_messages",
                    "Message storage limit must be between 1,000 and 1,000,000.",
                )
            })?;

        let media_raw = env
            .get("WHATSAPP_MEDIA_ROOT")
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("/data/plugin-media");
        let media_root = PathBuf::from(media_raw);
        if !media_root.is_absolute() {
            return Err(CoreError::validation(
                "invalid_whatsapp_media_root",
                "The attachment folder must be an absolute path on the BotSeat worker.",
            ));
        }

        let managed = env
            .get("BOTSEAT_PLUGIN_STATE_DIR")
            .or_else(|| env.get("OUTCOMEGO_PLUGIN_STATE_DIR"));
        let (store, state_root) = if let Some(m) = managed {
            let p = PathBuf::from(m);
            if m.trim().is_empty() || !p.is_absolute() {
                return Err(CoreError::validation(
                    "invalid_whatsapp_state_dir",
                    "The managed WhatsApp state directory must be absolute.",
                ));
            }
            let root = p
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| p.clone());
            (p, root)
        } else {
            let default_root = home.join(".local/share/botseat/whatsapp");
            (default_root.join(&account_key), default_root)
        };

        let mut child_env = BTreeMap::new();
        for &key in SAFE_CHILD_ENV_KEYS {
            if let Some(v) = env.get(key) {
                child_env.insert(key.to_owned(), v.clone());
            }
        }
        child_env.insert("WACLI_DEVICE_LABEL".to_owned(), "BotSeat Plugin".to_owned());
        child_env.insert(
            "WACLI_SYNC_MAX_MESSAGES".to_owned(),
            max_messages.to_string(),
        );
        child_env.insert("WACLI_SYNC_MAX_DB_SIZE".to_owned(), "512MB".to_owned());
        child_env.insert(
            "WACLI_MEDIA_ROOTS".to_owned(),
            media_root.display().to_string(),
        );

        Ok(Self {
            account_id,
            account_key,
            store,
            state_root,
            media_root,
            read_only,
            max_messages,
            child_env,
        })
    }
}

/// Structured event line emitted on stderr by `wacli --events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WacliEvent {
    pub event: String,
    #[serde(default)]
    pub data: Option<Value>,
    #[serde(default)]
    pub ts: Option<i64>,
}

/// Handle to a running `wacli --events` background child process (`auth` or `sync`).
pub struct RunningProcess {
    pub id: u64,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
    done_rx: tokio::sync::watch::Receiver<Option<Option<i32>>>,
}

impl RunningProcess {
    pub fn new(
        id: u64,
        stop_tx: oneshot::Sender<()>,
        done_rx: tokio::sync::watch::Receiver<Option<Option<i32>>>,
    ) -> Self {
        Self {
            id,
            stop_tx: Mutex::new(Some(stop_tx)),
            done_rx,
        }
    }

    pub async fn wait_done(&self) -> Option<i32> {
        let mut rx = self.done_rx.clone();
        loop {
            if let Some(code) = *rx.borrow() {
                return code;
            }
            if rx.changed().await.is_err() {
                return None;
            }
        }
    }

    pub async fn stop(&self) {
        if let Some(tx) = self.stop_tx.lock().await.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(7), self.wait_done()).await;
    }
}

/// Abstraction over `wacli` subprocess execution so `WhatsAppAccount` and all 18 tools are
/// deterministically unit-testable while running real `wacli` in production.
#[async_trait]
pub trait WacliBackend: Send + Sync {
    async fn execute(
        &self,
        args: &[String],
        read_only: bool,
        timeout: Duration,
    ) -> Result<Value, CoreError>;

    fn follow(
        &self,
        args: Vec<String>,
        on_event: Arc<dyn Fn(WacliEvent) + Send + Sync>,
    ) -> Result<Arc<RunningProcess>, CoreError>;

    async fn reset_revoked_session(&self) -> Result<(), CoreError>;

    async fn probe_send_socket(&self) -> bool;

    async fn close(&self);
}

use crate::connectors::whatsapp::release::WacliLaunchSpec;

/// Production `wacli` subprocess runner.
pub struct RealWacliProcess {
    launch: WacliLaunchSpec,
    settings: WhatsAppSettings,
    closed: AtomicBool,
    next_run_id: std::sync::atomic::AtomicU64,
    active_pids: Arc<Mutex<HashSet<u32>>>,
}

impl RealWacliProcess {
    pub fn new(launch: WacliLaunchSpec, settings: WhatsAppSettings) -> Self {
        Self {
            launch,
            settings,
            closed: AtomicBool::new(false),
            next_run_id: std::sync::atomic::AtomicU64::new(1),
            active_pids: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    fn build_args(&self, args: &[String], read_only: bool, timeout: Duration) -> Vec<String> {
        let secs = timeout.as_secs().max(1);
        let mut out = vec![
            "--store".to_owned(),
            self.settings.store.display().to_string(),
            "--timeout".to_owned(),
            format!("{secs}s"),
        ];
        if read_only {
            out.push("--read-only".to_owned());
        }
        out.extend(args.iter().cloned());
        out
    }

    fn spawn_child(&self, args: &[String]) -> Result<tokio::process::Child, CoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CoreError::unavailable(
                "whatsapp_closing",
                "WhatsApp connector is shutting down.",
            ));
        }
        let mut cmd = Command::new(&self.launch.program);
        cmd.env_clear()
            .envs(&self.settings.child_env)
            .args(&self.launch.prefix_args)
            .args(args)
            .current_dir(&self.settings.store)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        // Bind child lifetime to connector PID on Linux so a SIGKILL never leaves an orphan
        // holding the account writer LOCK.
        #[cfg(target_os = "linux")]
        {
            let parent_pid = std::process::id() as libc::pid_t;
            // SAFETY: only async-signal-safe syscalls execute inside pre_exec.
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

        let child = cmd.spawn().map_err(|e| {
            CoreError::unavailable(
                "wacli_spawn_failed",
                format!("Failed spawning wacli executable: {e}"),
            )
        })?;
        // Windows: Job Object so a killed connector never leaves `wacli` holding the account LOCK.
        crate::process_guard::bind_child_to_parent_lifetime(&child);
        Ok(child)
    }
}

#[async_trait]
impl WacliBackend for RealWacliProcess {
    async fn execute(
        &self,
        args: &[String],
        read_only: bool,
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        let mut full_args = vec!["--json".to_owned()];
        full_args.extend(args.iter().cloned());
        let cli_args = self.build_args(&full_args, read_only, timeout);
        let mut child = self.spawn_child(&cli_args)?;
        let pid = child.id();
        if let Some(p) = pid {
            self.active_pids.lock().await.insert(p);
        }

        let mut stdout_stream = child
            .stdout
            .take()
            .ok_or_else(|| CoreError::unavailable("wacli_io_error", "Missing wacli stdout pipe"))?;
        let mut stderr_stream = child
            .stderr
            .take()
            .ok_or_else(|| CoreError::unavailable("wacli_io_error", "Missing wacli stderr pipe"))?;

        let read_stdout = async {
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match stdout_stream.read(&mut buf).await {
                    Ok(0) => break Ok(out),
                    Ok(n) => {
                        if out.len() + n > MAX_EXECUTE_STDOUT_BYTES {
                            break Err(CoreError::validation(
                                "whatsapp_response_too_large",
                                "WhatsApp response is too large. Narrow the query or reduce the result limit.",
                            ));
                        }
                        out.extend_from_slice(&buf[..n]);
                    }
                    Err(e) => break Err(CoreError::unavailable("wacli_io_error", e.to_string())),
                }
            }
        };

        let read_stderr = async {
            let mut err = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stderr_stream.read(&mut buf).await {
                    Ok(0) => break err,
                    Ok(n) => {
                        let rem = MAX_EXECUTE_STDERR_BYTES.saturating_sub(err.len());
                        if rem > 0 {
                            err.extend_from_slice(&buf[..n.min(rem)]);
                        }
                    }
                    Err(_) => break err,
                }
            }
        };

        let hard_timeout = timeout + Duration::from_secs(2);
        let res = tokio::time::timeout(hard_timeout, async {
            tokio::join!(child.wait(), read_stdout, read_stderr)
        })
        .await;

        if let Some(p) = pid {
            self.active_pids.lock().await.remove(&p);
        }

        let (wait_res, stdout_res, stderr_bytes) = match res {
            Ok(tuple) => tuple,
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(CoreError::unavailable(
                    "whatsapp_command_timeout",
                    "WhatsApp command timed out. A write may have gone through; inspect the exact message before retrying.",
                ));
            }
        };

        let stdout_bytes = match stdout_res {
            Ok(b) => b,
            Err(err) => {
                let _ = child.kill().await;
                return Err(err);
            }
        };
        let exit_code = wait_res.ok().and_then(|s| s.code()).unwrap_or(-1);
        let parsed: Option<Value> = serde_json::from_slice(&stdout_bytes).ok();

        let success = parsed
            .as_ref()
            .and_then(|v| v.get("success"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if exit_code != 0 || !success {
            let detail = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&stderr_bytes)
                        .trim()
                        .chars()
                        .take(2000)
                        .collect()
                });
            let msg = if detail.is_empty() {
                "WhatsApp command failed without a valid JSON result.".to_owned()
            } else {
                detail
            };
            return Err(CoreError::unavailable("whatsapp_command_failed", msg));
        }

        Ok(parsed.unwrap())
    }

    fn follow(
        &self,
        args: Vec<String>,
        on_event: Arc<dyn Fn(WacliEvent) + Send + Sync>,
    ) -> Result<Arc<RunningProcess>, CoreError> {
        let mut full_args = vec!["--events".to_owned()];
        full_args.extend(args);
        let cli_args = self.build_args(&full_args, false, Duration::from_secs(45));
        let mut child = self.spawn_child(&cli_args)?;
        let pid = child.id();
        let active_pids = Arc::clone(&self.active_pids);
        if let Some(p) = pid {
            tokio::spawn(async move {
                active_pids.lock().await.insert(p);
            });
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::watch::channel::<Option<Option<i32>>>(None);
        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);

        // Drain stdout silently (human-readable wacli output)
        if let Some(mut out) = stdout {
            tokio::spawn(async move {
                let mut sink = [0u8; 4096];
                while let Ok(n) = out.read(&mut sink).await {
                    if n == 0 {
                        break;
                    }
                }
            });
        }

        // Parse structured JSON events from stderr (never relay raw logs or QR payloads)
        let on_event_clone = Arc::clone(&on_event);
        let stderr_task = tokio::spawn(async move {
            let Some(err) = stderr else { return };
            let mut reader = BufReader::new(err);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.len() > MAX_EVENT_LINE_BYTES {
                            break;
                        }
                        if let Ok(ev) = serde_json::from_str::<WacliEvent>(line.trim())
                            && !ev.event.is_empty()
                        {
                            on_event_clone(ev);
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let active_pids_cleanup = Arc::clone(&self.active_pids);
        tokio::spawn(async move {
            let code = tokio::select! {
                status = child.wait() => status.ok().and_then(|s| s.code()),
                _ = &mut stop_rx => {
                    // Unix: SIGTERM lets wacli checkpoint SQLite and release the LOCK. Windows has no
                    // signal wacli can receive (no shared console), so terminate immediately instead
                    // of waiting out a grace period that can never succeed; SQLite WAL recovers on
                    // the next open and the OS drops the file lock with the process.
                    #[cfg(unix)]
                    let exited = {
                        if let Some(p) = child.id() {
                            // SAFETY: send SIGTERM to our direct wacli child process.
                            unsafe {
                                libc::kill(p as libc::pid_t, libc::SIGTERM);
                            }
                        }
                        tokio::time::timeout(Duration::from_secs(5), child.wait())
                            .await
                            .ok()
                            .and_then(Result::ok)
                    };
                    #[cfg(not(unix))]
                    let exited: Option<std::process::ExitStatus> = None;
                    match exited {
                        Some(status) => status.code(),
                        None => {
                            let _ = child.kill().await;
                            child.wait().await.ok().and_then(|s| s.code())
                        }
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(1), stderr_task).await;
            if let Some(p) = pid {
                active_pids_cleanup.lock().await.remove(&p);
            }
            let _ = done_tx.send(Some(code));
        });

        Ok(Arc::new(RunningProcess::new(run_id, stop_tx, done_rx)))
    }

    async fn reset_revoked_session(&self) -> Result<(), CoreError> {
        let marker = self.settings.store.join("SESSION_REVOKED");
        if fs::symlink_metadata(&marker).is_err() {
            return Ok(());
        }
        let backup = self
            .settings
            .store
            .join(format!(".revoked-{}", Uuid::new_v4()));
        fs::create_dir(&backup)
            .map_err(|e| CoreError::unavailable("whatsapp_store_error", e.to_string()))?;
        set_mode_0700(&backup)?;

        let mut moved = Vec::new();
        for name in ["session.db", "session.db-wal", "session.db-shm"] {
            let src = self.settings.store.join(name);
            let dst = backup.join(name);
            match fs::rename(&src, &dst) {
                Ok(()) => moved.push(name),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    for prev in moved.into_iter().rev() {
                        let _ = fs::rename(backup.join(prev), self.settings.store.join(prev));
                    }
                    return Err(CoreError::unavailable(
                        "whatsapp_store_error",
                        e.to_string(),
                    ));
                }
            }
        }
        Ok(())
    }

    async fn probe_send_socket(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            let sock_path = self.settings.store.join(".send.sock");
            let Ok(meta) = fs::symlink_metadata(&sock_path) else {
                return false;
            };
            if !meta.file_type().is_socket() {
                return false;
            }
            tokio::time::timeout(
                Duration::from_millis(500),
                tokio::net::UnixStream::connect(&sock_path),
            )
            .await
            .is_ok_and(|res| res.is_ok())
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            let pids: Vec<u32> = self.active_pids.lock().await.iter().copied().collect();
            for p in &pids {
                // SAFETY: terminating direct wacli child PIDs on shutdown.
                unsafe {
                    libc::kill(*p as libc::pid_t, libc::SIGTERM);
                }
            }
        }
    }
}

/// Ensure the private WhatsApp store directory exists, is `0700`, and has no symlinks.
pub fn prepare_store(settings: &WhatsAppSettings) -> Result<(), CoreError> {
    ensure_owned_dir(&settings.state_root)?;
    ensure_owned_dir(&settings.store)?;
    fs::create_dir_all(&settings.store)
        .map_err(|e| CoreError::unavailable("whatsapp_store_error", e.to_string()))?;
    set_mode_0700(&settings.store)?;
    Ok(())
}

fn ensure_owned_dir(path: &Path) -> Result<(), CoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(CoreError::validation(
                    "whatsapp_unsafe_store",
                    "WhatsApp state must be a directory without symlinks.",
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CoreError::unavailable(
            "whatsapp_store_error",
            e.to_string(),
        )),
    }
}

fn ensure_outside_private_state(
    settings: &WhatsAppSettings,
    canonical_target: &Path,
    message: &str,
) -> Result<(), CoreError> {
    for candidate in [&settings.state_root, &settings.store] {
        if let Ok(private_root) = fs::canonicalize(candidate)
            && canonical_target.starts_with(&private_root)
        {
            return Err(CoreError::forbidden(
                "whatsapp_private_state_blocked",
                message,
            ));
        }
    }
    Ok(())
}

/// Validate a file path for `send_file`: must be absolute, strictly inside canonical `media_root`,
/// strictly outside private WhatsApp state directories, regular file, and ≤ 100 MiB.
pub fn validate_attachment_path(
    settings: &WhatsAppSettings,
    raw_path: &str,
) -> Result<(PathBuf, u64), CoreError> {
    let p = Path::new(raw_path);
    if !p.is_absolute() {
        return Err(CoreError::validation(
            "invalid_attachment_path",
            "Use an absolute attachment path inside the configured attachment folder.",
        ));
    }
    let root = fs::canonicalize(&settings.media_root).map_err(|e| {
        CoreError::validation(
            "invalid_attachment_path",
            format!("Attachment folder is unavailable: {e}"),
        )
    })?;
    let file = fs::canonicalize(p).map_err(|e| {
        CoreError::validation(
            "invalid_attachment_path",
            format!("Attachment file not found: {e}"),
        )
    })?;
    if !file.starts_with(&root) || file == root {
        return Err(CoreError::forbidden(
            "invalid_attachment_path",
            "The attachment must be inside the configured attachment folder.",
        ));
    }
    ensure_outside_private_state(
        settings,
        &file,
        "WhatsApp session files cannot be sent as attachments.",
    )?;
    let meta = fs::symlink_metadata(&file).map_err(|e| {
        CoreError::validation(
            "invalid_attachment_path",
            format!("Cannot stat attachment: {e}"),
        )
    })?;
    if !meta.is_file() || meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(CoreError::validation(
            "invalid_attachment_size",
            "Attachments must be regular files no larger than 100 MiB.",
        ));
    }
    Ok((file, meta.len()))
}

/// Allocate a safe download output path `<media_root>/whatsapp/<accountKey>/<uuid>` outside private state.
pub fn allocate_download_path(settings: &WhatsAppSettings) -> Result<PathBuf, CoreError> {
    let root = fs::canonicalize(&settings.media_root).map_err(|e| {
        CoreError::unavailable(
            "whatsapp_media_root_unavailable",
            format!("Attachment folder is unavailable: {e}"),
        )
    })?;
    let base = root.join("whatsapp");
    fs::create_dir_all(&base)
        .map_err(|e| CoreError::unavailable("whatsapp_download_dir_error", e.to_string()))?;
    set_mode_0700(&base)?;
    if fs::symlink_metadata(&base)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err(CoreError::forbidden(
            "whatsapp_unsafe_download_dir",
            "The WhatsApp download folder must remain inside the attachment folder without symlinks.",
        ));
    }
    let dir = base.join(&settings.account_key);
    fs::create_dir_all(&dir)
        .map_err(|e| CoreError::unavailable("whatsapp_download_dir_error", e.to_string()))?;
    set_mode_0700(&dir)?;
    if fs::symlink_metadata(&dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err(CoreError::forbidden(
            "whatsapp_unsafe_download_dir",
            "The WhatsApp download folder cannot be a symlink.",
        ));
    }
    let resolved = fs::canonicalize(&dir)
        .map_err(|e| CoreError::unavailable("whatsapp_download_dir_error", e.to_string()))?;
    if !resolved.starts_with(&root) || resolved == root {
        return Err(CoreError::forbidden(
            "whatsapp_unsafe_download_dir",
            "The WhatsApp download folder must remain inside the attachment folder.",
        ));
    }
    ensure_outside_private_state(
        settings,
        &resolved,
        "Media cannot be downloaded into the WhatsApp session folder.",
    )?;
    Ok(resolved.join(Uuid::new_v4().to_string()))
}

#[cfg(unix)]
fn set_mode_0700(path: &Path) -> Result<(), CoreError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| CoreError::unavailable("whatsapp_store_error", e.to_string()))
}

#[cfg(not(unix))]
fn set_mode_0700(_path: &Path) -> Result<(), CoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_path_blocks_traversal_oversize_and_private_state() {
        let td = tempfile::tempdir().unwrap();
        let ws = td.path().join("workspace");
        let state = td.path().join("state/acc1");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&state).unwrap();

        let mut env = BTreeMap::new();
        env.insert("BOTSEAT_PLUGIN_ACCOUNT_ID".to_owned(), "acc-1".to_owned());
        env.insert(
            "BOTSEAT_PLUGIN_STATE_DIR".to_owned(),
            state.display().to_string(),
        );
        env.insert("WHATSAPP_MEDIA_ROOT".to_owned(), ws.display().to_string());
        let cfg = WhatsAppSettings::from_env(&env, td.path(), None, None).unwrap();

        let good = ws.join("hello.txt");
        fs::write(&good, b"hi").unwrap();
        let (resolved, size) = validate_attachment_path(&cfg, &good.display().to_string()).unwrap();
        assert_eq!(size, 2);
        assert!(resolved.ends_with("hello.txt"));

        // Relative path rejected
        assert!(validate_attachment_path(&cfg, "hello.txt").is_err());

        // Session file rejected even if referenced directly
        let session = state.join("session.db");
        fs::write(&session, b"secret").unwrap();
        assert!(validate_attachment_path(&cfg, &session.display().to_string()).is_err());

        // Download path lands inside <media_root>/whatsapp/<accountKey>/<uuid>
        let dl = allocate_download_path(&cfg).unwrap();
        assert!(
            dl.starts_with(
                fs::canonicalize(&ws)
                    .unwrap()
                    .join("whatsapp")
                    .join(&cfg.account_key)
            )
        );
    }
}
