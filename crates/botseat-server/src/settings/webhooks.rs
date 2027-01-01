//! Shared callback base URL for scheduled tasks and plugins.

use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::SettingsNamespace;
use botseat_db::IdentityRepo;
use botseat_plugins::url_guard::validate_self_hosted_endpoint;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const SETTINGS: SettingsNamespace = SettingsNamespace::AutomationWebhookSettings;

async fn load(state: &AppState) -> ApiResult<Value> {
    Ok(IdentityRepo::new(state.pool.clone())
        .get_setting(SETTINGS)
        .await?
        .map(|s| s.value)
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({})))
}

fn address(raw: &str) -> Option<&str> {
    let trimmed = raw.trim().trim_end_matches('/');
    (!trimmed.is_empty()).then_some(trimmed)
}

fn configured(settings: &Value) -> Option<&str> {
    ["publicUrl", "pluginWebhookBaseUrl"]
        .into_iter()
        .find_map(|key| settings[key].as_str().and_then(address))
}

fn effective(state: &AppState, public: Option<&str>) -> (String, &'static str) {
    if let Some(url) = public {
        return (url.to_owned(), "settings");
    }
    if let Ok(raw) = std::env::var("BOTSEAT_PUBLIC_URL")
        && let Some(url) = address(&raw)
    {
        return (url.to_owned(), "environment");
    }
    (
        format!("http://{}:{}", state.config.host, state.config.port),
        "server",
    )
}

pub async fn resolve_public_webhook_base_url(state: &AppState) -> ApiResult<String> {
    let settings = load(state).await?;
    let (url, _) = effective(state, configured(&settings));
    Ok(url)
}

/// Returns the persisted DB webhook base URL (`pluginWebhookBaseUrl` or `publicUrl`),
/// ignoring environment/bind fallbacks so LAN pairing can still auto-detect a routable IP
/// when `BOTSEAT_PUBLIC_URL` points to loopback.
pub async fn resolve_saved_plugin_webhook_base_url(state: &AppState) -> ApiResult<Option<String>> {
    let settings = load(state).await?;
    Ok(settings["pluginWebhookBaseUrl"]
        .as_str()
        .and_then(address)
        .or_else(|| configured(&settings))
        .map(str::to_owned))
}

/// Returns the explicitly configured webhook base URL (from Server settings or `BOTSEAT_PUBLIC_URL`),
/// or `None` when only the default local bind address is available.
pub async fn resolve_configured_plugin_webhook_base_url(
    state: &AppState,
) -> ApiResult<Option<String>> {
    let settings = load(state).await?;
    if let Some(plugin) = settings["pluginWebhookBaseUrl"].as_str().and_then(address) {
        return Ok(Some(plugin.to_owned()));
    }
    let (url, source) = effective(state, configured(&settings));
    if source == "server" {
        Ok(None)
    } else {
        Ok(Some(url))
    }
}

fn view(state: &AppState, settings: &Value) -> Json<Value> {
    let public = configured(settings);
    let (url, source) = effective(state, public);
    // Keep distinct legacy URLs until the user saves. A bind address isn't a configured callback.
    let shared = (source != "server").then_some(url.as_str());
    let plugin = settings["pluginWebhookBaseUrl"]
        .as_str()
        .and_then(address)
        .or(shared);
    Json(json!({
        "publicUrl": public,
        "effectivePublicUrl": url,
        "pluginWebhookBaseUrl": plugin,
        "source": source,
        "valid": shared.is_none_or(|raw| normalize(raw).is_ok()),
    }))
}

pub async fn get(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(view(&state, &load(&state).await?))
}

#[derive(Deserialize)]
pub struct WebhookRequest {
    #[serde(rename = "publicUrl", alias = "pluginWebhookBaseUrl")]
    public_url: Option<String>,
}

fn normalize(raw: &str) -> ApiResult<String> {
    let url = validate_self_hosted_endpoint(raw, true)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ApiError::bad_request(
            "invalid_public_url",
            "The webhook base URL cannot include a query or fragment",
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

impl WebhookRequest {
    fn normalized(&self) -> ApiResult<Option<String>> {
        self.public_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize)
            .transpose()
    }
}

pub async fn save(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(request): Json<WebhookRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    let url = request.normalized()?;
    let mut settings = load(&state).await?;
    settings["publicUrl"] = json!(url);
    if let Some(fields) = settings.as_object_mut() {
        fields.remove("pluginWebhookBaseUrl");
    }
    IdentityRepo::new(state.pool.clone())
        .upsert_setting(SETTINGS, &settings)
        .await?;
    Ok(view(&state, &settings))
}

/// Perform a real lightweight HTTP probe against the effective public webhook URL (`P1-7`).
/// Never hardcodes `reachable: true`.
pub async fn check(
    State(state): State<AppState>,
    draft: Option<Json<WebhookRequest>>,
) -> ApiResult<Json<Value>> {
    let draft_url = match draft {
        Some(Json(request)) => request.normalized()?,
        None => None,
    };
    let effective = match draft_url {
        Some(url) => url,
        None => resolve_public_webhook_base_url(&state).await?,
    };
    let is_https = effective.starts_with("https://");
    let probe_url = format!("{effective}/api/health");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| {
            ApiError::custom(
                StatusCode::INTERNAL_SERVER_ERROR,
                "http_client_error",
                format!("HTTP client error: {e}"),
                false,
            )
        })?;

    match client.head(&probe_url).send().await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let reachable = resp.status().is_success() || resp.status().is_redirection();
            Ok(Json(json!({
                "effectivePublicUrl": effective,
                "https": is_https,
                "reachable": reachable,
                "statusCode": code,
            })))
        }
        Err(err) => Ok(Json(json!({
            "effectivePublicUrl": effective,
            "https": is_https,
            "reachable": false,
            "error": err.to_string(),
        }))),
    }
}
