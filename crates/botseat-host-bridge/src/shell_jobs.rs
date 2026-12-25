//! Real OS process-group host Shell job manager (`/v1/shell`, `/v1/await-shell`,
//! bounded stdout/stderr capture, explicit cancellation, and immediate revocation kill-tree)
//! (`FP-098`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    DEFAULT_SHELL_OUTPUT_LIMIT_BYTES, DEFAULT_SHELL_TIMEOUT_MS, HostShellJobRequest,
    HostShellJobStatus, HostShellJobView, MAX_AWAIT_SHELL_WAIT_MS,
};
use botseat_os_sandbox::{OsSandboxLauncher, OsSandboxSpawnSpec};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

struct JobRuntime {
    machine_id: Uuid,
    status: HostShellJobStatus,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
    pid: Option<u32>,
    killer: Option<tokio::sync::oneshot::Sender<()>>,
    notify: Arc<Notify>,
}

/// Manages real host Shell jobs running in isolated OS process groups so revocation or
/// cancellation kills the entire child process tree cleanly with zero orphaned descendants.
#[derive(Clone)]
pub struct HostShellJobManager {
    machine_id: Uuid,
    output_limit_bytes: usize,
    jobs: Arc<Mutex<HashMap<Uuid, Arc<Mutex<JobRuntime>>>>>,
}

impl HostShellJobManager {
    pub fn new(machine_id: Uuid) -> Self {
        Self {
            machine_id,
            output_limit_bytes: DEFAULT_SHELL_OUTPUT_LIMIT_BYTES,
            jobs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_output_limit(mut self, bytes: usize) -> Self {
        self.output_limit_bytes = bytes.max(1024);
        self
    }

    /// Spawn a host shell command in its own process group (`setsid` on Unix), or inside the
    /// cross-platform OS-native sandbox when `req.sandbox_policy` is specified (`Spec 007.2`).
    pub async fn spawn_job(
        &self,
        job_id: Uuid,
        req: &HostShellJobRequest,
    ) -> Result<HostShellJobView, CoreError> {
        if req.command.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_shell_command",
                "Shell command must not be empty",
            ));
        }

        if let Some(policy) = &req.sandbox_policy {
            return self.spawn_sandboxed_job(job_id, req, policy.clone()).await;
        }

        let mut cmd = build_platform_shell_command(&req.command);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = req.cwd.as_deref().filter(|s| !s.trim().is_empty()) {
            cmd.current_dir(cwd);
        }
        for (k, v) in &req.env {
            cmd.env(k, v);
        }

        #[cfg(unix)]
        {
            // Isolate into a fresh session / process group so `kill(-pid, SIGKILL)` kills the
            // shell AND every descendant process instantaneously on cancel or grant revocation.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let mut child = cmd.spawn().map_err(|e| {
            CoreError::unavailable(
                "host_shell_spawn_failed",
                format!("Failed to spawn shell: {e}"),
            )
        })?;

        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let notify = Arc::new(Notify::new());
        let rt = Arc::new(Mutex::new(JobRuntime {
            machine_id: self.machine_id,
            status: HostShellJobStatus::Running,
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            truncated: false,
            pid,
            killer: None,
            notify: Arc::clone(&notify),
        }));

        self.jobs.lock().await.insert(job_id, Arc::clone(&rt));

        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
            .clamp(50, 3_600_000);
        let output_limit = self.output_limit_bytes;

        // Background collector task
        let rt_clone = Arc::clone(&rt);
        tokio::spawn(async move {
            let stdout_task = tokio::spawn(read_bounded_stream(stdout_pipe, output_limit));
            let stderr_task = tokio::spawn(read_bounded_stream(stderr_pipe, output_limit));

            let wait_res =
                tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await;
            let (timed_out, exit_status) = match wait_res {
                Ok(Ok(status)) => (false, Some(status)),
                Ok(Err(_)) => (false, None),
                Err(_) => {
                    if let Some(p) = pid {
                        kill_process_group(p);
                    }
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    (true, None)
                }
            };

            let (out_buf, out_trunc) = stdout_task.await.unwrap_or_default();
            let (err_buf, err_trunc) = stderr_task.await.unwrap_or_default();

            let mut g = rt_clone.lock().await;
            g.stdout = out_buf;
            g.stderr = err_buf;
            g.truncated = out_trunc || err_trunc;
            g.pid = None;
            g.killer = None;
            if g.status == HostShellJobStatus::Running {
                if timed_out {
                    g.status = HostShellJobStatus::Failed;
                    if !g.stderr.is_empty() {
                        g.stderr.push(b'\n');
                    }
                    g.stderr.extend_from_slice(b"shell job timed out");
                } else if let Some(st) = exit_status {
                    g.exit_code = st.code();
                    g.status = if st.success() {
                        HostShellJobStatus::Completed
                    } else {
                        HostShellJobStatus::Failed
                    };
                } else {
                    g.status = HostShellJobStatus::Failed;
                }
            }
            g.notify.notify_waiters();
        });

        Ok(HostShellJobView {
            job_id,
            machine_id: self.machine_id,
            status: HostShellJobStatus::Running,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
        })
    }

    async fn spawn_sandboxed_job(
        &self,
        job_id: Uuid,
        req: &HostShellJobRequest,
        policy: botseat_core::os_sandbox::OsSandboxPolicy,
    ) -> Result<HostShellJobView, CoreError> {
        let spec = OsSandboxSpawnSpec {
            command: req.command.clone(),
            cwd: req
                .cwd
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from),
            extra_env: req.env.clone(),
            policy,
        };
        let mut child = OsSandboxLauncher::new().spawn(&spec).await?;
        let stdout_pipe = child.take_stdout();
        let stderr_pipe = child.take_stderr();
        let notify = Arc::new(Notify::new());
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();

        let rt = Arc::new(Mutex::new(JobRuntime {
            machine_id: self.machine_id,
            status: HostShellJobStatus::Running,
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            truncated: false,
            pid: None,
            killer: Some(kill_tx),
            notify: Arc::clone(&notify),
        }));
        self.jobs.lock().await.insert(job_id, Arc::clone(&rt));

        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
            .clamp(50, 3_600_000);
        let output_limit = self.output_limit_bytes;
        let rt_clone = Arc::clone(&rt);

        tokio::spawn(async move {
            let stdout_task = tokio::spawn(read_bounded_stream(stdout_pipe, output_limit));
            let stderr_task = tokio::spawn(read_bounded_stream(stderr_pipe, output_limit));

            let (timed_out, cancelled, exit_code) = tokio::select! {
                _ = kill_rx => {
                    child.kill_tree().await;
                    (false, true, None)
                }
                res = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()) => {
                    match res {
                        Ok(Ok(code)) => (false, false, code),
                        Ok(Err(_)) => (false, false, None),
                        Err(_) => {
                            child.kill_tree().await;
                            (true, false, None)
                        }
                    }
                }
            };

            let (out_buf, out_trunc) = stdout_task.await.unwrap_or_default();
            let (err_buf, err_trunc) = stderr_task.await.unwrap_or_default();

            let mut g = rt_clone.lock().await;
            g.stdout = out_buf;
            g.stderr = err_buf;
            g.truncated = out_trunc || err_trunc;
            g.pid = None;
            g.killer = None;
            if g.status == HostShellJobStatus::Running {
                if cancelled {
                    g.status = HostShellJobStatus::Cancelled;
                } else if timed_out {
                    g.status = HostShellJobStatus::Failed;
                    if !g.stderr.is_empty() {
                        g.stderr.push(b'\n');
                    }
                    g.stderr.extend_from_slice(b"shell job timed out");
                } else if let Some(code) = exit_code {
                    g.exit_code = Some(code);
                    g.status = if code == 0 {
                        HostShellJobStatus::Completed
                    } else {
                        HostShellJobStatus::Failed
                    };
                } else {
                    g.status = HostShellJobStatus::Failed;
                }
            }
            g.notify.notify_waiters();
        });

        Ok(HostShellJobView {
            job_id,
            machine_id: self.machine_id,
            status: HostShellJobStatus::Running,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
        })
    }

    /// Wait up to `wait_ms` (clamped to `MAX_AWAIT_SHELL_WAIT_MS`) for a job to reach a terminal state.
    pub async fn await_job(
        &self,
        job_id: Uuid,
        wait_ms: u64,
    ) -> Result<HostShellJobView, CoreError> {
        let rt = {
            let map = self.jobs.lock().await;
            map.get(&job_id).cloned()
        }
        .ok_or_else(|| CoreError::not_found("host_job_not_found", "Host shell job not found"))?;

        let wait_ms = wait_ms.min(MAX_AWAIT_SHELL_WAIT_MS);
        let notify = {
            let g = rt.lock().await;
            if g.status.is_terminal() || wait_ms == 0 {
                return Ok(snapshot_view(job_id, &g));
            }
            Arc::clone(&g.notify)
        };

        let _ = tokio::time::timeout(Duration::from_millis(wait_ms), notify.notified()).await;
        let g = rt.lock().await;
        Ok(snapshot_view(job_id, &g))
    }

    /// Cancel a single host shell job and kill its entire OS process tree immediately.
    pub async fn cancel_job(&self, job_id: Uuid, revoked: bool) -> Result<bool, CoreError> {
        let rt = {
            let map = self.jobs.lock().await;
            map.get(&job_id).cloned()
        }
        .ok_or_else(|| CoreError::not_found("host_job_not_found", "Host shell job not found"))?;

        let mut g = rt.lock().await;
        if g.status.is_terminal() {
            return Ok(false);
        }
        g.status = if revoked {
            HostShellJobStatus::Revoked
        } else {
            HostShellJobStatus::Cancelled
        };
        if let Some(pid) = g.pid.take() {
            kill_process_group(pid);
        }
        if let Some(tx) = g.killer.take() {
            let _ = tx.send(());
        }
        g.notify.notify_waiters();
        Ok(true)
    }

    /// Immediately terminate all running host shell jobs and their process trees (called on
    /// grant revocation, machine disable, or relay disconnect).
    pub async fn abort_all(&self, revoked: bool) -> usize {
        let entries: Vec<Arc<Mutex<JobRuntime>>> = {
            let map = self.jobs.lock().await;
            map.values().cloned().collect()
        };
        let mut killed = 0usize;
        for rt in entries {
            let mut g = rt.lock().await;
            if !g.status.is_terminal() {
                g.status = if revoked {
                    HostShellJobStatus::Revoked
                } else {
                    HostShellJobStatus::Cancelled
                };
                if let Some(pid) = g.pid.take() {
                    kill_process_group(pid);
                }
                if let Some(tx) = g.killer.take() {
                    let _ = tx.send(());
                }
                g.notify.notify_waiters();
                killed += 1;
            }
        }
        killed
    }

    pub async fn active_job_count(&self) -> usize {
        let entries: Vec<Arc<Mutex<JobRuntime>>> = {
            let map = self.jobs.lock().await;
            map.values().cloned().collect()
        };
        let mut count = 0usize;
        for rt in entries {
            if !rt.lock().await.status.is_terminal() {
                count += 1;
            }
        }
        count
    }
}

fn snapshot_view(job_id: Uuid, rt: &JobRuntime) -> HostShellJobView {
    HostShellJobView {
        job_id,
        machine_id: rt.machine_id,
        status: rt.status,
        exit_code: rt.exit_code,
        stdout: String::from_utf8_lossy(&rt.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&rt.stderr).into_owned(),
        truncated: rt.truncated,
    }
}

async fn read_bounded_stream<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    limit: usize,
) -> (Vec<u8>, bool) {
    let Some(mut reader) = pipe else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < limit {
                    let take = (limit - out.len()).min(n);
                    out.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

fn build_platform_shell_command(command: &str) -> Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", command]);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command]);
        cmd
    }
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        if let Ok(pgid) = i32::try_from(pid)
            && pgid > 0
        {
            unsafe {
                // Negative PID targets the entire process group created by `setsid()`.
                let _ = libc::kill(-pgid, libc::SIGKILL);
                let _ = libc::kill(pgid, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .status();
    }
}
