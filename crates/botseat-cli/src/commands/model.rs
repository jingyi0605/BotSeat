//! Model management & read-only personal token usage (`FP-012`):
//! - `model`, `model list`, `model use`: Fail-Closed blocked in enterprise spaces (`enterprise_model_managed_by_hub`, exit 2)
//! - `model usage [--json]`: ALWAYS allowed in personal AND enterprise spaces with strict 8-field whitelist.

use reqwest::Method;
use serde_json::Value;

use crate::args::{ModelCommand, ModelSubcommand};
use crate::commands::CommandContext;
use crate::commands::provider::build_control_client;
use crate::config::env::{SpaceEnvResolver, read_env_file};
use crate::errors::{CliError, CliResult};
use crate::guards::enterprise::enforce_personal_model_access;

pub async fn run(ctx: &CommandContext, cmd: &ModelCommand) -> CliResult<String> {
    match &cmd.action {
        Some(ModelSubcommand::Usage { json }) => {
            // Read-only personal token usage is ALWAYS allowed in both Personal and Enterprise spaces.
            let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
            let space_mode = if SpaceEnvResolver::is_enterprise_active(&ctx.env, &file_env) {
                "enterprise"
            } else {
                "personal"
            };
            let client = build_control_client(ctx)?;
            let usage = client.token_usage_whitelist(space_mode).await?;
            if *json {
                Ok(serde_json::to_string_pretty(&usage)?)
            } else {
                Ok(format!(
                    "Space: {} ({})\nStatus: {}\nTotal Tokens: {} (input: {}, output: {})\nWindow: {}\nUpdated: {}",
                    usage.space_mode,
                    usage.space_id.as_deref().unwrap_or("-"),
                    usage.status,
                    usage.total_tokens,
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.window_label.as_deref().unwrap_or("-"),
                    usage.updated_at.as_deref().unwrap_or("-")
                ))
            }
        }
        None => {
            enforce_personal_model_access(&ctx.paths, &ctx.env)?;
            if !ctx.is_tty {
                return Err(CliError::invalid_input(
                    "`botseat model` interactive editor requires a TTY terminal. Use `botseat model list` or `botseat model use` in non-interactive shells.",
                ));
            }
            let client = build_control_client(ctx)?;
            let val = client
                .request_json(Method::GET, "/api/v0/internal/inference/models", None)
                .await?;
            Ok(serde_json::to_string_pretty(&val)?)
        }
        Some(ModelSubcommand::List { provider_id }) => {
            enforce_personal_model_access(&ctx.paths, &ctx.env)?;
            let client = build_control_client(ctx)?;
            let path = match provider_id {
                Some(pid) => format!("/api/v0/internal/inference/models?providerId={pid}"),
                None => "/api/v0/internal/inference/models".to_owned(),
            };
            let val = client.request_json(Method::GET, &path, None).await?;
            Ok(serde_json::to_string_pretty(&val)?)
        }
        Some(ModelSubcommand::Use {
            provider_id,
            model_id,
            thinking,
        }) => {
            enforce_personal_model_access(&ctx.paths, &ctx.env)?;
            let client = build_control_client(ctx)?;

            // Validate model & thinking level support against catalog if catalog returns entries.
            let catalog = client
                .request_json(
                    Method::GET,
                    &format!("/api/v0/internal/inference/models?providerId={provider_id}"),
                    None,
                )
                .await?;
            if let Some(models) = catalog.get("models").and_then(Value::as_array) {
                let matched = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id.as_str()));
                let Some(entry) = matched else {
                    return Err(CliError::invalid_input(format!(
                        "Model `{model_id}` was not found under provider `{provider_id}`."
                    )));
                };
                if let Some(level) = thinking
                    && let Some(levels) = entry.get("thinkingLevels").and_then(Value::as_array)
                {
                    let supported = levels
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|s| s == level.as_str());
                    if !supported {
                        return Err(CliError::invalid_input(format!(
                            "Model `{provider_id}/{model_id}` does not support thinking level `{}`.",
                            level.as_str()
                        )));
                    }
                }
            }

            let body = serde_json::json!({
                "providerId": provider_id,
                "modelId": model_id,
                "thinking": thinking.map(|t| t.as_str()),
            });
            let resp = client
                .request_json(
                    Method::PUT,
                    "/api/v0/internal/inference/default-model",
                    Some(&body),
                )
                .await?;
            Ok(serde_json::to_string_pretty(&resp)?)
        }
    }
}
