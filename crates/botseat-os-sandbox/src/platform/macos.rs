//! macOS native Seatbelt (`/usr/bin/sandbox-exec`) backend (`Spec 007.2`).

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command as StdCommand, Stdio};

use botseat_core::CoreError;
use botseat_core::os_sandbox::render_macos_seatbelt_profile;
use tokio::process::{Child, Command};
use uuid::Uuid;

use crate::launcher::{OsSandboxSpawnSpec, PreparedSandbox, SandboxedChild};
use crate::probe::OsSandboxProbeReport;

const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

pub fn probe() -> OsSandboxProbeReport {
    if !std::path::Path::new(SANDBOX_EXEC_PATH).is_file() {
        return OsSandboxProbeReport {
            platform: "macos".to_owned(),
            available: false,
            backend_name: "macos-seatbelt".to_owned(),
            network_enforcement: "kernel".to_owned(),
            detail: format!("{SANDBOX_EXEC_PATH} not found on host"),
        };
    }

    let ok = StdCommand::new(SANDBOX_EXEC_PATH)
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    OsSandboxProbeReport {
        platform: "macos".to_owned(),
        available: ok,
        backend_name: "macos-seatbelt".to_owned(),
        network_enforcement: "kernel".to_owned(),
        detail: if ok {
            "macOS Seatbelt (/usr/bin/sandbox-exec) ready".to_owned()
        } else {
            "macOS Seatbelt (/usr/bin/sandbox-exec) probe failed".to_owned()
        },
    }
}

pub(crate) struct MacOsChild {
    child: Child,
    pgid: Option<u32>,
    profile_path: PathBuf,
}

impl MacOsChild {
    pub async fn wait(&mut self) -> Result<Option<i32>, CoreError> {
        let status = self.child.wait().await.map_err(|e| {
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed waiting for macOS sandboxed process: {e}"),
            )
        })?;
        self.pgid = None;
        Ok(status.code())
    }

    pub async fn kill_tree(&mut self) {
        if let Some(pid) = self.pgid.take() {
            // SAFETY: child was placed in its own session/process group via `setsid()`.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

impl Drop for MacOsChild {
    fn drop(&mut self) {
        if let Some(pid) = self.pgid.take() {
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_file(&self.profile_path);
    }
}

pub(crate) fn spawn(
    spec: &OsSandboxSpawnSpec,
    prepared: PreparedSandbox,
) -> Result<SandboxedChild, CoreError> {
    if !std::path::Path::new(SANDBOX_EXEC_PATH).is_file() {
        return Err(CoreError::unavailable(
            "os_sandbox_unavailable",
            format!("{SANDBOX_EXEC_PATH} is not available on this macOS host"),
        ));
    }

    let proxy_ports = prepared.proxy.as_ref().map(|p| p.ports());
    let profile_text =
        render_macos_seatbelt_profile(&prepared.paths, spec.policy.network.mode, proxy_ports)?;

    let profile_path = PathBuf::from(&prepared.paths.sandbox_tmp_dir)
        .join(format!("botseat-sb-{}.sb", Uuid::new_v4().simple()));
    {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&profile_path)
            .map_err(|e| {
                CoreError::unavailable(
                    "os_sandbox_spawn_failed",
                    format!(
                        "Failed writing Seatbelt profile '{}': {e}",
                        profile_path.display()
                    ),
                )
            })?;
        f.write_all(profile_text.as_bytes()).map_err(|e| {
            let _ = std::fs::remove_file(&profile_path);
            CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed flushing Seatbelt profile: {e}"),
            )
        })?;
    }

    let mut cmd = Command::new(SANDBOX_EXEC_PATH);
    cmd.arg("-f")
        .arg(&profile_path)
        .arg("/bin/sh")
        .arg("-c")
        .arg(&spec.command)
        .current_dir(&prepared.paths.cwd)
        .env_clear()
        .envs(&prepared.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    // SAFETY: `setsid()` is async-signal-safe and isolates the sandboxed process tree so
    // `kill(-pid, SIGKILL)` terminates every descendant cleanly.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&profile_path);
            return Err(CoreError::unavailable(
                "os_sandbox_spawn_failed",
                format!("Failed spawning macOS sandbox-exec process: {e}"),
            ));
        }
    };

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
        backend: MacOsChild {
            child,
            pgid,
            profile_path,
        },
        _proxy: prepared.proxy,
    })
}
