//! Owner account credential update (`botseat account update`, `FP-012`).
//! Passes credentials strictly via `worker` stdin (`owner-credentials`), never argv,
//! updates `installation.json.ownerUsername`, and revokes all client sessions.

use std::time::Duration;

use chrono::Utc;

use crate::args::{AccountCommand, AccountSubcommand};
use crate::commands::CommandContext;
use crate::compose::ComposeProject;
use crate::config::env::read_env_file;
use crate::config::manifest::InstallationManifest;
use crate::engine::{native::run_native_owner_credentials, provider_for_kind};
use crate::errors::{CliError, CliResult};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::redaction::SensitiveRedactor;

pub async fn run(ctx: &CommandContext, cmd: &AccountCommand) -> CliResult<String> {
    match &cmd.action {
        AccountSubcommand::Update { username, password } => {
            if username.is_none() && !*password {
                return Err(CliError::invalid_input(
                    "Specify `--username <name>` and/or `--password` to update owner credentials.",
                ));
            }
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "account-update")?;

            let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
            let new_password = if *password {
                let raw = ctx.read_stdin_bounded(4096, Duration::from_secs(10))?;
                let pw = String::from_utf8_lossy(&raw).trim().to_owned();
                if pw.len() < 8 {
                    return Err(CliError::invalid_input(
                        "New password must be at least 8 characters.",
                    )
                    .with_field("password"));
                }
                Some(pw)
            } else {
                None
            };

            let mut redactor = SensitiveRedactor::new();
            if let Some(pw) = &new_password {
                redactor.register_secret(pw);
            }

            let effective_username = username
                .clone()
                .or_else(|| manifest.owner_username.clone())
                .ok_or_else(|| CliError::invalid_input("Owner username is required."))?;

            let stdin_payload = serde_json::json!({
                "operation": "update",
                "username": effective_username,
                "password": new_password,
            });

            let out = if manifest.engine.kind.is_native() {
                let file_env = read_env_file(&ctx.paths.env_file())?;
                run_native_owner_credentials(
                    &ctx.paths,
                    &file_env,
                    &ctx.env,
                    serde_json::to_vec(&stdin_payload)?,
                    ctx.runner.as_ref(),
                )?
            } else {
                let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
                let project = ComposeProject::from_installation(&ctx.paths, &manifest);
                let mut spec = provider.compose_command(
                    &ctx.paths,
                    manifest.effective_project_name(),
                    &project.compose_files(),
                    &[
                        "exec".to_owned(),
                        "--no-TTY".to_owned(),
                        "worker".to_owned(),
                        "botseat-daemon".to_owned(),
                        "owner-credentials".to_owned(),
                    ],
                );
                spec.stdin = Some(serde_json::to_vec(&stdin_payload)?);
                ctx.runner.run(&spec)?
            };
            if !out.success() {
                return Err(CliError::unknown(format!(
                    "Failed to update owner credentials: {}",
                    redactor.redact(out.stderr.trim())
                )));
            }

            manifest.owner_username = Some(effective_username.clone());
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;

            Ok(format!(
                "Updated owner account `{effective_username}` and revoked all active client sessions."
            ))
        }
    }
}
