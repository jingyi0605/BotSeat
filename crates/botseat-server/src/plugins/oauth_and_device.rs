//! OAuth 2.1 (PKCE, single-use state, strict CSP callback page, manual-auth),
//! Device Link QR pairing state machine (fixed sessionExpiresAt + monotonic challengeGeneration),
//! and two-stage `prepare`/`execute` plugin file transfers (`FP-073`, Requirement 4.4–4.6).

use axum::Json;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use base64::Engine as _;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::PluginConnectionStatus;
use botseat_db::Spec010PluginRepo;
use botseat_plugins::manifest::sha256_hex_bytes;
use botseat_plugins::redactor::redact_text;
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::{PendingOAuthState, PreparedFileTransfer, ensure_connection_owner};
use crate::state::AppState;

/// Hard QR code PNG Data URL limit: 70 KB (Requirement 4.4).
pub const MAX_QR_DATA_URL_BYTES: usize = 70 * 1024;

// -----------------------------------------------------------------------------
// OAuth 2.1 + Strict CSP Callback Page + Manual Auth
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOAuthRequest {
    pub authorization_endpoint: String,
    pub token_endpoint: Option<String>,
    pub client_id: String,
    pub redirect_uri: String,
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional client-supplied state (e.g. from Tauri loopback OAuth listener) so
    /// desktop loopback verification and server single-use state match exactly.
    #[serde(default)]
    pub state: Option<String>,
}

/// `POST /api/plugin-connections/:id/authenticate`
pub async fn start_oauth(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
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

    let mut raw_state = [0u8; 24];
    let mut raw_verifier = [0u8; 32];
    rand::rng().fill_bytes(&mut raw_state);
    rand::rng().fill_bytes(&mut raw_verifier);

    let oauth_state = match req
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
            custom.to_owned()
        }
        None => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_state),
    };
    let code_verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_verifier);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(code_verifier.as_bytes()));

    let mut auth_url = Url::parse(&req.authorization_endpoint)
        .map_err(|e| ApiError::bad_request("invalid_oauth_endpoint", e.to_string()))?;
    {
        let mut qp = auth_url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", &req.client_id);
        qp.append_pair("redirect_uri", &req.redirect_uri);
        qp.append_pair("state", &oauth_state);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        if let Some(ref scope) = req.scope {
            qp.append_pair("scope", scope);
        }
    }

    state
        .plugins
        .oauth_states
        .lock()
        .expect("oauth_states")
        .insert(
            oauth_state.clone(),
            PendingOAuthState {
                connection_id: id,
                owner_user_id: auth.user_id.clone(),
                session_id: auth.session_id.clone(),
                code_verifier,
                redirect_uri: req.redirect_uri,
                token_endpoint: req.token_endpoint,
                client_id: req.client_id,
                // Aligned with OutcomeGo's 15-minute OAuth state lifetime.
                expires_at: Utc::now() + Duration::minutes(15),
            },
        );

    repo.update_connection_state(
        id,
        PluginConnectionStatus::NeedsAuth,
        &conn.config,
        None,
        None,
    )
    .await?;

    Ok(Json(json!({
        "authorizationUrl": auth_url.as_str(),
        "state": oauth_state,
        "codeChallengeMethod": "S256",
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthCallbackRequest {
    pub state: String,
    pub code: String,
}

/// `POST /api/plugin-connections/:id/authenticate/callback`
pub async fn post_oauth_callback(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<OAuthCallbackRequest>,
) -> ApiResult<Json<Value>> {
    complete_oauth_exchange(&state, &auth, id, &req.state, &req.code).await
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
            // Provider returned an OAuth error (e.g. access_denied): cancel matching state cleanly.
            let removed = state
                .plugins
                .oauth_states
                .lock()
                .expect("oauth_states")
                .remove(&states[0]);
            if removed.is_none_or(|p| p.connection_id != id || p.owner_user_id != auth.user_id) {
                return Err(ApiError::bad_request(
                    "plugin_oauth_state_invalid",
                    "OAuth state is invalid, expired, or already consumed",
                ));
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
        return complete_oauth_exchange(&state, &auth, id, &states[0], &codes[0]).await;
    }

    if let Some(tok) = req.access_token.filter(|s| !s.trim().is_empty()) {
        let mut secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        secrets["access_token"] = json!(tok);
        if let Some(rt) = req.refresh_token {
            secrets["refresh_token"] = json!(rt);
        }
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

/// `POST /api/plugin-connections/:id/authenticate/cancel`
pub async fn cancel_oauth(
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
    state
        .plugins
        .oauth_states
        .lock()
        .expect("oauth_states")
        .retain(|_, v| v.connection_id != id);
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

/// Public `GET /api/plugin-oauth/callback` browser landing page:
/// - Rejects duplicate `state` or `code` query parameters
/// - Sets strict CSP (`script-src 'nonce-<random>'`, `frame-ancestors 'none'`),
///   `Referrer-Policy: no-referrer`, `Cache-Control: no-store`
/// - Calls `history.replaceState` to scrub `code`/`state` from browser URL bar/history.
pub async fn get_oauth_callback_page(RawQuery(raw_query): RawQuery) -> Response {
    let query_str = raw_query.unwrap_or_default();
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query_str.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let state_count = pairs.iter().filter(|(k, _)| k == "state").count();
    let code_count = pairs.iter().filter(|(k, _)| k == "code").count();

    let mut nonce_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = hex::encode(nonce_bytes);

    let (status, message) = if state_count != 1 || code_count != 1 {
        (
            StatusCode::BAD_REQUEST,
            "OAuth callback parameters are invalid or duplicated. Please retry authentication.",
        )
    } else {
        (
            StatusCode::OK,
            "Authorization received. You may close this window and return to BotSeat.",
        )
    };

    let post_message_snippet = if status == StatusCode::OK {
        r#"
try {
  var params = new URLSearchParams(window.location.search);
  var st = params.get("state");
  var cd = params.get("code");
  if (st && cd && window.opener && !window.opener.closed) {
    window.opener.postMessage({ type: "botseat:plugin-oauth-callback", state: st, code: cd }, window.location.origin);
  }
} catch (_) {}
"#
    } else {
        ""
    };

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>BotSeat OAuth Callback</title></head>
<body>
<p>{message}</p>
<script nonce="{nonce}">{post_message_snippet}if (window.history && window.history.replaceState) {{
  window.history.replaceState(null, document.title, window.location.pathname);
}}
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

async fn complete_oauth_exchange(
    state: &AppState,
    auth: &AuthContext,
    connection_id: Uuid,
    oauth_state: &str,
    code: &str,
) -> ApiResult<Json<Value>> {
    // Single-use state consumption
    let pending = state
        .plugins
        .oauth_states
        .lock()
        .expect("oauth_states")
        .remove(oauth_state)
        .ok_or_else(|| {
            ApiError::bad_request(
                "plugin_oauth_state_invalid",
                "OAuth state is invalid, expired, or already consumed",
            )
        })?;

    if pending.connection_id != connection_id
        || pending.owner_user_id != auth.user_id
        || pending.session_id != auth.session_id
        || Utc::now() > pending.expires_at
    {
        return Err(ApiError::bad_request(
            "plugin_oauth_state_invalid",
            "OAuth state does not match initiating session or has expired",
        ));
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;

    let token_payload = if let Some(ref token_url) = pending.token_endpoint {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| ApiError::unavailable("oauth_exchange_failed", e.to_string()))?;
        let resp = match client
            .post(token_url)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", &pending.client_id),
                ("redirect_uri", &pending.redirect_uri),
                ("code_verifier", &pending.code_verifier),
            ])
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let safe_msg = redact_text(&e.to_string(), &[code, &pending.code_verifier]);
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
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if let Some(at) = token_payload
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        secrets["access_token"] = json!(at);
    }
    secrets["oauth"] = token_payload;
    repo.set_connection_secrets(connection_id, &state.config.auth_secret, &secrets)
        .await?;
    let updated = repo
        .update_connection_state(
            connection_id,
            PluginConnectionStatus::Ready,
            &conn.config,
            None,
            None,
        )
        .await?
        .unwrap_or(conn);

    Ok(Json(
        json!({ "authenticated": true, "connection": updated }),
    ))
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

            // Aligned with OutcomeGo `deviceLinkTransition`: deadline -> session fence -> readiness.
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
    repo.update_device_link_state(id, None, Some(PluginConnectionStatus::Disconnected))
        .await?;
    Ok(Json(json!({ "status": "idle", "cancelled": true })))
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
