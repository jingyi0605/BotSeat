//! Container engine governance commands (`FP-013`):
//! `engine status|start|stop|upgrade|rollback|remove|docker|enable-wsl`.

use crate::args::{EngineCommand, EngineSubcommand};
use crate::commands::CommandContext;
use crate::config::manifest::InstallationManifest;
use crate::engine::managed::enable_wsl_feature;
use crate::engine::upgrade::{rollback_managed_engine, upgrade_managed_engine};
use crate::engine::{provider_for_kind, resolve_engine_provider};
use crate::errors::{CliError, CliResult};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};

pub async fn run(ctx: &CommandContext, cmd: &EngineCommand) -> CliResult<String> {
    match &cmd.action {
        EngineSubcommand::Status { json, engine } => {
            let manifest = InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
            let provider =
                resolve_engine_provider(*engine, manifest.as_ref(), ctx.runner.as_ref())?;
            let det = provider.detect(ctx.runner.as_ref())?;
            if *json {
                Ok(serde_json::to_string_pretty(&det)?)
            } else {
                Ok(format!(
                    "Engine: {} | State: {} | Docker: {} | Compose: {}",
                    det.kind.as_str(),
                    det.state.as_str(),
                    det.docker_version.as_deref().unwrap_or("-"),
                    det.compose_version.as_deref().unwrap_or("-")
                ))
            }
        }
        EngineSubcommand::Start => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            if !manifest.engine.kind.is_managed() {
                return Err(CliError::invalid_input(
                    "`botseat engine start` is only supported for managed engines (Lima / WSL2).",
                ));
            }
            let provider = provider_for_kind(manifest.engine.kind);
            let det = provider.ensure_ready(ctx.runner.as_ref())?;
            Ok(format!(
                "Managed engine `{}` is {}.",
                det.kind.as_str(),
                det.state.as_str()
            ))
        }
        EngineSubcommand::Stop => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            let provider = provider_for_kind(manifest.engine.kind);
            provider.stop(ctx.runner.as_ref())?;
            Ok(format!(
                "Managed engine `{}` stopped.",
                manifest.engine.kind.as_str()
            ))
        }
        EngineSubcommand::Upgrade { version, yes } => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "engine-upgrade")?;
            let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            upgrade_managed_engine(
                &ctx.paths,
                &mut manifest,
                version,
                *yes,
                ctx.runner.as_ref(),
            )?;
            Ok(format!("Managed engine upgraded to version {version}."))
        }
        EngineSubcommand::Rollback { yes } => {
            let _lock = OperationLockGuard::acquire(&ctx.paths, "engine-rollback")?;
            let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            let journal =
                rollback_managed_engine(&ctx.paths, &mut manifest, *yes, ctx.runner.as_ref())?;
            Ok(format!(
                "Managed engine rolled back from {} to {}.",
                journal.target_version, journal.from_version
            ))
        }
        EngineSubcommand::Remove { purge_data } => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "engine-remove")?;
            let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            if !manifest.engine.kind.is_managed() {
                return Err(CliError::invalid_input(
                    "`botseat engine remove` is only supported for managed engines.",
                ));
            }
            if manifest.uninstalled_at.is_none() {
                return Err(CliError::invalid_input(
                    "Refusing to remove managed engine while BotSeat is still installed. Run `botseat uninstall` first.",
                ));
            }
            if !*purge_data {
                return Err(CliError::invalid_input(
                    "`botseat engine remove` requires `--purge-data` to confirm deleting the managed engine VM/distro.",
                ));
            }
            let provider = provider_for_kind(manifest.engine.kind);
            provider.remove(ctx.runner.as_ref(), true)?;
            Ok(format!(
                "Managed engine `{}` removed.",
                manifest.engine.kind.as_str()
            ))
        }
        EngineSubcommand::Docker { args } => {
            if args.is_empty() {
                return Err(CliError::invalid_input(
                    "Provide docker arguments after `--`, e.g. `botseat engine docker -- ps`.",
                ));
            }
            let manifest = InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
            let provider = resolve_engine_provider(
                crate::args::EngineSelector::Auto,
                manifest.as_ref(),
                ctx.runner.as_ref(),
            )?;
            let mut forwarded = args.clone();
            // When first arg is `compose`, automatically inject installation project & `.env` args.
            if forwarded.first().map(String::as_str) == Some("compose")
                && let Some(m) = &manifest
            {
                let rest = forwarded.split_off(1);
                let mut compose_args = vec![
                    "compose".to_owned(),
                    "--project-name".to_owned(),
                    m.effective_project_name().to_owned(),
                ];
                if ctx.paths.env_file().is_file() {
                    compose_args.push("--env-file".to_owned());
                    compose_args.push(ctx.paths.env_file().display().to_string());
                }
                if ctx.paths.compose_file().is_file() {
                    compose_args.push("-f".to_owned());
                    compose_args.push(ctx.paths.compose_file().display().to_string());
                }
                compose_args.extend(rest);
                forwarded = compose_args;
            }
            // P1-9: Use native inherited stdio (zero UTF-8 lossy decoding, forwards stdin, no timeout).
            let spec = provider
                .docker_command(&forwarded)
                .env_remove("DOCKER_HOST")
                .env_remove("DOCKER_CONTEXT")
                .timeout(None);
            let status_code = ctx.runner.run_inherit(&spec)?;
            if status_code != 0 {
                return Err(CliError::unknown(format!(
                    "`botseat engine docker` exited with status {status_code}"
                )));
            }
            Ok(String::new())
        }
        EngineSubcommand::EnableWsl { yes } => {
            let state = enable_wsl_feature(&ctx.paths, ctx.runner.as_ref(), *yes)?;
            Ok(serde_json::to_string_pretty(&state)?)
        }
    }
}
