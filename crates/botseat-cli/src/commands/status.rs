//! Strictly read-only `status` / `health` command (`FP-009`).
//!
//! Invariant: NEVER starts, stops, mutates containers, or writes any file in the installation dir.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::args::{EngineSelector, StatusArgs};
use crate::commands::CommandContext;
use crate::compose::stats::{ContainerSnapshot, parse_compose_ps_json};
use crate::compose::{ComposeProject, expected_services};
use crate::config::env::{SpaceEnvResolver, read_env_file, resolved_sandbox_provider};
use crate::config::manifest::InstallationManifest;
use crate::control_api::ControlApiClient;
use crate::engine::{
    EngineDetection, EngineState, native::native_daemon_running_pid, resolve_engine_provider,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::update::durable::{PersistedUpdateState, format_update_progress_line};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackStatusSnapshot {
    pub state: String,
    pub services: Vec<ContainerSnapshot>,
    pub expected_services: Vec<String>,
    pub health_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSnapshot {
    pub schema_version: u32,
    pub engine: EngineDetection,
    pub stack: StackStatusSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub api_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_username: Option<String>,
    pub space_mode: String,
    pub space_mode_label: String,
    pub sandbox_provider: String,
}

pub async fn run(ctx: &CommandContext, args: &StatusArgs) -> CliResult<String> {
    // `--json-progress`: replay current active durable update snapshot if running.
    if args.json_progress
        && let Some(state) = PersistedUpdateState::read_optional(&ctx.paths.update_state_file())?
        && state.is_active()
    {
        return Ok(format_update_progress_line(&state.to_progress_event()));
    }

    let manifest = InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
    let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();

    let is_enterprise = SpaceEnvResolver::is_enterprise_active(&ctx.env, &file_env);
    let space_mode = if is_enterprise {
        "enterprise"
    } else {
        "personal"
    };
    let space_mode_label = if is_enterprise {
        "Enterprise Space"
    } else {
        "Personal Space"
    };

    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);

    let provider = resolve_engine_provider(
        EngineSelector::Auto,
        manifest.as_ref(),
        &ctx.paths,
        ctx.runner.as_ref(),
    )?;
    let engine = provider.detect(ctx.runner.as_ref())?;

    // Check active update state strictly read-only.
    let active_update = PersistedUpdateState::read_optional(&ctx.paths.update_state_file())
        .ok()
        .flatten()
        .is_some_and(|s| s.is_active());

    let expected = expected_services(&file_env);
    let sandbox_provider = resolved_sandbox_provider(&file_env);
    let mut services = Vec::new();
    let mut health_ready = false;
    let mut health_version: Option<String> = None;

    let stack_state = if let Some(m) = manifest.as_ref()
        && m.engine.kind.is_native()
    {
        if active_update {
            "updating".to_owned()
        } else {
            let daemon_pid = native_daemon_running_pid(&ctx.paths);
            let running = daemon_pid.is_some();
            services.push(ContainerSnapshot {
                id: daemon_pid
                    .map(|p| format!("native-{p}"))
                    .unwrap_or_else(|| "native-worker".to_owned()),
                service: "worker".to_owned(),
                name: daemon_pid
                    .map(|p| format!("botseat-daemon (pid {p})"))
                    .unwrap_or_else(|| "botseat-daemon".to_owned()),
                image: "native".to_owned(),
                state: if running {
                    "running".to_owned()
                } else {
                    "exited".to_owned()
                },
                health: Some(if running {
                    "healthy".to_owned()
                } else {
                    "stopped".to_owned()
                }),
                cpu_percent: None,
                memory_usage_bytes: None,
                memory_limit_bytes: None,
                disk_usage_bytes: None,
            });
            if !running {
                "stopped".to_owned()
            } else {
                let token = file_env
                    .get("BOTSEAT_CONTROL_TOKEN")
                    .cloned()
                    .unwrap_or_default();
                let client_res = match &ctx.control_base_url_override {
                    Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5)),
                    None => ControlApiClient::new(api_port, token, Duration::from_secs(5)),
                };
                if let Ok(client) = client_res
                    && let Ok(h) = client.health().await
                {
                    health_version = h.release.and_then(|r| r.release_version);
                    health_ready = h.status.eq_ignore_ascii_case("ready");
                }
                if health_ready {
                    "running".to_owned()
                } else {
                    "unhealthy".to_owned()
                }
            }
        }
    } else if !ctx.paths.compose_file().is_file() {
        "not-installed".to_owned()
    } else if let Some(m) = manifest.as_ref() {
        if active_update {
            "updating".to_owned()
        } else if engine.state != EngineState::Ready {
            "stopped".to_owned()
        } else {
            let project = ComposeProject::from_installation(&ctx.paths, m);
            if let Ok(ps_out) = project.run_with_timeout(
                provider.as_ref(),
                ctx.runner.as_ref(),
                &["ps".to_owned(), "--format".to_owned(), "json".to_owned()],
                Some(crate::process::TIMEOUT_READONLY_PROBE),
            ) && ps_out.success()
            {
                services = parse_compose_ps_json(&ps_out.stdout);
            }

            let all_running = !expected.is_empty()
                && expected.iter().all(|svc| {
                    services
                        .iter()
                        .any(|c| c.service == *svc && c.state == "running")
                });
            let any_running = services.iter().any(|c| c.state == "running");

            if !any_running {
                "stopped".to_owned()
            } else {
                // Bounded read-only health check (<= 5s).
                let token = file_env
                    .get("BOTSEAT_CONTROL_TOKEN")
                    .cloned()
                    .unwrap_or_default();
                let client_res = match &ctx.control_base_url_override {
                    Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5)),
                    None => ControlApiClient::new(api_port, token, Duration::from_secs(5)),
                };
                if let Ok(client) = client_res
                    && let Ok(h) = client.health().await
                {
                    health_version = h.release.and_then(|r| r.release_version);
                    let version_matches = health_version.as_deref() == Some(m.version.as_str());
                    health_ready = h.status.eq_ignore_ascii_case("ready") && version_matches;
                }

                if all_running && health_ready {
                    "running".to_owned()
                } else if services
                    .iter()
                    .any(|c| c.health.as_deref() == Some("starting"))
                {
                    "starting".to_owned()
                } else {
                    "unhealthy".to_owned()
                }
            }
        }
    } else {
        "not-installed".to_owned()
    };

    let snapshot = StatusSnapshot {
        schema_version: 1,
        engine,
        stack: StackStatusSnapshot {
            state: stack_state.clone(),
            services,
            expected_services: expected,
            health_ready,
            health_version,
        },
        version: manifest.as_ref().map(|m| m.version.clone()),
        api_port,
        owner_username: manifest.as_ref().and_then(|m| m.owner_username.clone()),
        space_mode: space_mode.to_owned(),
        space_mode_label: space_mode_label.to_owned(),
        sandbox_provider: sandbox_provider.as_str().to_owned(),
    };

    if args.json {
        return Ok(serde_json::to_string_pretty(&snapshot)?);
    }

    let text = format!(
        "BotSeat Status: {} ({})\nEngine: {} ({})\nSandbox: {}\nVersion: {}\nAPI Port: {}\nHealth Ready: {}",
        snapshot.stack.state.to_uppercase(),
        snapshot.space_mode_label,
        snapshot.engine.kind.as_str(),
        snapshot.engine.state.as_str(),
        snapshot.sandbox_provider,
        snapshot.version.as_deref().unwrap_or("not-installed"),
        snapshot.api_port,
        snapshot.stack.health_ready
    );

    if snapshot.stack.state == "running" {
        Ok(text)
    } else {
        Err(CliError::new(
            DeployErrorCode::StatusNotReady,
            format!("{text}\nNext step: run `botseat start` or `botseat doctor` for details."),
        ))
    }
}
