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
use crate::update::durable::{PersistedUpdateState, UpdateJobStatus};
use crate::update::transaction::run_update_frontend;

pub const UPDATE_AGENT_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedUpdateRequestRecord {
    pub request_id: String,
    pub target_version: Option<String>,
    #[serde(default)]
    pub baseline_job_id: Option<String>,
    #[serde(default)]
    pub spawned_pid: Option<u32>,
    #[serde(default)]
    pub error: Option<String>,
    pub accepted_at: String,
}

fn read_accepted_request(paths: &InstallationPaths) -> Option<AcceptedUpdateRequestRecord> {
    let raw = std::fs::read_to_string(paths.update_agent_request_file()).ok()?;
    serde_json::from_str::<AcceptedUpdateRequestRecord>(&raw).ok()
}

fn save_accepted_request(
    paths: &InstallationPaths,
    rec: &AcceptedUpdateRequestRecord,
) -> CliResult<()> {
    write_atomic_0600(
        &paths.update_agent_request_file(),
        &serde_json::to_vec_pretty(rec)?,
    )
}

/// Build the `POST /api/v0/internal/system/update-agent` heartbeat payload from persisted
/// `update-state.json` and `update-agent-request.json`.
pub fn build_update_agent_heartbeat(
    paths: &InstallationPaths,
    accepted: Option<&AcceptedUpdateRequestRecord>,
) -> serde_json::Value {
    let Some(acc) = accepted else {
        return serde_json::json!({});
    };
    let progress = PersistedUpdateState::read_optional(&paths.update_state_file())
        .ok()
        .flatten();
    let matching = progress
        .as_ref()
        .filter(|p| acc.baseline_job_id.as_deref() != Some(p.job_id.as_str()));
    let launcher_alive = acc.spawned_pid.is_some_and(is_pid_alive);

    if let Some(err) = &acc.error {
        return serde_json::json!({
            "requestId": acc.request_id,
            "status": "error",
            "phase": "error",
            "message": err,
        });
    }

    if let Some(p) = matching {
        let status_str = match p.status {
            UpdateJobStatus::Running => {
                if !p.is_active() && !launcher_alive {
                    return serde_json::json!({
                        "requestId": acc.request_id,
                        "status": "error",
                        "phase": "error",
                        "message": "The server updater stopped. Retry the update.",
                        "jobId": p.job_id,
                    });
                }
                "running"
            }
            UpdateJobStatus::Complete => "complete",
            UpdateJobStatus::Error => "error",
        };
        serde_json::json!({
            "requestId": acc.request_id,
            "status": status_str,
            "phase": p.phase.as_str(),
            "message": p.message,
            "jobId": p.job_id,
        })
    } else if !launcher_alive && acc.spawned_pid.is_some() {
        serde_json::json!({
            "requestId": acc.request_id,
            "status": "error",
            "phase": "error",
            "message": "The server updater stopped before starting. Retry the update.",
        })
    } else {
        serde_json::json!({
            "requestId": acc.request_id,
            "status": "running",
            "phase": "checking",
            "message": "Starting the server updater…",
        })
    }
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
                let accepted = read_accepted_request(paths);
                let heartbeat = build_update_agent_heartbeat(paths, accepted.as_ref());
                if let Ok(Some(req)) = client.poll_update_agent(&heartbeat).await {
                    let is_pending = req
                        .status
                        .as_deref()
                        .is_none_or(|s| matches!(s, "queued" | "running"));
                    let already_accepted = accepted
                        .as_ref()
                        .is_some_and(|a| a.request_id == req.request_id);
                    let active_job =
                        PersistedUpdateState::read_optional(&paths.update_state_file())
                            .ok()
                            .flatten()
                            .is_some_and(|p| p.is_active());

                    if is_pending && !already_accepted && !active_job {
                        let baseline_job_id =
                            PersistedUpdateState::read_optional(&paths.update_state_file())
                                .ok()
                                .flatten()
                                .map(|p| p.job_id);
                        let allow_prerelease = match req.target_channel.as_deref() {
                            Some("beta") => true,
                            Some("stable") => req.allow_prerelease,
                            _ => {
                                req.allow_prerelease
                                    || file_env.get("BOTSEAT_UPDATE_CHANNEL").map(String::as_str)
                                        == Some("beta")
                            }
                        };
                        let target_version = req
                            .target_version
                            .clone()
                            .or_else(|| req.target_channel.as_ref().map(|_| "latest".to_owned()));

                        let mut rec = AcceptedUpdateRequestRecord {
                            request_id: req.request_id.clone(),
                            target_version: target_version.clone(),
                            baseline_job_id,
                            spawned_pid: None,
                            error: None,
                            accepted_at: Utc::now().to_rfc3339(),
                        };
                        // Persist before spawning so a restart cannot execute the same request twice.
                        save_accepted_request(paths, &rec)?;

                        if !once && runner.supports_detached_worker() {
                            match spawn_detached_update_for_agent(
                                paths,
                                target_version.as_deref(),
                                allow_prerelease,
                                req.when_idle,
                                process_env,
                                runner,
                            ) {
                                Ok(pid) => {
                                    rec.spawned_pid = Some(pid);
                                    let _ = save_accepted_request(paths, &rec);
                                }
                                Err(err) => {
                                    rec.error = Some(err.message);
                                    let _ = save_accepted_request(paths, &rec);
                                }
                            }
                        } else {
                            let update_args = UpdateArgs {
                                version: target_version.clone(),
                                allow_prerelease,
                                when_idle: req.when_idle,
                                json_progress: true,
                                ..Default::default()
                            };
                            let mut inline_env = process_env.clone();
                            if let Some(ch) = req.target_channel.as_deref() {
                                inline_env
                                    .insert("BOTSEAT_UPDATE_CHANNEL".to_owned(), ch.to_owned());
                            }
                            if let Err(err) = run_update_frontend(
                                paths,
                                &update_args,
                                &inline_env,
                                runner,
                                control_base_url_override,
                                false,
                            )
                            .await
                            {
                                rec.error = Some(err.message);
                                let _ = save_accepted_request(paths, &rec);
                            }
                            // Immediately push terminal progress heartbeat back to server.
                            let final_hb = build_update_agent_heartbeat(paths, Some(&rec));
                            let _ = client.poll_update_agent(&final_hb).await;
                        }
                        handled = Some(req);
                    }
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

fn spawn_detached_update_for_agent(
    paths: &InstallationPaths,
    target_version: Option<&str>,
    allow_prerelease: bool,
    when_idle: bool,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<u32> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("botseat"));
    let mut args = vec![
        "--dir".to_owned(),
        paths.root.display().to_string(),
        "update".to_owned(),
        "--json-progress".to_owned(),
    ];
    if let Some(v) = target_version {
        args.push("--version".to_owned());
        args.push(v.to_owned());
    }
    if allow_prerelease {
        args.push("--allow-prerelease".to_owned());
    }
    if when_idle {
        args.push("--when-idle".to_owned());
    }
    let mut spec = CommandSpec::new(exe.display().to_string())
        .args(args)
        .cwd(paths.root.clone());
    for (k, v) in process_env {
        spec = spec.env(k, v);
    }
    if when_idle {
        spec = spec.env("BOTSEAT_UPDATE_WHEN_IDLE", "1");
    }
    if allow_prerelease {
        spec = spec.env("BOTSEAT_UPDATE_CHANNEL", "beta");
    } else {
        spec = spec.env("BOTSEAT_UPDATE_CHANNEL", "stable");
    }
    runner.spawn_detached(&spec, &paths.update_log_file())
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
            // Ensure user-level systemd services survive SSH logout on headless Linux hosts.
            let linger_user = process_env
                .get("USER")
                .or_else(|| process_env.get("LOGNAME"))
                .cloned();
            let linger_ok = match linger_user.as_deref() {
                Some(u) if !u.trim().is_empty() => runner
                    .run(&CommandSpec::new("loginctl").args(["enable-linger", u]))
                    .is_ok_and(|o| o.success()),
                _ => runner
                    .run(&CommandSpec::new("loginctl").args(["enable-linger"]))
                    .is_ok_and(|o| o.success()),
            };
            if !linger_ok && let Some(u) = linger_user.as_deref().filter(|s| !s.trim().is_empty()) {
                let _ = runner.run(&CommandSpec::new("sudo").args([
                    "-n",
                    "loginctl",
                    "enable-linger",
                    u,
                ]));
            }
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

    #[test]
    fn builds_progress_heartbeat_from_persisted_update_state() {
        let dir = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(dir.path().to_path_buf());
        let accepted = AcceptedUpdateRequestRecord {
            request_id: "01950000-0000-7000-8000-000000000001".to_owned(),
            target_version: Some("0.1.0-beta.2".to_owned()),
            baseline_job_id: Some("old-job".to_owned()),
            spawned_pid: Some(std::process::id()),
            error: None,
            accepted_at: Utc::now().to_rfc3339(),
        };

        // Before new worker writes update-state.json -> reports starting phase.
        let initial = build_update_agent_heartbeat(&paths, Some(&accepted));
        assert_eq!(initial["requestId"], accepted.request_id);
        assert_eq!(initial["status"], "running");
        assert_eq!(initial["phase"], "checking");

        // Once new worker writes update-state.json -> reports live phase and jobId.
        let mut state = PersistedUpdateState::new_with_job_id(
            "new-job-42",
            "0.1.0-beta.1",
            Some("0.1.0-beta.2".to_owned()),
        );
        state.phase = crate::update::durable::UpdatePhase::Pulling;
        state.message = "Pulling BotSeat 0.1.0-beta.2 container images".to_owned();
        write_atomic_0600(
            &paths.update_state_file(),
            &serde_json::to_vec_pretty(&state).unwrap(),
        )
        .unwrap();

        let progress = build_update_agent_heartbeat(&paths, Some(&accepted));
        assert_eq!(progress["requestId"], accepted.request_id);
        assert_eq!(progress["status"], "running");
        assert_eq!(progress["phase"], "pulling");
        assert_eq!(progress["jobId"], "new-job-42");
    }
}
