//! OAuth 2.1 (PKCE, single-use state, strict CSP callback page, manual-auth),
//! Device Link QR pairing state machine (fixed sessionExpiresAt + monotonic challengeGeneration),
//! and two-stage `prepare`/`execute` plugin file transfers (`FP-073`, Requirement 4.4–4.6).

use axum::Json;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use base64::Engine as _;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::PluginConnectionStatus;
use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_db::{EventLogRepo, Spec010PluginRepo};
use botseat_plugins::connectors::find_builtin_manifest;
use botseat_plugins::host_gate::filter_bot_visible_tools;
use botseat_plugins::manifest::{
    ConnectorAuth, ConnectorTransport, PluginConnectorDef, PluginManifest, sha256_hex_bytes,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpTransport, parse_mcp_call_json_content,
};
use botseat_plugins::mcp_oauth::{CachedDynamicClient, discover_and_register_mcp_oauth};
use botseat_plugins::redactor::redact_text;
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::{
    OAuthCallbackMode, PendingOAuthState, PreparedFileTransfer, ensure_connection_owner,
};
use crate::state::AppState;

/// Hard QR code PNG Data URL limit: 70 KB (Requirement 4.4).
pub const MAX_QR_DATA_URL_BYTES: usize = 70 * 1024;

/// Fixed loopback redirect URI used when `oauthCallbackMode = manual` (user copies address bar).
pub const MANUAL_OAUTH_REDIRECT: &str = "http://127.0.0.1:42813/callback";

/// Desktop deep-link OAuth callback URI (`Spec 012` task 5.3).
pub const DESKTOP_DEEP_LINK_OAUTH_REDIRECT: &str = "botseat://app/v1/oauth/callback";

// -----------------------------------------------------------------------------
// OAuth 2.1 + Desktop Callback Mode + Strict CSP Callback Page + Manual Auth
// -----------------------------------------------------------------------------

pub fn configured_oauth_callback_mode(config: &Value) -> &'static str {
    match config
        .get("oauthCallbackMode")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some("desktop") => "desktop",
        Some("server") => "server",
        Some("manual") => "manual",
        _ => "auto",
    }
}

pub fn resolve_oauth_callback_mode(public_url: Option<&str>, config: &Value) -> OAuthCallbackMode {
    match configured_oauth_callback_mode(config) {
        "desktop" => OAuthCallbackMode::Desktop,
        "server" => OAuthCallbackMode::Server,
        "manual" => OAuthCallbackMode::Manual,
        _ => {
            if public_url
                .and_then(|u| Url::parse(u.trim()).ok())
                .is_some_and(|u| u.scheme() == "https")
            {
                OAuthCallbackMode::Server
            } else {
                OAuthCallbackMode::Manual
            }
        }
    }
}

pub fn configured_oauth_loopback_port(config: &Value) -> u16 {
    match config.get("oauthLoopbackPort").and_then(Value::as_u64) {
        Some(0) => 0,
        Some(p) if (1024..=65535).contains(&p) => p as u16,
        _ => 0,
    }
}

pub fn validate_oauth_callback_mode_setting(raw: &str) -> ApiResult<&'static str> {
    match raw.trim() {
        "auto" => Ok("auto"),
        "desktop" => Ok("desktop"),
        "server" => Ok("server"),
        "manual" => Ok("manual"),
        _ => Err(ApiError::bad_request(
            "plugin_oauth_callback_mode_invalid",
            "oauthCallbackMode must be one of: auto, desktop, server, manual",
        )),
    }
}

pub fn validate_oauth_loopback_port(port: u16) -> ApiResult<u16> {
    if port == 0 || port >= 1024 {
        Ok(port)
    } else {
        Err(ApiError::bad_request(
            "plugin_oauth_port_invalid",
            "oauthLoopbackPort must be 0 (automatic) or between 1024 and 65535",
        ))
    }
}

/// Validates that `raw` is an allowed desktop OAuth callback URI:
/// - Loopback HTTP on `127.0.0.1:<port>/callback` with explicit port `1024..=65535`, or
/// - Deep-link `botseat://app/v1/oauth/callback`.
///
/// The server never fetches this address; it is only passed as `redirect_uri` to the provider
/// and matched when the desktop client posts the authorization code back.
pub fn validate_desktop_redirect_uri(raw: &str) -> ApiResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2000 {
        return Err(invalid_desktop_redirect_error());
    }
    let parsed = Url::parse(trimmed).map_err(|_| invalid_desktop_redirect_error())?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid_desktop_redirect_error());
    }
    let is_loopback = parsed.scheme() == "http"
        && parsed.host_str() == Some("127.0.0.1")
        && parsed.port().is_some_and(|p| p >= 1024)
        && parsed.path() == "/callback"
        && parsed.as_str() == trimmed;
    let is_deep_link = parsed.scheme() == "botseat"
        && parsed.host_str() == Some("app")
        && parsed.path() == "/v1/oauth/callback"
        && parsed.as_str() == trimmed;
    if is_loopback || is_deep_link {
        Ok(parsed.to_string())
    } else {
        Err(invalid_desktop_redirect_error())
    }
}

fn invalid_desktop_redirect_error() -> ApiError {
    ApiError::bad_request(
        "plugin_oauth_redirect_invalid",
        "Use a desktop loopback callback on http://127.0.0.1:<port>/callback (port >= 1024) or botseat://app/v1/oauth/callback",
    )
}

fn constant_time_str_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOAuthRequest {
    #[serde(default)]
    pub authorization_endpoint: Option<String>,
    #[serde(default)]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default, alias = "redirectUrl")]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional client-supplied state (e.g. from Tauri loopback OAuth listener) so
    /// desktop loopback verification and server single-use state match exactly.
    #[serde(default)]
    pub state: Option<String>,
    /// Optional explicit callback mode (`auto` | `desktop` | `server` | `manual`).
    #[serde(default, alias = "callbackMode")]
    pub oauth_callback_mode: Option<String>,
    /// When true, replaces any in-progress OAuth state for this connection.
    #[serde(default)]
    pub force: bool,
    /// When true (or when the initiating request declares a mobile `X-BotSeat-Client-Type`),
    /// the HTTPS `/api/plugin-oauth/callback` landing page redirects and renders a fallback
    /// link back to `botseat://app/v1/oauth/callback?state=...&code=...`.
    #[serde(default)]
    pub mobile_handoff: bool,
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn resolve_oauth_mcp_http_endpoint(
    cfg: &Value,
    conn_def: Option<&PluginConnectorDef>,
) -> Option<String> {
    if let Some(explicit) = cfg
        .get("url")
        .or_else(|| cfg.get("values").and_then(|v| v.get("MCP_URL")))
        .or_else(|| cfg.get("values").and_then(|v| v.get("mcpUrl")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains("${"))
    {
        return Some(explicit.to_owned());
    }
    let def = conn_def?;
    if def.transport != ConnectorTransport::Http {
        return None;
    }
    def.endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains("${"))
        .map(str::to_owned)
}

/// Validate OAuth 2.1 `authorizationEndpoint`: strictly `https://` (allowing `http://` only
/// for loopback hosts during local testing) with no URL userinfo to block
/// `javascript:`/`file:`/userinfo-spoofing/downgrade attacks.
pub(crate) fn validate_oauth_authorization_endpoint(raw: &str) -> Result<Url, ApiError> {
    let url = Url::parse(raw.trim())
        .map_err(|e| ApiError::bad_request("invalid_oauth_endpoint", e.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::bad_request(
            "invalid_oauth_endpoint",
            "OAuth authorizationEndpoint must not contain URL userinfo",
        ));
    }
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "http" if is_loopback_host(&url) => Ok(url),
        _ => Err(ApiError::bad_request(
            "invalid_oauth_endpoint",
            "OAuth authorizationEndpoint must use https:// (or loopback http:// for local testing)",
        )),
    }
}

/// Validate OAuth 2.1 `redirectUri` against a strict scheme allowlist:
/// `https://`, `botseat://`, or `http://` loopback (`localhost` / `127.0.0.1` / `[::1]`),
/// rejecting any embedded URL userinfo.
pub(crate) fn validate_oauth_redirect_uri(raw: &str) -> Result<Url, ApiError> {
    let url = Url::parse(raw.trim())
        .map_err(|e| ApiError::bad_request("invalid_oauth_redirect_uri", e.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::bad_request(
            "invalid_oauth_redirect_uri",
            "OAuth redirectUri must not contain URL userinfo",
        ));
    }
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "botseat" => Ok(url),
        "http" if is_loopback_host(&url) => Ok(url),
        _ => Err(ApiError::bad_request(
            "invalid_oauth_redirect_uri",
            "OAuth redirectUri scheme must be https://, botseat://, or loopback http://",
        )),
    }
}

/// `POST /api/plugin-connections/:id/authenticate`
pub async fn start_oauth(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<StartOAuthRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state
        .plugins
        .check_policy(&auth, Some(&conn.plugin_key), PluginPolicyAction::Connect)?;

    let req_redirect = req
        .redirect_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let requested_mode = match req
        .oauth_callback_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_oauth_callback_mode_setting(raw)?),
        None => None,
    };

    let callback_mode = match requested_mode {
        Some("desktop") => OAuthCallbackMode::Desktop,
        Some("server") => OAuthCallbackMode::Server,
        Some("manual") => OAuthCallbackMode::Manual,
        Some("auto") | None => match configured_oauth_callback_mode(&conn.config) {
            "desktop" => OAuthCallbackMode::Desktop,
            "server" => OAuthCallbackMode::Server,
            "manual" => OAuthCallbackMode::Manual,
            _ => {
                if let Some(uri) = req_redirect {
                    if validate_desktop_redirect_uri(uri).is_ok() {
                        OAuthCallbackMode::Desktop
                    } else {
                        OAuthCallbackMode::Server
                    }
                } else {
                    resolve_oauth_callback_mode(state.config.public_url.as_deref(), &conn.config)
                }
            }
        },
        _ => unreachable!(),
    };

    let final_redirect_uri = match callback_mode {
        OAuthCallbackMode::Desktop => {
            let Some(uri) = req_redirect else {
                return Err(ApiError::conflict(
                    "plugin_oauth_desktop_required",
                    "Open this connection in the desktop app, or select Automatic or Server callback in connection settings.",
                ));
            };
            validate_desktop_redirect_uri(uri)?
        }
        OAuthCallbackMode::Manual => req_redirect.unwrap_or(MANUAL_OAUTH_REDIRECT).to_owned(),
        OAuthCallbackMode::Server => {
            if let Some(uri) = req_redirect {
                uri.to_owned()
            } else if let Some(pub_url) = state.config.public_url.as_deref() {
                format!(
                    "{}/api/v0/plugin-oauth/callback",
                    pub_url.trim_end_matches('/')
                )
            } else {
                return Err(ApiError::bad_request(
                    "plugin_oauth_redirect_invalid",
                    "Server OAuth callback requires redirectUri or BOTSEAT_PUBLIC_URL",
                ));
            }
        }
    };

    // Validate redirect_uri and optional custom state BEFORE any outbound discovery / DCR requests.
    validate_oauth_redirect_uri(&final_redirect_uri)?;
    let custom_oauth_state = match req
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => {
            if custom.len() < 16
                || custom.len() > 256
                || !custom
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err(ApiError::bad_request(
                    "plugin_oauth_state_invalid",
                    "Provided OAuth state must be 16..256 URL-safe characters",
                ));
            }
            Some(custom.to_owned())
        }
        None => None,
    };

    // Load manifest & connector definition for dynamic MCP OAuth discovery / policy checks.
    let manifest = crate::plugins::connections::load_plugin_manifest(&repo, &conn.plugin_key).await;
    let conn_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    if conn_def
        .as_ref()
        .and_then(|d| d.oauth.as_ref())
        .and_then(|o| o.supports_loopback_redirect)
        == Some(false)
        && (callback_mode != OAuthCallbackMode::Server
            || !final_redirect_uri.starts_with("https://"))
    {
        return Err(ApiError::conflict(
            "plugin_oauth_https_required",
            "This provider requires an HTTPS server callback. Configure an HTTPS public URL and select Automatic or Server callback.",
        ));
    }

    let req_auth_ep = req
        .authorization_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_token_ep = req
        .token_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_client_id = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_scope = req
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // If not forced and no custom state was provided, reuse an identical unexpired pending flow
    // for the same connection/session/mode/redirectUri/endpoints/scope.
    if !req.force && req.state.is_none() {
        let now = Utc::now();
        let existing = {
            let guard = state.plugins.oauth_states.lock().expect("oauth_states");
            guard.iter().find_map(|(st, pending)| {
                let auth_ep_matches = req_auth_ep
                    .as_deref()
                    .is_none_or(|ep| pending.authorization_url.starts_with(ep));
                let client_id_matches = req_client_id
                    .as_deref()
                    .is_none_or(|cid| pending.client_id == cid);
                let token_ep_matches =
                    req_token_ep.is_none() || pending.token_endpoint == req_token_ep;
                let scope_matches = req_scope.is_none() || pending.scope == req_scope;
                if pending.connection_id == id
                    && pending.owner_user_id == auth.user_id
                    && pending.session_id == auth.session_id
                    && pending.callback_mode == callback_mode
                    && pending.redirect_uri == final_redirect_uri
                    && auth_ep_matches
                    && client_id_matches
                    && token_ep_matches
                    && scope_matches
                    && pending.expires_at > now
                {
                    Some((st.clone(), pending.authorization_url.clone()))
                } else {
                    None
                }
            })
        };
        if let Some((existing_state, existing_url)) = existing {
            return Ok(Json(json!({
                "authorizationUrl": existing_url,
                "state": existing_state,
                "codeChallengeMethod": "S256",
                "oauthCallbackMode": callback_mode.as_str(),
                "redirectUri": final_redirect_uri,
            })));
        }
    }

    // Resolve OAuth endpoints and client credentials:
    // - If explicit `authorizationEndpoint` + `clientId` are supplied, use them directly (manual OAuth).
    // - Otherwise, for Remote HTTP MCP OAuth connectors (e.g. Notion, Linear, Granola), run
    //   RFC 9728 / RFC 8414 discovery + RFC 7591 dynamic client registration automatically.
    let mut next_config = conn.config.clone();
    let mcp_http_endpoint = resolve_oauth_mcp_http_endpoint(&conn.config, conn_def.as_ref());
    let supports_dynamic_mcp = conn_def.as_ref().is_some_and(|d| {
        d.transport == ConnectorTransport::Http
            && d.auth == ConnectorAuth::Oauth
            && (d.oauth.as_ref().is_none_or(|o| o.is_dynamic())
                || d.oauth.as_ref().and_then(|o| o.registration).is_none())
    });

    let (
        resolved_auth_ep,
        resolved_token_ep,
        resolved_client_id,
        resolved_scope,
        resolved_issuer,
        resolved_resource,
        resolved_token_auth_method,
        resolved_dynamic_secret,
        dynamic_mcp_oauth,
    ) = if let (Some(ep), Some(cid)) = (req_auth_ep.clone(), req_client_id.clone()) {
        (
            ep,
            req_token_ep,
            cid,
            req_scope,
            None,
            None,
            conn_def
                .as_ref()
                .and_then(|d| d.oauth.as_ref())
                .and_then(|o| o.token_endpoint_auth_method.clone()),
            None,
            false,
        )
    } else if supports_dynamic_mcp && let Some(ref mcp_ep) = mcp_http_endpoint {
        let existing_secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let oauth_meta = conn.config.get("oauthMeta");
        let same_callback = oauth_meta
            .and_then(|m| m.get("redirectUri"))
            .and_then(Value::as_str)
            .is_some_and(|u| u == final_redirect_uri);
        let cached_client = if !req.force && same_callback {
            oauth_meta
                .and_then(|m| m.get("clientId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|cid| CachedDynamicClient {
                    client_id: cid.to_owned(),
                    client_secret: existing_secrets
                        .get("OAUTH_DYNAMIC_CLIENT_SECRET")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    token_endpoint_auth_method: oauth_meta
                        .and_then(|m| m.get("tokenEndpointAuthMethod"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    issuer: oauth_meta
                        .and_then(|m| m.get("issuer"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
        } else {
            None
        };
        let preferred_auth_method = conn_def
            .as_ref()
            .and_then(|d| d.oauth.as_ref())
            .and_then(|o| o.token_endpoint_auth_method.as_deref())
            .or(Some("none"));
        let requested_scope = req_scope.as_deref().or_else(|| {
            conn_def
                .as_ref()
                .and_then(|d| d.oauth.as_ref())
                .and_then(|o| o.scope.as_deref())
        });

        let discovered = discover_and_register_mcp_oauth(
            mcp_ep,
            &final_redirect_uri,
            preferred_auth_method,
            requested_scope,
            cached_client.as_ref(),
        )
        .await
        .map_err(|err| {
            let safe_msg = err.message().to_owned();
            ApiError::conflict("plugin_oauth_failed", safe_msg)
        })?;

        if discovered.registered_new_client {
            if let Some(cfg_obj) = next_config.as_object_mut() {
                let mut meta = cfg_obj
                    .get("oauthMeta")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                meta.insert("clientId".to_owned(), json!(&discovered.client_id));
                meta.insert("redirectUri".to_owned(), json!(&final_redirect_uri));
                meta.insert(
                    "tokenEndpoint".to_owned(),
                    json!(&discovered.token_endpoint),
                );
                meta.insert(
                    "tokenEndpointAuthMethod".to_owned(),
                    json!(&discovered.token_endpoint_auth_method),
                );
                if let Some(ref iss) = discovered.issuer {
                    meta.insert("issuer".to_owned(), json!(iss));
                }
                if let Some(ref res) = discovered.resource {
                    meta.insert("resource".to_owned(), json!(res));
                }
                cfg_obj.insert("oauthMeta".to_owned(), Value::Object(meta));
            }
            let mut updated_secrets = existing_secrets;
            let mut secrets_changed = false;
            if let Some(ref dyn_secret) = discovered.client_secret {
                updated_secrets["OAUTH_DYNAMIC_CLIENT_SECRET"] = json!(dyn_secret);
                secrets_changed = true;
            } else if let Some(obj) = updated_secrets.as_object_mut()
                && obj.remove("OAUTH_DYNAMIC_CLIENT_SECRET").is_some()
            {
                secrets_changed = true;
            }
            if secrets_changed {
                repo.set_connection_secrets(id, &state.config.auth_secret, &updated_secrets)
                    .await?;
            }
        }

        (
            req_auth_ep.unwrap_or(discovered.authorization_endpoint),
            Some(req_token_ep.unwrap_or(discovered.token_endpoint)),
            req_client_id.unwrap_or(discovered.client_id),
            req_scope.or(discovered.scope),
            discovered.issuer,
            discovered.resource,
            Some(discovered.token_endpoint_auth_method),
            discovered.client_secret,
            true,
        )
    } else {
        let values = conn.config.get("values");
        let fallback_cid = req_client_id.or_else(|| {
            [
                "OAUTH_CLIENT_ID",
                "GOOGLE_CLIENT_ID",
                "ONEDRIVE_CLIENT_ID",
                "clientId",
            ]
            .iter()
            .find_map(|k| {
                values
                    .and_then(|v| v.get(*k))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        });
        let fallback_auth_ep = req_auth_ep
            .or_else(|| {
                values
                    .and_then(|v| v.get("OAUTH_AUTHORIZATION_ENDPOINT"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                conn_def
                    .as_ref()
                    .and_then(|d| d.oauth.as_ref())
                    .and_then(|o| o.authorization_endpoint.clone())
            });
        let fallback_token_ep = req_token_ep
            .or_else(|| {
                values
                    .and_then(|v| v.get("OAUTH_TOKEN_ENDPOINT"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                conn_def
                    .as_ref()
                    .and_then(|d| d.oauth.as_ref())
                    .and_then(|o| o.token_endpoint.clone())
            });
        let (Some(ep), Some(cid)) = (fallback_auth_ep, fallback_cid) else {
            return Err(ApiError::bad_request(
                "plugin_oauth_client_id_required",
                "OAuth clientId and authorizationEndpoint are required for this connection",
            ));
        };
        (
            ep,
            fallback_token_ep,
            cid,
            req_scope.or_else(|| {
                conn_def
                    .as_ref()
                    .and_then(|d| d.oauth.as_ref())
                    .and_then(|o| o.scope.clone())
            }),
            None,
            None,
            conn_def
                .as_ref()
                .and_then(|d| d.oauth.as_ref())
                .and_then(|o| o.token_endpoint_auth_method.clone()),
            None,
            false,
        )
    };

    let mut raw_state = [0u8; 24];
    let mut raw_verifier = [0u8; 32];
    rand::rng().fill_bytes(&mut raw_state);
    rand::rng().fill_bytes(&mut raw_verifier);

    let oauth_state = custom_oauth_state
        .unwrap_or_else(|| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_state));
    let code_verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_verifier);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(code_verifier.as_bytes()));

    let mut auth_url = validate_oauth_authorization_endpoint(&resolved_auth_ep)?;
    let is_google_auth = auth_url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("accounts.google.com"));
    let existing_keys: std::collections::HashSet<String> = auth_url
        .query_pairs()
        .map(|(k, _)| k.into_owned())
        .collect();
    {
        let mut qp = auth_url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", &resolved_client_id);
        qp.append_pair("redirect_uri", &final_redirect_uri);
        qp.append_pair("state", &oauth_state);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        if let Some(ref scope) = resolved_scope {
            qp.append_pair("scope", scope);
        }
        if let Some(ref resource) = resolved_resource
            && !existing_keys.contains("resource")
        {
            qp.append_pair("resource", resource);
        }
        if is_google_auth {
            if !existing_keys.contains("access_type") {
                qp.append_pair("access_type", "offline");
            }
            if !existing_keys.contains("prompt") {
                qp.append_pair("prompt", "consent");
            }
        }
    }

    let is_mobile_header = headers
        .get("x-botseat-client-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let lower = v.trim().to_ascii_lowercase();
            lower == "mobile" || lower == "ios" || lower == "android" || lower.starts_with("mobile")
        });
    let mobile_handoff = req.mobile_handoff || is_mobile_header;

    let authorization_url = auth_url.to_string();
    {
        let mut guard = state.plugins.oauth_states.lock().expect("oauth_states");
        let now = Utc::now();
        // Clean up expired entries and replace any previous pending attempt for this connection.
        guard.retain(|_, v| v.connection_id != id && v.expires_at > now);
        guard.insert(
            oauth_state.clone(),
            PendingOAuthState {
                connection_id: id,
                owner_user_id: auth.user_id.clone(),
                session_id: auth.session_id.clone(),
                code_verifier,
                redirect_uri: final_redirect_uri.clone(),
                token_endpoint: resolved_token_ep,
                client_id: resolved_client_id,
                scope: resolved_scope,
                issuer: resolved_issuer,
                resource: resolved_resource,
                token_endpoint_auth_method: resolved_token_auth_method,
                dynamic_client_secret: resolved_dynamic_secret,
                dynamic_mcp_oauth,
                callback_mode,
                mobile_handoff,
                authorization_url: authorization_url.clone(),
                // 15-minute OAuth state lifetime.
                expires_at: now + Duration::minutes(15),
            },
        );
    }

    repo.update_connection_state(
        id,
        PluginConnectionStatus::NeedsAuth,
        &next_config,
        None,
        None,
    )
    .await?;

    Ok(Json(json!({
        "authorizationUrl": authorization_url,
        "state": oauth_state,
        "codeChallengeMethod": "S256",
        "oauthCallbackMode": callback_mode.as_str(),
        "redirectUri": final_redirect_uri,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthCallbackRequest {
    pub state: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_description: Option<String>,
    #[serde(default, alias = "redirectUrl")]
    pub redirect_uri: Option<String>,
    #[serde(default, alias = "callbackMode")]
    pub oauth_callback_mode: Option<String>,
    #[serde(default)]
    pub iss: Option<String>,
}

/// `POST /api/plugin-connections/:id/authenticate/callback`
/// Exchanges an authorization code (or records a provider error/denial) returned from either
/// a desktop loopback / `botseat://` callback (`oauthCallbackMode = desktop`) or a browser popup.
pub async fn post_oauth_callback(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<OAuthCallbackRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state
        .plugins
        .check_policy(&auth, Some(&conn.plugin_key), PluginPolicyAction::Connect)?;

    let incoming_state = req.state.trim();
    if incoming_state.is_empty() || incoming_state.len() > 4096 {
        return Err(ApiError::bad_request(
            "plugin_oauth_state_invalid",
            "OAuth state is invalid, expired, or already consumed",
        ));
    }

    let code_opt = req.code.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let error_opt = req
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let iss_opt = req.iss.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if code_opt.is_some() == error_opt.is_some()
        || code_opt.is_some_and(|c| c.len() > 8192)
        || error_opt.is_some_and(|e| e.len() > 1000)
        || iss_opt.is_some_and(|i| i.len() > 2000)
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_callback_invalid",
            "Expected an authorization code or provider error.",
        ));
    }

    let expected_mode = match req
        .oauth_callback_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("desktop") => Some(OAuthCallbackMode::Desktop),
        Some("server") => Some(OAuthCallbackMode::Server),
        Some("manual") => Some(OAuthCallbackMode::Manual),
        Some(_) => {
            return Err(ApiError::bad_request(
                "plugin_oauth_callback_mode_invalid",
                "oauthCallbackMode must be one of: desktop, server, manual",
            ));
        }
        None => None,
    };

    let req_redirect = req
        .redirect_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if expected_mode == Some(OAuthCallbackMode::Desktop)
        && let Some(uri) = req_redirect
    {
        validate_desktop_redirect_uri(uri)?;
    }

    let pending = consume_pending_oauth_state(
        &state,
        &auth,
        id,
        incoming_state,
        expected_mode,
        req_redirect,
    )?;

    if let (Some(actual_iss), Some(expected_iss)) = (iss_opt, pending.issuer.as_deref())
        && actual_iss != expected_iss
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_issuer_invalid",
            "OAuth issuer did not match.",
        ));
    }

    if let Some(oauth_err) = error_opt {
        let cancelled = oauth_err == "access_denied";
        if cancelled {
            let updated = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Disconnected,
                    &conn.config,
                    None,
                    None,
                )
                .await?
                .unwrap_or(conn);
            return Ok(Json(json!({
                "authenticated": false,
                "cancelled": true,
                "error": oauth_err,
                "connection": updated,
            })));
        }
        let desc = req
            .error_description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|d| redact_text(d, &[incoming_state]))
            .unwrap_or_else(|| format!("Provider returned OAuth error: {oauth_err}"));
        let updated = repo
            .update_connection_state(
                id,
                PluginConnectionStatus::Error,
                &conn.config,
                None,
                Some(&desc),
            )
            .await?
            .unwrap_or(conn);
        return Ok(Json(json!({
            "authenticated": false,
            "cancelled": false,
            "error": oauth_err,
            "errorDescription": desc,
            "connection": updated,
        })));
    }

    complete_oauth_exchange_with_pending(&state, &conn, pending, code_opt.unwrap()).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualAuthRequest {
    pub callback_url: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
}

/// `POST /api/plugin-connections/:id/manual-auth` & `.../authenticate/manual`
/// Supports pasting full callback URL (never echoes authorization `code` in any error!) or manual tokens.
pub async fn post_manual_auth(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ManualAuthRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state
        .plugins
        .check_policy(&auth, Some(&conn.plugin_key), PluginPolicyAction::Connect)?;

    if let Some(ref cb_url) = req.callback_url {
        let mut candidate = cb_url.trim().to_owned();
        // Safari may copy loopback address-bar text without its http:// prefix.
        if !candidate.contains("://")
            && (candidate.starts_with("127.0.0.1") || candidate.starts_with("localhost"))
        {
            candidate = format!("http://{candidate}");
        }
        let parsed = Url::parse(&candidate).map_err(|_| {
            ApiError::bad_request(
                "plugin_oauth_callback_invalid",
                "Manual OAuth callback URL is malformed",
            )
        })?;
        let mut states = Vec::new();
        let mut codes = Vec::new();
        let mut errors = Vec::new();
        let mut issuers = Vec::new();
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "state" => states.push(v.into_owned()),
                "code" => codes.push(v.into_owned()),
                "error" => errors.push(v.into_owned()),
                "iss" => issuers.push(v.into_owned()),
                _ => {}
            }
        }
        if states.len() != 1
            || states[0].is_empty()
            || codes.len() > 1
            || errors.len() > 1
            || issuers.len() > 1
            || codes.is_empty() == errors.is_empty()
        {
            return Err(ApiError::bad_request(
                "plugin_oauth_callback_invalid",
                "Manual OAuth callback URL must contain single non-empty state and code (or error) parameters",
            ));
        }
        if !errors.is_empty() {
            // Provider returned an OAuth error (e.g. access_denied): peek-then-remove so a
            // wrong connection_id cannot burn another connection's active state.
            {
                let mut states_map = state.plugins.oauth_states.lock().expect("oauth_states");
                let matches = states_map
                    .get(&states[0])
                    .is_some_and(|p| p.connection_id == id && p.owner_user_id == auth.user_id);
                if !matches {
                    return Err(ApiError::bad_request(
                        "plugin_oauth_state_invalid",
                        "OAuth state is invalid, expired, or already consumed",
                    ));
                }
                states_map.remove(&states[0]);
            }
            repo.update_connection_state(
                id,
                PluginConnectionStatus::Disconnected,
                &conn.config,
                None,
                None,
            )
            .await?;
            return Ok(Json(json!({ "authenticated": false, "cancelled": true })));
        }
        if codes[0].is_empty() {
            return Err(ApiError::bad_request(
                "plugin_oauth_callback_invalid",
                "Manual OAuth callback URL must contain single non-empty state and code parameters",
            ));
        }
        return complete_oauth_exchange(
            &state,
            &auth,
            id,
            &states[0],
            &codes[0],
            issuers.first().map(String::as_str),
        )
        .await;
    }

    if let Some(tok) = req.access_token.filter(|s| !s.trim().is_empty()) {
        let mut secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        secrets["access_token"] = json!(tok);
        let mut oauth_obj = secrets
            .get("oauth")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        oauth_obj.insert("accessToken".to_owned(), json!(tok));
        if let Some(rt) = req.refresh_token.filter(|s| !s.trim().is_empty()) {
            secrets["refresh_token"] = json!(rt);
            oauth_obj.insert("refreshToken".to_owned(), json!(rt));
        }
        secrets["oauth"] = Value::Object(oauth_obj);
        repo.set_connection_secrets(id, &state.config.auth_secret, &secrets)
            .await?;
        let updated = repo
            .update_connection_state(id, PluginConnectionStatus::Ready, &conn.config, None, None)
            .await?
            .unwrap_or(conn);
        return Ok(Json(
            json!({ "authenticated": true, "connection": updated }),
        ));
    }

    Err(ApiError::bad_request(
        "plugin_oauth_callback_invalid",
        "Supply either callbackUrl or accessToken",
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelOAuthRequest {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default, alias = "redirectUrl")]
    pub redirect_uri: Option<String>,
}

/// `POST /api/plugin-connections/:id/authenticate/cancel`
pub async fn cancel_oauth(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    body: Option<Json<CancelOAuthRequest>>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::Disconnect,
    )?;
    let cancel_req = body.map(|Json(v)| v).unwrap_or_default();
    if let Some(target_state) = cancel_req
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let target_redirect = cancel_req
            .redirect_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut guard = state.plugins.oauth_states.lock().expect("oauth_states");
        let matched_key = guard.iter().find_map(|(k, v)| {
            let redirect_ok = target_redirect.is_none_or(|r| v.redirect_uri == r);
            if constant_time_str_eq(k, target_state)
                && v.connection_id == id
                && v.owner_user_id == auth.user_id
                && v.session_id == auth.session_id
                && redirect_ok
            {
                Some(k.clone())
            } else {
                None
            }
        });
        if let Some(k) = matched_key {
            guard.remove(&k);
        } else {
            // Stale or non-matching state must NOT downgrade an active or already-ready connection.
            return Ok(Json(json!({ "cancelled": false })));
        }
    } else {
        state
            .plugins
            .oauth_states
            .lock()
            .expect("oauth_states")
            .retain(|_, v| v.connection_id != id);
    }
    repo.update_connection_state(
        id,
        PluginConnectionStatus::Disconnected,
        &conn.config,
        None,
        None,
    )
    .await?;
    Ok(Json(json!({ "cancelled": true })))
}

pub(crate) fn build_mobile_oauth_deep_link(state: &str, code: &str) -> String {
    let mut url = Url::parse("botseat://app/v1/oauth/callback").expect("valid constant url");
    url.query_pairs_mut()
        .append_pair("state", state)
        .append_pair("code", code);
    url.to_string()
}

fn escape_html_attr(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Forwards the provider result to the opener window, then scrubs the query from history.
const OPENER_CALLBACK_SNIPPET: &str = r#"
try {
  var params = new URLSearchParams(window.location.search);
  var st = params.get("state");
  var cd = params.get("code");
  var er = params.get("error");
  var desc = params.get("error_description");
  var iss = params.get("iss");
  if (st && (cd || er) && window.opener && !window.opener.closed) {
    window.opener.postMessage({ type: "botseat:plugin-oauth-callback", state: st, code: cd || undefined, error: er || undefined, errorDescription: desc || undefined, iss: iss || undefined }, window.location.origin);
  }
} catch (_) {}
if (window.history && window.history.replaceState) {
  window.history.replaceState(null, document.title, window.location.pathname);
}
"#;

/// Public `GET /api/plugin-oauth/callback` browser landing page:
/// - Rejects duplicate `state`, `code`, `error`, or `iss` query parameters
/// - Sets strict CSP (`script-src 'nonce-<random>'`, `frame-ancestors 'none'`),
///   `Referrer-Policy: no-referrer`, `Cache-Control: no-store`
/// - Calls `history.replaceState` to scrub `code`/`state` from browser URL bar/history
/// - For mobile-initiated HTTPS relay flows (`mobile_handoff == true`), redirects to and
///   renders a fallback link for `botseat://app/v1/oauth/callback?state=...&code=...` so
///   iOS `ASWebAuthenticationSession` and Android browser intents return cleanly to the app.
pub async fn get_oauth_callback_page(
    State(app_state): State<AppState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let query_str = raw_query.unwrap_or_default();
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query_str.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let state_count = pairs.iter().filter(|(k, _)| k == "state").count();
    let code_count = pairs.iter().filter(|(k, _)| k == "code").count();
    let error_count = pairs.iter().filter(|(k, _)| k == "error").count();
    let iss_count = pairs.iter().filter(|(k, _)| k == "iss").count();
    let states: Vec<&str> = pairs
        .iter()
        .filter(|(k, _)| k == "state")
        .map(|(_, v)| v.as_str())
        .collect();
    let codes: Vec<&str> = pairs
        .iter()
        .filter(|(k, _)| k == "code")
        .map(|(_, v)| v.as_str())
        .collect();

    let mut nonce_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = hex::encode(nonce_bytes);

    let valid_params = state_count == 1
        && code_count <= 1
        && error_count <= 1
        && iss_count <= 1
        && (code_count == 1) != (error_count == 1);

    let is_mobile_flow = if valid_params && code_count == 1 {
        let now = Utc::now();
        app_state
            .plugins
            .oauth_states
            .lock()
            .expect("oauth_states")
            .get(states[0])
            .is_some_and(|p| p.mobile_handoff && now <= p.expires_at)
    } else {
        false
    };

    let (status, message, extra_body, action_snippet) = if !valid_params {
        (
            StatusCode::BAD_REQUEST,
            "OAuth callback parameters are invalid or duplicated. Please retry authentication.",
            String::new(),
            String::new(),
        )
    } else if is_mobile_flow {
        let deep_link = build_mobile_oauth_deep_link(states[0], codes[0]);
        let href = escape_html_attr(&deep_link);
        let js_deep_link = serde_json::to_string(&deep_link)
            .unwrap_or_else(|_| "\"\"".to_owned())
            .replace("</", "<\\/");
        (
            StatusCode::OK,
            "Authorization received. Returning to BotSeat...",
            format!(
                "\n<p><a id=\"botseat-mobile-return\" href=\"{href}\">Return to BotSeat</a></p>"
            ),
            format!(
                r#"
if (window.history && window.history.replaceState) {{
  window.history.replaceState(null, document.title, window.location.pathname);
}}
try {{
  window.location.replace({js_deep_link});
}} catch (_) {{}}
"#
            ),
        )
    } else if error_count == 1 {
        let is_denied = pairs
            .iter()
            .any(|(k, v)| k == "error" && v == "access_denied");
        if is_denied {
            (
                StatusCode::OK,
                "Authorization cancelled. You may close this window and return to BotSeat.",
                String::new(),
                OPENER_CALLBACK_SNIPPET.to_owned(),
            )
        } else {
            (
                StatusCode::OK,
                "Could not finish sign-in. Return to BotSeat for connection details and try again.",
                String::new(),
                OPENER_CALLBACK_SNIPPET.to_owned(),
            )
        }
    } else {
        (
            StatusCode::OK,
            "Authorization received. You may close this window and return to BotSeat.",
            String::new(),
            OPENER_CALLBACK_SNIPPET.to_owned(),
        )
    };

    let scrub_if_error = if !valid_params {
        r#"if (window.history && window.history.replaceState) {
  window.history.replaceState(null, document.title, window.location.pathname);
}"#
    } else {
        ""
    };

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>BotSeat OAuth Callback</title></head>
<body>
<p>{message}</p>{extra_body}
<script nonce="{nonce}">{action_snippet}{scrub_if_error}
</script>
</body>
</html>"#
    );

    let mut resp = (status, Html(html)).into_response();
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    );
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).unwrap(),
    );
    resp.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Validates and consumes a single-use `PendingOAuthState` using constant-time state comparison.
fn consume_pending_oauth_state(
    state: &AppState,
    auth: &AuthContext,
    connection_id: Uuid,
    incoming_state: &str,
    expected_mode: Option<OAuthCallbackMode>,
    expected_redirect_uri: Option<&str>,
) -> ApiResult<PendingOAuthState> {
    let mut guard = state.plugins.oauth_states.lock().expect("oauth_states");
    let matched_key = guard
        .keys()
        .find(|k| constant_time_str_eq(k, incoming_state))
        .cloned();
    let Some(key) = matched_key else {
        return Err(ApiError::bad_request(
            "plugin_oauth_state_invalid",
            "OAuth state is invalid, expired, or already consumed",
        ));
    };

    let pending = guard.get(&key).expect("key exists");
    if Utc::now() > pending.expires_at {
        guard.remove(&key);
        return Err(ApiError::bad_request(
            "plugin_oauth_state_invalid",
            "OAuth state does not match initiating session or has expired",
        ));
    }
    if pending.connection_id != connection_id
        || pending.owner_user_id != auth.user_id
        || pending.session_id != auth.session_id
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_state_invalid",
            "OAuth state does not match initiating session or has expired",
        ));
    }
    if let Some(mode) = expected_mode
        && pending.callback_mode != mode
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_session_changed",
            "Authorization belongs to a different callback mode. Start sign-in again.",
        ));
    }
    if let Some(uri) = expected_redirect_uri
        && pending.redirect_uri != uri
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_session_changed",
            "Authorization callback URI does not match the active sign-in session. Start sign-in again.",
        ));
    }

    Ok(guard.remove(&key).expect("validated key exists"))
}

async fn complete_oauth_exchange(
    state: &AppState,
    auth: &AuthContext,
    connection_id: Uuid,
    oauth_state: &str,
    code: &str,
    iss_opt: Option<&str>,
) -> ApiResult<Json<Value>> {
    let pending = consume_pending_oauth_state(state, auth, connection_id, oauth_state, None, None)?;
    if let (Some(actual_iss), Some(expected_iss)) = (iss_opt, pending.issuer.as_deref())
        && actual_iss != expected_iss
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_issuer_invalid",
            "OAuth issuer did not match.",
        ));
    }
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    complete_oauth_exchange_with_pending(state, &conn, pending, code).await
}

async fn complete_oauth_exchange_with_pending(
    state: &AppState,
    conn: &botseat_core::models::PluginConnection,
    pending: PendingOAuthState,
    code: &str,
) -> ApiResult<Json<Value>> {
    let connection_id = conn.id;
    let repo = Spec010PluginRepo::new(state.pool.clone());

    let token_payload = if let Some(ref token_url) = pending.token_endpoint {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| ApiError::unavailable("oauth_exchange_failed", e.to_string()))?;
        let existing_secrets = repo
            .decrypt_connection_secrets(conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let auth_method = pending
            .token_endpoint_auth_method
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let client_secret = if auth_method == Some("none") {
            None
        } else {
            pending.dynamic_client_secret.clone().or_else(|| {
                let dynamic_slot = if pending.dynamic_mcp_oauth {
                    existing_secrets.get("OAUTH_DYNAMIC_CLIENT_SECRET")
                } else {
                    None
                };
                dynamic_slot
                    .or_else(|| existing_secrets.get("OAUTH_CLIENT_SECRET"))
                    .or_else(|| existing_secrets.get("GOOGLE_CLIENT_SECRET"))
                    .or_else(|| existing_secrets.get("ONEDRIVE_CLIENT_SECRET"))
                    .or_else(|| existing_secrets.get("clientSecret"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        };
        let mut form: Vec<(&str, String)> = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code.to_owned()),
            ("redirect_uri", pending.redirect_uri.clone()),
            ("code_verifier", pending.code_verifier.clone()),
        ];
        if let Some(ref res) = pending.resource {
            form.push(("resource", res.clone()));
        }
        let mut req_builder = client.post(token_url);
        if auth_method == Some("client_secret_basic")
            && let Some(ref cs) = client_secret
        {
            req_builder = req_builder.basic_auth(&pending.client_id, Some(cs));
        } else {
            form.push(("client_id", pending.client_id.clone()));
            if let Some(ref cs) = client_secret {
                form.push(("client_secret", cs.clone()));
            }
        }
        let resp = match req_builder.form(&form).send().await {
            Ok(r) => r,
            Err(e) => {
                let mut redact_items: Vec<&str> = vec![code, &pending.code_verifier];
                if let Some(ref cs) = client_secret {
                    redact_items.push(cs.as_str());
                }
                let safe_msg = redact_text(&e.to_string(), &redact_items);
                let _ = repo
                    .update_connection_state(
                        connection_id,
                        PluginConnectionStatus::Error,
                        &conn.config,
                        None,
                        Some(&safe_msg),
                    )
                    .await;
                return Err(ApiError::unavailable("oauth_exchange_failed", safe_msg));
            }
        };
        if !resp.status().is_success() {
            let msg = format!("OAuth token exchange failed with status {}", resp.status());
            let _ = repo
                .update_connection_state(
                    connection_id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some(&msg),
                )
                .await;
            return Err(ApiError::bad_request("plugin_oauth_callback_invalid", msg));
        }
        resp.json::<Value>().await.unwrap_or_else(|_| json!({}))
    } else {
        json!({ "access_token": format!("oauth-exchanged-{}", sha256_hex_bytes(code.as_bytes())) })
    };

    let mut secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    let existing_rt = extract_refresh_token(&secrets);
    let new_access = token_payload
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let new_refresh = token_payload
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(existing_rt);
    let expires_at = token_payload
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&secs| secs > 0)
        .map(|secs| (Utc::now() + Duration::seconds(secs)).to_rfc3339());

    if let Some(ref at) = new_access {
        secrets["access_token"] = json!(at);
    }
    if let Some(ref rt) = new_refresh {
        secrets["refresh_token"] = json!(rt);
    }
    if let Some(ref dyn_secret) = pending.dynamic_client_secret {
        secrets["OAUTH_DYNAMIC_CLIENT_SECRET"] = json!(dyn_secret);
    }
    let mut unified_oauth = token_payload.clone();
    if let Some(obj) = unified_oauth.as_object_mut() {
        if let Some(ref at) = new_access {
            obj.insert("accessToken".to_owned(), json!(at));
        }
        if let Some(ref rt) = new_refresh {
            obj.insert("refreshToken".to_owned(), json!(rt));
        }
        if let Some(ref exp) = expires_at {
            obj.insert("expiresAt".to_owned(), json!(exp));
        }
    }
    secrets["oauth"] = unified_oauth;
    repo.set_connection_secrets(connection_id, &state.config.auth_secret, &secrets)
        .await?;

    // Persist non-secret OAuth refresh metadata & clear storage bot grants if the account subject changed
    let new_subject = extract_oauth_subject(&token_payload);
    let old_subject = conn
        .config
        .get("oauthMeta")
        .and_then(|m| m.get("subject"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut next_config = conn.config.clone();
    if let Some(cfg_obj) = next_config.as_object_mut() {
        let mut meta = cfg_obj
            .get("oauthMeta")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(ref te) = pending.token_endpoint {
            meta.insert("tokenEndpoint".to_owned(), json!(te));
        }
        meta.insert("clientId".to_owned(), json!(pending.client_id));
        meta.insert("redirectUri".to_owned(), json!(pending.redirect_uri));
        if let Some(ref sc) = pending.scope {
            meta.insert("scope".to_owned(), json!(sc));
        }
        if let Some(ref iss) = pending.issuer {
            meta.insert("issuer".to_owned(), json!(iss));
        }
        if let Some(ref res) = pending.resource {
            meta.insert("resource".to_owned(), json!(res));
        }
        if let Some(ref am) = pending.token_endpoint_auth_method {
            meta.insert("tokenEndpointAuthMethod".to_owned(), json!(am));
        }
        if let Some(ref subj) = new_subject {
            meta.insert("subject".to_owned(), json!(subj));
        }
        meta.insert(
            "callbackMode".to_owned(),
            json!(pending.callback_mode.as_str()),
        );
        cfg_obj.insert("oauthMeta".to_owned(), Value::Object(meta));
    }

    if let (Some(old_s), Some(new_s)) = (old_subject.as_deref(), new_subject.as_deref())
        && old_s != new_s
    {
        let _ = repo
            .clear_storage_bot_grants_for_connection(connection_id)
            .await;
    }

    // For dynamic HTTP MCP OAuth flows (e.g. Notion), immediately discover and persist
    // `tool_snapshot` just like OutcomeGo's `finishOAuth -> discover()`.
    if pending.dynamic_mcp_oauth {
        let manifest =
            crate::plugins::connections::load_plugin_manifest(&repo, &conn.plugin_key).await;
        let conn_def = manifest
            .as_ref()
            .and_then(|m| m.connections.first())
            .cloned();
        if let Some(endpoint) = crate::plugins::connections::resolve_http_mcp_endpoint(
            &next_config,
            conn_def.as_ref(),
            manifest.as_ref(),
            &secrets,
        ) {
            let headers = crate::plugins::connections::build_http_mcp_headers_with_def(
                conn_def.as_ref(),
                &next_config,
                &secrets,
            );
            let probe_res = async {
                let client = HttpMcpClient::new(&endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
                    .map_err(|e| e.to_core_error())?;
                client.initialize().await.map_err(|e| e.to_core_error())?;
                client.list_tools().await.map_err(|e| e.to_core_error())
            }
            .await;
            match probe_res {
                Ok(discovered) => {
                    let visible = filter_bot_visible_tools(conn_def.as_ref(), &discovered);
                    next_config["tool_snapshot"] =
                        serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
                }
                Err(err) => {
                    let mut secret_vals: Vec<&str> = Vec::new();
                    if let Some(ref at) = new_access {
                        secret_vals.push(at.as_str());
                    }
                    let safe_msg = redact_text(err.message(), &secret_vals);
                    tracing::warn!(
                        connection_id = %connection_id,
                        plugin_key = %conn.plugin_key,
                        error = %safe_msg,
                        "Post-OAuth HTTP MCP tool discovery failed; worker will retry on next run"
                    );
                }
            }
        }
    }

    let updated = repo
        .update_connection_state(
            connection_id,
            PluginConnectionStatus::Ready,
            &next_config,
            None,
            None,
        )
        .await?
        .unwrap_or_else(|| conn.clone());

    if let Ok(mut tx) = state.pool.begin().await {
        let _ = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
                entity_id: Some(connection_id.to_string()),
                payload: json!({"connectionId": connection_id, "pluginKey": updated.plugin_key}),
            },
        )
        .await;
        let _ = tx.commit().await;
        state.wakeup.notify();
    }

    Ok(Json(
        json!({ "authenticated": true, "connection": updated }),
    ))
}

fn extract_access_token(secrets: &Value) -> Option<String> {
    let oauth = secrets.get("oauth");
    let oauth_tokens = oauth.and_then(|o| o.get("tokens"));
    [
        oauth.and_then(|o| o.get("accessToken")),
        oauth.and_then(|o| o.get("access_token")),
        oauth_tokens.and_then(|t| t.get("access_token")),
        oauth_tokens.and_then(|t| t.get("accessToken")),
        secrets.get("access_token"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(str::to_owned)
}

fn extract_refresh_token(secrets: &Value) -> Option<String> {
    let oauth = secrets.get("oauth");
    let oauth_tokens = oauth.and_then(|o| o.get("tokens"));
    [
        oauth.and_then(|o| o.get("refreshToken")),
        oauth.and_then(|o| o.get("refresh_token")),
        oauth_tokens.and_then(|t| t.get("refresh_token")),
        oauth_tokens.and_then(|t| t.get("refreshToken")),
        secrets.get("refresh_token"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(str::to_owned)
}

fn extract_expires_at(secrets: &Value) -> Option<DateTime<Utc>> {
    secrets
        .get("oauth")
        .and_then(|o| o.get("expiresAt").or_else(|| o.get("expires_at")))
        .or_else(|| secrets.get("expires_at"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn extract_oauth_subject(token_payload: &Value) -> Option<String> {
    if let Some(s) = token_payload
        .get("subject")
        .or_else(|| token_payload.get("sub"))
        .or_else(|| token_payload.get("email"))
        .or_else(|| token_payload.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(s.to_owned());
    }
    // Best-effort decode of JWT `id_token` payload (claims only; verified by TLS token endpoint)
    let id_token = token_payload.get("id_token").and_then(Value::as_str)?;
    let payload_b64 = id_token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    claims
        .get("sub")
        .or_else(|| claims.get("email"))
        .or_else(|| claims.get("oid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_terminal_oauth_refresh_error(status: StatusCode, body_json: Option<&Value>) -> bool {
    let err_code = body_json
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase());
    if matches!(
        err_code.as_deref(),
        Some("invalid_grant" | "unauthorized_client" | "invalid_client" | "access_denied")
    ) {
        return true;
    }
    // Plain HTTP 401 from token endpoint is terminal; 429/5xx are transient
    status == StatusCode::UNAUTHORIZED
}

/// Obtain a fresh OAuth 2.1 access token for `connection_id`, serializing concurrent refreshes
/// under a per-connection `tokio::sync::Mutex` so token-rotating providers (OneDrive / Google Drive)
/// never suffer double-refresh races.
/// - Returns HTTP `424 Failed Dependency` (`storage_auth_expired`) and transitions the connection
///   to `NeedsAuth` ONLY on terminal refresh errors (`invalid_grant`, missing refresh token).
/// - Transient network/429/5xx failures preserve `Ready` and return HTTP `503`.
pub async fn ensure_fresh_oauth_access_token(
    state: &AppState,
    connection_id: Uuid,
) -> ApiResult<String> {
    const SKEW_SECS: i64 = 60;
    let repo = Spec010PluginRepo::new(state.pool.clone());

    let load_valid = |secrets: &Value| -> Option<String> {
        let token = extract_access_token(secrets)?;
        match extract_expires_at(secrets) {
            Some(exp) if exp <= Utc::now() + Duration::seconds(SKEW_SECS) => None,
            _ => Some(token),
        }
    };

    // Fast path without taking the per-connection refresh lock
    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    let secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if let Some(tok) = load_valid(&secrets) {
        return Ok(tok);
    }

    // Slow path: acquire per-connection async mutex & double-check
    let lock = state.plugins.oauth_refresh_lock(connection_id);
    let _guard = lock.lock().await;

    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    let mut secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if let Some(tok) = load_valid(&secrets) {
        return Ok(tok);
    }

    let refresh_token = extract_refresh_token(&secrets);
    let meta = conn.config.get("oauthMeta");
    let token_endpoint = meta
        .and_then(|m| m.get("tokenEndpoint"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let client_id = meta
        .and_then(|m| m.get("clientId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let (Some(rt), Some(endpoint)) = (refresh_token, token_endpoint) else {
        let _ = repo
            .update_connection_state(
                connection_id,
                PluginConnectionStatus::NeedsAuth,
                &conn.config,
                None,
                Some("OAuth access token expired and cannot be refreshed automatically"),
            )
            .await;
        return Err(ApiError::custom(
            StatusCode::FAILED_DEPENDENCY,
            "storage_auth_expired",
            "OAuth authorization expired; please re-authorize this storage connection",
            false,
        ));
    };

    let auth_method = meta
        .and_then(|m| m.get("tokenEndpointAuthMethod"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resource = meta
        .and_then(|m| m.get("resource"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let client_secret = if auth_method == Some("none") {
        None
    } else {
        secrets
            .get("OAUTH_DYNAMIC_CLIENT_SECRET")
            .or_else(|| secrets.get("OAUTH_CLIENT_SECRET"))
            .or_else(|| secrets.get("GOOGLE_CLIENT_SECRET"))
            .or_else(|| secrets.get("ONEDRIVE_CLIENT_SECRET"))
            .or_else(|| secrets.get("clientSecret"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    let mut form: Vec<(&str, String)> = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", rt.clone()),
    ];
    if let Some(ref res) = resource {
        form.push(("resource", res.clone()));
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| ApiError::unavailable("storage_upstream_unavailable", e.to_string()))?;

    let mut req_builder = client.post(&endpoint);
    if auth_method == Some("client_secret_basic")
        && let (Some(cid), Some(cs)) = (client_id.as_deref(), client_secret.as_deref())
    {
        req_builder = req_builder.basic_auth(cid, Some(cs));
    } else {
        if let Some(ref cid) = client_id {
            form.push(("client_id", cid.clone()));
        }
        if let Some(ref cs) = client_secret {
            form.push(("client_secret", cs.clone()));
        }
    }

    let resp = match req_builder.form(&form).send().await {
        Ok(r) => r,
        Err(e) => {
            let mut redact_items: Vec<&str> = vec![&rt];
            if let Some(ref cs) = client_secret {
                redact_items.push(cs.as_str());
            }
            let safe = redact_text(&e.to_string(), &redact_items);
            // Transient network error: preserve current connection status (do NOT flip to NeedsAuth)
            return Err(ApiError::unavailable("storage_upstream_unavailable", safe));
        }
    };

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    let body_json: Option<Value> = serde_json::from_str(&body_text).ok();

    if !status.is_success() {
        if is_terminal_oauth_refresh_error(status, body_json.as_ref()) {
            let _ = repo
                .update_connection_state(
                    connection_id,
                    PluginConnectionStatus::NeedsAuth,
                    &conn.config,
                    None,
                    Some("OAuth refresh token rejected by provider; re-authorization required"),
                )
                .await;
            return Err(ApiError::custom(
                StatusCode::FAILED_DEPENDENCY,
                "storage_auth_expired",
                "Upstream storage authorization expired; please re-authorize",
                false,
            ));
        }
        // Transient 429/5xx: keep connection status as-is
        return Err(ApiError::unavailable(
            "storage_upstream_unavailable",
            format!("Upstream OAuth refresh temporarily failed with HTTP {status}"),
        ));
    }

    let payload = body_json.unwrap_or_else(|| json!({}));
    let new_access = payload
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ApiError::unavailable(
                "storage_upstream_unavailable",
                "OAuth refresh response omitted access_token",
            )
        })?;
    let rotated_rt = payload
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(rt);
    let expires_in = payload
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
        .unwrap_or(3600);
    let expires_at = (Utc::now() + Duration::seconds(expires_in)).to_rfc3339();

    secrets["access_token"] = json!(&new_access);
    secrets["refresh_token"] = json!(&rotated_rt);
    let mut oauth_obj = secrets
        .get("oauth")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    oauth_obj.insert("accessToken".to_owned(), json!(&new_access));
    oauth_obj.insert("refreshToken".to_owned(), json!(&rotated_rt));
    oauth_obj.insert("expiresAt".to_owned(), json!(&expires_at));
    secrets["oauth"] = Value::Object(oauth_obj);

    repo.set_connection_secrets(connection_id, &state.config.auth_secret, &secrets)
        .await?;
    let _ = repo
        .update_connection_state(
            connection_id,
            PluginConnectionStatus::Ready,
            &conn.config,
            None,
            None,
        )
        .await;

    Ok(new_access)
}

// -----------------------------------------------------------------------------
// Device Link QR Pairing State Machine (fixed sessionExpiresAt + monotonic challengeGeneration)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLinkPollRequest {
    pub action: String, // "start" | "poll" | "rotate" | "finish"
    pub session_id: Option<String>,
    pub qr_code_data_url: Option<String>,
    pub ttl_seconds: Option<i64>,
    pub linked: Option<bool>,
}

/// Live HTTP WeChat iLink QR device-link lifecycle (`start` / `rotate` / `poll` / `finish`).
async fn drive_live_wechat_device_link(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &botseat_core::models::PluginConnection,
    req: &DeviceLinkPollRequest,
    now: DateTime<Utc>,
) -> ApiResult<Json<Value>> {
    use botseat_plugins::connectors::comm::{WECHAT_ILINK_DEFAULT_BASE_URL, WechatIlinkClient};
    use botseat_plugins::connectors::whatsapp::pairing_png_data_url;
    use botseat_plugins::url_guard::{
        is_loopback_http_url, validate_wechat_ilink_url, validate_wechat_redirect_host,
    };

    let build_client = |base_url: &str| -> ApiResult<WechatIlinkClient> {
        let client = if is_loopback_http_url(base_url) {
            WechatIlinkClient::for_simulator(base_url.to_owned(), None)
        } else {
            WechatIlinkClient::production(base_url, None)
        };
        client.map_err(ApiError::from)
    };

    let configured_base = conn
        .config
        .get("values")
        .and_then(|v| v.get("WECHAT_ILINK_BASE_URL"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(WECHAT_ILINK_DEFAULT_BASE_URL)
        .to_owned();

    match req.action.as_str() {
        "start" | "rotate" => {
            let client = build_client(&configured_base)?;
            let qr = client.start_qr_link().await.map_err(ApiError::from)?;
            let qrcode = qr
                .get("qrcode")
                .or_else(|| qr.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let raw_content = qr
                .get("qrcodeContent")
                .or_else(|| qr.get("qr"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let qr_data_url = if raw_content.starts_with("data:image/png;base64,") {
                raw_content.to_owned()
            } else {
                pairing_png_data_url(raw_content).map_err(ApiError::from)?
            };
            let prev_gen = conn
                .device_link_state
                .as_ref()
                .and_then(|s| s.get("challengeGeneration"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let ttl = req.ttl_seconds.unwrap_or(180).clamp(15, 600);
            let expires_at = now + Duration::seconds(ttl);
            let dl_state = json!({
                "status": "pending",
                "sessionId": qrcode,
                "challengeGeneration": if req.action == "rotate" { prev_gen + 1 } else { 1 },
                "sessionExpiresAt": expires_at.to_rfc3339(),
                "qrCodeDataUrl": qr_data_url,
                "baseUrl": configured_base,
            });
            repo.update_device_link_state(
                conn.id,
                Some(&dl_state),
                Some(PluginConnectionStatus::NeedsAuth),
            )
            .await?;
            Ok(Json(json!({ "deviceLink": dl_state })))
        }
        "poll" | "finish" => {
            let mut current = conn.device_link_state.clone().ok_or_else(|| {
                ApiError::bad_request(
                    "plugin_link_session_invalid",
                    "No active device link session",
                )
            })?;
            let stored_sid = current
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let fixed_expires_str = current
                .get("sessionExpiresAt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let fixed_expires = DateTime::parse_from_rfc3339(&fixed_expires_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);
            if now >= fixed_expires {
                repo.update_device_link_state(
                    conn.id,
                    None,
                    Some(PluginConnectionStatus::NeedsAuth),
                )
                .await?;
                return Ok(Json(json!({
                    "status": "expired",
                    "sessionExpiresAt": fixed_expires_str,
                })));
            }
            if let Some(ref provided_sid) = req.session_id
                && provided_sid != &stored_sid
            {
                return Ok(Json(json!({
                    "status": "stale",
                    "sessionId": provided_sid,
                })));
            }
            let active_base = current
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&configured_base)
                .to_owned();
            let client = build_client(&active_base)?;
            let polled = client
                .qr_link_status_for(Some(&stored_sid))
                .await
                .map_err(ApiError::from)?;
            // Re-fetch connection after long-poll to guard against concurrent rotate/start.
            let Some(fresh_conn) = repo.get_connection(conn.id).await? else {
                return Ok(Json(json!({
                    "status": "stale",
                    "sessionId": stored_sid,
                })));
            };
            let fresh_sid = fresh_conn
                .device_link_state
                .as_ref()
                .and_then(|s| s.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if fresh_sid != stored_sid {
                return Ok(Json(json!({
                    "status": "stale",
                    "sessionId": stored_sid,
                })));
            }
            if let Some(fresh_dl) = fresh_conn.device_link_state.clone() {
                current = fresh_dl;
            }
            let wx_status = polled
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("wait");
            match wx_status {
                "confirmed" => {
                    let bot_token = polled
                        .get("botToken")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::from(botseat_core::CoreError::unavailable(
                                "wechat_qr_failed",
                                "WeChat iLink confirmed without returning botToken",
                            ))
                        })?;
                    let final_base = polled
                        .get("baseUrl")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .and_then(|u| {
                            if is_loopback_http_url(u) {
                                Some(u.trim_end_matches('/').to_owned())
                            } else {
                                validate_wechat_ilink_url(u)
                                    .ok()
                                    .map(|p| p.as_str().trim_end_matches('/').to_owned())
                            }
                        })
                        .unwrap_or(active_base);

                    let mut secrets = repo
                        .decrypt_connection_secrets(&fresh_conn, &state.config.auth_secret)
                        .await
                        .unwrap_or_else(|_| json!({}));
                    if !secrets.is_object() {
                        secrets = json!({});
                    }
                    secrets["WECHAT_BOT_TOKEN"] = json!(bot_token);
                    repo.set_connection_secrets(fresh_conn.id, &state.config.auth_secret, &secrets)
                        .await?;

                    let mut cfg = fresh_conn.config.clone();
                    if !cfg.is_object() {
                        cfg = json!({});
                    }
                    if let Some(cfg_obj) = cfg.as_object_mut() {
                        // Strip any legacy OutcomeGo bun wrapper fields and stale reply tokens upon re-link.
                        cfg_obj.remove("command");
                        cfg_obj.remove("args");
                        cfg_obj.remove("cwd");
                        cfg_obj.remove("env");
                        cfg_obj.remove("persistentState");
                        cfg_obj.remove("_wechatContextTokens");
                        let vals = cfg_obj
                            .entry("values".to_owned())
                            .or_insert_with(|| json!({}));
                        if !vals.is_object() {
                            *vals = json!({});
                        }
                        if let Some(vals_obj) = vals.as_object_mut() {
                            vals_obj.remove("_wechatContextTokens");
                            vals_obj.remove("wechatContextTokens");
                            vals_obj.insert("WECHAT_ILINK_BASE_URL".to_owned(), json!(final_base));
                            if let Some(bid) = polled
                                .get("ilinkBotId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                vals_obj.insert("WECHAT_ILINK_BOT_ID".to_owned(), json!(bid));
                            }
                            if let Some(uid) = polled
                                .get("ilinkUserId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                vals_obj.insert("WECHAT_ILINK_USER_ID".to_owned(), json!(uid));
                            }
                        }
                    }
                    repo.update_connection_state(
                        fresh_conn.id,
                        PluginConnectionStatus::Ready,
                        &cfg,
                        None,
                        None,
                    )
                    .await?;
                    repo.update_device_link_state(
                        fresh_conn.id,
                        None,
                        Some(PluginConnectionStatus::Ready),
                    )
                    .await?;
                    sqlx::query(
                        "UPDATE external_messaging_bindings SET inbound_cursor = NULL, updated_at = now() WHERE connection_id = $1",
                    )
                    .bind(fresh_conn.id)
                    .execute(&state.pool)
                    .await
                    .map_err(|e| {
                        ApiError::from(botseat_core::CoreError::unavailable(
                            "wechat_cursor_reset_failed",
                            e.to_string(),
                        ))
                    })?;
                    if let Ok(mut tx) = state.pool.begin().await {
                        let _ = EventLogRepo::append_in_tx(
                            &mut tx,
                            &NewEvent {
                                topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
                                entity_id: Some(fresh_conn.id.to_string()),
                                payload: json!({"connectionId": fresh_conn.id, "pluginKey": fresh_conn.plugin_key}),
                            },
                        )
                        .await;
                        let _ = tx.commit().await;
                    }
                    state.wakeup.notify();
                    Ok(Json(json!({
                        "status": "ready",
                        "sessionId": stored_sid,
                        "challengeGeneration": current.get("challengeGeneration").cloned().unwrap_or(json!(1)),
                    })))
                }
                "expired" => {
                    repo.update_connection_state(
                        fresh_conn.id,
                        PluginConnectionStatus::NeedsAuth,
                        &fresh_conn.config,
                        None,
                        Some("The code expired. Connect again for a new code."),
                    )
                    .await?;
                    repo.update_device_link_state(
                        fresh_conn.id,
                        None,
                        Some(PluginConnectionStatus::NeedsAuth),
                    )
                    .await?;
                    Ok(Json(json!({
                        "status": "expired",
                        "sessionExpiresAt": fixed_expires_str,
                    })))
                }
                "scaned" | "scaned_but_redirect" => {
                    if let Some(obj) = current.as_object_mut() {
                        obj.insert("status".to_owned(), json!("scanned"));
                        if wx_status == "scaned_but_redirect"
                            && let Some(host) = polled
                                .get("redirectHost")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            && let Ok(valid) = validate_wechat_redirect_host(host)
                        {
                            obj.insert(
                                "baseUrl".to_owned(),
                                json!(valid.as_str().trim_end_matches('/')),
                            );
                        }
                    }
                    repo.update_device_link_state(fresh_conn.id, Some(&current), None)
                        .await?;
                    Ok(Json(json!({ "deviceLink": current })))
                }
                _ => Ok(Json(json!({ "deviceLink": current }))),
            }
        }
        _ => Err(ApiError::bad_request(
            "invalid_device_link_action",
            "action must be start, poll, rotate, or finish",
        )),
    }
}

/// `POST /api/plugin-connections/:id/device-link/poll`
pub async fn poll_device_link(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<DeviceLinkPollRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state
        .plugins
        .check_policy(&auth, Some(&conn.plugin_key), PluginPolicyAction::Connect)?;

    let now = Utc::now();

    if let Some(ref qr) = req.qr_code_data_url {
        validate_png_qr_data_url(qr)?;
    }

    // Spec 010.5 (`FP-101`): For persistent computer-hosted device-link connectors (e.g. WhatsApp),
    // drive real `startTool` / `statusTool` / `finishTool` / `cancelTool` unless caller explicitly
    // passed mock test fields (`qrCodeDataUrl` / `linked`).
    let conn_def = load_connector_def_for_device_link(&repo, &conn.plugin_key).await;
    if req.qr_code_data_url.is_none()
        && req.linked.is_none()
        && let Some(ref dl_def) = conn_def.as_ref().and_then(|d| d.device_link.clone())
    {
        if conn.plugin_key == "wechat" {
            let custom_cmd = conn
                .config
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let use_native_wechat =
                custom_cmd.is_none_or(|c| matches!(c, "bun" | "node" | "botseat-connector"));
            if use_native_wechat {
                return drive_live_wechat_device_link(&state, &repo, &conn, &req, now).await;
            }
        }
        if let Some(transport) = crate::plugins::resolve_persistent_connector_transport(
            &state,
            &auth,
            &conn,
            conn_def.as_ref(),
        )
        .await?
        {
            return drive_live_persistent_device_link(
                &state,
                &repo,
                &conn,
                conn_def.as_ref(),
                dl_def,
                &transport,
                &req,
                now,
            )
            .await;
        }
    }

    match req.action.as_str() {
        "start" => {
            let session_id = req
                .session_id
                .unwrap_or_else(|| format!("dl-{}", Uuid::new_v4().simple()));
            let ttl = req.ttl_seconds.unwrap_or(180).clamp(15, 600);
            let expires_at = now + Duration::seconds(ttl);
            let dl_state = json!({
                "status": "pending",
                "sessionId": session_id,
                "challengeGeneration": 1,
                "sessionExpiresAt": expires_at.to_rfc3339(),
                "qrCodeDataUrl": req.qr_code_data_url,
            });
            repo.update_device_link_state(
                id,
                Some(&dl_state),
                Some(PluginConnectionStatus::NeedsAuth),
            )
            .await?;
            Ok(Json(json!({ "deviceLink": dl_state })))
        }
        "rotate" | "poll" | "finish" => {
            let current = conn.device_link_state.clone().ok_or_else(|| {
                ApiError::bad_request(
                    "plugin_link_session_invalid",
                    "No active device link session",
                )
            })?;
            let stored_sid = current
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let fixed_expires_str = current
                .get("sessionExpiresAt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let fixed_expires = DateTime::parse_from_rfc3339(fixed_expires_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);

            // Device link state transition order: deadline -> session fence -> readiness.
            if now >= fixed_expires {
                repo.update_device_link_state(id, None, Some(PluginConnectionStatus::Disconnected))
                    .await?;
                return Ok(Json(json!({
                    "status": "expired",
                    "sessionExpiresAt": fixed_expires_str,
                })));
            }

            if let Some(ref provided_sid) = req.session_id
                && provided_sid != stored_sid
            {
                return Ok(Json(
                    json!({ "status": "stale", "sessionId": provided_sid }),
                ));
            }

            let cur_gen = current
                .get("challengeGeneration")
                .and_then(Value::as_u64)
                .unwrap_or(1);

            if req.action == "finish" || req.linked == Some(true) {
                repo.update_device_link_state(id, None, Some(PluginConnectionStatus::Ready))
                    .await?;
                return Ok(Json(json!({
                    "status": "ready",
                    "sessionId": stored_sid,
                    "challengeGeneration": cur_gen,
                })));
            }

            if req.action == "rotate" {
                // Challenge rotation increments generation monotonically and NEVER extends fixed sessionExpiresAt!
                let next_gen = cur_gen + 1;
                let updated = json!({
                    "status": "pending",
                    "sessionId": stored_sid,
                    "challengeGeneration": next_gen,
                    "sessionExpiresAt": fixed_expires_str,
                    "qrCodeDataUrl": req.qr_code_data_url.or_else(|| current.get("qrCodeDataUrl").and_then(Value::as_str).map(str::to_owned)),
                });
                repo.update_device_link_state(id, Some(&updated), None)
                    .await?;
                return Ok(Json(json!({ "deviceLink": updated })));
            }

            Ok(Json(json!({ "deviceLink": current })))
        }
        _ => Err(ApiError::bad_request(
            "plugin_link_session_invalid",
            "Unsupported device-link action",
        )),
    }
}

/// `POST /api/plugin-connections/:id/device-link/cancel`
pub async fn cancel_device_link(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::Disconnect,
    )?;
    let conn_def = load_connector_def_for_device_link(&repo, &conn.plugin_key).await;
    if let Some(ref dl_def) = conn_def.as_ref().and_then(|d| d.device_link.clone())
        && let Some(sid) = conn
            .device_link_state
            .as_ref()
            .and_then(|s| s.get("sessionId"))
            .and_then(Value::as_str)
        && let Ok(Some(transport)) = crate::plugins::resolve_persistent_connector_transport(
            &state,
            &auth,
            &conn,
            conn_def.as_ref(),
        )
        .await
    {
        let _ = transport
            .call_tool(&dl_def.cancel_tool, json!({ "sessionId": sid }))
            .await;
    }
    repo.update_device_link_state(id, None, Some(PluginConnectionStatus::Disconnected))
        .await?;
    Ok(Json(json!({ "status": "idle", "cancelled": true })))
}

async fn load_connector_def_for_device_link(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<PluginConnectorDef> {
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await
        && let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest)
        && let Some(c) = manifest.connections.into_iter().next()
    {
        return Some(c);
    }
    find_builtin_manifest(plugin_key).and_then(|m| m.connections.into_iter().next())
}

fn epoch_ms_to_rfc3339(val: Option<&Value>, fallback: DateTime<Utc>) -> String {
    if let Some(ms) = val.and_then(Value::as_i64)
        && let Some(dt) = DateTime::from_timestamp_millis(ms)
    {
        return dt.to_rfc3339();
    }
    if let Some(s) = val.and_then(Value::as_str)
        && !s.trim().is_empty()
    {
        return s.to_owned();
    }
    fallback.to_rfc3339()
}

async fn mark_persistent_device_link_ready(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &botseat_core::models::PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    transport: &botseat_plugins::SupervisedConnectorTransport,
) -> ApiResult<()> {
    let mut cfg = conn.config.clone();
    if let Ok(discovered) = transport.list_tools().await {
        let visible = filter_bot_visible_tools(conn_def, &discovered);
        cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
    }
    repo.update_connection_state(conn.id, PluginConnectionStatus::Ready, &cfg, None, None)
        .await?;
    repo.update_device_link_state(conn.id, None, Some(PluginConnectionStatus::Ready))
        .await?;
    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
            entity_id: Some(conn.id.to_string()),
            payload: json!({ "connectionId": conn.id, "pluginKey": conn.plugin_key }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn drive_live_persistent_device_link(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &botseat_core::models::PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    dl_def: &botseat_plugins::manifest::ConnectorDeviceLinkDef,
    transport: &botseat_plugins::SupervisedConnectorTransport,
    req: &DeviceLinkPollRequest,
    now: DateTime<Utc>,
) -> ApiResult<Json<Value>> {
    // When localized setup instructions exist in the manifest (`instructions_i18n`), let the
    // frontend render the locale-appropriate text instead of pinning English-only `instructions`.
    let instructions = conn_def.and_then(|d| d.setup.as_ref()).and_then(|s| {
        if s.instructions_i18n.is_empty() {
            s.instructions.clone()
        } else {
            None
        }
    });

    match req.action.as_str() {
        "start" | "rotate" => {
            if req.action == "rotate"
                && let Some(prev_sid) = conn
                    .device_link_state
                    .as_ref()
                    .and_then(|s| s.get("sessionId"))
                    .and_then(Value::as_str)
            {
                let _ = transport
                    .call_tool(&dl_def.cancel_tool, json!({ "sessionId": prev_sid }))
                    .await;
            }

            let start_res = transport.call_tool(&dl_def.start_tool, json!({})).await;
            let start_payload = match start_res {
                Ok(res) if !res.is_error => parse_mcp_call_json_content(&res),
                Ok(res) => {
                    // Fallback check: account may already be linked & ready (e.g. reconnecting persisted state)
                    if let Ok(st_res) = transport.call_tool(&dl_def.status_tool, json!({})).await
                        && !st_res.is_error
                    {
                        let st = parse_mcp_call_json_content(&st_res);
                        if st.get("linked").and_then(Value::as_bool) == Some(true) {
                            mark_persistent_device_link_ready(
                                state, repo, conn, conn_def, transport,
                            )
                            .await?;
                            return Ok(Json(json!({ "status": "ready" })));
                        }
                    }
                    let msg = res
                        .content
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|i| i.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("Failed to start device pairing");
                    return Err(ApiError::unavailable("plugin_device_link_failed", msg));
                }
                Err(err) => return Err(ApiError::from(err.to_core_error())),
            };

            let sid = start_payload
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("dl-{}", Uuid::new_v4().simple()));
            // Spec 010.7: Signal's `startLink` returns a QR URI without awaiting approval until
            // `finish_link` is invoked in the background. Kick off `finish_tool` immediately so
            // the desktop 2-second `poll` loop converges to `ready` once approved on the phone.
            if conn.plugin_key == "signal" {
                match transport
                    .call_tool(&dl_def.finish_tool, json!({ "sessionId": sid }))
                    .await
                {
                    Ok(res) if !res.is_error => {}
                    Ok(res) => {
                        let _ = transport
                            .call_tool(&dl_def.cancel_tool, json!({ "sessionId": sid }))
                            .await;
                        let msg = res
                            .content
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|i| i.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("Failed to start awaiting Signal device approval");
                        return Err(ApiError::unavailable("plugin_device_link_failed", msg));
                    }
                    Err(err) => {
                        let _ = transport
                            .call_tool(&dl_def.cancel_tool, json!({ "sessionId": sid }))
                            .await;
                        return Err(ApiError::from(err.to_core_error()));
                    }
                }
            }
            let qr = start_payload
                .get("qrCodeDataUrl")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(ref q) = qr {
                validate_png_qr_data_url(q)?;
            }
            let challenge_gen = start_payload
                .get("challengeGeneration")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let session_expires_at = epoch_ms_to_rfc3339(
                start_payload.get("sessionExpiresAt"),
                now + Duration::seconds(600),
            );
            let expires_at =
                epoch_ms_to_rfc3339(start_payload.get("expiresAt"), now + Duration::seconds(60));
            let dl_state = json!({
                "status": "pending",
                "sessionId": sid,
                "challengeGeneration": challenge_gen,
                "sessionExpiresAt": session_expires_at,
                "expiresAt": expires_at,
                "qrCodeDataUrl": qr,
                "instructions": instructions,
            });
            repo.update_device_link_state(
                conn.id,
                Some(&dl_state),
                Some(PluginConnectionStatus::NeedsAuth),
            )
            .await?;
            Ok(Json(json!({ "deviceLink": dl_state })))
        }
        "poll" | "finish" => {
            let current = conn.device_link_state.clone().unwrap_or_else(|| json!({}));
            let stored_sid = current
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| req.session_id.clone())
                .unwrap_or_default();

            if req.action == "finish" && !stored_sid.is_empty() {
                let _ = transport
                    .call_tool(&dl_def.finish_tool, json!({ "sessionId": stored_sid }))
                    .await;
            }

            let status_res = transport
                .call_tool(&dl_def.status_tool, json!({}))
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?;
            let st = parse_mcp_call_json_content(&status_res);

            if st.get("linked").and_then(Value::as_bool) == Some(true) {
                mark_persistent_device_link_ready(state, repo, conn, conn_def, transport).await?;
                return Ok(Json(json!({
                    "status": "ready",
                    "sessionId": stored_sid,
                })));
            }

            let linking = st.get("linking").and_then(Value::as_bool).unwrap_or(false);
            let recovering = st
                .get("recovering")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if linking || recovering {
                let challenge = st.get("challenge");
                let qr = challenge
                    .and_then(|c| c.get("qrCodeDataUrl"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(ref q) = qr {
                    validate_png_qr_data_url(q)?;
                }
                let challenge_gen = challenge
                    .and_then(|c| c.get("generation"))
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| {
                        current
                            .get("challengeGeneration")
                            .and_then(Value::as_u64)
                            .unwrap_or(1)
                    });
                let fixed_session_exp = current
                    .get("sessionExpiresAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| (now + Duration::seconds(600)).to_rfc3339());
                let expires_at = epoch_ms_to_rfc3339(
                    challenge.and_then(|c| c.get("expiresAt")),
                    now + Duration::seconds(20),
                );
                let live_sid = st
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(stored_sid);
                let phase = st.get("phase").and_then(Value::as_str);
                let dl_status = if recovering || phase == Some("syncing") {
                    "syncing"
                } else if qr.is_some() {
                    "pending"
                } else {
                    "starting"
                };
                let updated = json!({
                    "status": dl_status,
                    "sessionId": live_sid,
                    "challengeGeneration": challenge_gen,
                    "sessionExpiresAt": fixed_session_exp,
                    "expiresAt": expires_at,
                    "qrCodeDataUrl": if dl_status == "syncing" { None } else { qr },
                    "instructions": instructions,
                });
                repo.update_device_link_state(conn.id, Some(&updated), None)
                    .await?;
                return Ok(Json(json!({ "deviceLink": updated })));
            }

            let auth_err = st
                .get("authorizationError")
                .and_then(Value::as_str)
                .map(str::to_owned);
            repo.update_device_link_state(
                conn.id,
                None,
                Some(if auth_err.is_some() {
                    PluginConnectionStatus::Error
                } else {
                    PluginConnectionStatus::Disconnected
                }),
            )
            .await?;
            if let Some(ref err_msg) = auth_err {
                let _ = repo
                    .update_connection_state(
                        conn.id,
                        PluginConnectionStatus::Error,
                        &conn.config,
                        None,
                        Some(err_msg),
                    )
                    .await;
            }
            Ok(Json(json!({
                "status": "expired",
                "authorizationError": auth_err,
            })))
        }
        _ => Err(ApiError::bad_request(
            "plugin_link_session_invalid",
            "Unsupported device-link action",
        )),
    }
}

fn validate_png_qr_data_url(raw: &str) -> ApiResult<()> {
    if raw.len() > MAX_QR_DATA_URL_BYTES {
        return Err(ApiError::bad_request(
            "plugin_link_qr_too_large",
            format!("QR PNG data URL exceeds {MAX_QR_DATA_URL_BYTES} bytes"),
        ));
    }
    if !raw.starts_with("data:image/png;base64,") {
        return Err(ApiError::bad_request(
            "plugin_link_qr_invalid",
            "Device link QR code must be a data:image/png;base64,... URL",
        ));
    }
    let b64 = raw.trim_start_matches("data:image/png;base64,");
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| {
            ApiError::bad_request(
                "plugin_link_qr_invalid",
                "Invalid Base64 in QR PNG data URL",
            )
        })?;
    Ok(())
}

// -----------------------------------------------------------------------------
// Two-Stage Plugin File Transfers (`prepare` -> `execute`, `assets` SHA-256, `uncertain` on failure)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareFileTransferRequest {
    pub call_id: String,
    pub direction: String, // "upload" | "download"
    pub asset_sha256: String,
    pub byte_size: u64,
}

/// `POST /api/plugin-connections/:id/file-transfers/prepare`
pub async fn prepare_file_transfer(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<PrepareFileTransferRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::InvokeTool,
    )?;
    if !matches!(req.direction.as_str(), "upload" | "download") {
        return Err(ApiError::bad_request(
            "invalid_transfer_direction",
            "Direction must be 'upload' or 'download'",
        ));
    }
    if req.asset_sha256.len() != 64 || !req.asset_sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request(
            "invalid_asset_sha256",
            "assetSha256 must be a 64-character hex digest",
        ));
    }

    let fingerprint = sha256_hex_bytes(
        format!(
            "{}:{}:{}:{}",
            id,
            req.direction,
            req.asset_sha256.to_ascii_lowercase(),
            req.byte_size
        )
        .as_bytes(),
    );

    let mut map = state.plugins.file_transfers.lock().expect("file_transfers");
    if let Some(existing) = map.get(&req.call_id) {
        if existing.fingerprint != fingerprint {
            return Err(ApiError::conflict(
                "plugin_call_conflict",
                "File transfer callId reused with mismatched fingerprint",
            ));
        }
        return Ok(Json(json!({ "transfer": existing })));
    }

    let transfer = PreparedFileTransfer {
        call_id: req.call_id.clone(),
        connection_id: id,
        direction: req.direction,
        asset_sha256: req.asset_sha256.to_ascii_lowercase(),
        byte_size: req.byte_size,
        fingerprint,
        status: "prepared".to_owned(),
        created_at: Utc::now(),
    };
    map.insert(req.call_id, transfer.clone());
    Ok(Json(json!({ "transfer": transfer })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteFileTransferRequest {
    pub call_id: String,
    pub fingerprint: String,
    #[serde(default)]
    pub simulate_disconnect: bool,
}

/// `POST /api/plugin-connections/:id/file-transfers/execute`
pub async fn execute_file_transfer(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ExecuteFileTransferRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::InvokeTool,
    )?;
    let mut map = state.plugins.file_transfers.lock().expect("file_transfers");
    let transfer = map.get_mut(&req.call_id).ok_or_else(|| {
        ApiError::not_found(
            "file_transfer_not_prepared",
            "File transfer must be prepared before execute",
        )
    })?;
    if transfer.connection_id != id || transfer.fingerprint != req.fingerprint {
        return Err(ApiError::conflict(
            "plugin_call_conflict",
            "File transfer execute fingerprint does not match prepared transfer",
        ));
    }

    // Never replay an uncertain or completed write upload!
    if transfer.status == "uncertain" {
        return Err(ApiError::conflict(
            "plugin_call_outcome_unknown",
            "Write file upload previously entered 'uncertain' state and must not be replayed",
        ));
    }
    if transfer.status == "completed" {
        return Ok(Json(
            json!({ "idempotentReplay": true, "transfer": transfer.clone() }),
        ));
    }

    if req.simulate_disconnect && transfer.direction == "upload" {
        transfer.status = "uncertain".to_owned();
        return Ok(Json(json!({ "transfer": transfer.clone() })));
    }

    transfer.status = "completed".to_owned();
    Ok(Json(json!({ "transfer": transfer.clone() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_desktop_loopback_and_deep_link_redirect_uris() {
        assert_eq!(
            validate_desktop_redirect_uri("http://127.0.0.1:41234/callback").unwrap(),
            "http://127.0.0.1:41234/callback"
        );
        assert_eq!(
            validate_desktop_redirect_uri("botseat://app/v1/oauth/callback").unwrap(),
            "botseat://app/v1/oauth/callback"
        );

        for invalid in [
            "",
            "https://evil.example/callback",
            "http://localhost:41234/callback",
            "http://127.0.0.1/callback",
            "http://127.0.0.1:80/callback",
            "http://127.0.0.1:1023/callback",
            "http://127.0.0.1:41234/other",
            "http://127.0.0.1:41234/callback?foo=1",
            "http://127.0.0.1:41234/callback#frag",
            "http://user:pass@127.0.0.1:41234/callback",
            "botseat://other/v1/oauth/callback",
            "botseat://app/v1/settings",
            "botseat://app/v1/oauth/callback?code=1",
        ] {
            let err = validate_desktop_redirect_uri(invalid).unwrap_err();
            let ApiError::Core(core_err) = err else {
                panic!("expected Core error for input={invalid}");
            };
            assert_eq!(
                core_err.to_envelope().error.code,
                "plugin_oauth_redirect_invalid",
                "input={invalid}"
            );
        }
    }

    #[test]
    fn resolves_oauth_callback_mode_and_validates_settings() {
        assert_eq!(
            resolve_oauth_callback_mode(Some("https://botseat.example.com"), &json!({})),
            OAuthCallbackMode::Server
        );
        assert_eq!(
            resolve_oauth_callback_mode(Some("http://127.0.0.1:8787"), &json!({})),
            OAuthCallbackMode::Manual
        );
        assert_eq!(
            resolve_oauth_callback_mode(None, &json!({ "oauthCallbackMode": "desktop" })),
            OAuthCallbackMode::Desktop
        );
        assert_eq!(
            resolve_oauth_callback_mode(
                Some("https://botseat.example.com"),
                &json!({ "oauthCallbackMode": "manual" })
            ),
            OAuthCallbackMode::Manual
        );

        assert_eq!(
            validate_oauth_callback_mode_setting("desktop").unwrap(),
            "desktop"
        );
        assert!(validate_oauth_callback_mode_setting("invalid").is_err());

        assert_eq!(validate_oauth_loopback_port(0).unwrap(), 0);
        assert_eq!(validate_oauth_loopback_port(41234).unwrap(), 41234);
        assert!(validate_oauth_loopback_port(80).is_err());
        assert!(validate_oauth_loopback_port(1023).is_err());
    }

    #[test]
    fn constant_time_state_comparison_matches_exact_strings() {
        assert!(constant_time_str_eq(
            "state-abc-12345678",
            "state-abc-12345678"
        ));
        assert!(!constant_time_str_eq(
            "state-abc-12345678",
            "state-abc-12345679"
        ));
        assert!(!constant_time_str_eq("short", "longer-string"));
    }
}

#[cfg(test)]
mod oauth_validation_tests {
    use super::*;

    #[test]
    fn authorization_endpoint_requires_https_or_loopback_http() {
        assert!(
            validate_oauth_authorization_endpoint("https://accounts.google.com/o/oauth2/v2/auth")
                .is_ok()
        );
        assert!(validate_oauth_authorization_endpoint("http://127.0.0.1:9000/auth").is_ok());
        assert!(validate_oauth_authorization_endpoint("http://localhost:8080/auth").is_ok());

        for bad in [
            "http://evil.example.com/auth",
            "https://accounts.google.com@evil.example.com/auth",
            "https://user:pass@accounts.google.com/auth",
            "http://user@127.0.0.1:9000/auth",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "botseat://app/v1/share",
            "not-a-url",
        ] {
            assert!(
                validate_oauth_authorization_endpoint(bad).is_err(),
                "must reject authorizationEndpoint: {bad}"
            );
        }
    }

    #[test]
    fn redirect_uri_enforces_strict_scheme_allowlist() {
        assert!(
            validate_oauth_redirect_uri("https://botseat.example.com/api/v0/plugin-oauth/callback")
                .is_ok()
        );
        assert!(validate_oauth_redirect_uri("botseat://app/v1/oauth/callback").is_ok());
        assert!(validate_oauth_redirect_uri("http://127.0.0.1:8787/callback").is_ok());
        assert!(validate_oauth_redirect_uri("http://localhost:8787/callback").is_ok());

        for bad in [
            "http://evil.example.com/callback",
            "https://trusted.example.com@evil.example.com/callback",
            "https://user:pass@botseat.example.com/api/v0/plugin-oauth/callback",
            "http://user@127.0.0.1:8787/callback",
            "botseat://user@app/v1/oauth/callback",
            "javascript:alert(1)",
            "file:///tmp/cb",
            "intent://evil",
            "ftp://example.com/cb",
            "",
        ] {
            assert!(
                validate_oauth_redirect_uri(bad).is_err(),
                "must reject redirectUri: {bad}"
            );
        }
    }

    #[test]
    fn mobile_oauth_callback_request_contract_deserializes() {
        let req: OAuthCallbackRequest =
            serde_json::from_str(r#"{"state":"st-abc1234567890123","code":"auth-code-xyz"}"#)
                .expect("mobile OAuth callback JSON must deserialize");
        assert_eq!(req.state, "st-abc1234567890123");
        assert_eq!(req.code.as_deref(), Some("auth-code-xyz"));
    }

    #[test]
    fn mobile_oauth_deep_link_and_start_request_contract() {
        let link = build_mobile_oauth_deep_link("st_123+abc", "code/xyz=1&2");
        assert!(link.starts_with("botseat://app/v1/oauth/callback?"));
        let parsed = Url::parse(&link).expect("deep link must parse");
        let pairs: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(pairs.get("state").map(String::as_str), Some("st_123+abc"));
        assert_eq!(pairs.get("code").map(String::as_str), Some("code/xyz=1&2"));

        let default_start: StartOAuthRequest = serde_json::from_str(
            r#"{
                "authorizationEndpoint": "https://accounts.google.com/o/oauth2/v2/auth",
                "clientId": "cid-1",
                "redirectUri": "botseat://app/v1/oauth/callback"
            }"#,
        )
        .expect("default StartOAuthRequest must deserialize");
        assert!(!default_start.mobile_handoff);

        let mobile_start: StartOAuthRequest = serde_json::from_str(
            r#"{
                "authorizationEndpoint": "https://accounts.google.com/o/oauth2/v2/auth",
                "clientId": "cid-1",
                "redirectUri": "https://botseat.example.com/api/v0/plugin-oauth/callback",
                "mobileHandoff": true
            }"#,
        )
        .expect("mobile StartOAuthRequest must deserialize");
        assert!(mobile_start.mobile_handoff);
    }
}
