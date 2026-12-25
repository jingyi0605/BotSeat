//! Linux native `bubblewrap` (`bwrap`) backend (`Spec 007.2`).

use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::sync::OnceLock;

use botseat_core::CoreError;
use botseat_core::os_sandbox::{LinuxMaskEntry, build_linux_bwrap_args};
use tokio::process::{Child, Command};

use crate::launcher::{OsSandboxSpawnSpec, PreparedSandbox, SandboxedChild};
use crate::probe::OsSandboxProbeReport;

pub fn probe() -> OsSandboxProbeReport {
    let out = StdCommand::new("bwrap")
        .args(["--ro-bind", "/", "/", "--", "/bin/true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();

    match out {
        Ok(o) if o.status.success() => OsSandboxProbeReport {
            platform: "linux".to_owned(),
            available: true,
            backend_name: "linux-bwrap".to_owned(),
            network_enforcement: "kernel_deny_all_proxy_allowlist".to_owned(),
            detail: "Linux bubblewrap (bwrap) with unprivileged user namespaces ready".to_owned(),
        },
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr).trim().to_owned();
            OsSandboxProbeReport {
                platform: "linux".to_owned(),
                available: false,
                backend_name: "linux-bwrap".to_owned(),
                network_enforcement: "none".to_owned(),
                detail: format!(
                    "Linux bubblewrap (bwrap) probe failed (check unprivileged user namespaces / AppArmor): {stderr}"
                ),
            }
        }
        Err(e) => OsSandboxProbeReport {
            platform: "linux".to_owned(),
            available: false,
            backend_name: "linux-bwrap".to_owned(),
            network_enforcement: "none".to_owned(),
            detail: format!("Linux bubblewrap (`bwrap`) is not installed or not in PATH: {e}"),
        },
    }
}

pub(crate) struct LinuxChild {
    child: Child,
    pgid: Option<u32>,
}

impl LinuxChild {
    pub async fn wait(&mut self) -> Result<Option<i32>, CoreError> {
        let status = self.child.wait().await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed waiting for Linux bwrap process: {e}"),
            )
        })?;
        self.pgid = None;
        Ok(status.code())
    }

    pub async fn kill_tree(&mut self) {
        if let Some(pid) = self.pgid.take() {
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

impl Drop for LinuxChild {
    fn drop(&mut self) {
        if let Some(pid) = self.pgid.take() {
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    }
}

static LINUX_PROBE_CACHE: OnceLock<OsSandboxProbeReport> = OnceLock::new();

pub(crate) fn spawn(
    spec: &OsSandboxSpawnSpec,
    prepared: PreparedSandbox,
) -> Result<SandboxedChild, CoreError> {
    let report = LINUX_PROBE_CACHE.get_or_init(probe);
    if !report.available {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            report.detail.clone(),
        ));
    }

    let mut deny_masks = Vec::new();
    for p in &prepared.paths.deny_read_paths {
        let path = Path::new(p);
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            deny_masks.push(LinuxMaskEntry {
                path: p.clone(),
                is_dir: meta.is_dir(),
            });
        }
    }

    let mut existing_mandatory_writes = Vec::new();
    for p in &prepared.paths.mandatory_deny_write_paths {
        if Path::new(p).exists() {
            existing_mandatory_writes.push(p.clone());
        }
    }

    let inner_cmd = vec!["/bin/sh".to_owned(), "-c".to_owned(), spec.command.clone()];
    let args = build_linux_bwrap_args(
        &prepared.paths,
        spec.policy.network.mode,
        &deny_masks,
        &existing_mandatory_writes,
        &inner_cmd,
    )?;

    let mut cmd = Command::new("bwrap");
    cmd.args(&args)
        .env_clear()
        .envs(&prepared.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn().map_err(|e| {
        CoreError::unavailable(
            "os_sandbox_spawn_failed",
            format!("Failed spawning Linux bwrap process: {e}"),
        )
    })?;

    let pgid = child.id();
    let stdout = child
        .stdout
        .take()
        .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>);
    let stderr = child
        .stderr
        .take()
        .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>);

    Ok(SandboxedChild {
        stdout,
        stderr,
        backend: LinuxChild { child, pgid },
        _proxy: prepared.proxy,
    })
}
