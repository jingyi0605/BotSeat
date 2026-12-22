//! Personal inference provider management (`FP-012`):
//! `provider list|login|logout|add|remove`.
//! Enterprise space is Fail-Closed blocked (`enterprise_model_managed_by_hub`, exit 2).
//! Deleting the currently active provider is strictly forbidden.

use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use crate::args::{ProviderAuthMode, ProviderCommand, ProviderSubcommand};
use crate::commands::CommandContext;
use crate::config::env::read_env_file;
use crate::control_api::ControlApiClient;
use crate::errors::{CliError, CliResult};
use crate::guards::enterprise::enforce_personal_model_access;

pub async fn run(ctx: &CommandContext, cmd: &ProviderCommand) -> CliResult<String> {
    // Enterprise Fail-Closed guard BEFORE touching control plane or credentials.
    enforce_personal_model_access(&ctx.paths, &ctx.env)?;

    let client = build_control_client(ctx)?;

    match &cmd.action {
        ProviderSubcommand::List => {
            let val = client
                .request_json(Method::GET, "/api/v0/internal/inference/providers", None)
                .await?;
            Ok(serde_json::to_string_pretty(&val)?)
        }
        ProviderSubcommand::Login { provider_id, auth } => {
            let pid = provider_id.clone().unwrap_or_else(|| "default".to_owned());
            let mode = match auth.unwrap_or(ProviderAuthMode::ApiKey) {
                ProviderAuthMode::Oauth => "oauth",
                ProviderAuthMode::ApiKey => "api-key",
            };
            let body = if mode == "api-key" {
                let raw = ctx.read_stdin_bounded(4096, Duration::from_secs(5))?;
                let key = String::from_utf8_lossy(&raw).trim().to_owned();
                if key.is_empty() {
                    return Err(CliError::invalid_input(
                        "API key must be provided via stdin (never via command-line arguments).",
                    ));
                }
                serde_json::json!({
                    "providerId": pid,
                    "authMode": mode,
                    "apiKey": key,
                })
            } else {
                serde_json::json!({
                    "providerId": pid,
                    "authMode": mode,
                })
            };
            let resp = client
                .request_json(
                    Method::POST,
                    "/api/v0/internal/inference/providers/login",
                    Some(&body),
                )
                .await?;
            Ok(serde_json::to_string_pretty(&resp)?)
        }
        ProviderSubcommand::Logout { provider_id } => {
            let body = serde_json::json!({
                "providerId": provider_id,
            });
            let resp = client
                .request_json(
                    Method::POST,
                    "/api/v0/internal/inference/providers/logout",
                    Some(&body),
                )
                .await?;
            Ok(serde_json::to_string_pretty(&resp)?)
        }
        ProviderSubcommand::Add {
            provider_id,
            name,
            base_url,
            api,
            model,
            context_window,
            max_tokens,
            reasoning,
            no_auth,
        } => {
            let parsed_url = url::Url::parse(base_url).map_err(|e| {
                CliError::invalid_input(format!("Invalid --base-url `{base_url}`: {e}"))
            })?;
            if !matches!(parsed_url.scheme(), "http" | "https") {
                return Err(CliError::invalid_input(
                    "--base-url must use http:// or https://",
                ));
            }
            let body = serde_json::json!({
                "id": provider_id,
                "name": name,
                "baseUrl": base_url,
                "api": api.as_str(),
                "defaultModel": model,
                "contextWindow": context_window,
                "maxTokens": max_tokens,
                "reasoning": reasoning,
                "noAuth": no_auth,
            });
            let resp = client
                .request_json(
                    Method::POST,
                    "/api/v0/internal/inference/providers",
                    Some(&body),
                )
                .await?;
            Ok(serde_json::to_string_pretty(&resp)?)
        }
        ProviderSubcommand::Remove { provider_id } => {
            // Query current providers first and strictly forbid deleting the active provider.
            let list = client
                .request_json(Method::GET, "/api/v0/internal/inference/providers", None)
                .await?;
            let active_id = list
                .get("activeProviderId")
                .or_else(|| list.get("active_provider_id"))
                .and_then(Value::as_str);
            let is_active_entry =
                list.get("providers")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|p| {
                            p.get("id").and_then(Value::as_str) == Some(provider_id.as_str())
                                && p.get("active").and_then(Value::as_bool) == Some(true)
                        })
                    });
            if active_id == Some(provider_id.as_str()) || is_active_entry {
                return Err(CliError::invalid_input(format!(
                    "Cannot remove currently active provider `{provider_id}`. Switch to another model/provider first with `botseat model use`."
                )));
            }

            let path = format!("/api/v0/internal/inference/providers/{provider_id}");
            let resp = client.request_json(Method::DELETE, &path, None).await?;
            Ok(serde_json::to_string_pretty(&resp)?)
        }
    }
}

pub(crate) fn build_control_client(ctx: &CommandContext) -> CliResult<ControlApiClient> {
    let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let token = file_env
        .get("BOTSEAT_CONTROL_TOKEN")
        .cloned()
        .unwrap_or_default();
    match &ctx.control_base_url_override {
        Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(15)),
        None => ControlApiClient::new(api_port, token, Duration::from_secs(15)),
    }
}
