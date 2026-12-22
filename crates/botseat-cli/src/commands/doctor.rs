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
use crate::config::env::{REQUIRED_SECRET_KEYS, SpaceEnvResolver, read_env_file};
use crate::config::manifest::InstallationManifest;
use crate::control_api::ControlApiClient;
use crate::engine::{
    EngineState, detect_host_resources, is_compose_version_supported, resolve_engine_provider,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::network::readiness::probe_public_readiness;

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

    // 3. Space & DB mode Fail-Closed validation.
    let resolved_space = SpaceEnvResolver::resolve(&ctx.env, &file_env);
    let is_enterprise = SpaceEnvResolver::is_enterprise_active(&ctx.env, &file_env);
    match &resolved_space {
        Ok(r) => add(
            &mut checks,
            "space.db_mode",
            CheckStatus::Pass,
            format!(
                "serverKind={} dbMode={}",
                r.server_kind.as_str(),
                r.db_mode.as_str()
            ),
        ),
        Err(e) => add(
            &mut checks,
            "space.db_mode",
            CheckStatus::Fail,
            e.message.clone(),
        ),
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

    // 5. Compose topology & volume check (forbids legacy `botseat_postgres`).
    if let Ok(compose_text) = std::fs::read_to_string(ctx.paths.compose_file()) {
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
        for required_mount in [
            "botseat_worker_pg:/data/postgres",
            "botseat_agent_data:/data/agent-data",
            "botseat_workspace:/workspace:ro",
            "botseat_voice_models:/voice-models:ro",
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
                "Verified botseat_worker_pg, dual-mounted botseat_agent_data, read-only worker workspace/voice-models".to_owned()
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
    let provider =
        resolve_engine_provider(EngineSelector::Auto, manifest.as_ref(), ctx.runner.as_ref())?;
    let eng = provider.detect(ctx.runner.as_ref())?;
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
                        let ok = entry
                            .get("ok")
                            .and_then(serde_json::Value::as_bool)
                            .or_else(|| {
                                entry
                                    .get("status")
                                    .and_then(serde_json::Value::as_str)
                                    .map(|s| {
                                        s.eq_ignore_ascii_case("ok")
                                            || s.eq_ignore_ascii_case("ready")
                                    })
                            })
                            .unwrap_or(true);
                        add(
                            &mut checks,
                            &format!("runtime.{sub}"),
                            if ok {
                                CheckStatus::Pass
                            } else {
                                CheckStatus::Fail
                            },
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
