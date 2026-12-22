//! Process-liveness-aware mutual exclusion lock (`update.lock/owner.json`)
//! and `engine-recovery.json` pending-rollback mutation blocker.

use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::manifest::EngineRecoveryLog;
use crate::config::paths::InstallationPaths;
use crate::errors::{CliError, CliResult, DeployErrorCode};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockOwner {
    pub pid: u32,
    pub operation: String,
    pub acquired_at: String,
}

/// RAII guard for the installation directory lock (`update.lock`).
#[derive(Debug)]
pub struct OperationLockGuard {
    lock_dir: PathBuf,
}

impl OperationLockGuard {
    /// Acquire `update.lock` atomically via `mkdir 0700`. Reclaims stale locks owned by dead PIDs.
    pub fn acquire(paths: &InstallationPaths, operation: &str) -> CliResult<Self> {
        ensure_dir_0700(&paths.root)?;
        let lock_dir = paths.update_lock_dir();
        let owner_file = paths.update_lock_owner_file();

        for attempt in 0..2 {
            match create_dir_exclusive(&lock_dir) {
                Ok(()) => {
                    let owner = LockOwner {
                        pid: std::process::id(),
                        operation: operation.to_owned(),
                        acquired_at: Utc::now().to_rfc3339(),
                    };
                    write_atomic_0600(&owner_file, &serde_json::to_vec_pretty(&owner)?)?;
                    return Ok(Self { lock_dir });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(raw) = std::fs::read_to_string(&owner_file)
                        && let Ok(existing) = serde_json::from_str::<LockOwner>(&raw)
                    {
                        if is_pid_alive(existing.pid) {
                            return Err(CliError::busy(format!(
                                "Another BotSeat operation (`{}`) is already running (PID {}). Wait for it to finish and retry.",
                                existing.operation, existing.pid
                            )));
                        }
                        // Stale lock from a dead process — reclaim cleanly on first attempt.
                        if attempt == 0 {
                            let _ = std::fs::remove_dir_all(&lock_dir);
                            continue;
                        }
                    } else if attempt == 0 {
                        // Lock directory with missing/corrupt owner.json: enforce 5s grace window
                        // so a concurrent creator between `mkdir` and `write(owner.json)` is never raced.
                        let is_expired = std::fs::metadata(&lock_dir)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|mt| mt.elapsed().ok())
                            .is_some_and(|age| age > std::time::Duration::from_secs(5));
                        if is_expired {
                            let _ = std::fs::remove_dir_all(&lock_dir);
                            continue;
                        }
                    }
                    return Err(CliError::busy(
                        "Another BotSeat operation holds `update.lock`.",
                    ));
                }
                Err(err) => {
                    return Err(CliError::unknown(format!("Failed to acquire lock: {err}")));
                }
            }
        }

        Err(CliError::busy("Unable to acquire BotSeat operation lock."))
    }

    /// Release lock manually (also executed automatically on `Drop`).
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for OperationLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.lock_dir);
    }
}

/// Block all mutating commands if a leftover `engine-recovery.json` journal requires `engine rollback --yes`.
pub fn ensure_no_pending_engine_recovery(paths: &InstallationPaths) -> CliResult<()> {
    if let Some(log) = EngineRecoveryLog::read_optional(&paths.engine_recovery_file())? {
        return Err(CliError::new(
            DeployErrorCode::EngineRecoveryPending,
            format!(
                "A managed engine upgrade from {} to {} is awaiting recovery (phase: {:?}). Run `botseat engine rollback --yes` before executing other mutating commands.",
                log.from_version, log.target_version, log.phase
            ),
        ));
    }
    Ok(())
}

/// Check whether an OS PID is currently alive.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) checks process existence without sending a signal.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        // On Windows, fallback to checking `tasklist` or treating non-current PIDs conservatively.
        if pid == std::process::id() {
            return true;
        }
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .ok()
            .is_some_and(|out| String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
    }
}

fn create_dir_exclusive(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquires_blocks_live_pid_and_reclaims_dead_pid_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());

        let guard = OperationLockGuard::acquire(&paths, "update").unwrap();
        // Same process is alive -> second acquire fails with BUSY (exit 3).
        let err = OperationLockGuard::acquire(&paths, "start").unwrap_err();
        assert_eq!(err.code, DeployErrorCode::Busy);
        assert_eq!(err.exit_code(), 3);
        drop(guard);

        // Simulate stale lock from a dead PID (999_999_001).
        std::fs::create_dir_all(paths.update_lock_dir()).unwrap();
        let stale = LockOwner {
            pid: 999_999_001,
            operation: "crashed-update".to_owned(),
            acquired_at: Utc::now().to_rfc3339(),
        };
        write_atomic_0600(
            &paths.update_lock_owner_file(),
            &serde_json::to_vec_pretty(&stale).unwrap(),
        )
        .unwrap();

        let reclaimed = OperationLockGuard::acquire(&paths, "restart").unwrap();
        assert!(paths.update_lock_owner_file().is_file());
        reclaimed.release();
        assert!(!paths.update_lock_dir().exists());
    }
}
