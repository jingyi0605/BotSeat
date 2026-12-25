//! Resource quota inspection and adjustment (`botseat resources status|set`, `FP-013`).
//!
//! Enforces strict bounds:
//! - `computerMemory >= 1 GiB`
//! - `desktopMemory >= 1 GiB` and `desktopMemory < computerMemory`
//! - `computerMemory <= 75% * engineMemory` (Linux `nsdelegate` closure via Compose `mem_limit`/`memswap_limit`)
//! - `computerCpu` in `1..=hostCores` (0.5 step) or `none`/`unlimited`/`0`, and `<= engineCpu`
//! - `workerConcurrency` in `1..=64`
//! - `engineMemory` in `[2 GiB, hostMemory]`, `engineCpu` in `[1, hostCores]`
//! - Modifying Windows `.wslconfig` requires explicit `--apply-wslconfig`
//! - Rebuilds only affected `computer`/`worker` container(s) and rolls back `.env`/`compose.local.yaml` on failure.

use serde::{Deserialize, Serialize};

use crate::args::{ResourcesCommand, ResourcesSubcommand};
use crate::commands::CommandContext;
use crate::compose::{ComposeProject, generate_compose_local_yaml};
use crate::config::atomic::write_atomic_0600;
use crate::config::env::{
    format_bytes_docker, parse_memory_size, read_env_file, resolved_sandbox_provider,
    write_env_file,
};
use crate::config::manifest::{EngineKind, InstallationManifest};
use crate::engine::{detect_host_resources, provider_for_kind};
use crate::errors::{CliError, CliResult};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesSnapshot {
    pub schema_version: u32,
    pub host_memory_bytes: u64,
    pub host_cpu_cores: u32,
    pub engine_kind: EngineKind,
    pub engine_memory_bytes: u64,
    pub engine_cpu_cores: u32,
    pub computer_memory_bytes: u64,
    pub desktop_memory_bytes: u64,
    pub computer_cpu: Option<f64>,
    pub worker_concurrency: u32,
    pub wsl_config_managed: bool,
}

pub async fn run(ctx: &CommandContext, cmd: &ResourcesCommand) -> CliResult<String> {
    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let mut file_env = read_env_file(&ctx.paths.env_file())?;
    let host = detect_host_resources(&ctx.paths.root);
    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let det = provider.detect(ctx.runner.as_ref()).ok();

    let current_engine_mem = file_env
        .get("BOTSEAT_ENGINE_MEMORY_LIMIT")
        .and_then(|s| parse_memory_size(s).ok())
        .or_else(|| det.as_ref().and_then(|d| d.memory_bytes))
        .unwrap_or(host.memory_bytes)
        .min(host.memory_bytes);
    let current_engine_cpu = file_env
        .get("BOTSEAT_ENGINE_CPU_LIMIT")
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| det.as_ref().and_then(|d| d.cpu_cores))
        .unwrap_or(host.cpu_cores)
        .min(host.cpu_cores);

    let current_computer_mem = file_env
        .get("BOTSEAT_COMPUTER_MEMORY_LIMIT")
        .and_then(|s| parse_memory_size(s).ok())
        .unwrap_or((current_engine_mem * 3 / 4).clamp(GIB, 12 * GIB));
    let current_desktop_mem = file_env
        .get("DESKTOP_MEMORY_LIMIT")
        .and_then(|s| parse_memory_size(s).ok())
        .unwrap_or(current_computer_mem.saturating_sub(GIB).max(GIB));
    let current_computer_cpu = file_env
        .get("BOTSEAT_COMPUTER_CPU_LIMIT")
        .and_then(|s| parse_cpu_opt(s).ok().flatten());
    let current_concurrency = file_env
        .get("BOTSEAT_WORKER_CONCURRENCY")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(4);

    match &cmd.action {
        ResourcesSubcommand::Status { json } => {
            let snap = ResourcesSnapshot {
                schema_version: 1,
                host_memory_bytes: host.memory_bytes,
                host_cpu_cores: host.cpu_cores,
                engine_kind: manifest.engine.kind,
                engine_memory_bytes: current_engine_mem,
                engine_cpu_cores: current_engine_cpu,
                computer_memory_bytes: current_computer_mem,
                desktop_memory_bytes: current_desktop_mem,
                computer_cpu: current_computer_cpu,
                worker_concurrency: current_concurrency,
                wsl_config_managed: manifest.engine.kind == EngineKind::ManagedWsl,
            };
            if *json {
                Ok(serde_json::to_string_pretty(&snap)?)
            } else {
                Ok(format!(
                    "Engine ({}) Memory: {} | CPU: {}\nComputer Memory: {} | Desktop Memory: {} | Computer CPU: {}\nWorker Concurrency: {}",
                    snap.engine_kind.as_str(),
                    format_bytes_docker(snap.engine_memory_bytes),
                    snap.engine_cpu_cores,
                    format_bytes_docker(snap.computer_memory_bytes),
                    format_bytes_docker(snap.desktop_memory_bytes),
                    snap.computer_cpu
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "unlimited".to_owned()),
                    snap.worker_concurrency
                ))
            }
        }
        ResourcesSubcommand::Set {
            computer_memory,
            desktop_memory,
            computer_cpu,
            worker_concurrency,
            engine_memory,
            engine_cpu,
            apply_wslconfig,
            restart_wsl,
            json,
            yes: _,
        } => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "resources-set")?;

            let sandbox_provider = resolved_sandbox_provider(&file_env);
            let touches_computer =
                computer_memory.is_some() || desktop_memory.is_some() || computer_cpu.is_some();
            if !sandbox_provider.requires_local_computer_container() && touches_computer {
                return Err(CliError::invalid_input(format!(
                    "Local `computer` container quotas (--computer-memory, --desktop-memory, --computer-cpu) are only applicable when BOTSEAT_SANDBOX_PROVIDER=docker (current sandbox provider: `{}`). You can still adjust `--worker-concurrency`.",
                    sandbox_provider.as_str()
                )));
            }

            let new_engine_mem = match engine_memory {
                Some(s) => parse_memory_size(s)?,
                None => current_engine_mem.min(host.memory_bytes),
            };
            let new_engine_cpu =
                engine_cpu.unwrap_or_else(|| current_engine_cpu.min(host.cpu_cores));
            let new_computer_mem = match computer_memory {
                Some(s) => parse_memory_size(s)?,
                None => current_computer_mem,
            };
            let new_desktop_mem = match desktop_memory {
                Some(s) => parse_memory_size(s)?,
                None => current_desktop_mem,
            };
            let new_computer_cpu = match computer_cpu {
                Some(s) => parse_cpu_opt(s)?,
                None => current_computer_cpu,
            };
            let new_concurrency = worker_concurrency.unwrap_or(current_concurrency);

            // Validate ALL resource bounds strictly (exit code 2 on violation).
            validate_resource_bounds(
                host.memory_bytes,
                host.cpu_cores,
                manifest.engine.kind,
                new_engine_mem,
                new_engine_cpu,
                new_computer_mem,
                new_desktop_mem,
                new_computer_cpu,
                new_concurrency,
                engine_memory.is_some() || engine_cpu.is_some(),
                *apply_wslconfig,
            )?;

            // Snapshot previous files (including `.wslconfig` / `lima.yaml`) for automatic rollback.
            let old_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
            let old_local_compose = std::fs::read(ctx.paths.compose_local_file()).ok();
            let engine_cfg_path = managed_engine_resource_config_path_for_paths(
                &ctx.paths,
                &ctx.env,
                manifest.engine.kind,
            );
            let old_engine_cfg_bytes = engine_cfg_path.as_ref().and_then(|p| std::fs::read(p).ok());

            let comp_mem_str = format_bytes_docker(new_computer_mem);
            let desk_mem_str = format_bytes_docker(new_desktop_mem);

            if sandbox_provider.requires_local_computer_container() {
                file_env.insert(
                    "BOTSEAT_COMPUTER_MEMORY_LIMIT".to_owned(),
                    comp_mem_str.clone(),
                );
                file_env.insert("DESKTOP_MEMORY_LIMIT".to_owned(), desk_mem_str);
                if let Some(c) = new_computer_cpu {
                    file_env.insert("BOTSEAT_COMPUTER_CPU_LIMIT".to_owned(), c.to_string());
                } else {
                    file_env.remove("BOTSEAT_COMPUTER_CPU_LIMIT");
                }
            }
            file_env.insert(
                "BOTSEAT_WORKER_CONCURRENCY".to_owned(),
                new_concurrency.to_string(),
            );
            if engine_memory.is_some() {
                file_env.insert(
                    "BOTSEAT_ENGINE_MEMORY_LIMIT".to_owned(),
                    format_bytes_docker(new_engine_mem),
                );
            }
            if engine_cpu.is_some() {
                file_env.insert(
                    "BOTSEAT_ENGINE_CPU_LIMIT".to_owned(),
                    new_engine_cpu.to_string(),
                );
            }

            write_env_file(&ctx.paths.env_file(), &file_env)?;
            if sandbox_provider.requires_local_computer_container() {
                let local_yaml = generate_compose_local_yaml(&comp_mem_str, new_computer_cpu);
                write_atomic_0600(&ctx.paths.compose_local_file(), local_yaml.as_bytes())?;
            }

            // P1-10: Persist real `.wslconfig` or Lima `lima.yaml` when engine memory/CPU changed.
            let engine_changed = engine_memory.is_some() || engine_cpu.is_some();
            if engine_changed && let Some(cfg_path) = &engine_cfg_path {
                let updated_cfg = match manifest.engine.kind {
                    EngineKind::ManagedWsl => update_wslconfig_content(
                        old_engine_cfg_bytes
                            .as_deref()
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .unwrap_or(""),
                        new_engine_mem,
                        new_engine_cpu,
                    ),
                    EngineKind::ManagedLima => update_lima_yaml_resources(
                        old_engine_cfg_bytes
                            .as_deref()
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .unwrap_or(""),
                        new_engine_mem,
                        new_engine_cpu,
                    ),
                    EngineKind::External | EngineKind::Native => String::new(),
                };
                if !updated_cfg.is_empty() {
                    write_atomic_0600(cfg_path, updated_cfg.as_bytes())?;
                }
            }

            // Selectively recreate only affected services (`computer` and/or `worker`).
            let mut affected = Vec::new();
            if computer_memory.is_some() || desktop_memory.is_some() || computer_cpu.is_some() {
                affected.push("computer".to_owned());
            }
            if worker_concurrency.is_some() {
                affected.push("worker".to_owned());
            }

            let apply_res: CliResult<()> = (|| {
                if *restart_wsl && manifest.engine.kind == EngineKind::ManagedWsl {
                    let _ = provider.stop(ctx.runner.as_ref());
                    provider.ensure_ready(ctx.runner.as_ref())?;
                }
                if !affected.is_empty() {
                    let project = ComposeProject::from_installation(&ctx.paths, &manifest);
                    let mut up_args = vec![
                        "up".to_owned(),
                        "--detach".to_owned(),
                        "--no-deps".to_owned(),
                    ];
                    up_args.extend(affected.iter().cloned());
                    let out = project.run_with_timeout(
                        provider.as_ref(),
                        ctx.runner.as_ref(),
                        &up_args,
                        Some(crate::process::TIMEOUT_COMPOSE_UP_WAIT),
                    )?;
                    if !out.success() {
                        return Err(CliError::unknown(format!(
                            "Failed to apply resource changes to {}: {}",
                            affected.join(", "),
                            out.stderr.trim()
                        )));
                    }
                }
                Ok(())
            })();

            if let Err(err) = apply_res {
                // Roll back `.env`, `compose.local.yaml`, `.wslconfig`/`lima.yaml`, and recreate containers!
                if let Some(b) = old_env_bytes {
                    let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
                }
                match old_local_compose {
                    Some(b) => {
                        let _ = write_atomic_0600(&ctx.paths.compose_local_file(), &b);
                    }
                    None => {
                        let _ = std::fs::remove_file(ctx.paths.compose_local_file());
                    }
                }
                if engine_changed && let Some(cfg_path) = &engine_cfg_path {
                    match old_engine_cfg_bytes {
                        Some(b) => {
                            let _ = write_atomic_0600(cfg_path, &b);
                        }
                        None => {
                            let _ = std::fs::remove_file(cfg_path);
                        }
                    }
                }
                if !affected.is_empty() {
                    let project = ComposeProject::from_installation(&ctx.paths, &manifest);
                    let mut rb_args = vec![
                        "up".to_owned(),
                        "--detach".to_owned(),
                        "--no-deps".to_owned(),
                    ];
                    rb_args.extend(affected.iter().cloned());
                    let _ = project.run_with_timeout(
                        provider.as_ref(),
                        ctx.runner.as_ref(),
                        &rb_args,
                        Some(crate::process::TIMEOUT_COMPOSE_UP_WAIT),
                    );
                }
                return Err(err);
            }

            let snap = ResourcesSnapshot {
                schema_version: 1,
                host_memory_bytes: host.memory_bytes,
                host_cpu_cores: host.cpu_cores,
                engine_kind: manifest.engine.kind,
                engine_memory_bytes: new_engine_mem,
                engine_cpu_cores: new_engine_cpu,
                computer_memory_bytes: new_computer_mem,
                desktop_memory_bytes: new_desktop_mem,
                computer_cpu: new_computer_cpu,
                worker_concurrency: new_concurrency,
                wsl_config_managed: manifest.engine.kind == EngineKind::ManagedWsl,
            };

            if *json {
                Ok(serde_json::to_string_pretty(&snap)?)
            } else {
                Ok(format!(
                    "Updated resource quotas (computer={}, desktop={}, concurrency={}).",
                    comp_mem_str,
                    format_bytes_docker(new_desktop_mem),
                    new_concurrency
                ))
            }
        }
    }
}

pub fn managed_engine_resource_config_path_for_paths(
    paths: &crate::config::paths::InstallationPaths,
    env: &std::collections::BTreeMap<String, String>,
    kind: EngineKind,
) -> Option<std::path::PathBuf> {
    if kind == EngineKind::ManagedLima {
        let private_yaml = paths.lima_instance_dir("botseat-lima").join("lima.yaml");
        if private_yaml.is_file() || paths.lima_home_dir().is_dir() {
            return Some(private_yaml);
        }
    }
    managed_engine_resource_config_path(env, kind)
}

pub fn managed_engine_resource_config_path(
    env: &std::collections::BTreeMap<String, String>,
    kind: EngineKind,
) -> Option<std::path::PathBuf> {
    match kind {
        EngineKind::ManagedWsl => env
            .get("USERPROFILE")
            .or_else(|| env.get("HOME"))
            .filter(|s| !s.trim().is_empty())
            .map(|h| std::path::PathBuf::from(h).join(".wslconfig")),
        EngineKind::ManagedLima => env
            .get("HOME")
            .filter(|s| !s.trim().is_empty())
            .map(|h| std::path::PathBuf::from(h).join(".lima/botseat-lima/lima.yaml")),
        EngineKind::External | EngineKind::Native => None,
    }
}

/// Update `[wsl2]` `memory=` and `processors=` entries inside Windows `.wslconfig`.
pub fn update_wslconfig_content(existing: &str, engine_mem_bytes: u64, engine_cpus: u32) -> String {
    let mem_gb = (engine_mem_bytes / GIB).max(2);
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let mut in_wsl2 = false;
    let mut saw_wsl2 = false;
    let mut wrote_mem = false;
    let mut wrote_cpu = false;

    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_wsl2 = trimmed.eq_ignore_ascii_case("[wsl2]");
            if in_wsl2 {
                saw_wsl2 = true;
            }
            continue;
        }
        if in_wsl2 {
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("memory=") || lower.starts_with("memory ") {
                *line = format!("memory={mem_gb}GB");
                wrote_mem = true;
            } else if lower.starts_with("processors=") || lower.starts_with("processors ") {
                *line = format!("processors={engine_cpus}");
                wrote_cpu = true;
            }
        }
    }

    if !saw_wsl2 {
        lines.push("[wsl2]".to_owned());
    }
    if !wrote_mem {
        lines.push(format!("memory={mem_gb}GB"));
    }
    if !wrote_cpu {
        lines.push(format!("processors={engine_cpus}"));
    }
    format!("{}\n", lines.join("\n"))
}

/// Update `memory:` and `cpus:` keys in macOS Lima `lima.yaml`.
pub fn update_lima_yaml_resources(
    existing: &str,
    engine_mem_bytes: u64,
    engine_cpus: u32,
) -> String {
    let mem_gib = (engine_mem_bytes / GIB).max(2);
    let base = if existing.trim().is_empty() {
        crate::engine::managed::default_lima_vz_template()
    } else {
        existing.to_owned()
    };
    let mut lines: Vec<String> = base.lines().map(ToOwned::to_owned).collect();
    let mut wrote_mem = false;
    let mut wrote_cpu = false;
    for line in &mut lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("memory:") && !line.starts_with(' ') {
            *line = format!("memory: \"{mem_gib}GiB\"");
            wrote_mem = true;
        } else if trimmed.starts_with("cpus:") && !line.starts_with(' ') {
            *line = format!("cpus: {engine_cpus}");
            wrote_cpu = true;
        }
    }
    if !wrote_cpu {
        lines.push(format!("cpus: {engine_cpus}"));
    }
    if !wrote_mem {
        lines.push(format!("memory: \"{mem_gib}GiB\""));
    }
    format!("{}\n", lines.join("\n"))
}

pub fn parse_cpu_opt(raw: &str) -> CliResult<Option<f64>> {
    let s = raw.trim().to_ascii_lowercase();
    if matches!(s.as_str(), "none" | "unlimited" | "0" | "0.0") {
        return Ok(None);
    }
    let val: f64 = s
        .parse()
        .map_err(|_| CliError::invalid_input(format!("Invalid CPU limit `{raw}`")))?;
    if !val.is_finite() || val < 1.0 {
        return Err(CliError::invalid_input(format!(
            "computerCpu must be >= 1.0 in 0.5 increments or `none`/`unlimited`/`0` (got `{raw}`)"
        )));
    }
    let doubled = (val * 2.0).round();
    if (val * 2.0 - doubled).abs() > 1e-6 {
        return Err(CliError::invalid_input(format!(
            "computerCpu must be a multiple of 0.5 (got `{raw}`)"
        )));
    }
    Ok(Some(val))
}

#[allow(clippy::too_many_arguments)]
pub fn validate_resource_bounds(
    host_memory_bytes: u64,
    host_cpu_cores: u32,
    engine_kind: EngineKind,
    engine_memory_bytes: u64,
    engine_cpu_cores: u32,
    computer_memory_bytes: u64,
    desktop_memory_bytes: u64,
    computer_cpu: Option<f64>,
    worker_concurrency: u32,
    engine_changed: bool,
    apply_wslconfig: bool,
) -> CliResult<()> {
    if engine_kind == EngineKind::ManagedWsl && engine_changed && !apply_wslconfig {
        return Err(CliError::invalid_input(
            "Modifying Windows `.wslconfig` memory/CPU requires explicit `--apply-wslconfig`.",
        ));
    }
    if engine_memory_bytes < 2 * GIB || engine_memory_bytes > host_memory_bytes {
        return Err(CliError::invalid_input(format!(
            "engineMemory must be between 2 GiB and host memory ({} GiB).",
            host_memory_bytes / GIB
        )));
    }
    if engine_cpu_cores < 1 || engine_cpu_cores > host_cpu_cores {
        return Err(CliError::invalid_input(format!(
            "engineCpu must be in 1..={host_cpu_cores}."
        )));
    }
    if computer_memory_bytes < GIB {
        return Err(CliError::invalid_input("computerMemory must be >= 1 GiB."));
    }
    let max_75 = (engine_memory_bytes * 3) / 4;
    if computer_memory_bytes > max_75 {
        return Err(CliError::invalid_input(format!(
            "computerMemory ({}) exceeds 75% of engineMemory ({}).",
            format_bytes_docker(computer_memory_bytes),
            format_bytes_docker(max_75)
        )));
    }
    if desktop_memory_bytes < GIB {
        return Err(CliError::invalid_input("desktopMemory must be >= 1 GiB."));
    }
    if desktop_memory_bytes >= computer_memory_bytes {
        return Err(CliError::invalid_input(
            "desktopMemory must be strictly less than computerMemory.",
        ));
    }
    if let Some(cpu) = computer_cpu
        && (cpu > host_cpu_cores as f64 || cpu > engine_cpu_cores as f64)
    {
        return Err(CliError::invalid_input(format!(
            "computerCpu ({cpu}) must be <= engineCpu ({engine_cpu_cores}) and hostCores ({host_cpu_cores})."
        )));
    }
    if !(1..=64).contains(&worker_concurrency) {
        return Err(CliError::invalid_input(
            "workerConcurrency must be in 1..=64.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_all_resource_quota_boundaries() {
        let host_mem = 16 * GIB;
        assert!(
            validate_resource_bounds(
                host_mem,
                8,
                EngineKind::External,
                16 * GIB,
                8,
                8 * GIB,
                4 * GIB,
                Some(4.5),
                8,
                false,
                false,
            )
            .is_ok()
        );
        // desktopMemory >= computerMemory rejected
        assert!(
            validate_resource_bounds(
                host_mem,
                8,
                EngineKind::External,
                16 * GIB,
                8,
                4 * GIB,
                4 * GIB,
                None,
                4,
                false,
                false
            )
            .is_err()
        );
        // computerMemory > 75% engineMemory rejected
        assert!(
            validate_resource_bounds(
                host_mem,
                8,
                EngineKind::External,
                8 * GIB,
                8,
                7 * GIB,
                2 * GIB,
                None,
                4,
                false,
                false
            )
            .is_err()
        );
        // workerConcurrency out of 1..=64 rejected
        assert!(
            validate_resource_bounds(
                host_mem,
                8,
                EngineKind::External,
                16 * GIB,
                8,
                4 * GIB,
                2 * GIB,
                None,
                65,
                false,
                false
            )
            .is_err()
        );
        // WSL engine change without --apply-wslconfig rejected
        assert!(
            validate_resource_bounds(
                host_mem,
                8,
                EngineKind::ManagedWsl,
                8 * GIB,
                4,
                4 * GIB,
                2 * GIB,
                None,
                4,
                true,
                false
            )
            .is_err()
        );
    }
}
