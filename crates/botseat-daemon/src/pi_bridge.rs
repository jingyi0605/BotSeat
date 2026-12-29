//! On-demand lazy supervisor for the local `pi-model-bridge` Unix-socket sidecar (`Spec 004` / `Spec 008`).
//!
//! Architectural invariants (2026-12-22 decision — Plan B1):
//! - **Hard Enterprise Constraint**: in enterprise spaces (`is_enterprise == true`), `pi-model-bridge`
//!   MUST NEVER start (0 processes, 0 memory, 0 background reaper activity).
//! - **Personal Space Lazy On-Demand**: spawned only when explicitly requested via `acquire()` or
//!   `ensure_running()`, listens exclusively on a local Unix socket (`/run/botseat/pi-bridge.sock`
//!   by default), waits for the Unix socket to accept connections before returning, skips idle
//!   reaping while any `PiBridgeLease` is held, and synchronously shuts down on `shutdown()` /
//!   `CancellationToken` / `SIGTERM` (preventing any post-shutdown restart).
//! - **Minimal Environment Isolation**: clears inherited secrets (`DATABASE_URL`, `BOTSEAT_AUTH_SECRET`,
//!   `BOTSEAT_CONTROL_TOKEN`, etc.) via `env_clear()` and forwards only a strict safe whitelist.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub const DEFAULT_PI_BRIDGE_DIR: &str = "/app/pi-model-bridge";
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(15);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_SOCKET_READY_TIMEOUT: Duration = Duration::from_secs(10);
const SOCKET_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Minimal safe environment variables forwarded to the `pi-model-bridge` child process.
/// Sensitive worker credentials (`DATABASE_URL`, `BOTSEAT_AUTH_SECRET`, `BOTSEAT_CONTROL_TOKEN`,
/// etc.) are intentionally excluded.
const SAFE_ENV_WHITELIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "TZ",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// Configuration for `PiModelBridgeSupervisor`.
#[derive(Debug, Clone)]
pub struct PiModelBridgeConfig {
    pub bridge_dir: PathBuf,
    pub socket_path: PathBuf,
    pub idle_timeout: Duration,
    pub socket_ready_timeout: Duration,
    pub is_enterprise: bool,
    pub runtime_bin: PathBuf,
}

impl PiModelBridgeConfig {
    pub fn from_server_config(config: &botseat_server::ServerConfig) -> Self {
        let bridge_dir = std::env::var("BOTSEAT_PI_BRIDGE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(resolve_default_pi_bridge_dir);
        let runtime_bin = std::env::var("BOTSEAT_BUN_BIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("bun"));

        Self {
            bridge_dir,
            socket_path: config.pi_bridge_socket_path.clone(),
            idle_timeout: Duration::from_secs(config.pi_bridge_idle_timeout_secs),
            socket_ready_timeout: DEFAULT_SOCKET_READY_TIMEOUT,
            is_enterprise: config.is_enterprise(),
            runtime_bin,
        }
    }
}

fn resolve_default_pi_bridge_dir() -> PathBuf {
    let default_dir = PathBuf::from(DEFAULT_PI_BRIDGE_DIR);
    if default_dir.join("index.ts").is_file() {
        return default_dir;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local_dir = cwd.join("services").join("pi-model-bridge");
        if local_dir.join("index.ts").is_file() {
            return local_dir;
        }
    }
    default_dir
}

/// Active RAII lease preventing `PiModelBridgeSupervisor::reap_if_idle()` from terminating
/// the bridge during an in-flight inference call. Dropping the lease refreshes `last_used`
/// before releasing the lease counter.
#[allow(dead_code)]
pub struct PiBridgeLease {
    socket_path: PathBuf,
    active_leases: Arc<AtomicUsize>,
    last_used: Arc<std::sync::Mutex<Instant>>,
}

impl PiBridgeLease {
    #[allow(dead_code)]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

impl botseat_messaging::BridgeLeaseHandle for PiBridgeLease {
    fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

#[async_trait::async_trait]
impl botseat_messaging::PiBridgeLeaseProvider for PiModelBridgeSupervisor {
    async fn acquire_lease(&self) -> Result<Box<dyn botseat_messaging::BridgeLeaseHandle>, String> {
        let lease = self.acquire().await?;
        Ok(Box::new(lease))
    }
}

impl Drop for PiBridgeLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.last_used.lock() {
            *guard = Instant::now();
        }
        self.active_leases.fetch_sub(1, Ordering::SeqCst);
    }
}

/// On-demand supervisor for `pi-model-bridge` child process.
pub struct PiModelBridgeSupervisor {
    config: PiModelBridgeConfig,
    child: Mutex<Option<Child>>,
    closed: AtomicBool,
    active_leases: Arc<AtomicUsize>,
    last_used: Arc<std::sync::Mutex<Instant>>,
}

impl PiModelBridgeSupervisor {
    pub fn new(config: PiModelBridgeConfig) -> Self {
        Self {
            config,
            child: Mutex::new(None),
            closed: AtomicBool::new(false),
            active_leases: Arc::new(AtomicUsize::new(0)),
            last_used: Arc::new(std::sync::Mutex::new(Instant::now())),
        }
    }

    pub fn is_enterprise(&self) -> bool {
        self.config.is_enterprise
    }

    pub fn socket_path(&self) -> &Path {
        &self.config.socket_path
    }

    /// Refresh the last-activity timestamp to extend the idle window.
    #[allow(dead_code)]
    pub fn touch(&self) {
        if let Ok(mut guard) = self.last_used.lock() {
            *guard = Instant::now();
        }
    }

    /// Returns `true` if a `pi-model-bridge` child process is currently alive.
    #[allow(dead_code)]
    pub async fn is_running(&self) -> bool {
        let mut guard = self.child.lock().await;
        if let Some(child) = guard.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                }
            }
        }
        false
    }

    /// Lazily start `pi-model-bridge` (if not already running), wait until its Unix socket
    /// accepts connections, and return an active `PiBridgeLease` guarding against idle reaping.
    #[allow(dead_code)]
    pub async fn acquire(&self) -> Result<PiBridgeLease, String> {
        let socket_path = self.ensure_running().await?;
        self.touch();
        self.active_leases.fetch_add(1, Ordering::SeqCst);
        Ok(PiBridgeLease {
            socket_path,
            active_leases: Arc::clone(&self.active_leases),
            last_used: Arc::clone(&self.last_used),
        })
    }

    /// Lazily start `pi-model-bridge` if not already running, wait for the Unix socket to become
    /// ready, and return its socket path.
    ///
    /// Hard constraints:
    /// - Unconditionally refuses in enterprise space (0 processes, 0 memory).
    /// - Unconditionally refuses once `shutdown()` has been initiated (`closed == true`).
    #[allow(dead_code)]
    pub async fn ensure_running(&self) -> Result<PathBuf, String> {
        if self.config.is_enterprise {
            return Err(
                "pi-model-bridge is strictly forbidden in enterprise space (0 processes, 0 memory)"
                    .to_owned(),
            );
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err("pi-model-bridge supervisor is shutting down".to_owned());
        }

        let mut guard = self.child.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err("pi-model-bridge supervisor is shutting down".to_owned());
        }

        if let Some(child) = guard.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    self.touch();
                    return Ok(self.config.socket_path.clone());
                }
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                }
            }
        }

        let entrypoint = resolve_bridge_entrypoint(&self.config.bridge_dir).ok_or_else(|| {
            format!(
                "pi-model-bridge entrypoint not found in {} (populated by Spec 008)",
                self.config.bridge_dir.display()
            )
        })?;

        if let Some(parent) = self.config.socket_path.parent() {
            ensure_private_dir(parent)?;
        }
        cleanup_socket(&self.config.socket_path);

        let mut cmd = Command::new(&self.config.runtime_bin);
        cmd.env_clear();
        for key in SAFE_ENV_WHITELIST {
            if let Ok(val) = std::env::var(key)
                && !val.is_empty()
            {
                cmd.env(key, val);
            }
        }
        cmd.arg("run")
            .arg(&entrypoint)
            .env("BOTSEAT_PI_BRIDGE_SOCKET", &self.config.socket_path)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn pi-model-bridge ({} run {}): {e}",
                self.config.runtime_bin.display(),
                entrypoint.display()
            )
        })?;

        if let Err(err) = self.wait_for_socket_ready(&mut child).await {
            terminate_child(&mut child).await;
            cleanup_socket(&self.config.socket_path);
            return Err(err);
        }

        info!(
            pid = ?child.id(),
            socket = %self.config.socket_path.display(),
            "Lazily started pi-model-bridge (Unix socket ready)"
        );

        self.touch();
        *guard = Some(child);
        Ok(self.config.socket_path.clone())
    }

    async fn wait_for_socket_ready(&self, child: &mut Child) -> Result<(), String> {
        let deadline = Instant::now() + self.config.socket_ready_timeout;
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return Err("pi-model-bridge supervisor closed during startup".to_owned());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Err(format!(
                        "pi-model-bridge exited prematurely with {status} before socket '{}' became ready",
                        self.config.socket_path.display()
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    return Err(format!(
                        "Failed to poll pi-model-bridge child status during startup: {e}"
                    ));
                }
            }

            if is_unix_socket_ready(&self.config.socket_path).await {
                return Ok(());
            }

            if Instant::now() >= deadline {
                return Err(format!(
                    "Timed out after {:?} waiting for pi-model-bridge Unix socket '{}'",
                    self.config.socket_ready_timeout,
                    self.config.socket_path.display()
                ));
            }
            tokio::time::sleep(SOCKET_POLL_INTERVAL).await;
        }
    }

    /// Reap the bridge child if it has been idle for at least `idle_timeout` AND no active
    /// `PiBridgeLease` is currently held.
    pub async fn reap_if_idle(&self) -> bool {
        if self.config.is_enterprise || self.active_leases.load(Ordering::SeqCst) > 0 {
            return false;
        }
        let mut guard = self.child.lock().await;
        if self.active_leases.load(Ordering::SeqCst) > 0 {
            return false;
        }

        let elapsed = self
            .last_used
            .lock()
            .map(|ts| ts.elapsed())
            .unwrap_or_default();

        let should_reap = match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                    cleanup_socket(&self.config.socket_path);
                    return true;
                }
                Ok(None) => elapsed >= self.config.idle_timeout,
            },
            None => false,
        };
        if !should_reap {
            return false;
        }
        if let Some(mut child) = guard.take() {
            info!(
                pid = ?child.id(),
                idle_secs = self.config.idle_timeout.as_secs(),
                "Reaping idle pi-model-bridge process"
            );
            terminate_child(&mut child).await;
            cleanup_socket(&self.config.socket_path);
            return true;
        }
        false
    }

    /// Mark the supervisor permanently closed, synchronously stop `pi-model-bridge` (if running),
    /// and clean up its Unix socket. Any subsequent `acquire()` / `ensure_running()` call fails.
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            info!(
                pid = ?child.id(),
                "Shutting down pi-model-bridge"
            );
            terminate_child(&mut child).await;
            cleanup_socket(&self.config.socket_path);
        }
    }

    /// Spawn the background idle-reaper and shutdown watcher task.
    ///
    /// Returns `None` in enterprise mode so zero background work or processes are ever scheduled.
    pub fn spawn_lifecycle_task(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> Option<JoinHandle<()>> {
        if self.config.is_enterprise {
            return None;
        }
        let sup = Arc::clone(self);
        let check_every = self
            .config
            .idle_timeout
            .min(IDLE_CHECK_INTERVAL)
            .max(Duration::from_millis(50));
        Some(tokio::spawn(async move {
            let mut interval = tokio::time::interval(check_every);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate first tick
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        sup.shutdown().await;
                        break;
                    }
                    _ = interval.tick() => {
                        let _ = sup.reap_if_idle().await;
                    }
                }
            }
        }))
    }
}

#[cfg(unix)]
async fn is_unix_socket_ready(path: &Path) -> bool {
    tokio::net::UnixStream::connect(path).await.is_ok()
}

#[cfg(not(unix))]
async fn is_unix_socket_ready(path: &Path) -> bool {
    path.exists()
}

fn resolve_bridge_entrypoint(dir: &Path) -> Option<PathBuf> {
    for candidate in ["index.ts", "index.js", "server.ts", "server.js"] {
        let path = dir.join(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed to create directory '{}': {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            warn!(dir = %dir.display(), error = %e, "Failed to chmod 0700 on pi-bridge socket directory");
        }
    }
    Ok(())
}

fn cleanup_socket(path: &Path) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

async fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    match tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn enterprise_mode_strictly_forbids_starting_pi_model_bridge() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PiModelBridgeConfig {
            bridge_dir: tmp.path().to_path_buf(),
            socket_path: tmp.path().join("run/pi-bridge.sock"),
            idle_timeout: Duration::from_secs(30),
            socket_ready_timeout: Duration::from_secs(2),
            is_enterprise: true,
            runtime_bin: PathBuf::from("bun"),
        };
        let sup = Arc::new(PiModelBridgeSupervisor::new(cfg));
        let cancel = CancellationToken::new();

        assert!(sup.spawn_lifecycle_task(cancel.clone()).is_none());
        assert!(sup.ensure_running().await.is_err());
        assert!(sup.acquire().await.is_err());
        assert!(!sup.is_running().await);
        assert!(!sup.socket_path().parent().unwrap().exists());
    }

    #[cfg(unix)]
    fn write_unix_socket_mock_bun(dir: &Path, env_dump_path: Option<&Path>) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script_path = dir.join("mock-bun.sh");
        let dump_code = match env_dump_path {
            Some(p) => format!(
                r#"open({:?}, "w").write("\n".join(sorted(os.environ.keys())))"#,
                p.display().to_string()
            ),
            None => "pass".to_owned(),
        };
        let script = format!(
            r#"#!/bin/sh
exec python3 -c '
import os, signal, socket, sys, time
sock_path = os.environ["BOTSEAT_PI_BRIDGE_SOCKET"]
{dump_code}
if os.path.exists(sock_path):
    os.unlink(sock_path)
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(sock_path)
s.listen(8)
s.settimeout(0.1)
running = True
def on_term(signum, frame):
    global running
    running = False
signal.signal(signal.SIGTERM, on_term)
signal.signal(signal.SIGINT, on_term)
while running:
    try:
        conn, _ = s.accept()
        conn.close()
    except socket.timeout:
        pass
s.close()
try:
    os.unlink(sock_path)
except FileNotFoundError:
    pass
'
"#
        );
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        script_path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lease_protects_from_idle_reap_socket_ready_on_return_and_env_isolated() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let bridge_dir = tmp.path().join("bridge");
        std::fs::create_dir_all(&bridge_dir).unwrap();
        std::fs::write(bridge_dir.join("index.ts"), "// stub\n").unwrap();

        let env_dump = tmp.path().join("child-env.txt");
        let mock_bun = write_unix_socket_mock_bun(tmp.path(), Some(&env_dump));

        let sock_dir = tmp.path().join("run-lease");
        let sock_path = sock_dir.join("pi-bridge.sock");
        let sup = Arc::new(PiModelBridgeSupervisor::new(PiModelBridgeConfig {
            bridge_dir,
            socket_path: sock_path.clone(),
            idle_timeout: Duration::from_millis(80),
            socket_ready_timeout: Duration::from_secs(3),
            is_enterprise: false,
            runtime_bin: mock_bun,
        }));

        // 1. Acquire lease: Unix socket MUST already accept connections upon return.
        let lease = sup.acquire().await.unwrap();
        assert_eq!(lease.socket_path(), sock_path.as_path());
        assert!(
            tokio::net::UnixStream::connect(lease.socket_path())
                .await
                .is_ok(),
            "Unix socket must be ready for immediate connect when acquire() returns"
        );
        let mode = std::fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        // 2. Verify P2-8 minimal env isolation: sensitive secrets MUST NOT appear in child env.
        let dumped = std::fs::read_to_string(&env_dump).unwrap();
        assert!(dumped.lines().any(|k| k == "BOTSEAT_PI_BRIDGE_SOCKET"));
        for forbidden in [
            "DATABASE_URL",
            "BOTSEAT_AUTH_SECRET",
            "BOTSEAT_CONTROL_TOKEN",
            "BOTSEAT_SESSION_SECRET",
            "BOTSEAT_ENCRYPTION_SECRET",
            "BOTSEAT_HUB_INSTANCE_TOKEN",
        ] {
            assert!(
                !dumped.lines().any(|k| k == forbidden),
                "sensitive env var {forbidden} must NOT be forwarded to pi-model-bridge"
            );
        }

        // 3. Holding lease past idle_timeout MUST prevent reap_if_idle from killing the child!
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert!(
            !sup.reap_if_idle().await,
            "reap_if_idle must skip while an active PiBridgeLease is held"
        );
        assert!(sup.is_running().await);

        // 4. Drop lease -> immediately after drop, last_used is refreshed so immediate reap is false,
        //    then after idle_timeout elapses, reap_if_idle cleanly terminates the child!
        drop(lease);
        assert!(!sup.reap_if_idle().await);
        tokio::time::sleep(Duration::from_millis(130)).await;
        assert!(
            sup.reap_if_idle().await,
            "idle bridge must be reaped after lease drop + idle_timeout"
        );
        assert!(!sup.is_running().await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_prevents_restart_and_premature_exit_fails_fast() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let bridge_dir = tmp.path().join("bridge");
        std::fs::create_dir_all(&bridge_dir).unwrap();
        std::fs::write(bridge_dir.join("index.ts"), "// stub\n").unwrap();

        // 1. Premature child exit fails immediately instead of waiting for timeout
        let failing_bun = tmp.path().join("fail-bun.sh");
        std::fs::write(&failing_bun, "#!/bin/sh\nexit 42\n").unwrap();
        std::fs::set_permissions(&failing_bun, std::fs::Permissions::from_mode(0o755)).unwrap();

        let sup_fail = PiModelBridgeSupervisor::new(PiModelBridgeConfig {
            bridge_dir: bridge_dir.clone(),
            socket_path: tmp.path().join("run-fail/pi-bridge.sock"),
            idle_timeout: Duration::from_secs(30),
            socket_ready_timeout: Duration::from_secs(5),
            is_enterprise: false,
            runtime_bin: failing_bun,
        });
        let t0 = Instant::now();
        let err = sup_fail.ensure_running().await.unwrap_err();
        assert!(err.contains("exited prematurely"), "unexpected err: {err}");
        assert!(t0.elapsed() < Duration::from_secs(2));

        // 2. CancellationToken / shutdown stops child and permanently blocks restart
        let mock_bun = write_unix_socket_mock_bun(tmp.path(), None);
        let sup = Arc::new(PiModelBridgeSupervisor::new(PiModelBridgeConfig {
            bridge_dir,
            socket_path: tmp.path().join("run-shut/pi-bridge.sock"),
            idle_timeout: Duration::from_secs(300),
            socket_ready_timeout: Duration::from_secs(3),
            is_enterprise: false,
            runtime_bin: mock_bun,
        }));
        let cancel = CancellationToken::new();
        let task = sup.spawn_lifecycle_task(cancel.clone()).unwrap();

        let lease = sup.acquire().await.unwrap();
        drop(lease);
        assert!(sup.is_running().await);

        cancel.cancel();
        task.await.unwrap();
        assert!(!sup.is_running().await);

        // Post-shutdown calls MUST fail and MUST NOT respawn
        assert!(sup.acquire().await.is_err());
        assert!(sup.ensure_running().await.is_err());
        assert!(!sup.is_running().await);
    }
}
