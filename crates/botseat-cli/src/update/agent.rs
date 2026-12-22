//! Background `UpdateAgent`: polls `POST /api/v0/internal/system/update-agent` every 2s,
//! deduplicates requests via `update-agent-request.json`, and registers OS background services
//! (macOS LaunchAgent, Linux systemd user unit, Windows hidden Task Scheduler / detached runner).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::args::UpdateArgs;
use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::env::read_env_file;
use crate::config::manifest::InstallationManifest;
use crate::config::paths::InstallationPaths;
use crate::control_api::{ControlApiClient, ServerUpdateRequest};
use crate::errors::CliResult;
use crate::guards::lock::is_pid_alive;
use crate::process::{CommandRunner, CommandSpec};
use crate::update::transaction::run_update_frontend;

pub const UPDATE_AGENT_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedUpdateRequestRecord {
    pub request_id: String,
    pub target_version: Option<String>,
    pub accepted_at: String,
}

/// Run one poll iteration (or continuous 2s loop) of the background `UpdateAgent`.
pub async fn run_update_agent(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    once: bool,
    control_base_url_override: Option<&str>,
) -> CliResult<Option<ServerUpdateRequest>> {
    ensure_dir_0700(&paths.update_agent_lock_dir())?;
    let pid_file = paths.update_agent_lock_dir().join("pid");
    if let Ok(raw) = std::fs::read_to_string(&pid_file)
        && let Ok(existing_pid) = raw.trim().parse::<u32>()
        && existing_pid != std::process::id()
        && is_pid_alive(existing_pid)
    {
        return Ok(None);
    }
    write_atomic_0600(&pid_file, std::process::id().to_string().as_bytes())?;

    let mut handled: Option<ServerUpdateRequest> = None;

    loop {
        if let Ok(manifest) = InstallationManifest::read(&paths.manifest_file())
            && manifest.uninstalled_at.is_none()
        {
            let file_env = read_env_file(&paths.env_file()).unwrap_or_default();
            let api_port: u16 = file_env
                .get("BOTSEAT_API_PORT")
                .and_then(|s| s.parse().ok())
                .unwrap_or(8787);
            let control_token = file_env
                .get("BOTSEAT_CONTROL_TOKEN")
                .cloned()
                .unwrap_or_default();
            let client_res = match control_base_url_override {
                Some(u) => {
                    ControlApiClient::with_base_url(u, &control_token, Duration::from_secs(5))
                }
                None => ControlApiClient::new(api_port, &control_token, Duration::from_secs(5)),
            };
            if let Ok(client) = client_res {
                let heartbeat = serde_json::json!({
                    "cliVersion": env!("CARGO_PKG_VERSION"),
                    "installedVersion": manifest.version,
                    "pid": std::process::id(),
                    "ts": Utc::now().to_rfc3339(),
                });
                if let Ok(Some(req)) = client.poll_update_agent(&heartbeat).await
                    && !was_request_already_accepted(paths, &req.request_id)
                {
                    record_accepted_request(paths, &req)?;
                    let update_args = UpdateArgs {
                        version: req.target_version.clone(),
                        allow_prerelease: req.allow_prerelease,
                        when_idle: req.when_idle,
                        json_progress: true,
                        ..Default::default()
                    };
                    let _ = run_update_frontend(
                        paths,
                        &update_args,
                        process_env,
                        runner,
                        control_base_url_override,
                        false,
                    )
                    .await;
                    handled = Some(req);
                }
            }
        }

        if once {
            break;
        }
        tokio::time::sleep(UPDATE_AGENT_POLL_INTERVAL).await;
    }

    let _ = std::fs::remove_dir_all(paths.update_agent_lock_dir());
    Ok(handled)
}

fn was_request_already_accepted(paths: &InstallationPaths, request_id: &str) -> bool {
    let file = paths.update_agent_request_file();
    if let Ok(raw) = std::fs::read_to_string(file)
        && let Ok(rec) = serde_json::from_str::<AcceptedUpdateRequestRecord>(&raw)
    {
        return rec.request_id == request_id;
    }
    false
}

fn record_accepted_request(paths: &InstallationPaths, req: &ServerUpdateRequest) -> CliResult<()> {
    let rec = AcceptedUpdateRequestRecord {
        request_id: req.request_id.clone(),
        target_version: req.target_version.clone(),
        accepted_at: Utc::now().to_rfc3339(),
    };
    write_atomic_0600(
        &paths.update_agent_request_file(),
        &serde_json::to_vec_pretty(&rec)?,
    )
}

/// Build the Windows hidden Task Scheduler registration arguments for `UpdateAgent`.
pub fn windows_update_agent_install_spec(exe: &str, dir: &str) -> CommandSpec {
    CommandSpec::new("schtasks.exe").args([
        "/Create",
        "/TN",
        "BotSeat-UpdateAgent",
        "/SC",
        "ONLOGON",
        "/TR",
        &format!("\"{exe}\" --dir \"{dir}\" update-agent"),
        "/F",
    ])
}

/// Build the Windows Task Scheduler removal command for `UpdateAgent`.
pub fn windows_update_agent_uninstall_spec() -> CommandSpec {
    CommandSpec::new("schtasks.exe").args(["/Delete", "/TN", "BotSeat-UpdateAgent", "/F"])
}

/// Register the OS background UpdateAgent service (macOS LaunchAgent, Linux systemd user, Windows hidden runner).
pub fn install_update_agent_service(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    manage_os_services: bool,
) {
    if !manage_os_services {
        return;
    }
    let exe = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("botseat"))
        .display()
        .to_string();
    let dir = paths.root.display().to_string();
    if cfg!(target_os = "macos") {
        if let Some(home) = process_env.get("HOME") {
            let plist_path =
                PathBuf::from(home).join("Library/LaunchAgents/com.botseat.update-agent.plist");
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.botseat.update-agent</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>--dir</string><string>{dir}</string><string>update-agent</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict></plist>"#
            );
            let _ = write_atomic_0600(&plist_path, plist.as_bytes());
            let _ = runner.run(&CommandSpec::new("launchctl").args([
                "load",
                "-w",
                &plist_path.display().to_string(),
            ]));
        }
    } else if cfg!(target_os = "linux") {
        if let Some(home) = process_env.get("HOME") {
            let unit_path =
                PathBuf::from(home).join(".config/systemd/user/botseat-update-agent.service");
            let unit = format!(
                "[Unit]\nDescription=BotSeat Background Update Agent\n[Service]\nExecStart={exe} --dir {dir} update-agent\nRestart=always\n[Install]\nWantedBy=default.target\n"
            );
            let _ = write_atomic_0600(&unit_path, unit.as_bytes());
            let _ = runner.run(&CommandSpec::new("systemctl").args(["--user", "daemon-reload"]));
            let _ = runner.run(&CommandSpec::new("systemctl").args([
                "--user",
                "enable",
                "--now",
                "botseat-update-agent.service",
            ]));
        }
    } else if cfg!(target_os = "windows") {
        let _ = runner.run(&windows_update_agent_install_spec(&exe, &dir));
        // Also start a hidden detached agent immediately (`CREATE_NO_WINDOW | DETACHED_PROCESS`).
        let spawn_spec = CommandSpec::new(&exe)
            .args(["--dir", &dir, "update-agent"])
            .cwd(paths.root.clone());
        let _ = runner.spawn_detached(&spawn_spec, &paths.update_log_file());
    }
}

/// Unregister & stop the OS background UpdateAgent service.
pub fn uninstall_update_agent_service(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    manage_os_services: bool,
) {
    let _ = std::fs::remove_dir_all(paths.update_agent_lock_dir());
    if !manage_os_services {
        return;
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = process_env.get("HOME") {
            let plist_path =
                PathBuf::from(home).join("Library/LaunchAgents/com.botseat.update-agent.plist");
            if plist_path.is_file() {
                let _ = runner.run(&CommandSpec::new("launchctl").args([
                    "unload",
                    "-w",
                    &plist_path.display().to_string(),
                ]));
                let _ = std::fs::remove_file(&plist_path);
            }
        }
    } else if cfg!(target_os = "linux") {
        let _ = runner.run(&CommandSpec::new("systemctl").args([
            "--user",
            "disable",
            "--now",
            "botseat-update-agent.service",
        ]));
    } else if cfg!(target_os = "windows") {
        let _ = runner.run(&windows_update_agent_uninstall_spec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_windows_hidden_update_agent_specs() {
        let install = windows_update_agent_install_spec("C:\\BotSeat\\botseat.exe", "C:\\BotSeat");
        assert_eq!(install.program, "schtasks.exe");
        assert!(install.args.contains(&"BotSeat-UpdateAgent".to_owned()));
        let uninstall = windows_update_agent_uninstall_spec();
        assert!(uninstall.args.contains(&"/Delete".to_owned()));
    }
}
