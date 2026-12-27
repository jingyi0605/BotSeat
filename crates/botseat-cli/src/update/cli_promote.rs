//! Single-static CLI self-upgrade staging & atomic promotion (including Windows follower-exit wait).

use std::collections::BTreeMap;
use std::path::PathBuf;
#[cfg(windows)]
use std::time::{Duration, Instant};

use crate::errors::{CliError, CliResult};
#[cfg(windows)]
use crate::guards::lock::is_pid_alive;

/// If `BOTSEAT_CLI_UPDATE_SOURCE` and `BOTSEAT_CLI_UPDATE_TARGET` are set by the pre-upgrade handoff,
/// wait for any Windows follower PID to exit and atomically replace the target binary.
pub fn maybe_promote_staged_cli(env: &BTreeMap<String, String>) -> CliResult<bool> {
    let Some(src) = env
        .get("BOTSEAT_CLI_UPDATE_SOURCE")
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(false);
    };
    let Some(dst) = env
        .get("BOTSEAT_CLI_UPDATE_TARGET")
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(false);
    };

    // On Windows an executing `.exe` can hold file handles; on Unix `rename()` atomically
    // replaces the directory entry while the foreground follower is still waiting for completion.
    #[cfg(windows)]
    if let Some(pid_str) = env.get("BOTSEAT_CLI_UPDATE_FOLLOWER_PID")
        && let Ok(follower_pid) = pid_str.trim().parse::<u32>()
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_pid_alive(follower_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    let src_path = PathBuf::from(src);
    let dst_path = PathBuf::from(dst);
    if src_path == dst_path {
        return Ok(false);
    }
    if !src_path.is_file() {
        return Err(CliError::unknown(format!(
            "Staged CLI binary not found at {}",
            src_path.display()
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&src_path, std::fs::Permissions::from_mode(0o755))?;
    }

    if let Some(parent) = dst_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Attempt atomic rename; on Windows (where renaming over a running `.exe` fails with
    // sharing violation) move the running executable aside to `*.old` first, then move
    // the staged binary into place; fall back to copy+rename if across mount points.
    if std::fs::rename(&src_path, &dst_path).is_err() {
        let displaced = if dst_path.is_file() {
            let old_path = PathBuf::from(format!("{}.old", dst_path.display()));
            let _ = std::fs::remove_file(&old_path);
            if std::fs::rename(&dst_path, &old_path).is_ok() {
                Some(old_path)
            } else {
                None
            }
        } else {
            None
        };

        if std::fs::rename(&src_path, &dst_path).is_err() {
            let tmp = dst_path.with_extension("promoting");
            if let Err(err) = std::fs::copy(&src_path, &tmp) {
                if let Some(old) = displaced {
                    let _ = std::fs::rename(old, &dst_path);
                }
                return Err(err.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            }
            if let Err(err) = std::fs::rename(&tmp, &dst_path) {
                let _ = std::fs::remove_file(&tmp);
                if let Some(old) = displaced {
                    let _ = std::fs::rename(old, &dst_path);
                }
                return Err(err.into());
            }
            let _ = std::fs::remove_file(&src_path);
        }

        if let Some(old) = displaced {
            // Best-effort cleanup (Windows removes it on next run if still held open by current exe).
            let _ = std::fs::remove_file(old);
        }
    }

    Ok(true)
}
