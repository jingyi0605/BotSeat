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
use crate::config::manifest::{
    EngineKind, EngineRecoveryLog, EngineRecoveryPhase, InstallationManifest,
};
use crate::config::paths::InstallationPaths;
use crate::engine::{EngineProvider, provider_for_kind};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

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
    let provider = provider_for_kind(manifest.engine.kind);
    let project = ComposeProject::from_installation(paths, manifest);
    let from_version = manifest
        .engine
        .asset_version
        .clone()
        .or_else(|| manifest.engine.version.clone())
        .unwrap_or_else(|| "unknown".to_owned());

    let backup_dir_name = format!("engine-backup-{}", &Uuid::new_v4().to_string()[..8]);
    let backup_dir = paths.root.join(&backup_dir_name);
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
        checkpoint_engine(manifest.engine.kind, &backup_dir, runner)?;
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
        replace_engine_asset(manifest.engine.kind, target_version, runner)?;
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
    let provider = provider_for_kind(journal.engine_kind);
    let project = ComposeProject::from_installation(paths, manifest);
    let backup_dir = std::path::PathBuf::from(&journal.backup_dir);

    if journal.phase == EngineRecoveryPhase::Replacing {
        restore_engine_checkpoint(journal.engine_kind, &backup_dir, runner)?;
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
    for vol in volumes {
        let out = provider.run_docker(
            runner,
            &[
                "run".to_owned(),
                "--rm".to_owned(),
                "-v".to_owned(),
                format!("{vol}:/src:ro"),
                "-v".to_owned(),
                format!("{}:/dst", backup_dir.display()),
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
    for vol in volumes {
        let out = provider.run_docker(
            runner,
            &[
                "run".to_owned(),
                "--rm".to_owned(),
                "-v".to_owned(),
                format!("{vol}:/dst"),
                "-v".to_owned(),
                format!("{}:/src:ro", backup_dir.display()),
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

/// Checkpoint managed engine configuration/rootfs without using `limactl snapshot`
/// (macOS Apple `vz` driver does not support Lima snapshots; volumes are archived separately).
fn checkpoint_engine(
    kind: EngineKind,
    backup_dir: &std::path::Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            // Persist current Lima VM template/config YAML into backup_dir and stop VM cleanly.
            let cfg_out = runner.run(
                &CommandSpec::new("limactl")
                    .args(["list", "--json", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(15))),
            )?;
            let meta_path = backup_dir.join("lima-checkpoint.json");
            crate::config::atomic::write_atomic_0600(&meta_path, cfg_out.stdout.as_bytes())?;
            let tpl_backup = backup_dir.join("lima-prev-template.yaml");
            let tpl_src = std::env::var("HOME")
                .ok()
                .map(|h| std::path::PathBuf::from(h).join(".lima/botseat-lima/lima.yaml"));
            if let Some(src) = tpl_src
                && src.is_file()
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
                &CommandSpec::new("limactl")
                    .args(["stop", "botseat-lima"])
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
        EngineKind::External => Ok(()),
    }
}

fn replace_engine_asset(
    kind: EngineKind,
    target_version: &str,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let _ = runner.run(
                &CommandSpec::new("limactl")
                    .args(["delete", "--force", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
            let tpl_path =
                std::env::temp_dir().join(format!("botseat-lima-upgrade-{target_version}.yaml"));
            let tpl = format!(
                "# BotSeat Managed Engine {target_version}\n{}",
                crate::engine::managed::default_lima_vz_template()
            );
            let _ = std::fs::write(&tpl_path, tpl);
            let out = runner.run(
                &CommandSpec::new("limactl")
                    .args([
                        "create",
                        "--tty=false",
                        "--name",
                        "botseat-lima",
                        &tpl_path.display().to_string(),
                    ])
                    .timeout(Some(std::time::Duration::from_secs(300))),
            )?;
            let _ = std::fs::remove_file(&tpl_path);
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
            let install_root = std::env::var("LOCALAPPDATA")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BotSeat")
                .join("wsl-engine");
            let rootfs_tar = install_root.join(format!("botseat-engine-{target_version}.tar"));
            let out = runner.run(
                &CommandSpec::new("wsl.exe")
                    .args([
                        "--import",
                        "botseat-engine",
                        &install_root.display().to_string(),
                        &rootfs_tar.display().to_string(),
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
        EngineKind::External => Ok(()),
    }
}

fn restore_engine_checkpoint(
    kind: EngineKind,
    backup_dir: &std::path::Path,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    match kind {
        EngineKind::ManagedLima => {
            let _ = runner.run(
                &CommandSpec::new("limactl")
                    .args(["delete", "--force", "botseat-lima"])
                    .timeout(Some(std::time::Duration::from_secs(60))),
            );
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
                &CommandSpec::new("limactl")
                    .args(["create", "--tty=false", "--name", "botseat-lima", &tpl_arg])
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
                        &backup_dir.display().to_string(),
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
        EngineKind::External => Ok(()),
    }
}
