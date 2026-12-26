//! Single long-lived `signal-cli jsonRpc` subprocess manager with concurrent JSON-RPC 2.0
//! multiplexing and receive-event streaming (`Spec 010.7`).
//!
//! - Uses `env_clear()` with an explicit safe environment allowlist so host secrets never leak
//! - Runs child in its own process group (`setpgid`) and binds Linux `PR_SET_PDEATHSIG`
//! - Enforces a 16 MiB frame ceiling and discards stderr without logging private message data
//! - Preserves non-secret OS spawn error diagnostics and fails pending RPCs promptly on exit

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use uuid::Uuid;

use crate::connectors::signal::release::SignalLaunchSpec;

const MAX_RPC_FRAME_BYTES: usize = 16 * 1024 * 1024;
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
];

/// Abstract `signal-cli` JSON-RPC session backend so `SignalService` can be tested deterministically.
#[async_trait]
pub trait SignalRpcBackend: Send + Sync {
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CoreError>;
    fn is_connected(&self) -> bool;
    fn exit_receiver(&self) -> watch::Receiver<bool>;
    async fn close(&self);
}

pub type SignalReceiveCallback = Arc<dyn Fn(Value) + Send + Sync>;
pub type SignalRpcFactory = Arc<
    dyn Fn(SignalReceiveCallback) -> Result<Arc<dyn SignalRpcBackend>, CoreError> + Send + Sync,
>;

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, CoreError>>>>>;

/// Production `signal-cli jsonRpc` child-process transport.
pub struct RealSignalRpc {
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: PendingMap,
    connected: Arc<AtomicBool>,
    exited_rx: watch::Receiver<bool>,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl RealSignalRpc {
    pub fn spawn(
        launch: &SignalLaunchSpec,
        state_dir: &Path,
        on_receive: SignalReceiveCallback,
    ) -> Result<Arc<Self>, CoreError> {
        let account_dir = state_dir.join("account");
        let config_dir = state_dir.join("config");
        std::fs::create_dir_all(&account_dir)
            .map_err(|e| CoreError::unavailable("signal_dir_io", e.to_string()))?;
        std::fs::create_dir_all(&config_dir)
            .map_err(|e| CoreError::unavailable("signal_dir_io", e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&account_dir, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&config_dir, std::fs::Permissions::from_mode(0o700));
        }

        let mut cmd = Command::new(&launch.program);
        cmd.args(&launch.prefix_args)
            .arg("--data-dir")
            .arg(&account_dir)
            .arg("jsonRpc")
            .arg("--receive-mode=manual")
            .arg("--ignore-stories")
            .arg("--ignore-avatars")
            .arg("--ignore-stickers")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();

        let mut env_out: BTreeMap<String, String> = BTreeMap::new();
        for key in SAFE_BASE_ENV_KEYS {
            if let Ok(val) = std::env::var(key)
                && !val.is_empty()
            {
                env_out.insert((*key).to_owned(), val);
            }
        }
        for (k, v) in &launch.env {
            env_out.insert(k.clone(), v.clone());
        }
        env_out.insert(
            "XDG_CONFIG_HOME".to_owned(),
            config_dir.display().to_string(),
        );
        cmd.envs(&env_out);

        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setpgid(0, 0);
                #[cfg(target_os = "linux")]
                {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|err| {
            let prog_name = launch
                .program
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("signal-cli");
            CoreError::unavailable(
                "signal_spawn_failed",
                format!(
                    "Unable to start Signal runtime '{prog_name}' ({:?}: {err}). Verify the managed runtime installation or SIGNAL_CLI_PATH.",
                    err.kind()
                ),
            )
        })?;

        let pid = child.id();
        let mut child_stdin = child.stdin.take().ok_or_else(|| {
            CoreError::unavailable("signal_io_error", "Missing stdin pipe on signal-cli")
        })?;
        let child_stdout = child.stdout.take().ok_or_else(|| {
            CoreError::unavailable("signal_io_error", "Missing stdout pipe on signal-cli")
        })?;
        let mut child_stderr = child.stderr.take().ok_or_else(|| {
            CoreError::unavailable("signal_io_error", "Missing stderr pipe on signal-cli")
        })?;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (exited_tx, exited_rx) = watch::channel(false);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let connected = Arc::new(AtomicBool::new(true));

        // Stdin writer task
        let connected_writer = Arc::clone(&connected);
        let pending_writer = Arc::clone(&pending);
        tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if child_stdin.write_all(line.as_bytes()).await.is_err()
                    || child_stdin.write_all(b"\n").await.is_err()
                    || child_stdin.flush().await.is_err()
                {
                    connected_writer.store(false, Ordering::Release);
                    fail_all_pending(
                        &pending_writer,
                        CoreError::unavailable(
                            "signal_input_closed",
                            "Signal runtime stdin pipe closed unexpectedly; inspect any in-flight requestId before retrying a send.",
                        ),
                    )
                    .await;
                    break;
                }
            }
            let _ = child_stdin.shutdown().await;
        });

        // Stderr drain task (discard diagnostics to avoid leaking private data into MCP logs)
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match child_stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        // Stdout JSON-RPC frame reader task
        let pending_reader = Arc::clone(&pending);
        let connected_reader = Arc::clone(&connected);
        let (reader_done_tx, reader_done_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let mut reader = BufReader::new(child_stdout);
            let mut line_buf: Vec<u8> = Vec::new();
            loop {
                line_buf.clear();
                match reader.read_until(b'\n', &mut line_buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if n > MAX_RPC_FRAME_BYTES {
                            connected_reader.store(false, Ordering::Release);
                            fail_all_pending(
                                &pending_reader,
                                CoreError::unavailable(
                                    "signal_frame_too_large",
                                    "Signal JSON-RPC frame exceeded the 16 MiB transport cap.",
                                ),
                            )
                            .await;
                            break;
                        }
                        let trimmed = String::from_utf8_lossy(&line_buf).trim().to_owned();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(&trimmed) {
                            Ok(frame) => {
                                if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                                    continue;
                                }
                                if frame.get("method").and_then(Value::as_str) == Some("receive") {
                                    if let Some(params) = frame.get("params") {
                                        on_receive(params.clone());
                                    }
                                    continue;
                                }
                                let id_key = match frame.get("id") {
                                    Some(Value::String(s)) => Some(s.clone()),
                                    Some(Value::Number(n)) => Some(n.to_string()),
                                    _ => None,
                                };
                                if let Some(key) = id_key
                                    && let Some(tx) = pending_reader.lock().await.remove(&key)
                                {
                                    let outcome = if let Some(err_obj) = frame.get("error") {
                                        let code = err_obj
                                            .get("code")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(-32000);
                                        Err(CoreError::unavailable(
                                            "signal_rpc_rejected",
                                            format!(
                                                "Signal runtime returned JSON-RPC error code {code}; verify account registration, safety numbers, or rate limits."
                                            ),
                                        ))
                                    } else if let Some(res) = frame.get("result") {
                                        Ok(res.clone())
                                    } else {
                                        Err(CoreError::unavailable(
                                            "signal_rpc_empty",
                                            "Signal runtime replied with neither result nor error payload.",
                                        ))
                                    };
                                    let _ = tx.send(outcome);
                                }
                            }
                            Err(_) => {
                                connected_reader.store(false, Ordering::Release);
                                fail_all_pending(
                                    &pending_reader,
                                    CoreError::unavailable(
                                        "signal_invalid_frame",
                                        "Signal runtime emitted a malformed JSON-RPC frame; reconnect this account.",
                                    ),
                                )
                                .await;
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = reader_done_tx.send(());
        });

        // Lifecycle / termination supervisor task
        let pending_exit = Arc::clone(&pending);
        let connected_exit = Arc::clone(&connected);
        tokio::spawn(async move {
            tokio::select! {
                _ = &mut stop_rx => {
                    signal_process_group(pid, false);
                    let _ = tokio::time::timeout(Duration::from_millis(1_500), child.wait()).await;
                    signal_process_group(pid, true);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
                _ = child.wait() => {
                    let _ = tokio::time::timeout(Duration::from_millis(50), reader_done_rx).await;
                    signal_process_group(pid, true);
                }
            }
            connected_exit.store(false, Ordering::Release);
            fail_all_pending(
                &pending_exit,
                CoreError::unavailable(
                    "signal_disconnected",
                    "Signal runtime exited unexpectedly; any in-flight send has an unknown outcome and must be inspected by requestId before resending.",
                ),
            )
            .await;
            let _ = exited_tx.send(true);
        });

        Ok(Arc::new(Self {
            stdin_tx,
            pending,
            connected,
            exited_rx,
            stop_tx: Mutex::new(Some(stop_tx)),
        }))
    }
}

#[async_trait]
impl SignalRpcBackend for RealSignalRpc {
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        if !self.is_connected() {
            return Err(CoreError::unavailable(
                "signal_disconnected",
                "Signal runtime is not connected; inspect any pending requestId before sending again.",
            ));
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.stdin_tx.send(payload.to_string()).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(CoreError::unavailable(
                "signal_input_closed",
                "Signal runtime stdin pipe closed unexpectedly; inspect any in-flight requestId before retrying a send.",
            ));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(CoreError::unavailable(
                "signal_disconnected",
                "Signal runtime exited unexpectedly; inspect any in-flight requestId before resending.",
            )),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(CoreError::unavailable(
                    "signal_rpc_timeout",
                    "Signal runtime call timed out; if this was a send, re-query the same requestId rather than sending a new message.",
                ))
            }
        }
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire) && !*self.exited_rx.borrow()
    }

    fn exit_receiver(&self) -> watch::Receiver<bool> {
        self.exited_rx.clone()
    }

    async fn close(&self) {
        self.connected.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.lock().await.take() {
            let _ = tx.send(());
        }
        let mut rx = self.exited_rx.clone();
        if !*rx.borrow() {
            let _ = tokio::time::timeout(Duration::from_secs(3), rx.changed()).await;
        }
    }
}

async fn fail_all_pending(pending: &PendingMap, err: CoreError) {
    let mut map = pending.lock().await;
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(err.clone()));
    }
}

fn signal_process_group(pid: Option<u32>, force_kill: bool) {
    #[cfg(unix)]
    if let Some(raw_pid) = pid
        && let Ok(p) = i32::try_from(raw_pid)
        && p > 0
    {
        let sig = if force_kill {
            libc::SIGKILL
        } else {
            libc::SIGTERM
        };
        unsafe {
            let _ = libc::kill(-p, sig);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, force_kill);
    }
}
