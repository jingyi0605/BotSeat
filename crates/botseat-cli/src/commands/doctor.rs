//! Deep read-only diagnostics (`botseat doctor`, `FP-009`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::args::{DoctorArgs, EngineSelector};
use crate::commands::CommandContext;
use crate::compose::stats::parse_compose_ps_json;
use crate::compose::{
    ComposeProject, FORBIDDEN_LEGACY_PG_VOLUME, expected_services, validate_compose_yaml,
};
use crate::config::atomic::file_mode_unix;
use crate::config::env::{
    REQUIRED_SECRET_KEYS, SandboxProviderKind, SpaceEnvResolver, read_env_file,
    resolved_sandbox_provider,
};
use crate::config::manifest::InstallationManifest;
use crate::control_api::ControlApiClient;
use crate::engine::{
    EngineState, detect_host_resources, is_compose_version_supported, resolve_engine_provider,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::network::readiness::probe_public_readiness;
use crate::process::CommandSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

pub async fn run(ctx: &CommandContext, args: &DoctorArgs) -> CliResult<String> {
    let mut checks: Vec<DoctorCheck> = Vec::new();
    let add = |list: &mut Vec<DoctorCheck>, name: &str, status: CheckStatus, detail: String| {
        list.push(DoctorCheck {
            name: name.to_owned(),
            status,
            detail,
        });
    };

    // 1. Platform & host hardware resources (recommended >= 8 GiB RAM & >= 4 GiB disk).
    let host = detect_host_resources(&ctx.paths.root);
    let ram_gib = host.memory_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let disk_gib = host.free_disk_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    add(
        &mut checks,
        "host.platform",
        CheckStatus::Pass,
        format!(
            "{}/{} ({} CPUs)",
            std::env::consts::OS,
            std::env::consts::ARCH,
            host.cpu_cores
        ),
    );
    add(
        &mut checks,
        "host.memory",
        if ram_gib >= 8.0 {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        format!("{ram_gib:.1} GiB RAM (recommended >= 8 GiB)"),
    );
    add(
        &mut checks,
        "host.disk",
        if disk_gib >= 4.0 {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        },
        format!("{disk_gib:.1} GiB free at {}", ctx.paths.root.display()),
    );

    // 2. Installation directory writability & manifest/compose/.env integrity.
    let dir_ok = ctx.paths.root.is_dir();
    add(
        &mut checks,
        "install.directory",
        if dir_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        },
        format!("{}", ctx.paths.root.display()),
    );

    let manifest = InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
    add(
        &mut checks,
        "install.manifest",
        if manifest.is_some() {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        },
        match &manifest {
            Some(m) => format!("version={} engine={}", m.version, m.engine.kind.as_str()),
            None => "installation.json missing".to_owned(),
        },
    );

    let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
    if ctx.paths.env_file().is_file() {
        let mode = file_mode_unix(&ctx.paths.env_file()).unwrap_or(0o644);
        add(
            &mut checks,
            "security.env_permissions",
            if mode == 0o600 {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            format!("mode={mode:04o} (required 0600)"),
        );
        let missing_secrets: Vec<&str> = REQUIRED_SECRET_KEYS
            .iter()
            .copied()
            .filter(|k| file_env.get(*k).is_none_or(|v| v.trim().len() < 32))
            .collect();
        add(
            &mut checks,
            "security.secrets",
            if missing_secrets.is_empty() {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            if missing_secrets.is_empty() {
                "All 4 required secrets >= 32 chars".to_owned()
            } else {
                format!("Weak or missing secrets: {}", missing_secrets.join(", "))
            },
        );
    } else {
        add(
            &mut checks,
            "security.env_permissions",
            CheckStatus::Fail,
            ".env file missing".to_owned(),
        );
    }

    // 3. Space, DB mode & sandbox provider Fail-Closed validation.
    let resolved_space = SpaceEnvResolver::resolve(&ctx.env, &file_env);
    let is_enterprise = SpaceEnvResolver::is_enterprise_active(&ctx.env, &file_env);
    let sandbox_provider = resolved_space
        .as_ref()
        .map(|r| r.sandbox_provider)
        .unwrap_or_else(|_| resolved_sandbox_provider(&file_env));
    match &resolved_space {
        Ok(r) => add(
            &mut checks,
            "space.db_mode",
            CheckStatus::Pass,
            format!(
                "serverKind={} dbMode={} sandboxProvider={}",
                r.server_kind.as_str(),
                r.db_mode.as_str(),
                r.sandbox_provider.as_str()
            ),
        ),
        Err(e) => add(
            &mut checks,
            "space.db_mode",
            CheckStatus::Fail,
            e.message.clone(),
        ),
    }

    // 3b. BYO Sandbox provider readiness check (`none` / `docker` / `local-vm` / cloud sandboxes).
    match sandbox_provider {
        SandboxProviderKind::None => add(
            &mut checks,
            "sandbox.provider",
            CheckStatus::Pass,
            "sandboxProvider=none (zero-sandbox mode; local computer sandbox check skipped)"
                .to_owned(),
        ),
        SandboxProviderKind::Docker => add(
            &mut checks,
            "sandbox.provider",
            CheckStatus::Pass,
            "sandboxProvider=docker (local computer container)".to_owned(),
        ),
        SandboxProviderKind::OsSandbox => {
            let probe = botseat_os_sandbox::probe_os_sandbox();
            add(
                &mut checks,
                "sandbox.provider",
                if probe.available {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Fail
                },
                format!(
                    "sandboxProvider=os-sandbox (backend={}, network={}: {})",
                    probe.backend_name, probe.network_enforcement, probe.detail
                ),
            );
        }
        SandboxProviderKind::LocalVm => {
            let spec = CommandSpec::new("container")
                .args(["--version"])
                .timeout(Some(crate::process::TIMEOUT_READONLY_PROBE));
            match ctx.runner.run(&spec) {
                Ok(out) if out.success() => add(
                    &mut checks,
                    "sandbox.provider",
                    CheckStatus::Pass,
                    format!(
                        "sandboxProvider=local-vm (Apple `container` CLI ready: {})",
                        out.stdout.trim()
                    ),
                ),
                Ok(out) => add(
                    &mut checks,
                    "sandbox.provider",
                    CheckStatus::Fail,
                    format!(
                        "sandboxProvider=local-vm requires macOS 26+ Apple `container` CLI (`container --version` failed: {})",
                        out.stderr.trim()
                    ),
                ),
                Err(err) => add(
                    &mut checks,
                    "sandbox.provider",
                    CheckStatus::Fail,
                    format!(
                        "sandboxProvider=local-vm requires macOS 26+ Apple `container` CLI in PATH: {}",
                        err.message
                    ),
                ),
            }
        }
        SandboxProviderKind::Wuying
        | SandboxProviderKind::E2b
        | SandboxProviderKind::Daytona
        | SandboxProviderKind::Boat => {
            let provider_upper = sandbox_provider
                .as_str()
                .to_ascii_uppercase()
                .replace('-', "_");
            let candidate_keys = [
                format!("{provider_upper}_API_KEY"),
                format!("BOTSEAT_{provider_upper}_API_KEY"),
                "BOTSEAT_SANDBOX_API_KEY".to_owned(),
                "BOTSEAT_SANDBOX_ENDPOINT".to_owned(),
            ];
            let configured = candidate_keys.iter().any(|k| {
                ctx.env.get(k).is_some_and(|v| !v.trim().is_empty())
                    || file_env.get(k).is_some_and(|v| !v.trim().is_empty())
            });
            add(
                &mut checks,
                "sandbox.provider",
                if configured {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Warn
                },
                if configured {
                    format!(
                        "sandboxProvider={} (cloud sandbox credentials/endpoint configured)",
                        sandbox_provider.as_str()
                    )
                } else {
                    format!(
                        "sandboxProvider={} (cloud sandbox credentials not found in env; configure {provider_upper}_API_KEY or BOTSEAT_SANDBOX_API_KEY / BOTSEAT_SANDBOX_ENDPOINT)",
                        sandbox_provider.as_str()
                    )
                },
            );
        }
    }

    // 4. Network exposure check.
    let access_mode = file_env
        .get("BOTSEAT_ACCESS_MODE")
        .map(String::as_str)
        .unwrap_or("local");
    let bind_host = file_env
        .get("BOTSEAT_BIND_HOST")
        .map(String::as_str)
        .unwrap_or("127.0.0.1");
    let exposure_ok = match access_mode {
        "https" | "proxy" | "tailscale" | "local" => bind_host == "127.0.0.1",
        _ => true,
    };
    add(
        &mut checks,
        "network.exposure",
        if exposure_ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Warn
        },
        format!("accessMode={access_mode} bindHost={bind_host}"),
    );

    // 5. Compose topology & volume check (skipped for container-free native installations).
    let is_native_install = manifest.as_ref().is_some_and(|m| m.engine.kind.is_native());
    if is_native_install {
        add(
            &mut checks,
            "compose.topology",
            CheckStatus::Pass,
            "Native container-free installation (no Docker/Lima/WSL2 compose required)".to_owned(),
        );
    } else if let Ok(compose_text) = std::fs::read_to_string(ctx.paths.compose_file()) {
        match validate_compose_yaml(&compose_text) {
            Ok(()) => add(
                &mut checks,
                "compose.topology",
                CheckStatus::Pass,
                "Dual-container topology validated (worker 60s, computer 30s, botseat_worker_pg, nsdelegate mem_limit)".to_owned(),
            ),
            Err(e) => add(&mut checks, "compose.topology", CheckStatus::Fail, e.message),
        }
        let mut volume_issues = Vec::new();
        if compose_text.contains(FORBIDDEN_LEGACY_PG_VOLUME) {
            volume_issues.push("forbidden legacy volume `botseat_postgres` found");
        }
        if compose_text.contains("botseat_voice_models:/voice-models:ro") {
            volume_issues.push(
                "legacy read-only `botseat_voice_models:/voice-models:ro` found; update compose.yaml so `/voice-models` is writable for dynamic voice-local",
            );
        }
        if compose_text.contains("botseat_workspace:/workspace:ro") {
            volume_issues.push(
                "legacy read-only `botseat_workspace:/workspace:ro` found; update compose.yaml so `/workspace` is writable for workspace migration",
            );
        }
        for required_mount in [
            "botseat_worker_pg:/data/postgres",
            "botseat_agent_data:/data/agent-data",
            "botseat_workspace:/workspace",
            "botseat_voice_models:/voice-models",
        ] {
            if !compose_text.contains(required_mount) {
                volume_issues.push(required_mount);
            }
        }
        add(
            &mut checks,
            "volumes.contract",
            if volume_issues.is_empty() {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            if volume_issues.is_empty() {
                "Verified botseat_worker_pg, dual-mounted botseat_agent_data, writable worker workspace, and voice-models volume".to_owned()
            } else {
                format!("Volume contract violations: {}", volume_issues.join(", "))
            },
        );
    } else {
        add(
            &mut checks,
            "compose.topology",
            CheckStatus::Fail,
            "compose.yaml missing".to_owned(),
        );
    }

    // 6. Engine & Compose version (>= v2.20).
    let provider = resolve_engine_provider(
        EngineSelector::Auto,
        manifest.as_ref(),
        &ctx.paths,
        ctx.runner.as_ref(),
    )?;
    let eng = provider.detect(ctx.runner.as_ref())?;
    if eng.kind.is_native() {
        add(
            &mut checks,
            "engine.runtime",
            if eng.state == EngineState::Ready {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            format!(
                "kind=native state={} detail={}",
                eng.state.as_str(),
                eng.detail.as_deref().unwrap_or("ok")
            ),
        );
        let running = crate::engine::native::native_daemon_running_pid(&ctx.paths).is_some();
        add(
            &mut checks,
            "container.worker",
            if running {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            if running {
                "running (native botseat-daemon)".to_owned()
            } else {
                "not running".to_owned()
            },
        );
    } else {
        let compose_ver_ok = eng
            .compose_version
            .as_deref()
            .is_some_and(is_compose_version_supported);
        add(
            &mut checks,
            "engine.runtime",
            if eng.state == EngineState::Ready && compose_ver_ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            format!(
                "kind={} state={} docker={:?} compose={:?}",
                eng.kind.as_str(),
                eng.state.as_str(),
                eng.docker_version,
                eng.compose_version
            ),
        );

        // 7. Dual core containers runtime state.
        let project_name = args
            .project_name
            .as_deref()
            .or_else(|| manifest.as_ref().map(|m| m.effective_project_name()))
            .unwrap_or("botseat");
        let project = ComposeProject::new(ctx.paths.clone(), project_name);
        let expected = expected_services(&file_env);
        let ps_out = project.run_with_timeout(
            provider.as_ref(),
            ctx.runner.as_ref(),
            &["ps".to_owned(), "--format".to_owned(), "json".to_owned()],
            Some(crate::process::TIMEOUT_READONLY_PROBE),
        );
        let containers = ps_out
            .ok()
            .filter(|o| o.success())
            .map(|o| parse_compose_ps_json(&o.stdout))
            .unwrap_or_default();

        for svc in &expected {
            let running = containers
                .iter()
                .any(|c| c.service == *svc && c.state == "running");
            add(
                &mut checks,
                &format!("container.{svc}"),
                if running {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Fail
                },
                if running {
                    "running".to_owned()
                } else {
                    "not running".to_owned()
                },
            );
        }
    }

    // 8. Deep runtime probe via `/api/v0/health` (PG17, queue, computer 8790, push, storage, transcription).
    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let control_token = file_env
        .get("BOTSEAT_CONTROL_TOKEN")
        .cloned()
        .unwrap_or_default();
    let api_client = match &ctx.control_base_url_override {
        Some(u) => ControlApiClient::with_base_url(u, &control_token, Duration::from_secs(10))?,
        None => ControlApiClient::new(api_port, &control_token, Duration::from_secs(10))?,
    };

    match api_client.health().await {
        Ok(h) => {
            let ready = h.status.eq_ignore_ascii_case("ready");
            add(
                &mut checks,
                "service.health",
                if ready {
                    CheckStatus::Pass
                } else {
                    CheckStatus::Fail
                },
                format!(
                    "status={} version={:?}",
                    h.status,
                    h.release.and_then(|r| r.release_version)
                ),
            );
            if let Some(rt) = &h.runtime {
                for sub in [
                    "database",
                    "queue",
                    "computer",
                    "storage",
                    "notifications",
                    "transcription",
                ] {
                    if let Some(entry) = rt.get(sub) {
                        let status = evaluate_runtime_health_entry(entry);
                        add(
                            &mut checks,
                            &format!("runtime.{sub}"),
                            status,
                            entry.to_string(),
                        );
                    }
                }
            }
        }
        Err(e) => {
            add(&mut checks, "service.health", CheckStatus::Fail, e.message);
        }
    }

    // 9. Public readiness probe if a public URL is configured.
    if let Some(public_url) = file_env
        .get("BOTSEAT_PUBLIC_URL")
        .filter(|u| !u.trim().is_empty())
    {
        let rep = probe_public_readiness(public_url, Duration::from_secs(5)).await;
        add(
            &mut checks,
            "network.public_readiness",
            if rep.dns_ok && rep.tls_ok && rep.health_ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            },
            rep.error
                .unwrap_or_else(|| format!("{} reachable (DNS+TLS+Health OK)", rep.url)),
        );
    }

    // 10. Personal-only short inference connectivity probe (max 40s); skipped in Enterprise space!
    if is_enterprise {
        add(
            &mut checks,
            "inference.probe",
            CheckStatus::Pass,
            "Skipped direct model configuration probe in Enterprise Space (managed by Hub)."
                .to_owned(),
        );
    } else {
        let probe_client = match &ctx.control_base_url_override {
            Some(u) => ControlApiClient::with_base_url(u, &control_token, Duration::from_secs(40))?,
            None => ControlApiClient::new(api_port, &control_token, Duration::from_secs(40))?,
        };
        match probe_client
            .request_json(
                reqwest::Method::POST,
                "/api/v0/internal/inference/probe",
                None,
            )
            .await
        {
            Ok(v) => {
                let ok = v
                    .get("ok")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                add(
                    &mut checks,
                    "inference.probe",
                    if ok {
                        CheckStatus::Pass
                    } else {
                        CheckStatus::Warn
                    },
                    v.get("detail")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Inference connectivity verified")
                        .to_owned(),
                );
            }
            Err(_) => {
                add(
                    &mut checks,
                    "inference.probe",
                    CheckStatus::Warn,
                    "No active personal inference model configured or probe endpoint unavailable."
                        .to_owned(),
                );
            }
        }
    }

    let has_fail = checks.iter().any(|c| c.status == CheckStatus::Fail);
    let mut lines = Vec::new();
    for c in &checks {
        let badge = match c.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        };
        lines.push(format!("[{badge}] {}: {}", c.name, c.detail));
    }
    let report = lines.join("\n");

    if has_fail {
        Err(CliError::new(DeployErrorCode::DoctorFailed, report))
    } else {
        Ok(report)
    }
}

/// Evaluate a single `/api/v0/health` `runtime.<component>` entry.
///
/// Supports both the canonical Spec 004 string form (`"ready"`, `"disabled"`, `"on_demand"`,
/// `"configured"`, `"missing"`, `"unavailable"`, `"invalid"`) and legacy object form
/// (`{"ok": bool}` / `{"status": "..."}`). Unknown or unhealthy statuses fail closed (`Fail`).
pub fn evaluate_runtime_health_entry(entry: &serde_json::Value) -> CheckStatus {
    if let Some(raw) = entry.as_str() {
        return classify_runtime_status_str(raw);
    }
    if let Some(ok) = entry.get("ok").and_then(serde_json::Value::as_bool) {
        return if ok {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        };
    }
    if let Some(raw) = entry.get("status").and_then(serde_json::Value::as_str) {
        return classify_runtime_status_str(raw);
    }
    if let Some(b) = entry.as_bool() {
        return if b {
            CheckStatus::Pass
        } else {
            CheckStatus::Fail
        };
    }
    CheckStatus::Fail
}

fn classify_runtime_status_str(raw: &str) -> CheckStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ready" | "ok" | "configured" | "disabled" | "on_demand" => CheckStatus::Pass,
        "missing" => CheckStatus::Warn,
        "unavailable" | "invalid" => CheckStatus::Fail,
        _ => CheckStatus::Fail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evaluates_string_and_object_runtime_health_entries_without_false_passes() {
        for pass in [
            "ready",
            "ok",
            "configured",
            "disabled",
            "on_demand",
            "READY",
        ] {
            assert_eq!(
                evaluate_runtime_health_entry(&json!(pass)),
                CheckStatus::Pass,
                "expected Pass for {pass}"
            );
        }
        assert_eq!(
            evaluate_runtime_health_entry(&json!("missing")),
            CheckStatus::Warn
        );
        // Pitfall 3 regression: plain string "unavailable" or "invalid" MUST be Fail!
        for fail in ["unavailable", "invalid", "degraded", "error", "unknown"] {
            assert_eq!(
                evaluate_runtime_health_entry(&json!(fail)),
                CheckStatus::Fail,
                "expected Fail for {fail}"
            );
        }
        assert_eq!(
            evaluate_runtime_health_entry(&json!({"ok": true})),
            CheckStatus::Pass
        );
        assert_eq!(
            evaluate_runtime_health_entry(&json!({"ok": false})),
            CheckStatus::Fail
        );
        assert_eq!(
            evaluate_runtime_health_entry(&json!({"status": "disabled"})),
            CheckStatus::Pass
        );
        assert_eq!(
            evaluate_runtime_health_entry(&json!({"status": "unavailable"})),
            CheckStatus::Fail
        );
        assert_eq!(evaluate_runtime_health_entry(&json!({})), CheckStatus::Fail);
    }
}
