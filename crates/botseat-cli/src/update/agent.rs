//! Background `UpdateAgent`: polls `POST /api/v0/internal/system/update-agent` every 2s,
//! deduplicates requests via `update-agent-request.json`, and registers OS background services
//! (macOS LaunchAgent, Linux systemd user unit, Windows hidden Task Scheduler / detached runner).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::args::UpdateArgs;
use crate::config::atomic::{append_line_0600, ensure_dir_0700, write_atomic_0600};
use crate::config::env::read_env_file;
use crate::config::manifest::InstallationManifest;
use crate::config::paths::InstallationPaths;
use crate::control_api::{ControlApiClient, ServerUpdateRequest};
use crate::errors::{CliError, CliResult};
use crate::guards::lock::is_pid_alive;
use crate::process::{
    CommandRunner, CommandSpec, current_exe_path, reap_exited_child, running_exe_deleted,
};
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
        && is_update_agent_pid_alive(existing_pid)
    {
        return Ok(None);
    }
    write_atomic_0600(&pid_file, std::process::id().to_string().as_bytes())?;

    let mut handled: Option<ServerUpdateRequest> = None;

    // A long-running agent keeps executing the binary it was started from. Once an update
    // promotes a new CLI binary, restart onto it so later updates spawn a valid executable and
    // run current update logic.
    let restart_on_replace = !once && runner.supports_detached_worker();
    let self_exe = current_exe_path().ok();
    let exe_baseline = self_exe.as_deref().and_then(exe_fingerprint);
    let mut restart_attempted = false;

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
                if let Some(pid) = accepted.as_ref().and_then(|a| a.spawned_pid) {
                    reap_exited_child(pid);
                }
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

        if restart_on_replace
            && !restart_attempted
            && let Some(exe) = self_exe.as_deref()
            && agent_binary_replaced(exe, exe_baseline.as_ref())
            && !update_job_active(paths)
        {
            restart_attempted = true;
            let _ = append_line_0600(
                &paths.update_log_file(),
                &format!(
                    "UpdateAgent binary {} was replaced; restarting onto the new binary",
                    exe.display()
                ),
            );
            match restart_update_agent(paths, exe, &pid_file, runner) {
                // Windows: the replacement agent now owns the lock dir; exit without removing it.
                Ok(()) => return Ok(handled),
                Err(err) => {
                    let _ = append_line_0600(&paths.update_log_file(), &err.message);
                }
            }
        }

        tokio::time::sleep(UPDATE_AGENT_POLL_INTERVAL).await;
    }

    let _ = std::fs::remove_dir_all(paths.update_agent_lock_dir());
    Ok(handled)
}

/// Identity of the on-disk binary used to detect that an update replaced it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExeFingerprint {
    len: u64,
    modified: Option<SystemTime>,
    inode: Option<u64>,
}

fn exe_fingerprint(path: &Path) -> Option<ExeFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        Some(meta.ino())
    };
    #[cfg(not(unix))]
    let inode = None;
    Some(ExeFingerprint {
        len: meta.len(),
        modified: meta.modified().ok(),
        inode,
    })
}

/// Whether the binary this agent runs from was replaced since startup.
fn agent_binary_replaced(exe: &Path, baseline: Option<&ExeFingerprint>) -> bool {
    if running_exe_deleted() {
        return true;
    }
    match (baseline, exe_fingerprint(exe)) {
        (Some(before), Some(now)) => *before != now,
        _ => false,
    }
}

fn update_job_active(paths: &InstallationPaths) -> bool {
    PersistedUpdateState::read_optional(&paths.update_state_file())
        .ok()
        .flatten()
        .is_some_and(|p| p.is_active())
}

/// Replace this agent with the binary now installed at `exe`, keeping the original arguments.
/// Unix `exec`s in place (same PID, so systemd/launchd supervision and the PID lock stay valid).
#[cfg(unix)]
fn restart_update_agent(
    _paths: &InstallationPaths,
    exe: &Path,
    _pid_file: &Path,
    _runner: &dyn CommandRunner,
) -> CliResult<()> {
    use std::os::unix::process::CommandExt;
    let err = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .exec();
    Err(CliError::unknown(format!(
        "Failed to restart UpdateAgent on {}: {err}",
        exe.display()
    )))
}

/// Windows has no `exec`: hand the lock to a detached replacement agent, then let this one exit.
#[cfg(not(unix))]
fn restart_update_agent(
    paths: &InstallationPaths,
    exe: &Path,
    pid_file: &Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    let _ = std::fs::remove_file(pid_file);
    let spec = CommandSpec::new(exe.display().to_string())
        .args(std::env::args().skip(1))
        .cwd(paths.root.clone());
    if let Err(err) = runner.spawn_detached(&spec, &paths.update_log_file()) {
        let _ = write_atomic_0600(pid_file, std::process::id().to_string().as_bytes());
        return Err(CliError::unknown(format!(
            "Failed to restart UpdateAgent on {}: {}",
            exe.display(),
            err.message
        )));
    }
    Ok(())
}

fn spawn_detached_update_for_agent(
    paths: &InstallationPaths,
    target_version: Option<&str>,
    allow_prerelease: bool,
    when_idle: bool,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<u32> {
    let exe = current_exe_path().unwrap_or_else(|_| PathBuf::from("botseat"));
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

/// Outcome of registering/starting the OS background `UpdateAgent` service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAgentInstallOutcome {
    Skipped,
    Installed { backend: &'static str },
    FallbackDetached { reason: String },
    Failed { reason: String },
}

const LINUX_USER_UNIT_NAME: &str = "botseat-update-agent.service";
const LINUX_SYSTEM_UNIT_PATH: &str = "/etc/systemd/system/botseat-update-agent.service";

/// Check whether `pid` is alive and (when verifiable on Linux) actually an `update-agent` process.
/// Prevents stale PID files from blocking startup if the OS recycles the PID after a reboot.
fn is_update_agent_pid_alive(pid: u32) -> bool {
    if !is_pid_alive(pid) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline"))
            && !cmdline.is_empty()
        {
            return cmdline.split(|b| *b == 0).any(|arg| arg == b"update-agent");
        }
    }
    true
}

#[cfg(unix)]
fn current_effective_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn current_effective_uid() -> u32 {
    0
}

fn format_systemd_exec_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        arg.to_owned()
    }
}

fn render_linux_systemd_unit(exe: &str, dir: &str, wanted_by: &str) -> String {
    let exe_arg = format_systemd_exec_arg(exe);
    let dir_arg = format_systemd_exec_arg(dir);
    format!(
        "[Unit]\nDescription=BotSeat Background Update Agent\n[Service]\nExecStart={exe_arg} --dir {dir_arg} update-agent\nRestart=always\n[Install]\nWantedBy={wanted_by}\n"
    )
}

/// Resolve `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` for the effective UID.
/// Non-PAM shells (such as LXC console / `lxc-attach`, `su`, or `sudo`) often lack these
/// variables or inherit another user's `/run/user/<other_uid>`, causing `systemctl --user` to fail.
pub(crate) fn linux_systemd_user_env(
    process_env: &BTreeMap<String, String>,
    uid: u32,
) -> (String, String) {
    let default_runtime_dir = format!("/run/user/{uid}");
    let runtime_dir = process_env
        .get("XDG_RUNTIME_DIR")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter(|s| !s.starts_with("/run/user/") || *s == default_runtime_dir)
        .map(ToOwned::to_owned)
        .unwrap_or(default_runtime_dir);
    let default_bus = format!("unix:path={runtime_dir}/bus");
    let uid_runtime_segment = format!("/run/user/{uid}/");
    let bus = process_env
        .get("DBUS_SESSION_BUS_ADDRESS")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .filter(|s| !s.contains("/run/user/") || s.contains(&uid_runtime_segment))
        .map(ToOwned::to_owned)
        .unwrap_or(default_bus);
    (runtime_dir, bus)
}

fn linux_systemd_user_spec(
    args: &[&str],
    process_env: &BTreeMap<String, String>,
    uid: u32,
) -> CommandSpec {
    let (runtime_dir, bus) = linux_systemd_user_env(process_env, uid);
    CommandSpec::new("systemctl")
        .args(args.iter().copied())
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
}

fn linux_linger_target(process_env: &BTreeMap<String, String>, uid: u32) -> String {
    if uid == 0 {
        return "root".to_owned();
    }
    process_env
        .get("USER")
        .or_else(|| process_env.get("LOGNAME"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| uid.to_string())
}

fn write_system_unit_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("service.tmp");
    std::fs::write(&tmp, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    }
    std::fs::rename(&tmp, path)
}

fn summarize_cmd_failure(label: &str, res: &CliResult<crate::process::CommandOutput>) -> String {
    match res {
        Ok(out) => {
            let detail = if !out.stderr.trim().is_empty() {
                out.stderr.trim()
            } else {
                out.stdout.trim()
            };
            if detail.is_empty() {
                format!("{label} exited with status {}", out.status)
            } else {
                format!("{label}: {detail}")
            }
        }
        Err(err) => format!("{label}: {}", err.message),
    }
}

fn spawn_detached_update_agent_fallback(
    paths: &InstallationPaths,
    exe: &str,
    dir: &str,
    runner: &dyn CommandRunner,
    reason: String,
) -> UpdateAgentInstallOutcome {
    let spawn_spec = CommandSpec::new(exe)
        .args(["--dir", dir, "update-agent"])
        .cwd(paths.root.clone());
    match runner.spawn_detached(&spawn_spec, &paths.update_log_file()) {
        Ok(pid) => {
            let _ = append_line_0600(
                &paths.update_log_file(),
                &format!(
                    "UpdateAgent OS service registration failed ({reason}); started detached fallback (PID {pid})"
                ),
            );
            UpdateAgentInstallOutcome::FallbackDetached { reason }
        }
        Err(err) => {
            let combined = format!("{reason}; detached fallback failed: {}", err.message);
            let _ = append_line_0600(
                &paths.update_log_file(),
                &format!("UpdateAgent failed to start: {combined}"),
            );
            UpdateAgentInstallOutcome::Failed { reason: combined }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_linux_update_agent_service_with_uid(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    exe: &str,
    dir: &str,
    uid: u32,
    system_unit_path: &Path,
    has_system_systemd: bool,
) -> UpdateAgentInstallOutcome {
    let home = process_env
        .get("HOME")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| (uid == 0).then(|| PathBuf::from("/root")));

    let mut last_error = if let Some(home_dir) = home {
        let unit_path = home_dir
            .join(".config/systemd/user")
            .join(LINUX_USER_UNIT_NAME);
        let unit = render_linux_systemd_unit(exe, dir, "default.target");
        if let Err(err) = write_atomic_0600(&unit_path, unit.as_bytes()) {
            format!("failed writing {}: {}", unit_path.display(), err.message)
        } else {
            // Ensure user-level systemd services survive SSH logout and initialize `user@<uid>.service`
            // on headless Linux hosts or non-PAM shells (such as LXC console / `lxc-attach`).
            let linger_user = linux_linger_target(process_env, uid);
            let mut linger_ok = runner
                .run(&CommandSpec::new("loginctl").args(["enable-linger", &linger_user]))
                .is_ok_and(|o| o.success());
            if !linger_ok && uid != 0 {
                linger_ok = runner
                    .run(&CommandSpec::new("sudo").args([
                        "-n",
                        "loginctl",
                        "enable-linger",
                        &linger_user,
                    ]))
                    .is_ok_and(|o| o.success());
            }

            let (runtime_dir, _) = linux_systemd_user_env(process_env, uid);
            if linger_ok && runner.supports_detached_worker() {
                // `loginctl enable-linger` starts `user@<uid>.service` asynchronously; wait briefly
                // for `/run/user/<uid>/bus` to appear before talking to `systemctl --user`.
                let bus_path = PathBuf::from(&runtime_dir).join("bus");
                for _ in 0..40 {
                    if bus_path.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }

            let _ = runner.run(&linux_systemd_user_spec(
                &["--user", "daemon-reload"],
                process_env,
                uid,
            ));
            let enable_res = runner.run(&linux_systemd_user_spec(
                &["--user", "enable", "--now", LINUX_USER_UNIT_NAME],
                process_env,
                uid,
            ));
            if enable_res.as_ref().is_ok_and(|o| o.success()) {
                return UpdateAgentInstallOutcome::Installed {
                    backend: "systemd-user",
                };
            }
            summarize_cmd_failure("systemctl --user enable --now", &enable_res)
        }
    } else {
        "HOME is unset".to_owned()
    };

    // Fallback for root hosts/containers where `systemd --user` / `logind` is unavailable
    // but PID 1 is systemd: register a standard system unit.
    if uid == 0 && has_system_systemd {
        let system_unit = render_linux_systemd_unit(exe, dir, "multi-user.target");
        match write_system_unit_file(system_unit_path, system_unit.as_bytes()) {
            Ok(()) => {
                let _ = runner.run(&CommandSpec::new("systemctl").args(["daemon-reload"]));
                let sys_enable = runner.run(&CommandSpec::new("systemctl").args([
                    "enable",
                    "--now",
                    LINUX_USER_UNIT_NAME,
                ]));
                if sys_enable.as_ref().is_ok_and(|o| o.success()) {
                    return UpdateAgentInstallOutcome::Installed {
                        backend: "systemd-system",
                    };
                }
                last_error = format!(
                    "{last_error}; {}",
                    summarize_cmd_failure("systemctl enable --now", &sys_enable)
                );
            }
            Err(err) => {
                last_error = format!(
                    "{last_error}; failed writing {}: {err}",
                    system_unit_path.display()
                );
            }
        }
    }

    spawn_detached_update_agent_fallback(paths, exe, dir, runner, last_error)
}

fn uninstall_linux_update_agent_service_with_uid(
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    uid: u32,
    system_unit_path: &Path,
) {
    let _ = runner.run(&linux_systemd_user_spec(
        &["--user", "disable", "--now", LINUX_USER_UNIT_NAME],
        process_env,
        uid,
    ));
    if uid == 0 && system_unit_path.is_file() {
        let _ = runner.run(&CommandSpec::new("systemctl").args([
            "disable",
            "--now",
            LINUX_USER_UNIT_NAME,
        ]));
        let _ = std::fs::remove_file(system_unit_path);
        let _ = runner.run(&CommandSpec::new("systemctl").args(["daemon-reload"]));
    }
}

/// Register the OS background UpdateAgent service (macOS LaunchAgent, Linux systemd user/system, Windows hidden runner).
pub fn install_update_agent_service(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    manage_os_services: bool,
) -> UpdateAgentInstallOutcome {
    if !manage_os_services {
        return UpdateAgentInstallOutcome::Skipped;
    }
    let exe = current_exe_path()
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
            let load_res = runner.run(&CommandSpec::new("launchctl").args([
                "load",
                "-w",
                &plist_path.display().to_string(),
            ]));
            if load_res.as_ref().is_ok_and(|o| o.success()) {
                return UpdateAgentInstallOutcome::Installed { backend: "launchd" };
            }
            let reason = summarize_cmd_failure("launchctl load -w", &load_res);
            return spawn_detached_update_agent_fallback(paths, &exe, &dir, runner, reason);
        }
        return spawn_detached_update_agent_fallback(
            paths,
            &exe,
            &dir,
            runner,
            "HOME is unset".to_owned(),
        );
    } else if cfg!(target_os = "linux") {
        return install_linux_update_agent_service_with_uid(
            paths,
            process_env,
            runner,
            &exe,
            &dir,
            current_effective_uid(),
            Path::new(LINUX_SYSTEM_UNIT_PATH),
            Path::new("/run/systemd/system").is_dir(),
        );
    } else if cfg!(target_os = "windows") {
        let _ = runner.run(&windows_update_agent_install_spec(&exe, &dir));
        // Also start a hidden detached agent immediately (`CREATE_NO_WINDOW | DETACHED_PROCESS`).
        let spawn_spec = CommandSpec::new(&exe)
            .args(["--dir", &dir, "update-agent"])
            .cwd(paths.root.clone());
        let _ = runner.spawn_detached(&spawn_spec, &paths.update_log_file());
        return UpdateAgentInstallOutcome::Installed {
            backend: "windows-task",
        };
    }
    UpdateAgentInstallOutcome::Skipped
}

/// Unregister & stop the OS background UpdateAgent service.
pub fn uninstall_update_agent_service(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    manage_os_services: bool,
) {
    #[cfg(unix)]
    let detached_pid = std::fs::read_to_string(paths.update_agent_lock_dir().join("pid"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id() && is_update_agent_pid_alive(*pid));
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
        uninstall_linux_update_agent_service_with_uid(
            process_env,
            runner,
            current_effective_uid(),
            Path::new(LINUX_SYSTEM_UNIT_PATH),
        );
    } else if cfg!(target_os = "windows") {
        let _ = runner.run(&windows_update_agent_uninstall_spec());
    }
    #[cfg(unix)]
    if let Some(pid) = detached_pid {
        // SAFETY: sending SIGTERM to the verified update-agent PID cleans up detached fallbacks.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_agent_binary_replaced_by_cli_promotion() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("botseat");
        std::fs::write(&exe, b"botseat 0.1.0-beta.6").unwrap();
        let baseline = exe_fingerprint(&exe);
        assert!(baseline.is_some());
        assert!(!agent_binary_replaced(&exe, baseline.as_ref()));

        // Promotion renames a staged binary over the installed path.
        let staged = dir.path().join("botseat.staged");
        std::fs::write(&staged, b"botseat 0.1.0-beta.7 (new)").unwrap();
        std::fs::rename(&staged, &exe).unwrap();
        assert!(agent_binary_replaced(&exe, baseline.as_ref()));

        // Missing baseline or a binary mid-swap never triggers a restart.
        assert!(!agent_binary_replaced(&exe, None));
        assert!(!agent_binary_replaced(
            &dir.path().join("missing"),
            baseline.as_ref()
        ));
    }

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

    #[test]
    fn linux_systemd_user_env_fills_missing_and_fixes_mismatched_uid_vars() {
        // Non-PAM root shell (e.g. LXC console / lxc-attach): both variables missing.
        let empty = BTreeMap::new();
        assert_eq!(
            linux_systemd_user_env(&empty, 0),
            (
                "/run/user/0".to_owned(),
                "unix:path=/run/user/0/bus".to_owned()
            )
        );

        // `sudo` shell inheriting another user's `/run/user/1000` while running as UID 0.
        let mut sudo_env = BTreeMap::new();
        sudo_env.insert("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned());
        sudo_env.insert(
            "DBUS_SESSION_BUS_ADDRESS".to_owned(),
            "unix:path=/run/user/1000/bus".to_owned(),
        );
        assert_eq!(
            linux_systemd_user_env(&sudo_env, 0),
            (
                "/run/user/0".to_owned(),
                "unix:path=/run/user/0/bus".to_owned()
            )
        );

        // Normal SSH session for UID 1000: existing values are preserved.
        assert_eq!(
            linux_systemd_user_env(&sudo_env, 1000),
            (
                "/run/user/1000".to_owned(),
                "unix:path=/run/user/1000/bus".to_owned()
            )
        );
    }

    #[test]
    fn linux_install_injects_xdg_runtime_dir_for_non_pam_root_shell() {
        use crate::process::MockCommandRunner;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("root-home");
        let install_root = dir.path().join("botseat-data");
        let paths = InstallationPaths::new(install_root.clone());
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), home.display().to_string());
        // Deliberately omit USER, XDG_RUNTIME_DIR, and DBUS_SESSION_BUS_ADDRESS.

        let runner = MockCommandRunner::new();
        let sys_unit = dir
            .path()
            .join("etc/systemd/system/botseat-update-agent.service");
        let outcome = install_linux_update_agent_service_with_uid(
            &paths,
            &env,
            &runner,
            "/root/.local/bin/botseat",
            &install_root.display().to_string(),
            0,
            &sys_unit,
            true,
        );

        assert_eq!(
            outcome,
            UpdateAgentInstallOutcome::Installed {
                backend: "systemd-user"
            }
        );

        let recorded = runner.recorded();
        let linger_cmd = recorded
            .iter()
            .find(|c| c.program == "loginctl")
            .expect("loginctl should be invoked");
        assert_eq!(linger_cmd.args, vec!["enable-linger", "root"]);

        let enable_cmd = recorded
            .iter()
            .find(|c| c.program == "systemctl" && c.args.iter().any(|a| a == "enable"))
            .expect("systemctl --user enable --now should be invoked");
        assert_eq!(
            enable_cmd.env.get("XDG_RUNTIME_DIR").map(String::as_str),
            Some("/run/user/0")
        );
        assert_eq!(
            enable_cmd
                .env
                .get("DBUS_SESSION_BUS_ADDRESS")
                .map(String::as_str),
            Some("unix:path=/run/user/0/bus")
        );

        let user_unit_path = home.join(".config/systemd/user/botseat-update-agent.service");
        assert!(user_unit_path.is_file());
        assert!(!sys_unit.exists());
    }

    #[test]
    fn linux_install_falls_back_to_system_unit_for_root_when_user_systemd_fails() {
        use crate::process::{CommandOutput, MockCommandRunner};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("root-home");
        let install_root = dir.path().join("botseat-data");
        let paths = InstallationPaths::new(install_root.clone());
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), home.display().to_string());

        let runner = MockCommandRunner::new();
        runner.set_handler(|spec| {
            if spec.program == "systemctl"
                && spec.args.first().map(String::as_str) == Some("--user")
            {
                return Ok(CommandOutput {
                    status: 1,
                    stdout: String::new(),
                    stderr: "Failed to connect to bus: No medium found".to_owned(),
                });
            }
            Ok(CommandOutput::ok(""))
        });

        let sys_unit = dir
            .path()
            .join("etc/systemd/system/botseat-update-agent.service");
        let outcome = install_linux_update_agent_service_with_uid(
            &paths,
            &env,
            &runner,
            "/root/.local/bin/botseat",
            &install_root.display().to_string(),
            0,
            &sys_unit,
            true,
        );

        assert_eq!(
            outcome,
            UpdateAgentInstallOutcome::Installed {
                backend: "systemd-system"
            }
        );
        assert!(sys_unit.is_file());
        let content = std::fs::read_to_string(&sys_unit).unwrap();
        assert!(content.contains("WantedBy=multi-user.target"));

        // Verify uninstall cleans up the system unit as well.
        uninstall_linux_update_agent_service_with_uid(&env, &runner, 0, &sys_unit);
        assert!(!sys_unit.exists());
    }

    #[test]
    fn linux_install_falls_back_to_detached_agent_when_systemd_is_unavailable() {
        use crate::process::{CommandOutput, MockCommandRunner};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("user-home");
        let install_root = dir.path().join("botseat data");
        let paths = InstallationPaths::new(install_root.clone());
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), home.display().to_string());
        env.insert("USER".to_owned(), "ubuntu".to_owned());

        let runner = MockCommandRunner::new();
        runner.set_handler(|spec| {
            if spec.program == "systemctl" {
                return Ok(CommandOutput {
                    status: 1,
                    stdout: String::new(),
                    stderr: "System has not been booted with systemd as init system".to_owned(),
                });
            }
            Ok(CommandOutput::ok(""))
        });

        let sys_unit = dir
            .path()
            .join("etc/systemd/system/botseat-update-agent.service");
        let linux_dir = "/home/ubuntu/botseat data";
        let outcome = install_linux_update_agent_service_with_uid(
            &paths,
            &env,
            &runner,
            "/home/ubuntu/.local/bin/botseat",
            linux_dir,
            1000,
            &sys_unit,
            false,
        );

        match outcome {
            UpdateAgentInstallOutcome::FallbackDetached { reason } => {
                assert!(reason.contains("systemd"));
            }
            other => panic!("expected FallbackDetached, got {other:?}"),
        }

        // Detached fallback must have spawned `botseat --dir <dir> update-agent`.
        let detached = runner
            .recorded()
            .into_iter()
            .find(|c| c.program == "/home/ubuntu/.local/bin/botseat")
            .expect("detached update-agent fallback should be spawned");
        assert_eq!(detached.args, vec!["--dir", linux_dir, "update-agent"]);

        // Paths with spaces must be quoted in the generated unit file.
        let user_unit =
            std::fs::read_to_string(home.join(".config/systemd/user/botseat-update-agent.service"))
                .unwrap();
        assert!(user_unit.contains("--dir \"/home/ubuntu/botseat data\""));
    }
}
