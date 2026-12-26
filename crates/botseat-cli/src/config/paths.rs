//! Installation directory resolution (`--dir` > `BOTSEAT_HOME` > Windows location pointer > default)
//! and canonical paths for every installation artifact.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::errors::{CliError, CliResult};

/// Persisted Windows installation location pointer (`%LOCALAPPDATA%\BotSeat\installation-location.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowsInstallationLocation {
    pub directory: String,
}

/// Canonical paths inside a BotSeat installation directory (Spec 003 design.md §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationPaths {
    pub root: PathBuf,
}

impl InstallationPaths {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Resolve installation directory strictly following Spec 003 Requirement 1.2:
    /// `--dir <path>` > `BOTSEAT_HOME` > Windows `installation-location.json` (whitelisted default or `<X>:\BotSeat`)
    /// > platform default (`%LOCALAPPDATA%\BotSeat` on Windows, `$XDG_CONFIG_HOME/botseat` or `~/.botseat` on POSIX).
    pub fn resolve(cli_dir: Option<&Path>, env: &BTreeMap<String, String>) -> CliResult<Self> {
        if let Some(explicit) = cli_dir {
            if explicit.as_os_str().is_empty() {
                return Err(CliError::invalid_input("--dir must not be empty"));
            }
            return Ok(Self::new(expand_tilde(explicit, env)));
        }

        if let Some(home_override) = env.get("BOTSEAT_HOME")
            && !home_override.trim().is_empty()
        {
            return Ok(Self::new(expand_tilde(
                Path::new(home_override.trim()),
                env,
            )));
        }

        let default_dir = platform_default_dir(env)?;

        // Check Windows installation-location.json pointer if present.
        if cfg!(windows) || env.contains_key("BOTSEAT_SIMULATE_WINDOWS") {
            let pointer_file = default_dir.join("installation-location.json");
            if pointer_file.is_file()
                && let Ok(raw) = std::fs::read_to_string(&pointer_file)
                && let Ok(loc) = serde_json::from_str::<WindowsInstallationLocation>(&raw)
            {
                let candidate = loc.directory.trim();
                if is_allowed_windows_install_dir(candidate, &default_dir) {
                    return Ok(Self::new(PathBuf::from(candidate)));
                }
            }
        }

        Ok(Self::new(default_dir))
    }

    pub fn compose_file(&self) -> PathBuf {
        self.root.join("compose.yaml")
    }

    pub fn compose_next_file(&self) -> PathBuf {
        self.root.join("compose.yaml.next")
    }

    pub fn compose_local_file(&self) -> PathBuf {
        self.root.join("compose.local.yaml")
    }

    pub fn compose_images_override(&self, compose_sha_prefix: &str) -> PathBuf {
        self.root
            .join(format!("compose.yaml.images-{compose_sha_prefix}.json"))
    }

    pub fn env_file(&self) -> PathBuf {
        self.root.join(".env")
    }

    pub fn manifest_file(&self) -> PathBuf {
        self.root.join("installation.json")
    }

    pub fn proxy_file(&self) -> PathBuf {
        self.root.join("proxy.json")
    }

    pub fn tailscale_routes_file(&self) -> PathBuf {
        self.root.join("tailscale-routes.json")
    }

    pub fn update_state_file(&self) -> PathBuf {
        self.root.join("update-state.json")
    }

    pub fn update_events_file(&self) -> PathBuf {
        self.root.join("update-events.jsonl")
    }

    pub fn update_log_file(&self) -> PathBuf {
        self.root.join("update.log")
    }

    pub fn update_lock_dir(&self) -> PathBuf {
        self.root.join("update.lock")
    }

    pub fn update_lock_owner_file(&self) -> PathBuf {
        self.update_lock_dir().join("owner.json")
    }

    pub fn update_agent_lock_dir(&self) -> PathBuf {
        self.root.join("update-agent.lock")
    }

    pub fn update_agent_request_file(&self) -> PathBuf {
        self.root.join("update-agent-request.json")
    }

    pub fn engine_recovery_file(&self) -> PathBuf {
        self.root.join("engine-recovery.json")
    }

    pub fn deploy_state_file(&self) -> PathBuf {
        self.root.join("deploy-state.json")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn backup_retention_file(&self) -> PathBuf {
        self.root.join("backup-retention.json")
    }

    pub fn image_retention_file(&self) -> PathBuf {
        self.root.join("image-retention.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn native_bin_dir(&self) -> PathBuf {
        self.runtime_dir().join("bin")
    }

    pub fn native_daemon_bin(&self) -> PathBuf {
        if cfg!(windows) {
            self.native_bin_dir().join("botseat-daemon.exe")
        } else {
            self.native_bin_dir().join("botseat-daemon")
        }
    }

    pub fn native_web_dir(&self) -> PathBuf {
        self.runtime_dir().join("web")
    }

    pub fn native_pi_bridge_dir(&self) -> PathBuf {
        self.runtime_dir().join("pi-model-bridge")
    }

    pub fn native_pi_bridge_socket(&self) -> PathBuf {
        self.native_run_dir().join("pi-bridge.sock")
    }

    pub fn native_postgres_dir(&self) -> PathBuf {
        self.runtime_dir().join("postgres")
    }

    pub fn native_postgres_bin_dir(&self) -> PathBuf {
        self.native_postgres_dir().join("bin")
    }

    pub fn native_data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn native_pgdata_dir(&self) -> PathBuf {
        self.native_data_dir().join("postgres")
    }

    pub fn native_assets_dir(&self) -> PathBuf {
        self.native_data_dir().join("assets")
    }

    pub fn native_os_sandbox_root(&self) -> PathBuf {
        self.native_data_dir().join("os-sandbox")
    }

    pub fn native_run_dir(&self) -> PathBuf {
        self.root.join("run")
    }

    pub fn native_pg_socket_dir(&self) -> PathBuf {
        self.native_run_dir().join("postgres")
    }

    pub fn native_daemon_pid_file(&self) -> PathBuf {
        self.native_run_dir().join("daemon.pid")
    }

    pub fn native_daemon_log_file(&self) -> PathBuf {
        self.logs_dir().join("daemon.log")
    }

    pub fn native_postgres_log_file(&self) -> PathBuf {
        self.logs_dir().join("postgres.log")
    }

    pub fn engine_dir(&self) -> PathBuf {
        self.root.join("engine")
    }

    pub fn engine_assets_dir(&self) -> PathBuf {
        self.engine_dir().join("assets")
    }

    pub fn lima_runtime_dir(&self) -> PathBuf {
        self.engine_dir().join("lima-runtime")
    }

    pub fn lima_executable(&self) -> PathBuf {
        self.lima_runtime_dir().join("bin").join("limactl")
    }

    pub fn lima_home_dir(&self) -> PathBuf {
        self.engine_dir().join("lima")
    }

    pub fn lima_instance_dir(&self, instance_name: &str) -> PathBuf {
        self.lima_home_dir().join(instance_name)
    }

    pub fn lima_owner_file(&self) -> PathBuf {
        self.lima_home_dir().join("botseat-instance.json")
    }

    pub fn lima_config_file(&self) -> PathBuf {
        self.engine_dir().join("lima-config.yaml")
    }

    pub fn wsl_data_dir(&self) -> PathBuf {
        self.engine_dir().join("wsl")
    }

    pub fn is_installed(&self) -> bool {
        self.manifest_file().is_file() && self.env_file().is_file()
    }
}

/// Validate Windows installation directory whitelist: either default `%LOCALAPPDATA%\BotSeat`
/// or a non-default drive root `<X>:\BotSeat` (`A`–`Z`).
pub fn is_allowed_windows_install_dir(candidate: &str, default_dir: &Path) -> bool {
    let trimmed = candidate.trim().trim_end_matches(['\\', '/']);
    let default_norm = default_dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    if trimmed.to_ascii_lowercase() == default_norm {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 10
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
        && trimmed[3..].eq_ignore_ascii_case("BotSeat")
    {
        return true;
    }
    false
}

fn platform_default_dir(env: &BTreeMap<String, String>) -> CliResult<PathBuf> {
    if (cfg!(windows) || env.contains_key("BOTSEAT_SIMULATE_WINDOWS"))
        && let Some(local) = env.get("LOCALAPPDATA")
        && !local.trim().is_empty()
    {
        return Ok(PathBuf::from(local.trim()).join("BotSeat"));
    }
    if let Some(xdg) = env.get("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg.trim()).join("botseat"));
    }
    if let Some(home) = env.get("HOME").or_else(|| env.get("USERPROFILE"))
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home.trim()).join(".botseat"));
    }
    Err(CliError::invalid_input(
        "Unable to resolve default BotSeat directory: set --dir or BOTSEAT_HOME",
    ))
}

fn expand_tilde(path: &Path, env: &BTreeMap<String, String>) -> PathBuf {
    let s = path.to_string_lossy();
    if s == "~" {
        if let Some(home) = env.get("HOME").or_else(|| env.get("USERPROFILE")) {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = env.get("HOME").or_else(|| env.get("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_directory_priority_and_windows_whitelist() {
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), "/home/alice".to_owned());
        env.insert(
            "XDG_CONFIG_HOME".to_owned(),
            "/home/alice/.config".to_owned(),
        );

        let p = InstallationPaths::resolve(None, &env).unwrap();
        assert_eq!(p.root, PathBuf::from("/home/alice/.config/botseat"));

        env.insert("BOTSEAT_HOME".to_owned(), "/opt/botseat-home".to_owned());
        let p2 = InstallationPaths::resolve(None, &env).unwrap();
        assert_eq!(p2.root, PathBuf::from("/opt/botseat-home"));

        let p3 = InstallationPaths::resolve(Some(Path::new("/tmp/explicit")), &env).unwrap();
        assert_eq!(p3.root, PathBuf::from("/tmp/explicit"));

        assert!(is_allowed_windows_install_dir(
            "D:\\BotSeat",
            Path::new("C:\\Users\\Alice\\AppData\\Local\\BotSeat")
        ));
        assert!(!is_allowed_windows_install_dir(
            "D:\\Arbitrary\\Path",
            Path::new("C:\\Users\\Alice\\AppData\\Local\\BotSeat")
        ));
    }
}
