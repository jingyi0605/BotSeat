//! Pure Rust Slack Web API client, credential validation, `xoxd` -> `xoxc` browser session
//! exchange, and structured expired-session classification (`Spec 010.8`).
//!
//! Security invariants:
//! - `SlackCredentials` and `ResolvedSlackBootstrap` wrap secret tokens in `zeroize::Zeroizing`
//!   and implement a redacted `Debug` so tokens NEVER appear in logs.
//! - Validation errors NEVER echo raw input values.
//! - All upstream errors pass through `crate::redactor::redact_text`.
//! - Write endpoints (`chat.postMessage`, `reactions.add`, `reactions.remove`) NEVER auto-retry
//!   on 429 or uncertain network failures to prevent duplicate messages.
//! - Read-only GET endpoints perform bounded 429 `Retry-After` retries (at most 2 retries).
//! - The Slack `d` cookie is preserved/normalized in percent-encoded wire form (`%2F`, `%2B`,
//!   `%3D`) for `Cookie: d=...` while validating on a temporary zeroized decoded copy.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use botseat_core::CoreError;
use percent_encoding::percent_decode_str;
use regex::Regex;
use reqwest::header::{AUTHORIZATION, COOKIE, HeaderMap, HeaderValue, ORIGIN, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::redactor::redact_text;

pub const DEFAULT_SLACK_API_BASE: &str = "https://slack.com/api";
pub const DEFAULT_SLACK_WEB_BASE: &str = "https://app.slack.com";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_READ_429_RETRIES: u32 = 2;
const MAX_READ_429_SLEEP_SECS: u64 = 10;

static XOXC_EXTRACT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bxoxc-[A-Za-z0-9\-]{10,}\b"#).unwrap());
static API_TOKEN_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"(?:api_token|token)"|api_token)\s*[:=]\s*"(xoxc-[A-Za-z0-9\-]{10,})""#)
        .unwrap()
});
static TEAM_ID_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"team_id"|team_id)\s*[:=]\s*"([TE][A-Z0-9]{7,20})""#).unwrap()
});
static TEAM_NAME_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"team_name"|team_name)\s*[:=]\s*"([^"\\]{1,120})""#).unwrap()
});
static TEAM_DOMAIN_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"team_domain"|team_domain)\s*[:=]\s*"([a-zA-Z0-9\-]{1,80})""#).unwrap()
});

/// Validated personal Slack browser session credentials (`xoxc-` token + `xoxd-` `d` cookie in
/// percent-encoded wire form). Stored strictly in memory with `Zeroizing`; `Debug` always redacts.
#[derive(Clone, PartialEq, Eq)]
pub struct SlackCredentials {
    pub xoxc: Zeroizing<String>,
    pub xoxd: Zeroizing<String>,
}

impl std::fmt::Debug for SlackCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackCredentials")
            .field("xoxc", &"[REDACTED]")
            .field("xoxd", &"[REDACTED]")
            .finish()
    }
}

/// Decode a raw Chrome `d` cookie value into a temporary string for validation (handling
/// percent-encoded `xoxd%2D...%2F...%3D` forms). Do NOT send the decoded result on the wire;
/// use [`normalize_d_cookie_for_wire`] for `Cookie: d=...`.
pub fn decode_d_cookie_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('%')
        && let Ok(decoded) = percent_decode_str(trimmed).decode_utf8()
    {
        return decoded.trim().to_owned();
    }
    trimmed.to_owned()
}

fn has_invalid_header_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_whitespace() || c == ';' || c.is_control())
}

fn encode_cookie_payload_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '/' => out.push_str("%2F"),
            '+' => out.push_str("%2B"),
            '=' => out.push_str("%3D"),
            other => out.push(other),
        }
    }
    out
}

/// Validate and normalize a Slack `d` cookie into the percent-encoded wire form expected by Slack
/// (`Cookie: d=xoxd-...%2F...%2B...%3D`).
///
/// Validation is performed on a temporary zeroized percent-decoded copy so both percent-encoded
/// Chrome cookies (`xoxd-abc%2Fdef%2B123%3D`, `xoxd%2Dabc%2Fdef%3D`) and pasted raw cookies
/// (`xoxd-abc/def+123=`) produce a valid percent-encoded wire value without ever echoing input.
pub fn normalize_d_cookie_for_wire(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_invalid_header_chars(trimmed) {
        return Err(CoreError::validation(
            "invalid_slack_credentials",
            "Enter a valid Slack d session cookie starting with xoxd- (no spaces or semicolons).",
        ));
    }

    let decoded = Zeroizing::new(decode_d_cookie_value(trimmed));
    if !decoded.starts_with("xoxd-") || decoded.len() <= 5 || has_invalid_header_chars(&decoded) {
        return Err(CoreError::validation(
            "invalid_slack_credentials",
            "Enter a valid Slack d session cookie starting with xoxd- (no spaces or semicolons).",
        ));
    }

    // Normalize leading `xoxd%2D` / `xoxd%2d` prefix to `xoxd-` while preserving/encoding
    // percent-encoded `/`, `+`, `=` in the remainder so Slack receives the wire cookie form.
    let remainder = if let Some(rest) = trimmed.strip_prefix("xoxd-") {
        rest
    } else if let Some(rest) = trimmed
        .strip_prefix("xoxd%2D")
        .or_else(|| trimmed.strip_prefix("xoxd%2d"))
    {
        rest
    } else {
        // Other percent-encoding of the `xoxd-` prefix: re-encode from decoded suffix.
        return Ok(format!(
            "xoxd-{}",
            encode_cookie_payload_chars(&decoded["xoxd-".len()..])
        ));
    };

    Ok(format!("xoxd-{}", encode_cookie_payload_chars(remainder)))
}

/// Validate `xoxc-` browser token and `xoxd-` session cookie format without ever echoing raw input.
/// Preserves/normalizes `xoxd` in percent-encoded wire form for `Cookie: d=...`.
pub fn validate_slack_credentials(
    raw_xoxc: &str,
    raw_xoxd: &str,
) -> Result<SlackCredentials, CoreError> {
    let xoxc = raw_xoxc.trim();
    if !xoxc.starts_with("xoxc-") || xoxc.len() <= 5 || has_invalid_header_chars(xoxc) {
        return Err(CoreError::validation(
            "invalid_slack_credentials",
            "Enter a valid Slack browser token starting with xoxc- (no spaces or semicolons).",
        ));
    }
    let wire_xoxd = normalize_d_cookie_for_wire(raw_xoxd)?;

    Ok(SlackCredentials {
        xoxc: Zeroizing::new(xoxc.to_owned()),
        xoxd: Zeroizing::new(wire_xoxd),
    })
}

/// Returns true when a Slack Web API error code indicates an expired, revoked, or invalid session.
pub fn is_slack_session_expired_code(code: &str) -> bool {
    matches!(
        code.trim().to_ascii_lowercase().as_str(),
        "invalid_auth"
            | "token_revoked"
            | "token_expired"
            | "account_inactive"
            | "not_authed"
            | "ekm_access_denied"
            | "org_login_required"
            | "user_disabled"
            | "team_access_not_granted"
            | "invalid_cookie"
            | "session_expired"
            | "slack_session_expired"
    )
}

/// Returns true when a Slack error message or transport error string indicates session expiry.
pub fn is_slack_session_expired_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("slack_session_expired")
        || lower.contains("invalid_auth")
        || lower.contains("token_revoked")
        || lower.contains("token_expired")
        || lower.contains("account_inactive")
        || lower.contains("not_authed")
        || lower.contains("ekm_access_denied")
        || lower.contains("org_login_required")
        || lower.contains("user_disabled")
        || lower.contains("team_access_not_granted")
}

/// Non-secret verified workspace identity returned by `auth.test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackWorkspaceInfo {
    pub team_id: String,
    pub team_name: String,
    pub user_id: String,
    pub user_name: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// Non-secret workspace candidate discovered during one-click Chrome `d`-cookie bootstrap.
/// NEVER includes `xoxc` or `xoxd` tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackDiscoveredWorkspace {
    pub team_id: String,
    pub team_name: String,
    pub domain: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// Internal candidate holding an in-memory `Zeroizing<String>` `xoxc` token paired with non-secret
/// workspace metadata.
#[derive(Clone)]
pub struct ResolvedSlackBootstrap {
    pub workspace: SlackDiscoveredWorkspace,
    pub xoxc: Zeroizing<String>,
}

impl std::fmt::Debug for ResolvedSlackBootstrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedSlackBootstrap")
            .field("workspace", &self.workspace)
            .field("xoxc", &"[REDACTED]")
            .finish()
    }
}

/// Result of attempting to bootstrap a workspace `xoxc-` browser token from a Chrome `d` cookie.
/// Carries in-memory `candidates` alongside non-secret `workspaces` so multi-workspace callers do
/// not need to re-fetch Slack pages N times.
#[derive(Debug)]
pub enum SlackXoxcBootstrapOutcome {
    Resolved(ResolvedSlackBootstrap),
    SelectWorkspace {
        workspaces: Vec<SlackDiscoveredWorkspace>,
        candidates: Vec<ResolvedSlackBootstrap>,
    },
}

/// Structured Slack API errors with guaranteed secret redaction.
#[derive(Debug, Clone)]
pub enum SlackApiError {
    SessionExpired { reason: String },
    RateLimited { retry_after_secs: u64 },
    ApiError { code: String, message: String },
    Network { message: String },
}

impl SlackApiError {
    pub fn to_core_error(&self) -> CoreError {
        match self {
            Self::SessionExpired { reason } => CoreError::unauthorized(
                "slack_session_expired",
                format!(
                    "Slack session expired ({reason}). Reconnect your Slack account in Plugin Settings using Chrome one-click reconnect or paste updated xoxc/xoxd tokens."
                ),
            ),
            Self::RateLimited { retry_after_secs } => CoreError::unavailable(
                "slack_rate_limited",
                format!("Slack rate limited this request. Retry after {retry_after_secs}s."),
            ),
            Self::ApiError { code, message } => CoreError::unavailable(
                "slack_api_error",
                format!("Slack error ({code}): {message}"),
            ),
            Self::Network { message } => CoreError::unavailable("slack_network_error", message),
        }
    }

    pub fn is_session_expired(&self) -> bool {
        matches!(self, Self::SessionExpired { .. })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RtmConnectInfo {
    pub url: String,
    #[serde(default)]
    pub self_user_id: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
}

/// Native Rust Slack Web API client authenticated by personal `xoxc` + `xoxd` browser session.
#[derive(Clone)]
pub struct SlackApiClient {
    http: reqwest::Client,
    api_base: String,
    creds: SlackCredentials,
}

impl SlackApiClient {
    pub fn new(creds: SlackCredentials, api_base: Option<String>) -> Result<Self, CoreError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| CoreError::unavailable("slack_http_init", e.to_string()))?;
        let base = api_base
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SLACK_API_BASE)
            .trim_end_matches('/')
            .to_owned();
        Ok(Self {
            http,
            api_base: base,
            creds,
        })
    }

    pub fn credentials(&self) -> &SlackCredentials {
        &self.creds
    }

    pub fn api_base(&self) -> &str {
        &self.api_base
    }

    fn auth_headers(&self) -> Result<HeaderMap, SlackApiError> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_USER_AGENT));
        headers.insert(ORIGIN, HeaderValue::from_static(DEFAULT_SLACK_WEB_BASE));
        let auth_val = HeaderValue::from_str(&format!("Bearer {}", self.creds.xoxc.as_str()))
            .map_err(|_| SlackApiError::SessionExpired {
                reason: "invalid_token_header".to_owned(),
            })?;
        let cookie_val = HeaderValue::from_str(&format!("d={}", self.creds.xoxd.as_str()))
            .map_err(|_| SlackApiError::SessionExpired {
                reason: "invalid_cookie_header".to_owned(),
            })?;
        headers.insert(AUTHORIZATION, auth_val);
        headers.insert(COOKIE, cookie_val);
        Ok(headers)
    }

    fn redact(&self, input: &str) -> String {
        let decoded_d = Zeroizing::new(decode_d_cookie_value(self.creds.xoxd.as_str()));
        redact_text(
            input,
            &[
                self.creds.xoxc.as_str(),
                self.creds.xoxd.as_str(),
                decoded_d.as_str(),
            ],
        )
    }

    /// Read-only GET call with bounded 429 `Retry-After` retry (at most 2 retries, only when
    /// `Retry-After <= MAX_READ_429_SLEEP_SECS` so longer backoffs bubble immediately without hammering).
    async fn call_get(
        &self,
        method: &str,
        params: &[(&str, String)],
    ) -> Result<Value, SlackApiError> {
        let url = format!("{}/{method}", self.api_base);
        let mut attempt = 0u32;
        loop {
            let headers = self.auth_headers()?;
            let resp = self
                .http
                .get(&url)
                .headers(headers)
                .query(params)
                .send()
                .await
                .map_err(|e| SlackApiError::Network {
                    message: self.redact(&format!("Slack request '{method}' failed: {e}")),
                })?;
            match self.parse_response(method, resp).await {
                Err(SlackApiError::RateLimited { retry_after_secs })
                    if attempt < MAX_READ_429_RETRIES
                        && retry_after_secs <= MAX_READ_429_SLEEP_SECS =>
                {
                    attempt += 1;
                    if retry_after_secs > 0 {
                        tokio::time::sleep(Duration::from_secs(retry_after_secs)).await;
                    } else {
                        tokio::task::yield_now().await;
                    }
                }
                other => return other,
            }
        }
    }

    /// Write/stateful POST call. NEVER auto-retried on 429 or uncertain network errors.
    async fn call_post_json(&self, method: &str, body: Value) -> Result<Value, SlackApiError> {
        let url = format!("{}/{method}", self.api_base);
        let headers = self.auth_headers()?;
        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .map_err(|e| SlackApiError::Network {
                message: self.redact(&format!("Slack request '{method}' failed: {e}")),
            })?;
        self.parse_response(method, resp).await
    }

    async fn parse_response(
        &self,
        method: &str,
        resp: reqwest::Response,
    ) -> Result<Value, SlackApiError> {
        let status = resp.status();
        if status.as_u16() == 429 {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(5)
                .min(300);
            return Err(SlackApiError::RateLimited {
                retry_after_secs: retry_after,
            });
        }
        if status.as_u16() == 401 {
            return Err(SlackApiError::SessionExpired {
                reason: "http_401".to_owned(),
            });
        }
        let body_text = resp.text().await.map_err(|e| SlackApiError::Network {
            message: self.redact(&format!("Failed reading Slack '{method}' response: {e}")),
        })?;
        let parsed: Value = serde_json::from_str(&body_text).map_err(|_| {
            if status.as_u16() == 403 {
                return SlackApiError::SessionExpired {
                    reason: "http_403".to_owned(),
                };
            }
            SlackApiError::Network {
                message: self.redact(&format!(
                    "Slack '{method}' returned non-JSON status {}",
                    status.as_u16()
                )),
            }
        })?;

        if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            let err_code = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown_error")
                .to_owned();
            if is_slack_session_expired_code(&err_code) {
                return Err(SlackApiError::SessionExpired { reason: err_code });
            }
            let detail = parsed
                .get("detail")
                .or_else(|| parsed.get("needed"))
                .and_then(Value::as_str)
                .unwrap_or(&err_code);
            return Err(SlackApiError::ApiError {
                code: self.redact(&err_code),
                message: self.redact(detail),
            });
        }

        Ok(parsed)
    }

    pub async fn auth_test(&self) -> Result<SlackWorkspaceInfo, SlackApiError> {
        let data = self.call_post_json("auth.test", json!({})).await?;
        Ok(SlackWorkspaceInfo {
            team_id: data
                .get("team_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            team_name: data
                .get("team")
                .and_then(Value::as_str)
                .unwrap_or("Slack Workspace")
                .to_owned(),
            user_id: data
                .get("user_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            user_name: data
                .get("user")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: data.get("url").and_then(Value::as_str).map(str::to_owned),
        })
    }

    pub async fn rtm_connect(&self) -> Result<RtmConnectInfo, SlackApiError> {
        let data = self.call_get("rtm.connect", &[]).await?;
        let url = data
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SlackApiError::ApiError {
                code: "rtm_url_missing".to_owned(),
                message: "Slack rtm.connect did not return a WebSocket URL".to_owned(),
            })?
            .to_owned();
        let self_user_id = data
            .get("self")
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let team_id = data
            .get("team")
            .and_then(|t| t.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(RtmConnectInfo {
            url,
            self_user_id,
            team_id,
        })
    }

    pub async fn conversations_list(
        &self,
        types: &str,
        cursor: Option<&str>,
        limit: u32,
        exclude_archived: bool,
        team_id: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![
            ("types", types.to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
            (
                "exclude_archived",
                if exclude_archived { "true" } else { "false" }.to_owned(),
            ),
        ];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
        }
        if let Some(tid) = team_id.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("team_id", tid.to_owned()));
        }
        self.call_get("conversations.list", &params).await
    }

    /// Fetch conversations (channels and DMs) that the signed-in personal user has joined.
    pub async fn users_conversations(
        &self,
        types: &str,
        cursor: Option<&str>,
        limit: u32,
        exclude_archived: bool,
        team_id: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![
            ("types", types.to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
            (
                "exclude_archived",
                if exclude_archived { "true" } else { "false" }.to_owned(),
            ),
        ];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
        }
        if let Some(tid) = team_id.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("team_id", tid.to_owned()));
        }
        self.call_get("users.conversations", &params).await
    }

    pub async fn users_list(
        &self,
        cursor: Option<&str>,
        limit: u32,
        team_id: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![("limit", limit.clamp(1, 200).to_string())];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
        }
        if let Some(tid) = team_id.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("team_id", tid.to_owned()));
        }
        self.call_get("users.list", &params).await
    }

    pub async fn conversations_history(
        &self,
        channel: &str,
        limit: u32,
        cursor: Option<&str>,
        oldest: Option<&str>,
        latest: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![
            ("channel", channel.trim().to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
        ];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
        }
        if let Some(o) = oldest.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("oldest", o.to_owned()));
        }
        if let Some(l) = latest.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("latest", l.to_owned()));
        }
        self.call_get("conversations.history", &params).await
    }

    pub async fn conversations_replies(
        &self,
        channel: &str,
        ts: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![
            ("channel", channel.trim().to_owned()),
            ("ts", ts.trim().to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
        ];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
        }
        self.call_get("conversations.replies", &params).await
    }

    pub async fn search_messages(
        &self,
        query: &str,
        count: u32,
        page: u32,
    ) -> Result<Value, SlackApiError> {
        let params = vec![
            ("query", query.trim().to_owned()),
            ("count", count.clamp(1, 100).to_string()),
            ("page", page.max(1).to_string()),
        ];
        self.call_get("search.messages", &params).await
    }

    /// Post a message or thread reply. NEVER auto-retried on 429 or uncertain network failure.
    pub async fn chat_post_message(
        &self,
        channel: &str,
        text: &str,
        thread_ts: Option<&str>,
    ) -> Result<Value, SlackApiError> {
        let mut body = json!({
            "channel": channel.trim(),
            "text": text,
        });
        if let Some(ts) = thread_ts.map(str::trim).filter(|s| !s.is_empty()) {
            body["thread_ts"] = json!(ts);
        }
        self.call_post_json("chat.postMessage", body).await
    }

    /// Add an emoji reaction. NEVER auto-retried on 429 or uncertain network failure.
    pub async fn reactions_add(
        &self,
        channel: &str,
        timestamp: &str,
        emoji: &str,
    ) -> Result<Value, SlackApiError> {
        let normalized = emoji.trim().trim_matches(':');
        self.call_post_json(
            "reactions.add",
            json!({
                "channel": channel.trim(),
                "timestamp": timestamp.trim(),
                "name": normalized,
            }),
        )
        .await
    }

    /// Remove an emoji reaction. NEVER auto-retried on 429 or uncertain network failure.
    pub async fn reactions_remove(
        &self,
        channel: &str,
        timestamp: &str,
        emoji: &str,
    ) -> Result<Value, SlackApiError> {
        let normalized = emoji.trim().trim_matches(':');
        self.call_post_json(
            "reactions.remove",
            json!({
                "channel": channel.trim(),
                "timestamp": timestamp.trim(),
                "name": normalized,
            }),
        )
        .await
    }
}

fn insert_candidate_from_object(
    item: &Value,
    explicit_team_id: Option<&str>,
    fallback_domain: Option<&str>,
    by_key: &mut BTreeMap<String, ResolvedSlackBootstrap>,
) {
    let Some(tok) = item
        .get("token")
        .or_else(|| item.get("api_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| t.starts_with("xoxc-") && t.len() > 10)
    else {
        return;
    };
    let tid = explicit_team_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.get("team_id")
                .or_else(|| item.get("teamId"))
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("TWORKSPACE")
        .to_owned();
    let normalized_fallback = fallback_domain
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_slack_domain);
    let domain = item
        .get("domain")
        .or_else(|| item.get("team_domain"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_slack_domain)
        .or_else(|| {
            item.get("url")
                .and_then(Value::as_str)
                .and_then(|u| reqwest::Url::parse(u).ok())
                .and_then(|u| u.host_str().map(normalize_slack_domain))
        })
        .or_else(|| {
            normalized_fallback
                .as_ref()
                .filter(|d| d.ends_with(".slack.com") && d.as_str() != "app.slack.com")
                .cloned()
        })
        .or_else(|| {
            if tid != "TWORKSPACE" {
                Some(format!("{}.slack.com", tid.to_ascii_lowercase()))
            } else {
                None
            }
        })
        .or(normalized_fallback)
        .unwrap_or_else(|| "app.slack.com".to_owned());
    let team_name = item
        .get("name")
        .or_else(|| item.get("team_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&domain)
        .to_owned();
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| Some(format!("https://{domain}/")));

    // Key by `team_id` when known (so multiple teams without `domain`/`url` never overwrite each
    // other on a generic fallback domain), falling back to `domain` only when `team_id` is absent.
    if tid == "TWORKSPACE" {
        if by_key
            .values()
            .any(|existing| existing.workspace.domain == domain || existing.xoxc.as_str() == tok)
        {
            return;
        }
        by_key.insert(
            domain.clone(),
            ResolvedSlackBootstrap {
                workspace: SlackDiscoveredWorkspace {
                    team_id: tid,
                    team_name,
                    domain,
                    url,
                },
                xoxc: Zeroizing::new(tok.to_owned()),
            },
        );
        return;
    }

    let key = tid.to_ascii_uppercase();
    by_key.retain(|_, existing| {
        !(existing.workspace.team_id == "TWORKSPACE"
            && (existing.workspace.domain == domain || existing.xoxc.as_str() == tok))
    });

    by_key.insert(
        key,
        ResolvedSlackBootstrap {
            workspace: SlackDiscoveredWorkspace {
                team_id: tid,
                team_name,
                domain,
                url,
            },
            xoxc: Zeroizing::new(tok.to_owned()),
        },
    );
}

fn extract_candidates_from_json_value(
    val: &Value,
    fallback_domain: Option<&str>,
    by_key: &mut BTreeMap<String, ResolvedSlackBootstrap>,
) {
    if let Some(teams) = val.get("teams").and_then(Value::as_object) {
        for (tid, item) in teams {
            insert_candidate_from_object(item, Some(tid), fallback_domain, by_key);
        }
    }
    if let Some(local_cfg) = val.get("localConfig_v2") {
        if let Some(s) = local_cfg.as_str()
            && let Ok(inner) = serde_json::from_str::<Value>(s)
        {
            extract_candidates_from_json_value(&inner, fallback_domain, by_key);
        } else {
            extract_candidates_from_json_value(local_cfg, fallback_domain, by_key);
        }
    }
    if let Some(arr) = val.get("workspaces").and_then(Value::as_array) {
        for item in arr {
            insert_candidate_from_object(item, None, fallback_domain, by_key);
        }
    }
    // Single workspace object (e.g. boot_data)
    insert_candidate_from_object(val, None, fallback_domain, by_key);
}

/// Extract a balanced JSON `{ ... }` slice starting at `open_brace_idx`, respecting JSON strings.
fn extract_balanced_json_object(s: &str, open_brace_idx: usize) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.get(open_brace_idx).copied() != Some(b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    let mut i = open_brace_idx;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return s.get(open_brace_idx..=i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Find the innermost enclosing balanced `{ ... }` JSON object around byte offset `needle_pos`.
fn extract_enclosing_json_object(s: &str, needle_pos: usize) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut i = needle_pos;
    let mut skipped_braces = 0usize;
    let mut attempts = 0usize;
    while i > 0 && attempts < 8 {
        i -= 1;
        match bytes[i] {
            b'}' => skipped_braces += 1,
            b'{' => {
                if skipped_braces > 0 {
                    skipped_braces -= 1;
                } else {
                    attempts += 1;
                    if let Some(slice) = extract_balanced_json_object(s, i)
                        && slice.len() >= needle_pos - i
                    {
                        return Some(slice);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse one or more `(SlackDiscoveredWorkspace, xoxc)` entries from a Slack web page (HTML with
/// embedded `<script>` `boot_data` / `localConfig_v2` / `"teams"` / `"api_token"` JSON objects)
/// or a pure JSON bootstrap payload obtained using `Cookie: d=<xoxd>`.
pub fn extract_xoxc_candidates_from_body(
    body: &str,
    fallback_domain: Option<&str>,
) -> Vec<ResolvedSlackBootstrap> {
    let mut by_key: BTreeMap<String, ResolvedSlackBootstrap> = BTreeMap::new();

    // 1. Pure JSON body
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        extract_candidates_from_json_value(&val, fallback_domain, &mut by_key);
        if !by_key.is_empty() {
            return by_key.into_values().collect();
        }
    }

    // 2. HTML / JS embedded JSON objects (`boot_data = {...}`, `"boot_data": {...}`,
    //    `localConfig_v2`, `"localConfig_v2": {...}`, `setItem("localConfig_v2", "{\"teams\":...}")`,
    //    `"teams": {...}`)
    for marker in ["boot_data", "localConfig_v2", "\"teams\"", "\"workspaces\""] {
        let mut search_from = 0usize;
        while let Some(rel) = body[search_from..].find(marker) {
            let pos = search_from + rel + marker.len();
            search_from = pos;

            // Skip optional closing quote/bracket, assignment/colon/comma delimiters, whitespace,
            // and `JSON.parse(` wrapper BEFORE deciding between a `{...}` object and a string literal.
            let mut cursor = pos;
            loop {
                while cursor < body.len() && !body.is_char_boundary(cursor) {
                    cursor += 1;
                }
                let rem = &body[cursor..];
                if let Some(first) = rem.as_bytes().first().copied()
                    && (first.is_ascii_whitespace()
                        || matches!(first, b'"' | b'\'' | b']' | b':' | b'=' | b','))
                {
                    if (first == b'"' && rem.starts_with("\"{\\\""))
                        || (first == b'\''
                            && (rem.starts_with("'{\"") || rem.starts_with("'{\\\"")))
                    {
                        break;
                    }
                    cursor += 1;
                    continue;
                }
                if rem.starts_with("JSON.parse(") {
                    cursor += "JSON.parse(".len();
                    continue;
                }
                break;
            }

            let rem = &body[cursor..];
            if rem.starts_with('{') {
                if let Some(obj_str) = extract_balanced_json_object(body, cursor)
                    && let Ok(val) = serde_json::from_str::<Value>(obj_str)
                {
                    if marker == "\"teams\"" {
                        if let Some(map) = val.as_object() {
                            for (tid, item) in map {
                                insert_candidate_from_object(
                                    item,
                                    Some(tid),
                                    fallback_domain,
                                    &mut by_key,
                                );
                            }
                        }
                    } else {
                        extract_candidates_from_json_value(&val, fallback_domain, &mut by_key);
                    }
                }
            } else if rem.starts_with('"') {
                // Handle `JSON.parse("{\"teams\":...}")` / `localStorage.setItem("localConfig_v2", "{\"teams\":...}")`
                if let Some(escaped_lit) = extract_json_string_literal(body, cursor)
                    && let Ok(unescaped) = serde_json::from_str::<String>(escaped_lit)
                    && let Ok(val) = serde_json::from_str::<Value>(&unescaped)
                {
                    extract_candidates_from_json_value(&val, fallback_domain, &mut by_key);
                }
            } else if rem.starts_with('\'') {
                // Handle `JSON.parse('{"teams":...}')` / `localStorage.setItem('localConfig_v2', '{"teams":...}')`
                if let Some(unescaped) = extract_single_quoted_js_string_literal(body, cursor)
                    && let Ok(val) = serde_json::from_str::<Value>(&unescaped)
                {
                    extract_candidates_from_json_value(&val, fallback_domain, &mut by_key);
                }
            }
        }
    }

    // 3. Scan every `"api_token"/"token":"xoxc-..."` match in HTML/script and parse its enclosing `{...}`
    for cap in API_TOKEN_FIELD_RE.captures_iter(body) {
        if let Some(m) = cap.get(0)
            && let Some(obj_str) = extract_enclosing_json_object(body, m.start())
            && let Ok(val) = serde_json::from_str::<Value>(obj_str)
        {
            extract_candidates_from_json_value(&val, fallback_domain, &mut by_key);
        }
    }

    if !by_key.is_empty() {
        return by_key.into_values().collect();
    }

    // 4. Last-resort single-token regex extraction (e.g. non-JSON JS object literal)
    let token = API_TOKEN_FIELD_RE
        .captures(body)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
        .or_else(|| XOXC_EXTRACT_RE.find(body).map(|m| m.as_str().to_owned()));
    if let Some(xoxc) = token {
        let team_id = TEAM_ID_FIELD_RE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
            .unwrap_or_else(|| "TWORKSPACE".to_owned());
        let raw_domain = TEAM_DOMAIN_FIELD_RE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
            .or_else(|| fallback_domain.map(str::to_owned))
            .unwrap_or_else(|| "app.slack.com".to_owned());
        let domain = normalize_slack_domain(&raw_domain);
        let team_name = TEAM_NAME_FIELD_RE
            .captures(body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned())
            .unwrap_or_else(|| domain.clone());
        by_key.insert(
            domain.clone(),
            ResolvedSlackBootstrap {
                workspace: SlackDiscoveredWorkspace {
                    team_id,
                    team_name,
                    domain: domain.clone(),
                    url: Some(format!("https://{domain}/")),
                },
                xoxc: Zeroizing::new(xoxc),
            },
        );
    }

    by_key.into_values().collect()
}

fn extract_json_string_literal(s: &str, open_quote_idx: usize) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.get(open_quote_idx).copied() != Some(b'"') {
        return None;
    }
    let mut escape = false;
    let mut i = open_quote_idx + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if escape {
            escape = false;
        } else if b == b'\\' {
            escape = true;
        } else if b == b'"' {
            return s.get(open_quote_idx..=i);
        }
        i += 1;
    }
    None
}

fn extract_single_quoted_js_string_literal(s: &str, open_quote_idx: usize) -> Option<String> {
    let rest = s.get(open_quote_idx..)?;
    let mut chars = rest.chars();
    if chars.next() != Some('\'') {
        return None;
    }
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '\'' => out.push('\''),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            hex.push(chars.next()?);
                        }
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    'x' => {
                        let mut hex = String::with_capacity(2);
                        for _ in 0..2 {
                            hex.push(chars.next()?);
                        }
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

pub fn normalize_slack_domain(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if trimmed.contains('.') {
        trimmed
    } else if !trimmed.is_empty() {
        format!("{trimmed}.slack.com")
    } else {
        "app.slack.com".to_owned()
    }
}

/// Exchange an extracted Chrome `d` cookie (`xoxd-...`) for a workspace `xoxc-...` browser token.
///
/// - Sends `Cookie: d=<wire-encoded-xoxd>` preserving percent-encoding (`%2F`, `%2B`, `%3D`).
/// - Returns resolved candidates in memory on `SelectWorkspace` so callers do not re-fetch N times.
/// - Supports `web_base_override` (e.g. `http://127.0.0.1:<port>`) for local mock E2E testing.
pub async fn bootstrap_xoxc_from_xoxd(
    raw_xoxd: &str,
    workspace_domain_hint: Option<&str>,
    discovered_domains: &[String],
    web_base_override: Option<&str>,
) -> Result<SlackXoxcBootstrapOutcome, CoreError> {
    let wire_xoxd = Zeroizing::new(normalize_d_cookie_for_wire(raw_xoxd).map_err(|_| {
        CoreError::validation(
            "chrome_slack_cookie_missing",
            "No valid Slack session cookie (d=xoxd-...) was found in Chrome. Sign in to Slack in Chrome first or paste tokens manually.",
        )
    })?);

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(6))
        .build()
        .map_err(|e| CoreError::unavailable("slack_http_init", e.to_string()))?;

    // Probe strategy:
    // - With an explicit workspace hint, probe that workspace first then `app.slack.com/client`.
    // - Without a hint, probe `https://app.slack.com/client` FIRST (it returns all signed-in
    //   workspaces in one shot) and only fall back to per-subdomain fetches if zero candidates
    //   were discovered.
    let mut primary_targets: Vec<(String, Option<String>)> = Vec::new();
    let mut fallback_targets: Vec<(String, Option<String>)> = Vec::new();
    if let Some(override_base) = web_base_override.map(str::trim).filter(|s| !s.is_empty()) {
        let base = override_base.trim_end_matches('/');
        if let Some(hint) = workspace_domain_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_slack_domain(hint);
            primary_targets.push((format!("{base}/client?domain={norm}"), Some(norm)));
        } else {
            primary_targets.push((format!("{base}/client"), None));
        }
    } else {
        if let Some(hint) = workspace_domain_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_slack_domain(hint);
            primary_targets.push((format!("https://{norm}/"), Some(norm)));
        }
        primary_targets.push((
            format!("{DEFAULT_SLACK_WEB_BASE}/client"),
            Some("app.slack.com".to_owned()),
        ));
        for d in discovered_domains {
            let norm = normalize_slack_domain(d);
            if norm.ends_with(".slack.com")
                && norm != "app.slack.com"
                && norm != "api.slack.com"
                && norm != "files.slack.com"
                && norm != "edgeapi.slack.com"
                && !primary_targets
                    .iter()
                    .any(|(_, dom)| dom.as_deref() == Some(&norm))
                && !fallback_targets
                    .iter()
                    .any(|(_, dom)| dom.as_deref() == Some(&norm))
            {
                fallback_targets.push((format!("https://{norm}/"), Some(norm)));
            }
        }
    }

    let mut all_candidates: BTreeMap<String, ResolvedSlackBootstrap> = BTreeMap::new();
    let mut saw_unauthorized = false;

    for phase in [primary_targets, fallback_targets] {
        if !all_candidates.is_empty() && workspace_domain_hint.is_none() {
            break;
        }
        for (url, dom_hint) in phase {
            let mut headers = HeaderMap::new();
            headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_USER_AGENT));
            if let Ok(ck) = HeaderValue::from_str(&format!("d={}", wire_xoxd.as_str())) {
                headers.insert(COOKIE, ck);
            }
            let Ok(resp) = http.get(&url).headers(headers).send().await else {
                continue;
            };
            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                saw_unauthorized = true;
                continue;
            }
            let final_host = resp.url().host_str().map(str::to_owned);
            let Ok(body) = resp.text().await else {
                continue;
            };
            let fallback_dom = dom_hint.as_deref().or(final_host.as_deref());
            for cand in extract_xoxc_candidates_from_body(&body, fallback_dom) {
                let key = if cand.workspace.team_id != "TWORKSPACE" {
                    cand.workspace.team_id.to_ascii_uppercase()
                } else {
                    cand.workspace.domain.clone()
                };
                all_candidates.insert(key, cand);
            }
            if let Some(hint) = workspace_domain_hint.map(normalize_slack_domain)
                && let Some(found) = all_candidates.values().find(|c| c.workspace.domain == hint)
            {
                return Ok(SlackXoxcBootstrapOutcome::Resolved(found.clone()));
            }
        }
    }

    if let Some(hint) = workspace_domain_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let norm = normalize_slack_domain(hint);
        if let Some(found) = all_candidates.values().find(|c| c.workspace.domain == norm) {
            return Ok(SlackXoxcBootstrapOutcome::Resolved(found.clone()));
        }
        if let Some(found) = all_candidates
            .values()
            .find(|c| c.workspace.team_id.eq_ignore_ascii_case(hint))
        {
            return Ok(SlackXoxcBootstrapOutcome::Resolved(found.clone()));
        }
    }

    let list: Vec<ResolvedSlackBootstrap> = all_candidates.into_values().collect();
    match list.len() {
        0 => {
            if saw_unauthorized {
                Err(CoreError::unauthorized(
                    "slack_session_expired",
                    "Chrome's Slack session cookie appears expired. Sign in to Slack in Chrome again or paste tokens manually.",
                ))
            } else {
                Err(CoreError::validation(
                    "slack_xoxc_bootstrap_failed",
                    "Extracted Chrome's Slack cookie but could not automatically bootstrap a workspace xoxc token (e.g. SSO/SAML redirect). Paste xoxc and xoxd tokens manually below.",
                ))
            }
        }
        1 => Ok(SlackXoxcBootstrapOutcome::Resolved(
            list.into_iter().next().unwrap(),
        )),
        _ => {
            let workspaces = list.iter().map(|c| c.workspace.clone()).collect();
            Ok(SlackXoxcBootstrapOutcome::SelectWorkspace {
                workspaces,
                candidates: list,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_validation_preserves_percent_encoded_d_cookie_and_redacts_debug() {
        let bad = validate_slack_credentials("xoxb-leak-me-12345", "xoxd-validcookie123");
        let err = bad.unwrap_err();
        assert_eq!(err.code(), "invalid_slack_credentials");
        assert!(!err.message().contains("leak-me"));

        let bad_cookie = validate_slack_credentials("xoxc-validtoken123", "xoxd-bad;cookie");
        let err2 = bad_cookie.unwrap_err();
        assert_eq!(err2.code(), "invalid_slack_credentials");
        assert!(!err2.message().contains("bad;cookie"));

        // Percent-encoded wire cookie preserves %2F, %2B, %3D while normalizing xoxd%2D -> xoxd-
        let ok = validate_slack_credentials("xoxc-123456-abcdef", "xoxd%2D987654%2Fxyz%2B123%3D")
            .unwrap();
        assert_eq!(ok.xoxc.as_str(), "xoxc-123456-abcdef");
        assert_eq!(ok.xoxd.as_str(), "xoxd-987654%2Fxyz%2B123%3D");

        // Raw pasted cookie with '/', '+', '=' is percent-encoded for the wire header
        let raw_pasted =
            validate_slack_credentials("xoxc-123456-abcdef", "xoxd-987654/xyz+123=").unwrap();
        assert_eq!(raw_pasted.xoxd.as_str(), "xoxd-987654%2Fxyz%2B123%3D");

        let dbg = format!("{ok:?}");
        assert!(!dbg.contains("123456"));
        assert!(!dbg.contains("987654"));
    }

    #[test]
    fn extracts_single_and_multi_workspace_xoxc_from_realistic_html_and_json() {
        let single_html = r#"<!doctype html><html><head><script>
            window.boot_data = {"api_token":"xoxc-1111111111-2222222222","team_id":"T01234567","team_name":"Acme Corp","team_domain":"acme"};
        </script></head><body></body></html>"#;
        let single = extract_xoxc_candidates_from_body(single_html, None);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].workspace.team_id, "T01234567");
        assert_eq!(single[0].workspace.team_name, "Acme Corp");
        assert_eq!(single[0].workspace.domain, "acme.slack.com");
        assert_eq!(single[0].xoxc.as_str(), "xoxc-1111111111-2222222222");

        // Realistic multi-workspace HTML page with embedded localConfig_v2 JSON
        let multi_html = r#"<!doctype html><html><head><title>Slack</title></head><body>
        <script type="text/javascript">
            var TS = { boot_data: {"version": 2} };
            var localConfig_v2 = {"teams":{"T11111111":{"id":"T11111111","name":"Alpha Org","domain":"alpha","token":"xoxc-alpha-token-123456"},"T22222222":{"id":"T22222222","name":"Beta Labs","domain":"beta","api_token":"xoxc-beta-token-987654"}}};
        </script></body></html>"#;
        let multi = extract_xoxc_candidates_from_body(multi_html, Some("app.slack.com"));
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].workspace.domain, "alpha.slack.com");
        assert_eq!(multi[0].xoxc.as_str(), "xoxc-alpha-token-123456");
        assert_eq!(multi[1].workspace.domain, "beta.slack.com");
        assert_eq!(multi[1].xoxc.as_str(), "xoxc-beta-token-987654");

        // Escaped JSON.parse string inside HTML script (double-quoted key!)
        let escaped_html = r#"<html><script>localStorage.setItem("localConfig_v2", "{\"teams\":{\"T33333333\":{\"name\":\"Gamma\",\"domain\":\"gamma\",\"token\":\"xoxc-gamma-token-333333\"},\"T44444444\":{\"name\":\"Delta\",\"domain\":\"delta\",\"token\":\"xoxc-delta-token-444444\"}}}");</script></html>"#;
        let escaped = extract_xoxc_candidates_from_body(escaped_html, None);
        assert_eq!(escaped.len(), 2);
        assert!(
            escaped
                .iter()
                .any(|c| c.workspace.domain == "gamma.slack.com")
        );
        assert!(
            escaped
                .iter()
                .any(|c| c.workspace.domain == "delta.slack.com")
        );

        // Double-quoted JSON object keys: `"boot_data": {...}` and `"localConfig_v2": {...}`
        let dq_html = r#"<html><script>window.__INIT__ = {"boot_data": {"api_token":"xoxc-dq-boot-123456789","team_id":"T55555555","team_name":"DQ Corp","team_domain":"dqcorp"}};</script></html>"#;
        let dq = extract_xoxc_candidates_from_body(dq_html, Some("app.slack.com"));
        assert_eq!(dq.len(), 1);
        assert_eq!(dq[0].workspace.team_id, "T55555555");
        assert_eq!(dq[0].workspace.domain, "dqcorp.slack.com");

        // Two teams WITHOUT `domain` or `url` must NOT overwrite each other on fallback app.slack.com!
        let no_domain_html = r#"<html><script>window.__CFG__ = {"localConfig_v2": {"teams": {
            "T66666666": {"name": "NoDomain One", "token": "xoxc-nodom-one-111111111"},
            "T77777777": {"name": "NoDomain Two", "token": "xoxc-nodom-two-222222222"}
        }}};</script></html>"#;
        let no_dom = extract_xoxc_candidates_from_body(no_domain_html, Some("app.slack.com"));
        assert_eq!(no_dom.len(), 2);
        assert!(
            no_dom.iter().any(|c| c.workspace.team_id == "T66666666"
                && c.workspace.domain == "t66666666.slack.com")
        );
        assert!(
            no_dom.iter().any(|c| c.workspace.team_id == "T77777777"
                && c.workspace.domain == "t77777777.slack.com")
        );

        // Single-quoted `JSON.parse('{"teams":...}')` with escaped quotes & JS escapes
        let sq_html = r#"<html><script>const cfg = localConfig_v2 = JSON.parse('{"teams":{"T88888888":{"name":"O\'Brien \\"Lab\\"","domain":"obrien","token":"xoxc-sq-obrien-888888888"},"T99999999":{"name":"SingleQ Two","domain":"singleq","token":"xoxc-sq-two-999999999"}}}');</script></html>"#;
        let sq = extract_xoxc_candidates_from_body(sq_html, Some("app.slack.com"));
        assert_eq!(sq.len(), 2);
        let obrien = sq
            .iter()
            .find(|c| c.workspace.team_id == "T88888888")
            .expect("T88888888 extracted from single-quoted JSON.parse");
        assert_eq!(obrien.workspace.team_name, "O'Brien \"Lab\"");
        assert_eq!(obrien.workspace.domain, "obrien.slack.com");
        assert_eq!(obrien.xoxc.as_str(), "xoxc-sq-obrien-888888888");
        assert!(sq.iter().any(
            |c| c.workspace.team_id == "T99999999" && c.workspace.domain == "singleq.slack.com"
        ));

        // Prefer real workspace subdomain fallback_domain over synthesized `{tid}.slack.com`
        let sub_html = r#"<html><script>window.boot_data = {"api_token":"xoxc-sub-domain-123456789","team_id":"T12340000","team_name":"Acme Sub"};</script></html>"#;
        let sub = extract_xoxc_candidates_from_body(sub_html, Some("acme-corp.slack.com"));
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].workspace.team_id, "T12340000");
        assert_eq!(
            sub[0].workspace.domain, "acme-corp.slack.com",
            "must prefer real workspace subdomain fallback_domain over synthesized tid.slack.com"
        );
    }

    #[tokio::test]
    async fn call_get_bubbles_long_retry_after_immediately_without_hammering() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let n = hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let req = String::from_utf8_lossy(&buf);
                    let resp = if req.contains("long_limit") {
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 45\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    } else if n == 2 {
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    } else {
                        let body = r#"{"ok":true,"channels":[]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let creds = validate_slack_credentials("xoxc-test-token-123456", "xoxd-test-cookie-123456")
            .unwrap();
        let client = SlackApiClient::new(creds, Some(format!("http://{addr}"))).unwrap();

        // 1. Retry-After: 45 (> 10s cap) -> bubbles immediately after 1 request (zero retry hammering)
        let t0 = std::time::Instant::now();
        let err = client.call_get("long_limit", &[]).await.unwrap_err();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "long Retry-After must bubble immediately without sleeping"
        );
        match err {
            SlackApiError::RateLimited { retry_after_secs } => assert_eq!(retry_after_secs, 45),
            other => panic!("expected RateLimited(45), got {other:?}"),
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "long Retry-After must not retry/hammer upstream"
        );

        // 2. Retry-After: 0 (<= 10s cap) -> retries once and succeeds
        let ok = client.call_get("short_limit", &[]).await.unwrap();
        assert_eq!(ok["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        srv.abort();
    }

    #[test]
    fn classifies_expired_session_error_codes_including_enterprise_codes() {
        for code in [
            "invalid_auth",
            "token_revoked",
            "token_expired",
            "account_inactive",
            "not_authed",
            "ekm_access_denied",
            "org_login_required",
            "user_disabled",
            "team_access_not_granted",
        ] {
            assert!(
                is_slack_session_expired_code(code),
                "expected expired: {code}"
            );
            assert!(
                is_slack_session_expired_message(&format!("Slack error ({code})")),
                "expected expired message: {code}"
            );
        }
        assert!(!is_slack_session_expired_code("channel_not_found"));
    }
}
