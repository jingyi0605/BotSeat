//! Dual-container lifecycle commands: `start`, `stop`, `restart`, `logs`, `containers`, `uninstall`.
//!
//! - `logs -f` uses `runner.run_inherit` for native streaming stdio passthrough without 60s timeout (P1-9)
//! - `containers --stats` parses real `docker system df -v --format json` & `docker inspect` sizes
//!   and feeds them into single-owner deduplicated disk attribution (P1-8).

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;

use crate::args::{ContainersArgs, LogsArgs, RestartArgs, UninstallArgs};
use crate::commands::CommandContext;
use crate::compose::ports::{
    DEFAULT_VIEWER_PORT_END, DEFAULT_VIEWER_PORT_START, ensure_api_port_available,
    ensure_worker_only_port_available,
};
use crate::compose::stats::{
    LocalContainersSnapshot, attribute_deduplicated_disk_usage, parse_compose_ps_json,
    parse_docker_human_bytes,
};
use crate::compose::{ComposeProject, expected_services};
use crate::config::env::{SpaceEnvResolver, read_env_file};
use crate::config::manifest::InstallationManifest;
use crate::control_api::ControlApiClient;
use crate::engine::{
    EngineProvider, EngineState,
    native::{
        ensure_native_postgres_ready, native_daemon_running_pid, read_native_daemon_logs,
        start_native_daemon, stop_native_daemon_only, stop_native_stack,
    },
    provider_for_kind,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::process::{
    CommandRunner, TIMEOUT_COMPOSE_STOP_30, TIMEOUT_COMPOSE_STOP_60, TIMEOUT_READONLY_PROBE,
};
use crate::redaction::SensitiveRedactor;
use crate::update::agent::{install_update_agent_service, uninstall_update_agent_service};

pub async fn run_start(ctx: &CommandContext) -> CliResult<String> {
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "start")?;

    let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    if manifest
        .owner_username
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(CliError::invalid_input(
            "Owner onboarding is not yet complete. Run `botseat setup` or `botseat bootstrap` first.",
        ));
    }

    let mut file_env = read_env_file(&ctx.paths.env_file())?;
    let resolved = SpaceEnvResolver::resolve(&ctx.env, &file_env)?;

    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let bind_host = file_env
        .get("BOTSEAT_BIND_HOST")
        .map(String::as_str)
        .unwrap_or("127.0.0.1")
        .to_owned();

    if manifest.engine.kind.is_native() {
        let already_running = native_daemon_running_pid(&ctx.paths).is_some();
        if !already_running {
            ensure_worker_only_port_available(&bind_host, api_port)?;
            let _ = ensure_native_postgres_ready(
                &ctx.paths,
                &mut file_env,
                &ctx.env,
                ctx.runner.as_ref(),
            )
            .await?;
            let _ = start_native_daemon(&ctx.paths, &file_env, &ctx.env)?;
        }
        let token = file_env
            .get("BOTSEAT_CONTROL_TOKEN")
            .cloned()
            .unwrap_or_default();
        let client = match &ctx.control_base_url_override {
            Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
            None => ControlApiClient::new(api_port, token, Duration::from_secs(5))?,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(h) = client.health().await
                && h.status.eq_ignore_ascii_case("ready")
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::HealthTimeout,
                    format!(
                        "Native daemon started, but http://{bind_host}:{api_port}/api/v0/health did not become ready within 20s."
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if manifest.uninstalled_at.is_some() {
            manifest.uninstalled_at = None;
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;
        }
        install_update_agent_service(
            &ctx.paths,
            &ctx.env,
            ctx.runner.as_ref(),
            ctx.manage_os_services,
        );
        return Ok(format!(
            "BotSeat native service started (http://{bind_host}:{api_port})."
        ));
    }

    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    provider.ensure_ready(ctx.runner.as_ref())?;

    let project = ComposeProject::from_installation(&ctx.paths, &manifest);
    project.check_no_legacy_volume_conflict(provider.as_ref(), ctx.runner.as_ref(), &resolved)?;

    let expected = expected_services(&file_env);
    let ps_out = project.run_with_timeout(
        provider.as_ref(),
        ctx.runner.as_ref(),
        &["ps".to_owned(), "--format".to_owned(), "json".to_owned()],
        Some(TIMEOUT_READONLY_PROBE),
    )?;
    let existing = if ps_out.success() {
        parse_compose_ps_json(&ps_out.stdout)
    } else {
        Vec::new()
    };
    let already_running = !expected.is_empty()
        && expected.iter().all(|svc| {
            existing
                .iter()
                .any(|c| c.service == *svc && c.state == "running")
        });

    if !already_running {
        if resolved
            .sandbox_provider
            .requires_local_computer_container()
        {
            ensure_api_port_available(
                &bind_host,
                api_port,
                DEFAULT_VIEWER_PORT_START,
                DEFAULT_VIEWER_PORT_END,
            )?;
        } else {
            ensure_worker_only_port_available(&bind_host, api_port)?;
        }
        let up_out = project.up(provider.as_ref(), ctx.runner.as_ref())?;
        if !up_out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!("Failed to start BotSeat stack: {}", up_out.stderr.trim()),
            ));
        }
    }

    // Wait for `/api/v0/health` readiness (bounded 20s).
    let token = file_env
        .get("BOTSEAT_CONTROL_TOKEN")
        .cloned()
        .unwrap_or_default();
    let client = match &ctx.control_base_url_override {
        Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
        None => ControlApiClient::new(api_port, token, Duration::from_secs(5))?,
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(h) = client.health().await
            && h.status.eq_ignore_ascii_case("ready")
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CliError::new(
                DeployErrorCode::HealthTimeout,
                format!(
                    "Stack started, but http://{bind_host}:{api_port}/api/v0/health did not become ready within 20s."
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    if manifest.uninstalled_at.is_some() {
        manifest.uninstalled_at = None;
        manifest.updated_at = Utc::now().to_rfc3339();
        manifest.write(&ctx.paths.manifest_file())?;
    }

    install_update_agent_service(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.manage_os_services,
    );

    Ok(format!(
        "BotSeat dual-container stack started (http://{bind_host}:{api_port})."
    ))
}

pub async fn run_stop(ctx: &CommandContext) -> CliResult<String> {
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "stop")?;

    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    if manifest.engine.kind.is_native() {
        let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
        stop_native_stack(&ctx.paths, &file_env, &ctx.env, ctx.runner.as_ref())?;
        uninstall_update_agent_service(
            &ctx.paths,
            &ctx.env,
            ctx.runner.as_ref(),
            ctx.manage_os_services,
        );
        return Ok(
            "BotSeat native service stopped gracefully (data and configuration preserved)."
                .to_owned(),
        );
    }
    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let project = ComposeProject::from_installation(&ctx.paths, &manifest);

    // Synchronize stop timeout with Compose stop_grace_period (`worker`: 60s, `computer`: 30s).
    let stop_out = project.stop(provider.as_ref(), ctx.runner.as_ref(), 60)?;
    if !stop_out.success() {
        return Err(CliError::unknown(format!(
            "Failed to stop BotSeat stack: {}",
            stop_out.stderr.trim()
        )));
    }

    uninstall_update_agent_service(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.manage_os_services,
    );

    Ok("BotSeat stack stopped gracefully (data volumes and configuration preserved).".to_owned())
}

pub async fn run_restart(ctx: &CommandContext, args: &RestartArgs) -> CliResult<String> {
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "restart")?;

    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let file_env = read_env_file(&ctx.paths.env_file())?;
    let allowed = expected_services(&file_env);

    if let Some(svc) = &args.service
        && !allowed.contains(svc)
    {
        return Err(CliError::invalid_input(format!(
            "Service `{svc}` is not enabled in this installation. Allowed services: {}",
            allowed.join(", ")
        )));
    }

    if manifest.engine.kind.is_native() {
        let mut mut_env = file_env;
        stop_native_daemon_only(&ctx.paths)?;
        let _ =
            ensure_native_postgres_ready(&ctx.paths, &mut mut_env, &ctx.env, ctx.runner.as_ref())
                .await?;
        let _ = start_native_daemon(&ctx.paths, &mut_env, &ctx.env)?;

        // Wait for `/api/v0/health` readiness (bounded 20s) so `restart --json` sees healthy status.
        let api_port: u16 = mut_env
            .get("BOTSEAT_API_PORT")
            .and_then(|s| s.parse().ok())
            .unwrap_or(8787);
        let token = mut_env
            .get("BOTSEAT_CONTROL_TOKEN")
            .cloned()
            .unwrap_or_default();
        if let Ok(client) = match &ctx.control_base_url_override {
            Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5)),
            None => ControlApiClient::new(api_port, token, Duration::from_secs(5)),
        } {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            while tokio::time::Instant::now() < deadline {
                if let Ok(h) = client.health().await
                    && h.status.eq_ignore_ascii_case("ready")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }

        if args.json {
            let status_args = crate::args::StatusArgs {
                json: true,
                json_progress: false,
            };
            return crate::commands::status::run(ctx, &status_args).await;
        }
        return Ok("Restarted native BotSeat service.".to_owned());
    }

    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    provider.ensure_ready(ctx.runner.as_ref())?;
    let project = ComposeProject::from_installation(&ctx.paths, &manifest);

    match &args.service {
        Some(svc) => {
            let (grace, proc_timeout) = if svc == "computer" {
                (30, TIMEOUT_COMPOSE_STOP_30)
            } else {
                (60, TIMEOUT_COMPOSE_STOP_60)
            };
            let out = project.run_with_timeout(
                provider.as_ref(),
                ctx.runner.as_ref(),
                &[
                    "restart".to_owned(),
                    "-t".to_owned(),
                    grace.to_string(),
                    svc.clone(),
                ],
                Some(proc_timeout + Duration::from_secs(30)),
            )?;
            if !out.success() {
                return Err(CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!("Failed to restart `{svc}`: {}", out.stderr.trim()),
                ));
            }
        }
        None => {
            let _ = project.stop(provider.as_ref(), ctx.runner.as_ref(), 60)?;
            let up = project.up(provider.as_ref(), ctx.runner.as_ref())?;
            if !up.success() {
                return Err(CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!("Failed to restart stack: {}", up.stderr.trim()),
                ));
            }
        }
    }

    if args.json {
        let status_args = crate::args::StatusArgs {
            json: true,
            json_progress: false,
        };
        return crate::commands::status::run(ctx, &status_args).await;
    }

    Ok(match &args.service {
        Some(svc) => format!("Restarted service `{svc}`."),
        None => "Restarted BotSeat dual-container stack.".to_owned(),
    })
}

pub async fn run_logs(ctx: &CommandContext, args: &LogsArgs) -> CliResult<String> {
    if args.json && args.follow {
        return Err(CliError::invalid_input(
            "`--json` cannot be combined with `--follow` / `-f`.",
        ));
    }
    if args.tail < 10 || args.tail > 1000 {
        return Err(CliError::invalid_input(
            "`--tail` must be between 10 and 1000.",
        ));
    }

    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
    let mut redactor = SensitiveRedactor::new();
    redactor.register_env_map(&file_env);
    redactor.register_env_map(&ctx.env);

    let service = args.service_flag.clone().or_else(|| args.service.clone());
    if let Some(svc) = &service {
        let allowed = expected_services(&file_env);
        if !allowed.contains(svc) {
            return Err(CliError::invalid_input(format!(
                "Unknown or disabled service `{svc}`. Allowed: {}",
                allowed.join(", ")
            )));
        }
    }

    if manifest.engine.kind.is_native() {
        let raw = read_native_daemon_logs(&ctx.paths, args.tail)?;
        let scrubbed = redactor.redact(&raw);
        if args.follow {
            use std::io::{Read, Seek, SeekFrom, Write};
            if !scrubbed.is_empty() {
                println!("{scrubbed}");
                let _ = std::io::stdout().flush();
            }
            let log_path = ctx.paths.native_daemon_log_file();
            let mut offset = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => break,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {
                        if let Ok(mut f) = std::fs::File::open(&log_path)
                            && let Ok(meta) = f.metadata()
                        {
                            if meta.len() < offset {
                                offset = 0;
                            }
                            if meta.len() > offset && f.seek(SeekFrom::Start(offset)).is_ok() {
                                let mut buf = String::new();
                                if f.read_to_string(&mut buf).is_ok() {
                                    offset += buf.len() as u64;
                                    if !buf.is_empty() {
                                        print!("{}", redactor.redact(&buf));
                                        let _ = std::io::stdout().flush();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            return Ok(String::new());
        }
        if args.json {
            let lines: Vec<String> = scrubbed.lines().map(ToOwned::to_owned).collect();
            let truncated = lines.len() >= args.tail;
            let payload = serde_json::json!({
                "schemaVersion": 1,
                "service": service.unwrap_or_else(|| "worker".to_owned()),
                "lines": lines,
                "truncated": truncated,
            });
            return Ok(serde_json::to_string_pretty(&payload)?);
        }
        return Ok(scrubbed);
    }

    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let project = ComposeProject::from_installation(&ctx.paths, &manifest);

    let mut cmd_args = vec![
        "logs".to_owned(),
        "--no-color".to_owned(),
        "--tail".to_owned(),
        args.tail.to_string(),
    ];
    if args.follow {
        cmd_args.push("--follow".to_owned());
    }
    if let Some(svc) = &service {
        cmd_args.push(svc.clone());
    }

    // P1-9: `logs -f` streams directly with inherited stdio and NO timeout.
    if args.follow {
        let spec = provider
            .compose_command(
                &ctx.paths,
                &project.project_name,
                &project.compose_files(),
                &cmd_args,
            )
            .timeout(None);
        let code = ctx.runner.run_inherit(&spec)?;
        if code != 0 {
            return Err(CliError::unknown(format!(
                "`docker compose logs -f` exited with status {code}"
            )));
        }
        return Ok(String::new());
    }

    let out = project.run_with_timeout(
        provider.as_ref(),
        ctx.runner.as_ref(),
        &cmd_args,
        Some(Duration::from_secs(30)),
    )?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Failed to retrieve logs: {}",
            redactor.redact(out.stderr.trim())
        )));
    }

    let combined = if out.stderr.trim().is_empty() {
        out.stdout
    } else if out.stdout.trim().is_empty() {
        out.stderr
    } else {
        format!("{}\n{}", out.stdout, out.stderr)
    };
    let scrubbed = redactor.redact(&combined);

    if args.json {
        let lines: Vec<String> = scrubbed.lines().map(ToOwned::to_owned).collect();
        let truncated = lines.len() >= args.tail;
        let payload = serde_json::json!({
            "schemaVersion": 1,
            "service": service,
            "lines": lines,
            "truncated": truncated,
        });
        return Ok(serde_json::to_string_pretty(&payload)?);
    }

    Ok(scrubbed)
}

pub async fn run_containers(ctx: &CommandContext, args: &ContainersArgs) -> CliResult<String> {
    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    if manifest.engine.kind.is_native() {
        let pid = native_daemon_running_pid(&ctx.paths);
        let running = pid.is_some();
        let snapshot = LocalContainersSnapshot {
            schema_version: 1,
            engine_running: true,
            containers: vec![crate::compose::stats::ContainerSnapshot {
                id: pid
                    .map(|p| format!("native-{p}"))
                    .unwrap_or_else(|| "native-worker".to_owned()),
                name: pid
                    .map(|p| format!("botseat-daemon (pid {p})"))
                    .unwrap_or_else(|| "botseat-daemon".to_owned()),
                service: "worker".to_owned(),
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
            }],
            total_disk_usage_bytes: None,
        };
        if args.json {
            return Ok(serde_json::to_string_pretty(&snapshot)?);
        }
        return Ok(format!(
            "worker\t{}\t{}",
            snapshot.containers[0].state, snapshot.containers[0].name
        ));
    }
    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let det = provider.detect(ctx.runner.as_ref())?;
    let engine_running = det.state == EngineState::Ready;

    let mut containers = Vec::new();
    let mut total_disk = None;

    if engine_running {
        let project = ComposeProject::from_installation(&ctx.paths, &manifest);
        let ps_out = project.run_with_timeout(
            provider.as_ref(),
            ctx.runner.as_ref(),
            &[
                "ps".to_owned(),
                "-a".to_owned(),
                "--format".to_owned(),
                "json".to_owned(),
            ],
            Some(TIMEOUT_READONLY_PROBE),
        )?;
        if ps_out.success() {
            containers = parse_compose_ps_json(&ps_out.stdout);
        }

        if args.stats && !containers.is_empty() {
            let ids: Vec<String> = containers
                .iter()
                .map(|c| c.id.clone())
                .filter(|s| !s.is_empty())
                .collect();
            if !ids.is_empty() {
                let mut stat_args = vec![
                    "stats".to_owned(),
                    "--no-stream".to_owned(),
                    "--format".to_owned(),
                    "{{.ID}}|{{.CPUPerc}}|{{.MemUsage}}".to_owned(),
                ];
                stat_args.extend(ids.iter().cloned());
                let stat_spec = provider
                    .docker_command(&stat_args)
                    .timeout(Some(TIMEOUT_READONLY_PROBE));
                if let Ok(st_out) = ctx.runner.run(&stat_spec)
                    && st_out.success()
                {
                    for line in st_out.stdout.lines() {
                        let parts: Vec<&str> = line.split('|').collect();
                        if parts.len() == 3 {
                            let id_prefix = parts[0].trim();
                            let cpu = parts[1].trim().trim_end_matches('%').parse::<f64>().ok();
                            let mem_parts: Vec<&str> = parts[2].split('/').collect();
                            let mem_used =
                                mem_parts.first().and_then(|s| parse_docker_human_bytes(s));
                            let mem_lim =
                                mem_parts.get(1).and_then(|s| parse_docker_human_bytes(s));
                            for c in &mut containers {
                                if c.id.starts_with(id_prefix) || id_prefix.starts_with(&c.id) {
                                    c.cpu_percent = cpu;
                                    c.memory_usage_bytes = mem_used;
                                    c.memory_limit_bytes = mem_lim;
                                }
                            }
                        }
                    }
                }
            }

            // P1-8: Parse real container RW layers, images, and volume sizes from Docker.
            let (rw_map, img_map, vol_map, vol_sizes) =
                collect_real_disk_attribution_maps(provider.as_ref(), ctx.runner.as_ref(), &ids);
            total_disk = Some(attribute_deduplicated_disk_usage(
                &mut containers,
                &rw_map,
                &img_map,
                &vol_map,
                &vol_sizes,
            ));
        }
    }

    let snapshot = LocalContainersSnapshot {
        schema_version: 1,
        engine_running,
        containers,
        total_disk_usage_bytes: total_disk,
    };

    if args.json {
        return Ok(serde_json::to_string_pretty(&snapshot)?);
    }

    let mut lines = vec![format!(
        "Engine running: {} ({} container(s))",
        snapshot.engine_running,
        snapshot.containers.len()
    )];
    for c in &snapshot.containers {
        lines.push(format!(
            "  - {:<12} {:<10} {} {}",
            c.service,
            c.state,
            c.image,
            c.health.as_deref().unwrap_or("")
        ));
    }
    Ok(lines.join("\n"))
}

/// Collect real container writable layer sizes, image sizes, container-to-volume mounts, and volume sizes
/// using `docker system df -v --format json` and `docker inspect --size`.
#[allow(clippy::type_complexity)]
fn collect_real_disk_attribution_maps(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    container_ids: &[String],
) -> (
    BTreeMap<String, u64>,
    BTreeMap<String, u64>,
    BTreeMap<String, Vec<String>>,
    BTreeMap<String, u64>,
) {
    let mut rw_map = BTreeMap::new();
    let mut img_map = BTreeMap::new();
    let mut vol_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut vol_sizes = BTreeMap::new();

    // 1. `docker inspect --size <ids...>` for exact container RW bytes and mounted named volumes.
    if !container_ids.is_empty() {
        let mut inspect_args = vec!["inspect".to_owned(), "--size".to_owned()];
        inspect_args.extend(container_ids.iter().cloned());
        let spec = provider
            .docker_command(&inspect_args)
            .timeout(Some(TIMEOUT_READONLY_PROBE));
        if let Ok(out) = runner.run(&spec)
            && out.success()
            && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&out.stdout)
        {
            for item in arr {
                let full_id = item.get("Id").and_then(Value::as_str).unwrap_or_default();
                let matched_id = container_ids
                    .iter()
                    .find(|cid| full_id.starts_with(cid.as_str()) || cid.starts_with(full_id))
                    .cloned()
                    .unwrap_or_else(|| full_id.to_owned());
                if let Some(rw) = item.get("SizeRw").and_then(Value::as_u64) {
                    rw_map.insert(matched_id.clone(), rw);
                }
                if let Some(mounts) = item.get("Mounts").and_then(Value::as_array) {
                    let vols: Vec<String> = mounts
                        .iter()
                        .filter(|m| m.get("Type").and_then(Value::as_str) == Some("volume"))
                        .filter_map(|m| {
                            m.get("Name").and_then(Value::as_str).map(ToOwned::to_owned)
                        })
                        .collect();
                    if !vols.is_empty() {
                        vol_map.insert(matched_id, vols);
                    }
                }
            }
        }
    }

    // 2. `docker system df -v --format json` for exact image and volume sizes.
    let df_spec = provider
        .docker_command(&[
            "system".to_owned(),
            "df".to_owned(),
            "-v".to_owned(),
            "--format".to_owned(),
            "json".to_owned(),
        ])
        .timeout(Some(TIMEOUT_READONLY_PROBE));
    if let Ok(df_out) = runner.run(&df_spec)
        && df_out.success()
        && let Ok(val) = serde_json::from_str::<Value>(df_out.stdout.trim())
    {
        if let Some(images) = val.get("Images").and_then(Value::as_array) {
            for img in images {
                let size = parse_json_size_field(img.get("Size"));
                if let Some(sz) = size {
                    let repo = img
                        .get("Repository")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let tag = img.get("Tag").and_then(Value::as_str).unwrap_or_default();
                    if !repo.is_empty() && !tag.is_empty() && tag != "<none>" {
                        img_map.insert(format!("{repo}:{tag}"), sz);
                    }
                    if let Some(id) = img.get("ID").and_then(Value::as_str) {
                        img_map.insert(id.to_owned(), sz);
                    }
                }
            }
        }
        if let Some(vols) = val.get("Volumes").and_then(Value::as_array) {
            for v in vols {
                if let Some(name) = v.get("Name").and_then(Value::as_str)
                    && let Some(sz) = parse_json_size_field(v.get("Size"))
                {
                    vol_sizes.insert(name.to_owned(), sz);
                }
            }
        }
        if let Some(ctrs) = val.get("Containers").and_then(Value::as_array) {
            for c in ctrs {
                if let Some(cid) = c.get("ID").and_then(Value::as_str)
                    && let Some(sz) = parse_json_size_field(c.get("Size"))
                {
                    let key = container_ids
                        .iter()
                        .find(|id| id.starts_with(cid) || cid.starts_with(id.as_str()))
                        .cloned()
                        .unwrap_or_else(|| cid.to_owned());
                    rw_map.entry(key).or_insert(sz);
                }
            }
        }
    }

    (rw_map, img_map, vol_map, vol_sizes)
}

fn parse_json_size_field(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(n) = val.as_u64() {
        return Some(n);
    }
    if let Some(s) = val.as_str() {
        let first = s.split_whitespace().next().unwrap_or(s);
        return parse_docker_human_bytes(first);
    }
    None
}

pub async fn run_uninstall(ctx: &CommandContext, args: &UninstallArgs) -> CliResult<String> {
    if !args.yes && !ctx.is_tty {
        return Err(CliError::invalid_input(
            "Non-interactive `botseat uninstall` requires `--yes`.",
        ));
    }
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "uninstall")?;

    let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    if manifest.engine.kind.is_native() {
        let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
        let _ = stop_native_stack(&ctx.paths, &file_env, &ctx.env, ctx.runner.as_ref());
        let _ = crate::commands::autostart::apply_native_autostart(ctx, false);
        uninstall_update_agent_service(
            &ctx.paths,
            &ctx.env,
            ctx.runner.as_ref(),
            ctx.manage_os_services,
        );
        if args.purge {
            drop(_lock);
            if ctx.paths.root.is_dir() {
                let _ = std::fs::remove_dir_all(&ctx.paths.root);
            }
            return Ok("BotSeat native installation completely uninstalled and purged.".to_owned());
        }
        manifest.uninstalled_at = Some(Utc::now().to_rfc3339());
        manifest.updated_at = Utc::now().to_rfc3339();
        manifest.write(&ctx.paths.manifest_file())?;
        return Ok("BotSeat native service stopped and unregistered. Data directory was preserved (pass `--purge` to delete everything).".to_owned());
    }
    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let project = ComposeProject::from_installation(&ctx.paths, &manifest);

    let _ = project.down(provider.as_ref(), ctx.runner.as_ref(), args.purge);
    uninstall_update_agent_service(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.manage_os_services,
    );

    if args.purge {
        if manifest.engine.kind.is_managed() {
            let _ = provider.remove(ctx.runner.as_ref(), true);
        }
        drop(_lock);
        if ctx.paths.root.is_dir() {
            let _ = std::fs::remove_dir_all(&ctx.paths.root);
        }
        return Ok("BotSeat completely uninstalled and purged (containers, volumes, and configuration deleted).".to_owned());
    }

    manifest.uninstalled_at = Some(Utc::now().to_rfc3339());
    manifest.updated_at = Utc::now().to_rfc3339();
    manifest.write(&ctx.paths.manifest_file())?;

    Ok("BotSeat stopped and unregistered. Data volumes and configuration directory were preserved (pass `--purge` to delete everything).".to_owned())
}
