//! OAuth access-token refresh shared by the server and the worker.
//!
//! Remote MCP providers such as Notion issue short-lived access tokens plus a refresh token that
//! is rotated on every use. Whoever calls the provider (server or worker) must refresh a token
//! that is about to expire, and must refresh once more when the provider rejects a token with
//! HTTP 401, before asking the user to sign in again.
//!
//! This module holds only the token logic and the token-endpoint request. Callers run
//! [`refresh_oauth_secrets`] while holding the connection row lock (see
//! `Spec010PluginRepo::with_connection_locked`) and persist the returned secrets, so
//! concurrent refreshes from different processes never reuse a rotated refresh token.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};

use crate::redactor::redact_text;

/// Refresh tokens that expire within this window before using them.
pub const ACCESS_TOKEN_REFRESH_SKEW_SECS: i64 = 60;

/// Providers that omit `expires_in` are assumed to issue one-hour access tokens.
const DEFAULT_ACCESS_TOKEN_LIFETIME_SECS: i64 = 3600;

const TOKEN_REFRESH_TIMEOUT: StdDuration = StdDuration::from_secs(15);

/// When to contact the token endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthRefreshMode {
    /// Refresh only when the stored access token is missing or expires within
    /// [`ACCESS_TOKEN_REFRESH_SKEW_SECS`].
    IfExpiring,
    /// The provider rejected `rejected_token` (HTTP 401). Refresh unless another caller already
    /// replaced that token, in which case the newer stored token is returned as-is.
    Rejected { rejected_token: Option<String> },
}

/// Why a usable access token could not be obtained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthRefreshError {
    /// No refresh token, no token endpoint, or the provider rejected the grant
    /// (`invalid_grant`, HTTP 401, ...). The user must sign in again.
    ReauthorizationRequired(String),
    /// Network failure, HTTP 429/5xx, or a malformed response. The grant is kept and a later
    /// call may succeed.
    Temporary(String),
}

impl OAuthRefreshError {
    pub fn message(&self) -> &str {
        match self {
            Self::ReauthorizationRequired(m) | Self::Temporary(m) => m,
        }
    }
}

/// A usable access token and, when a refresh happened, the secrets to persist.
#[derive(Debug, Clone, PartialEq)]
pub struct OAuthRefreshOutcome {
    pub access_token: String,
    /// `Some` when the token endpoint issued new tokens; `None` when the stored token was reused.
    pub updated_secrets: Option<Value>,
}

fn first_non_empty<'a>(candidates: impl IntoIterator<Item = Option<&'a Value>>) -> Option<String> {
    candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The stored OAuth access token, across native and legacy secret shapes.
pub fn extract_access_token(secrets: &Value) -> Option<String> {
    let oauth = secrets.get("oauth");
    let oauth_tokens = oauth.and_then(|o| o.get("tokens"));
    first_non_empty([
        oauth.and_then(|o| o.get("accessToken")),
        oauth.and_then(|o| o.get("access_token")),
        oauth_tokens.and_then(|t| t.get("access_token")),
        oauth_tokens.and_then(|t| t.get("accessToken")),
        secrets.get("access_token"),
    ])
}

/// The stored OAuth refresh token, across native and legacy secret shapes.
pub fn extract_refresh_token(secrets: &Value) -> Option<String> {
    let oauth = secrets.get("oauth");
    let oauth_tokens = oauth.and_then(|o| o.get("tokens"));
    first_non_empty([
        oauth.and_then(|o| o.get("refreshToken")),
        oauth.and_then(|o| o.get("refresh_token")),
        oauth_tokens.and_then(|t| t.get("refresh_token")),
        oauth_tokens.and_then(|t| t.get("refreshToken")),
        secrets.get("refresh_token"),
    ])
}

/// The absolute access-token expiry, when the provider reported one.
pub fn extract_expires_at(secrets: &Value) -> Option<DateTime<Utc>> {
    secrets
        .get("oauth")
        .and_then(|o| o.get("expiresAt").or_else(|| o.get("expires_at")))
        .or_else(|| secrets.get("expires_at"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

/// The OAuth token endpoint recorded for this connection at sign-in.
pub fn oauth_token_endpoint(config: &Value) -> Option<&str> {
    non_empty_str(config.get("oauthMeta").and_then(|m| m.get("tokenEndpoint")))
}

/// Whether the connection was authorized through OAuth and can refresh its access token.
pub fn is_refreshable_oauth_connection(config: &Value) -> bool {
    oauth_token_endpoint(config).is_some()
}

/// The stored access token when it is present and does not expire within the skew window.
/// Tokens without a recorded expiry are treated as valid; a later 401 triggers a refresh.
pub fn usable_access_token(secrets: &Value, now: DateTime<Utc>) -> Option<String> {
    let token = extract_access_token(secrets)?;
    match extract_expires_at(secrets) {
        Some(exp) if exp <= now + Duration::seconds(ACCESS_TOKEN_REFRESH_SKEW_SECS) => None,
        _ => Some(token),
    }
}

/// Whether a token-endpoint error means the grant is gone for good.
pub fn is_terminal_oauth_refresh_error(status: reqwest::StatusCode, body: Option<&Value>) -> bool {
    let err_code = body
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    if matches!(
        err_code.as_deref(),
        Some("invalid_grant" | "unauthorized_client" | "invalid_client" | "access_denied")
    ) {
        return true;
    }
    // A plain 401 from the token endpoint is terminal; 429/5xx are transient.
    status == reqwest::StatusCode::UNAUTHORIZED
}

/// Obtain a usable access token from locked connection `config` / `secrets`, refreshing it
/// through the token endpoint when `mode` requires. The caller must hold the connection row
/// lock and persist [`OAuthRefreshOutcome::updated_secrets`] before releasing it.
pub async fn refresh_oauth_secrets(
    config: &Value,
    secrets: &Value,
    mode: &OAuthRefreshMode,
) -> Result<OAuthRefreshOutcome, OAuthRefreshError> {
    let stored = extract_access_token(secrets);
    let reuse_stored = match mode {
        OAuthRefreshMode::IfExpiring => usable_access_token(secrets, Utc::now()).is_some(),
        // Another caller already replaced the rejected token while we waited for the lock.
        OAuthRefreshMode::Rejected { rejected_token } => stored
            .as_deref()
            .zip(rejected_token.as_deref())
            .is_some_and(|(current, rejected)| current != rejected.trim()),
    };
    if reuse_stored && let Some(access_token) = stored {
        return Ok(OAuthRefreshOutcome {
            access_token,
            updated_secrets: None,
        });
    }

    let (Some(refresh_token), Some(endpoint)) =
        (extract_refresh_token(secrets), oauth_token_endpoint(config))
    else {
        return Err(OAuthRefreshError::ReauthorizationRequired(
            "OAuth access token expired and cannot be refreshed automatically".to_owned(),
        ));
    };

    let payload = request_token_refresh(config, secrets, endpoint, &refresh_token).await?;
    let access_token = non_empty_str(payload.get("access_token"))
        .map(str::to_owned)
        .ok_or_else(|| {
            OAuthRefreshError::Temporary("OAuth refresh response omitted access_token".to_owned())
        })?;
    let updated = apply_refreshed_tokens(secrets, &payload, &refresh_token, Utc::now());
    Ok(OAuthRefreshOutcome {
        access_token,
        updated_secrets: Some(updated),
    })
}

async fn request_token_refresh(
    config: &Value,
    secrets: &Value,
    endpoint: &str,
    refresh_token: &str,
) -> Result<Value, OAuthRefreshError> {
    let meta = config.get("oauthMeta");
    let meta_str = |key: &str| non_empty_str(meta.and_then(|m| m.get(key)));
    let client_id = meta_str("clientId");
    let auth_method = meta_str("tokenEndpointAuthMethod");
    let client_secret = if auth_method == Some("none") {
        None
    } else {
        [
            "OAUTH_DYNAMIC_CLIENT_SECRET",
            "OAUTH_CLIENT_SECRET",
            "GOOGLE_CLIENT_SECRET",
            "ONEDRIVE_CLIENT_SECRET",
            "clientSecret",
        ]
        .into_iter()
        .find_map(|key| non_empty_str(secrets.get(key)))
    };

    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    if let Some(resource) = meta_str("resource") {
        form.push(("resource", resource));
    }

    let client = reqwest::Client::builder()
        .timeout(TOKEN_REFRESH_TIMEOUT)
        .build()
        .map_err(|e| OAuthRefreshError::Temporary(e.to_string()))?;
    let mut request = client.post(endpoint);
    if auth_method == Some("client_secret_basic")
        && let (Some(cid), Some(cs)) = (client_id, client_secret)
    {
        request = request.basic_auth(cid, Some(cs));
    } else {
        if let Some(cid) = client_id {
            form.push(("client_id", cid));
        }
        if let Some(cs) = client_secret {
            form.push(("client_secret", cs));
        }
    }

    let known_secrets: Vec<&str> = [Some(refresh_token), client_secret]
        .into_iter()
        .flatten()
        .collect();
    let resp = request.form(&form).send().await.map_err(|e| {
        OAuthRefreshError::Temporary(format!(
            "OAuth token refresh request failed: {}",
            redact_text(&e.to_string(), &known_secrets)
        ))
    })?;

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    let body: Option<Value> = serde_json::from_str(&body_text).ok();
    if status.is_success() {
        return body.ok_or_else(|| {
            OAuthRefreshError::Temporary("OAuth refresh response was not valid JSON".to_owned())
        });
    }
    // Report only the status and the standard OAuth error code; bodies can echo secrets.
    let err_code = body
        .as_ref()
        .and_then(|v| non_empty_str(v.get("error")))
        .map(|c| format!(" ({c})"))
        .unwrap_or_default();
    if is_terminal_oauth_refresh_error(status, body.as_ref()) {
        return Err(OAuthRefreshError::ReauthorizationRequired(format!(
            "OAuth refresh token rejected by provider with HTTP {status}{err_code}; re-authorization required"
        )));
    }
    Err(OAuthRefreshError::Temporary(format!(
        "OAuth token refresh temporarily failed with HTTP {status}{err_code}"
    )))
}

/// Merge a token-endpoint response into the stored secrets. Providers that rotate refresh
/// tokens return a new one; others keep `previous_refresh_token`.
pub fn apply_refreshed_tokens(
    secrets: &Value,
    payload: &Value,
    previous_refresh_token: &str,
    now: DateTime<Utc>,
) -> Value {
    let access_token = non_empty_str(payload.get("access_token")).unwrap_or_default();
    let refresh_token =
        non_empty_str(payload.get("refresh_token")).unwrap_or(previous_refresh_token);
    let expires_in = payload
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
        .unwrap_or(DEFAULT_ACCESS_TOKEN_LIFETIME_SECS);
    let expires_at = (now + Duration::seconds(expires_in)).to_rfc3339();

    let mut next = if secrets.is_object() {
        secrets.clone()
    } else {
        json!({})
    };
    next["access_token"] = json!(access_token);
    next["refresh_token"] = json!(refresh_token);
    if next.get("expires_at").is_some() {
        next["expires_at"] = json!(&expires_at);
    }

    let mut oauth = next
        .get("oauth")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    oauth.insert("accessToken".to_owned(), json!(access_token));
    oauth.insert("access_token".to_owned(), json!(access_token));
    oauth.insert("refreshToken".to_owned(), json!(refresh_token));
    oauth.insert("refresh_token".to_owned(), json!(refresh_token));
    oauth.insert("expiresAt".to_owned(), json!(&expires_at));
    oauth.insert("expires_in".to_owned(), json!(expires_in));
    oauth.remove("expires_at");
    // Legacy nested token bags must not keep serving the rotated-out tokens.
    if let Some(tokens) = oauth.get_mut("tokens").and_then(Value::as_object_mut) {
        tokens.insert("access_token".to_owned(), json!(access_token));
        tokens.insert("refresh_token".to_owned(), json!(refresh_token));
        tokens.remove("accessToken");
        tokens.remove("refreshToken");
    }
    next["oauth"] = Value::Object(oauth);
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use std::sync::{Arc, Mutex};

    fn config_for(endpoint: &str) -> Value {
        json!({
            "oauthMeta": {
                "tokenEndpoint": endpoint,
                "tokenEndpointAuthMethod": "none",
                "clientId": "client-1",
                "resource": "https://mcp.example.test/mcp"
            }
        })
    }

    fn secrets_expiring_at(at: DateTime<Utc>) -> Value {
        json!({
            "access_token": "old-access",
            "refresh_token": "old-refresh",
            "oauth": {
                "accessToken": "old-access",
                "access_token": "old-access",
                "refreshToken": "old-refresh",
                "refresh_token": "old-refresh",
                "expiresAt": at.to_rfc3339()
            }
        })
    }

    async fn spawn_token_endpoint(
        status: StatusCode,
        body: Value,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in = seen.clone();
        let app = Router::new().route(
            "/token",
            post(move |form: String| {
                let body = body.clone();
                let seen = seen_in.clone();
                async move {
                    seen.lock().unwrap().push(form);
                    (status, axum::Json(body)).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/token"), seen)
    }

    fn form_pairs(raw: &str) -> Vec<(String, String)> {
        url::form_urlencoded::parse(raw.as_bytes())
            .into_owned()
            .collect()
    }

    #[tokio::test]
    async fn reuses_token_that_is_not_expiring() {
        let secrets = secrets_expiring_at(Utc::now() + Duration::minutes(30));
        let out = refresh_oauth_secrets(
            &config_for("http://127.0.0.1:9/token"),
            &secrets,
            &OAuthRefreshMode::IfExpiring,
        )
        .await
        .unwrap();
        assert_eq!(out.access_token, "old-access");
        assert!(out.updated_secrets.is_none());
    }

    #[tokio::test]
    async fn refreshes_expiring_token_and_stores_rotated_refresh_token() {
        let (endpoint, seen) = spawn_token_endpoint(
            StatusCode::OK,
            json!({"access_token": "new-access", "refresh_token": "new-refresh", "expires_in": 3600}),
        )
        .await;
        let secrets = secrets_expiring_at(Utc::now() + Duration::seconds(10));
        let out = refresh_oauth_secrets(
            &config_for(&endpoint),
            &secrets,
            &OAuthRefreshMode::IfExpiring,
        )
        .await
        .unwrap();
        assert_eq!(out.access_token, "new-access");
        let updated = out.updated_secrets.unwrap();
        assert_eq!(
            extract_access_token(&updated).as_deref(),
            Some("new-access")
        );
        assert_eq!(
            extract_refresh_token(&updated).as_deref(),
            Some("new-refresh")
        );
        assert_eq!(updated["oauth"]["refresh_token"], "new-refresh");
        assert_eq!(updated["refresh_token"], "new-refresh");
        assert!(usable_access_token(&updated, Utc::now()).is_some());

        let form = form_pairs(&seen.lock().unwrap()[0]);
        assert!(form.contains(&("grant_type".into(), "refresh_token".into())));
        assert!(form.contains(&("refresh_token".into(), "old-refresh".into())));
        assert!(form.contains(&("client_id".into(), "client-1".into())));
        assert!(form.contains(&("resource".into(), "https://mcp.example.test/mcp".into())));
    }

    #[tokio::test]
    async fn rejected_token_forces_refresh_even_before_expiry() {
        let (endpoint, seen) =
            spawn_token_endpoint(StatusCode::OK, json!({"access_token": "new-access"})).await;
        let secrets = secrets_expiring_at(Utc::now() + Duration::minutes(30));
        let out = refresh_oauth_secrets(
            &config_for(&endpoint),
            &secrets,
            &OAuthRefreshMode::Rejected {
                rejected_token: Some("old-access".to_owned()),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.access_token, "new-access");
        // Non-rotating providers keep the previous refresh token.
        assert_eq!(
            extract_refresh_token(out.updated_secrets.as_ref().unwrap()).as_deref(),
            Some("old-refresh")
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejected_token_already_replaced_by_another_caller_is_not_refreshed_again() {
        let secrets = secrets_expiring_at(Utc::now() + Duration::minutes(30));
        let out = refresh_oauth_secrets(
            &config_for("http://127.0.0.1:9/token"),
            &secrets,
            &OAuthRefreshMode::Rejected {
                rejected_token: Some("older-access".to_owned()),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.access_token, "old-access");
        assert!(out.updated_secrets.is_none());
    }

    #[tokio::test]
    async fn invalid_grant_requires_reauthorization() {
        let (endpoint, _) = spawn_token_endpoint(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_grant", "error_description": "token old-refresh revoked"}),
        )
        .await;
        let secrets = secrets_expiring_at(Utc::now() - Duration::minutes(5));
        let err = refresh_oauth_secrets(
            &config_for(&endpoint),
            &secrets,
            &OAuthRefreshMode::IfExpiring,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OAuthRefreshError::ReauthorizationRequired(_)));
        assert!(err.message().contains("invalid_grant"));
        assert!(!err.message().contains("old-refresh"));
    }

    #[tokio::test]
    async fn server_error_is_temporary() {
        let (endpoint, _) = spawn_token_endpoint(StatusCode::SERVICE_UNAVAILABLE, json!({})).await;
        let secrets = secrets_expiring_at(Utc::now() - Duration::minutes(5));
        let err = refresh_oauth_secrets(
            &config_for(&endpoint),
            &secrets,
            &OAuthRefreshMode::IfExpiring,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OAuthRefreshError::Temporary(_)));
    }

    #[tokio::test]
    async fn missing_refresh_token_requires_reauthorization() {
        let secrets = json!({"access_token": "old-access"});
        let err = refresh_oauth_secrets(
            &config_for("http://127.0.0.1:9/token"),
            &secrets,
            &OAuthRefreshMode::Rejected {
                rejected_token: Some("old-access".to_owned()),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OAuthRefreshError::ReauthorizationRequired(_)));
    }

    #[test]
    fn tokens_without_expiry_are_usable() {
        let secrets = json!({"access_token": "tok"});
        assert_eq!(
            usable_access_token(&secrets, Utc::now()).as_deref(),
            Some("tok")
        );
        assert!(!is_refreshable_oauth_connection(&json!({})));
        assert!(is_refreshable_oauth_connection(&config_for(
            "https://x/token"
        )));
    }
}
