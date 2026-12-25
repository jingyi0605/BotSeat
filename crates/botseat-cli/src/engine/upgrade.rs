//! Two-phase managed engine upgrade & rollback transaction (`engine-recovery.json`).
//!
//! Phases (Spec 003 design.md §4.2.1):
//! 1. `quiescing`: stop stack (`-t 60`), inventory & back up named volumes, checkpoint old engine.
//!    Failure here restarts original stack and removes journal without replacing engine.
//! 2. `replacing`: replace managed engine asset, restore volumes, start stack & verify health.
//!    Failure here attempts automatic restore; if automatic restore fails, `engine-recovery.json`
//!    persists and blocks all mutating commands until `botseat engine rollback --yes` succeeds.

use chrono::Utc;
use uuid::Uuid;

use crate::compose::ComposeProject;
use crate::config::atomic::ensure_dir_0700;
use crate::config::env::read_env_file;
use crate::config::manifest::{
    EngineKind, EngineRecoveryLog, EngineRecoveryPhase, InstallationManifest,
};
use crate::config::paths::InstallationPaths;
use crate::engine::managed::{ManagedLimaEngine, to_wsl_guest_path};
use crate::engine::{EngineProvider, provider_for_kind_with_port};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

fn configured_api_port(paths: &InstallationPaths) -> u16 {
    read_env_file(&paths.env_file())
        .ok()
        .and_then(|env| {
            env.get("BOTSEAT_API_PORT")
                .and_then(|s| s.parse::<u16>().ok())
        })
        .unwrap_or(8787)
}

fn container_mount_path(provider: &dyn EngineProvider, host_path: &std::path::Path) -> String {
    let raw = host_path.display().to_string();
    if provider.kind() == EngineKind::ManagedWsl {
        to_wsl_guest_path(&raw)
    } else {
        raw
    }
}

/// Execute a managed engine upgrade with two-phase recovery journaling.
pub fn upgrade_managed_engine(
    paths: &InstallationPaths,
    manifest: &mut InstallationManifest,
    target_version: &str,
    yes: bool,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    if !manifest.engine.kind.is_managed() {
        return Err(CliError::invalid_input(
            "`botseat engine upgrade` is only supported for managed engines (Lima / WSL2).",
        ));
    }
    if !yes {
        return Err(CliError::invalid_input(
            "`botseat engine upgrade` requires `--yes` to proceed.",
        ));
    }
    let api_port = configured_api_port(paths);
    let provider = provider_for_kind_with_port(manifest.engine.kind, paths, api_port);
    let project = ComposeProject::from_installation(paths, manifest);
    let from_version = manifest
        .engine
        .asset_version
        .clone()
        .or_else(|| manifest.engine.version.clone())
        .unwrap_or_else(|| "unknown".to_owned());

    let backup_dir_name = format!("engine-backup-{}", &Uuid::new_v4().to_string()[..8]);
    ensure_dir_0700(&paths.backups_dir())?;
    let backup_dir = paths.backups_dir().join(&backup_dir_name);
    ensure_dir_0700(&backup_dir)?;

    // Prepare phase: inventory project volumes before entering quiescing journal.
    let volumes =
        list_project_volumes(provider.as_ref(), runner, manifest.effective_project_name())?;

    let mut journal = EngineRecoveryLog {
        schema_version: 1,
        phase: EngineRecoveryPhase::Quiescing,
        engine_kind: manifest.engine.kind,
        from_version: from_version.clone(),
        target_version: target_version.to_owned(),
        backup_dir: backup_dir.display().to_string(),
        volumes: volumes.clone(),
        started_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
        last_error: None,
    };
    journal.write(&paths.engine_recovery_file())?;

    // Phase 1: Quiescing — stop stack, export volumes, checkpoint engine.
    let quiesce_res: CliResult<()> = (|| {
        let stop_out = project.stop(provider.as_ref(), runner, 60)?;
        if !stop_out.success() {
            return Err(CliError::unknown(format!(
                "Failed to stop stack during quiescing: {}",
                stop_out.stderr.trim()
            )));
        }
        backup_volumes(provider.as_ref(), runner, &volumes, &backup_dir)?;
        checkpoint_engine(manifest.engine.kind, paths, &backup_dir, runner)?;
        Ok(())
    })();

    if let Err(err) = quiesce_res {
        // Quiescing failed before engine replacement: restart original stack and remove journal.
        let _ = project.up(provider.as_ref(), runner);
        let _ = std::fs::remove_file(paths.engine_recovery_file());
        return Err(err);
    }

    // Phase 2: Replacing — persist `replacing` journal, swap engine, restore volumes, start stack.
    journal.phase = EngineRecoveryPhase::Replacing;
    journal.updated_at = Utc::now().to_rfc3339();
    journal.write(&paths.engine_recovery_file())?;

    let replace_res: CliResult<()> = (|| {
        replace_engine_asset(
            manifest.engine.kind,
            paths,
            target_version,
            api_port,
            &backup_dir,
            runner,
        )?;
        provider.ensure_ready(runner)?;
        restore_volumes(provider.as_ref(), runner, &volumes, &backup_dir)?;
        let up_out = project.up(provider.as_ref(), runner)?;
        if !up_out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Stack failed to start after engine replacement: {}",
                    up_out.stderr.trim()
                ),
            ));
        }
        Ok(())
    })();

    match replace_res {
        Ok(()) => {
            manifest.engine.asset_version = Some(target_version.to_owned());
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&paths.manifest_file())?;
            let _ = std::fs::remove_file(paths.engine_recovery_file());
            Ok(())
        }
        Err(err) => {
            // Attempt automatic rollback first.
            let auto_rb = perform_engine_restore(paths, manifest, &journal, runner);
            match auto_rb {
                Ok(()) => {
                    let _ = std::fs::remove_file(paths.engine_recovery_file());
                    Err(CliError::unknown(format!(
                        "Managed engine upgrade failed ({err}); automatic rollback to {from_version} succeeded."
                    )))
                }
                Err(rb_err) => {
                    // Keep `engine-recovery.json` on disk to block mutating commands until manual rollback.
                    journal.last_error = Some(format!("upgrade: {err}; auto-rollback: {rb_err}"));
                    journal.updated_at = Utc::now().to_rfc3339();
                    let _ = journal.write(&paths.engine_recovery_file());
                    Err(CliError::new(
                        DeployErrorCode::EngineRecoveryPending,
                        format!(
                            "Managed engine upgrade failed ({err}) and automatic rollback also failed ({rb_err}). Run `botseat engine rollback --yes` to recover."
                        ),
                    ))
                }
            }
        }
    }
}

/// Execute manual `botseat engine rollback --yes` when `engine-recovery.json` exists.
pub fn rollback_managed_engine(
    paths: &InstallationPaths,
    manifest: &mut InstallationManifest,
    yes: bool,
    runner: &dyn CommandRunner,
) -> CliResult<EngineRecoveryLog> {
    if !yes {
        return Err(CliError::invalid_input(
            "`botseat engine rollback` requires `--yes` to confirm restoring the previous engine.",
        ));
    }
    let Some(journal) = EngineRecoveryLog::read_optional(&paths.engine_recovery_file())? else {
        return Err(CliError::invalid_input(
            "No pending engine recovery journal (`engine-recovery.json`) found.",
        ));
    };

    perform_engine_restore(paths, manifest, &journal, runner)?;
    manifest.engine.asset_version = Some(journal.from_version.clone());
    manifest.updated_at = Utc::now().to_rfc3339();
    manifest.write(&paths.manifest_file())?;
    let _ = std::fs::remove_file(paths.engine_recovery_file());
    Ok(journal)
}

fn perform_engine_restore(
    paths: &InstallationPaths,
    manifest: &InstallationManifest,
    journal: &EngineRecoveryLog,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    let api_port = configured_api_port(paths);
    let provider = provider_for_kind_with_port(journal.engine_kind, paths, api_port);
    let project = ComposeProject::from_installation(paths, manifest);
    let backup_dir = std::path::PathBuf::from(&journal.backup_dir);

    if journal.phase == EngineRecoveryPhase::Replacing {
        restore_engine_checkpoint(journal.engine_kind, paths, &backup_dir, runner)?;
        provider.ensure_ready(runner)?;
        restore_volumes(provider.as_ref(), runner, &journal.volumes, &backup_dir)?;
    }

    let up_out = project.up(provider.as_ref(), runner)?;
    if !up_out.success() {
        return Err(CliError::new(
            DeployErrorCode::StackStartFailed,
            format!(
                "Failed to restart stack during engine rollback: {}",
                up_out.stderr.trim()
            ),
        ));
    }
    Ok(())
}

fn list_project_volumes(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    project_name: &str,
) -> CliResult<Vec<String>> {
    let out = provider.run_docker(
        runner,
        &[
            "volume".to_owned(),
            "ls".to_owned(),
            "--filter".to_owned(),
            format!("label=com.docker.compose.project={project_name}"),
            "--format".to_owned(),
            "{{.Name}}".to_owned(),
        ],
    )?;
    if !out.success() {
        return Ok(Vec::new());
    }
    Ok(out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn backup_volumes(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    volumes: &[String],
    backup_dir: &std::path::Path,
) -> CliResult<()> {
    let guest_backup_dir = container_mount_path(provider, backup_dir);
    for vol in volumes {
        let out = provider.run_docker(
            runner,
            &[
                "run".to_owned(),
                "--rm".to_owned(),
                "-v".to_owned(),
                format!("{vol}:/src:ro"),
                "-v".to_owned(),
                format!("{guest_backup_dir}:/dst"),
                "alpine:3".to_owned(),
                "tar".to_owned(),
                "-czf".to_owned(),
                format!("/dst/{vol}.tar.gz"),
                "-C".to_owned(),
                "/src".to_owned(),
                ".".to_owned(),
            ],
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to back up volume `{vol}`: {}",
                out.stderr.trim()
            )));
        }
    }
    Ok(())
}

fn restore_volumes(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    volumes: &[String],
    backup_dir: &std::path::Path,
) -> CliResult<()> {
    let guest_backup_dir = container_mount_path(provider, backup_dir);
    for vol in volumes {
        let out = provider.run_docker(
            runner,
            &[
                "run".to_owned(),
                "--rm".to_owned(),
                "-v".to_owned(),
                format!("{vol}:/dst"),
                "-v".to_owned(),
                format!("{guest_backup_dir}:/src:ro"),
                "alpine:3".to_owned(),
                "tar".to_owned(),
                "-xzf".to_owned(),
                format!("/src/{vol}.tar.gz"),
                "-C".to_owned(),
                "/dst".to_owned(),
            ],
        )?;
        if !out.success() {
            return Err(CliError::unknown(format!(
                "Failed to restore volume `{vol}`: {}",
                out.stderr.trim()
            )));
        }
    }
    Ok(())
}

fn lima_cmd(paths: &InstallationPaths, runner: &dyn CommandRunner, args: &[&str]) -> CommandSpec {
    let private = paths.lima_executable();
    let prog = if private.is_file() || runner.supports_detached_worker() {
        private.display().to_string()
    } else {
        "limactl".to_owned()
    };
    let mut spec = CommandSpec::new(prog).args(args.iter().copied());
    if private.is_file() || runner.supports_detached_worker() {
        spec = spec.env("LIMA_HOME", paths.lima_home_dir().display().to_string());
    }
    spec.env_remove("DOCKER_HOST").env_remove("DOCKER_CONTEXT")
}

/// Checkpoint managed engine configuration/rootfs without using `limactl snapshot`
/// (macOS Apple `vz` driver does not support Lima snapshots; volumes are archived separately).
fn checkpoint_engine(
    kind: EngineKind,
    paths: &InstallationPaths,
    backup_dir: &std::path::Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let cfg_out = runner.run(
                &lima_cmd(paths, runner, &["list", "--json", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(15))),
            )?;
            let meta_path = backup_dir.join("lima-checkpoint.json");
            crate::config::atomic::write_atomic_0600(&meta_path, cfg_out.stdout.as_bytes())?;
            let tpl_backup = backup_dir.join("lima-prev-template.yaml");
            let private_yaml = paths.lima_instance_dir("botseat-lima").join("lima.yaml");
            let legacy_yaml = std::env::var("HOME")
                .ok()
                .map(|h| std::path::PathBuf::from(h).join(".lima/botseat-lima/lima.yaml"));
            let src_opt = if private_yaml.is_file() {
                Some(private_yaml)
            } else {
                legacy_yaml.filter(|p| p.is_file())
            };
            if let Some(src) = src_opt
                && let Ok(bytes) = std::fs::read(&src)
            {
                let _ = crate::config::atomic::write_atomic_0600(&tpl_backup, &bytes);
            } else {
                let _ = crate::config::atomic::write_atomic_0600(
                    &tpl_backup,
                    crate::engine::managed::default_lima_vz_template().as_bytes(),
                );
            }
            let stop_out = runner.run(
                &lima_cmd(paths, runner, &["stop", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            )?;
            if !stop_out.success() {
                return Err(CliError::unknown(format!(
                    "Failed to stop Lima VM during checkpoint: {}",
                    stop_out.stderr.trim()
                )));
            }
            Ok(())
        }
        EngineKind::ManagedWsl => {
            let out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args([
                        "--export",
                        "botseat-engine",
                        &backup_dir.join("botseat-engine.tar").display().to_string(),
                    ])
                    .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            if !out.success() {
                return Err(CliError::unknown(format!(
                    "WSL2 engine checkpoint export failed: {}",
                    out.stderr.trim()
                )));
            }
            Ok(())
        }
        EngineKind::External | EngineKind::Native => Ok(()),
    }
}

fn replace_engine_asset(
    kind: EngineKind,
    paths: &InstallationPaths,
    target_version: &str,
    api_port: u16,
    backup_dir: &std::path::Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let _ = runner.run(
                &lima_cmd(paths, runner, &["delete", "--force", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
            let (cfg_path, cleanup_temp) = if runner.supports_detached_worker() {
                let lima = ManagedLimaEngine::new(paths.clone()).with_api_port(api_port);
                lima.extract_and_verify_runtime_replace(runner, backup_dir)?;
                (lima.write_lima_vz_config()?, false)
            } else {
                let tpl_path = std::env::temp_dir()
                    .join(format!("botseat-lima-upgrade-{target_version}.yaml"));
                let tpl = format!(
                    "# BotSeat Managed Engine {target_version}\n{}",
                    crate::engine::managed::default_lima_vz_template()
                );
                let _ = std::fs::write(&tpl_path, tpl);
                (tpl_path, true)
            };
            let cfg_str = cfg_path.display().to_string();
            let out = runner.run(
                &lima_cmd(
                    paths,
                    runner,
                    &["create", "--tty=false", "--name", "botseat-lima", &cfg_str],
                )
                .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            if cleanup_temp {
                let _ = std::fs::remove_file(&cfg_path);
            }
            if !out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!("Managed Lima VM replacement failed: {}", out.stderr.trim()),
                ));
            }
            Ok(())
        }
        EngineKind::ManagedWsl => {
            let _ = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args(["--terminate", "botseat-engine"])
                    .timeout(Some(std::time::Duration::from_secs(30))),
            );
            let _ = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args(["--unregister", "botseat-engine"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
            let install_root = paths.wsl_data_dir();
            let _ = ensure_dir_0700(&install_root);
            let rootfs_archive = crate::engine::managed::ManagedWslEngine::new(paths.clone())
                .resolve_rootfs_archive();
            let out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args([
                        "--import",
                        "botseat-engine",
                        &install_root.display().to_string(),
                        &rootfs_archive.display().to_string(),
                        "--version",
                        "2",
                    ])
                    .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            if !out.success() {
                return Err(CliError::new(
                    DeployErrorCode::EngineStartFailed,
                    format!("WSL2 engine replacement failed: {}", out.stderr.trim()),
                ));
            }
            Ok(())
        }
        EngineKind::External | EngineKind::Native => Ok(()),
    }
}

fn restore_engine_checkpoint(
    kind: EngineKind,
    paths: &InstallationPaths,
    backup_dir: &std::path::Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let _ = runner.run(
                &lima_cmd(paths, runner, &["delete", "--force", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
            let prev_runtime = backup_dir.join("lima-runtime-prev");
            if prev_runtime.exists() {
                let current_runtime = paths.lima_runtime_dir();
                if current_runtime.exists() {
                    let _ = std::fs::remove_dir_all(&current_runtime);
                }
                let _ = std::fs::rename(&prev_runtime, &current_runtime);
            }
            let tpl_backup = backup_dir.join("lima-prev-template.yaml");
            let tpl_arg = if tpl_backup.is_file() {
                tpl_backup.display().to_string()
            } else {
                let fallback = std::env::temp_dir().join("botseat-lima-rollback.yaml");
                let _ = std::fs::write(
                    &fallback,
                    crate::engine::managed::default_lima_vz_template(),
                );
                fallback.display().to_string()
            };
            let out = runner.run(
                &lima_cmd(
                    paths,
                    runner,
                    &["create", "--tty=false", "--name", "botseat-lima", &tpl_arg],
                )
                .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            if !out.success() {
                return Err(CliError::unknown(format!(
                    "Failed to recreate previous Lima VM from checkpoint: {}",
                    out.stderr.trim()
                )));
            }
            Ok(())
        }
        EngineKind::ManagedWsl => {
            let _ = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args(["--terminate", "botseat-engine"])
                    .timeout(Some(std::time::Duration::from_secs(30))),
            );
            let _ = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args(["--unregister", "botseat-engine"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
            let out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args([
                        "--import",
                        "botseat-engine",
                        &paths.wsl_data_dir().display().to_string(),
                        &backup_dir.join("botseat-engine.tar").display().to_string(),
                        "--version",
                        "2",
                    ])
                    .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            if !out.success() {
                return Err(CliError::unknown(format!(
                    "Failed to restore WSL2 engine checkpoint: {}",
                    out.stderr.trim()
                )));
            }
            Ok(())
        }
        EngineKind::External | EngineKind::Native => Ok(()),
    }
}
