//! Pure Rust Slack Web API client, credential validation, `xoxd` -> `xoxc` browser session
//! exchange, and structured expired-session classification (`Spec 010.8`).
//!
//! Security invariants:
//! - `SlackCredentials` implements a redacted `Debug` so tokens NEVER appear in logs.
//! - Validation errors NEVER echo raw input values.
//! - All upstream errors pass through `crate::redactor::redact_text`.
//! - Write endpoints (`chat.postMessage`, `reactions.add`, `reactions.remove`) NEVER auto-retry
//!   on uncertain network failures to prevent duplicate messages.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use botseat_core::CoreError;
use percent_encoding::percent_decode_str;
use regex::Regex;
use reqwest::header::{AUTHORIZATION, COOKIE, HeaderMap, HeaderValue, ORIGIN, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::redactor::redact_text;

pub const DEFAULT_SLACK_API_BASE: &str = "https://slack.com/api";
pub const DEFAULT_SLACK_WEB_BASE: &str = "https://app.slack.com";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static XOXC_EXTRACT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bxoxc-[A-Za-z0-9\-]{10,}\b"#).unwrap());
static API_TOKEN_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"api_token"|api_token)\s*[:=]\s*"(xoxc-[A-Za-z0-9\-]{10,})""#).unwrap()
});
static TEAM_ID_FIELD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:"team_id"|team_id)\s*[:=]\s*"([TE][A-Z0-9]{7,20})""#).unwrap());
static TEAM_NAME_FIELD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:"team_name"|team_name)\s*[:=]\s*"([^"\\]{1,120})""#).unwrap());
static TEAM_DOMAIN_FIELD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:"team_domain"|team_domain)\s*[:=]\s*"([a-zA-Z0-9\-]{1,80})""#).unwrap()
});

/// Validated personal Slack browser session credentials (`xoxc-` token + `xoxd-` `d` cookie).
/// Stored strictly in memory; `Debug` always redacts values.
#[derive(Clone, PartialEq, Eq)]
pub struct SlackCredentials {
    pub xoxc: String,
    pub xoxd: String,
}

impl std::fmt::Debug for SlackCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackCredentials")
            .field("xoxc", &"[REDACTED]")
            .field("xoxd", &"[REDACTED]")
            .finish()
    }
}

/// Normalize a raw Chrome `d` cookie value (handling percent-encoded `xoxd%2D...` forms).
pub fn decode_d_cookie_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('%')
        && let Ok(decoded) = percent_decode_str(trimmed).decode_utf8()
    {
        return decoded.trim().to_owned();
    }
    trimmed.to_owned()
}

/// Validate `xoxc-` browser token and `xoxd-` session cookie format without ever echoing raw input.
pub fn validate_slack_credentials(
    raw_xoxc: &str,
    raw_xoxd: &str,
) -> Result<SlackCredentials, CoreError> {
    let xoxc = raw_xoxc.trim();
    let xoxd = decode_d_cookie_value(raw_xoxd);

    let invalid_chars = |s: &str| {
        s.chars()
            .any(|c| c.is_whitespace() || c == ';' || c.is_control())
    };

    if !xoxc.starts_with("xoxc-") || xoxc.len() <= 5 || invalid_chars(xoxc) {
        return Err(CoreError::validation(
            "invalid_slack_credentials",
            "Enter a valid Slack browser token starting with xoxc- (no spaces or semicolons).",
        ));
    }
    if !xoxd.starts_with("xoxd-") || xoxd.len() <= 5 || invalid_chars(&xoxd) {
        return Err(CoreError::validation(
            "invalid_slack_credentials",
            "Enter a valid Slack d session cookie starting with xoxd- (no spaces or semicolons).",
        ));
    }

    Ok(SlackCredentials {
        xoxc: xoxc.to_owned(),
        xoxd,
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

/// Internal candidate holding an in-memory `xoxc` token paired with non-secret workspace metadata.
#[derive(Clone)]
pub struct ResolvedSlackBootstrap {
    pub workspace: SlackDiscoveredWorkspace,
    pub xoxc: String,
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
#[derive(Debug)]
pub enum SlackXoxcBootstrapOutcome {
    Resolved(ResolvedSlackBootstrap),
    SelectWorkspace(Vec<SlackDiscoveredWorkspace>),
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
            Self::ApiError { code, message } => {
                CoreError::unavailable("slack_api_error", format!("Slack error ({code}): {message}"))
            }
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
        let auth_val = HeaderValue::from_str(&format!("Bearer {}", self.creds.xoxc))
            .map_err(|_| SlackApiError::SessionExpired {
                reason: "invalid_token_header".to_owned(),
            })?;
        let cookie_val = HeaderValue::from_str(&format!("d={}", self.creds.xoxd))
            .map_err(|_| SlackApiError::SessionExpired {
                reason: "invalid_cookie_header".to_owned(),
            })?;
        headers.insert(AUTHORIZATION, auth_val);
        headers.insert(COOKIE, cookie_val);
        Ok(headers)
    }

    fn redact(&self, input: &str) -> String {
        redact_text(input, &[&self.creds.xoxc, &self.creds.xoxd])
    }

    async fn call_get(
        &self,
        method: &str,
        params: &[(&str, String)],
    ) -> Result<Value, SlackApiError> {
        let url = format!("{}/{method}", self.api_base);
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
        self.parse_response(method, resp).await
    }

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
                .clamp(1, 300);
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
        self.call_get("conversations.list", &params).await
    }

    pub async fn users_list(
        &self,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<Value, SlackApiError> {
        let mut params = vec![("limit", limit.clamp(1, 200).to_string())];
        if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(("cursor", c.to_owned()));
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

    /// Post a message or thread reply. NEVER auto-retried on uncertain network failure.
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

    /// Add an emoji reaction. NEVER auto-retried on uncertain network failure.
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

    /// Remove an emoji reaction. NEVER auto-retried on uncertain network failure.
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

/// Parse one or more `(SlackDiscoveredWorkspace, xoxc)` entries from a Slack web page or JSON
/// bootstrap payload obtained using `Cookie: d=<xoxd>`.
pub fn extract_xoxc_candidates_from_body(
    body: &str,
    fallback_domain: Option<&str>,
) -> Vec<ResolvedSlackBootstrap> {
    let mut by_key: BTreeMap<String, ResolvedSlackBootstrap> = BTreeMap::new();

    // 1. Structured JSON (e.g. `{ "teams": { "T...": { "name": ..., "domain": ..., "token": "xoxc-..." } } }`
    //    or `{ "workspaces": [ ... ] }`)
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(teams) = val.get("teams").and_then(Value::as_object) {
            for (tid, item) in teams {
                if let Some(tok) = item
                    .get("token")
                    .or_else(|| item.get("api_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| t.starts_with("xoxc-") && t.len() > 10)
                {
                    let domain = item
                        .get("domain")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(normalize_slack_domain)
                        .or_else(|| fallback_domain.map(normalize_slack_domain))
                        .unwrap_or_else(|| format!("{}.slack.com", tid.to_ascii_lowercase()));
                    let team_name = item
                        .get("name")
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
                    by_key.insert(
                        domain.clone(),
                        ResolvedSlackBootstrap {
                            workspace: SlackDiscoveredWorkspace {
                                team_id: tid.clone(),
                                team_name,
                                domain,
                                url,
                            },
                            xoxc: tok.to_owned(),
                        },
                    );
                }
            }
        }
        if let Some(arr) = val.get("workspaces").and_then(Value::as_array) {
            for item in arr {
                if let Some(tok) = item
                    .get("token")
                    .or_else(|| item.get("api_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| t.starts_with("xoxc-") && t.len() > 10)
                {
                    let tid = item
                        .get("team_id")
                        .or_else(|| item.get("teamId"))
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("TUNKNOWN")
                        .to_owned();
                    let domain = item
                        .get("domain")
                        .and_then(Value::as_str)
                        .map(normalize_slack_domain)
                        .or_else(|| fallback_domain.map(normalize_slack_domain))
                        .unwrap_or_else(|| format!("{}.slack.com", tid.to_ascii_lowercase()));
                    let team_name = item
                        .get("name")
                        .or_else(|| item.get("team_name"))
                        .and_then(Value::as_str)
                        .unwrap_or(&domain)
                        .to_owned();
                    by_key.insert(
                        domain.clone(),
                        ResolvedSlackBootstrap {
                            workspace: SlackDiscoveredWorkspace {
                                team_id: tid,
                                team_name,
                                domain: domain.clone(),
                                url: Some(format!("https://{domain}/")),
                            },
                            xoxc: tok.to_owned(),
                        },
                    );
                }
            }
        }
        if !by_key.is_empty() {
            return by_key.into_values().collect();
        }
    }

    // 2. HTML / JS boot_data extraction (`"api_token":"xoxc-..."` or raw `xoxc-...` token)
    let token = API_TOKEN_FIELD_RE
        .captures(body)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
        .or_else(|| {
            XOXC_EXTRACT_RE
                .find(body)
                .map(|m| m.as_str().to_owned())
        });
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
                xoxc,
            },
        );
    }

    by_key.into_values().collect()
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
/// - Never logs or returns raw tokens on multi-workspace selection.
/// - Supports `web_base_override` (e.g. `http://127.0.0.1:<port>`) for local mock E2E testing.
pub async fn bootstrap_xoxc_from_xoxd(
    raw_xoxd: &str,
    workspace_domain_hint: Option<&str>,
    discovered_domains: &[String],
    web_base_override: Option<&str>,
) -> Result<SlackXoxcBootstrapOutcome, CoreError> {
    let xoxd = decode_d_cookie_value(raw_xoxd);
    if !xoxd.starts_with("xoxd-") || xoxd.len() <= 5 {
        return Err(CoreError::validation(
            "chrome_slack_cookie_missing",
            "No valid Slack session cookie (d=xoxd-...) was found in Chrome. Sign in to Slack in Chrome first or paste tokens manually.",
        ));
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(6))
        .build()
        .map_err(|e| CoreError::unavailable("slack_http_init", e.to_string()))?;

    let mut targets: Vec<(String, Option<String>)> = Vec::new();
    if let Some(override_base) = web_base_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let base = override_base.trim_end_matches('/');
        if let Some(hint) = workspace_domain_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_slack_domain(hint);
            targets.push((format!("{base}/client?domain={norm}"), Some(norm)));
        } else {
            targets.push((format!("{base}/client"), None));
        }
    } else {
        if let Some(hint) = workspace_domain_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_slack_domain(hint);
            targets.push((format!("https://{norm}/"), Some(norm)));
        }
        for d in discovered_domains {
            let norm = normalize_slack_domain(d);
            if norm.ends_with(".slack.com")
                && norm != "app.slack.com"
                && norm != "api.slack.com"
                && norm != "files.slack.com"
                && norm != "edgeapi.slack.com"
                && !targets.iter().any(|(_, dom)| dom.as_deref() == Some(&norm))
            {
                targets.push((format!("https://{norm}/"), Some(norm)));
            }
        }
        targets.push((
            format!("{DEFAULT_SLACK_WEB_BASE}/client"),
            Some("app.slack.com".to_owned()),
        ));
    }

    let mut all_candidates: BTreeMap<String, ResolvedSlackBootstrap> = BTreeMap::new();
    let mut saw_unauthorized = false;

    for (url, dom_hint) in targets {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_USER_AGENT));
        if let Ok(ck) = HeaderValue::from_str(&format!("d={xoxd}")) {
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
        let fallback_dom = dom_hint
            .as_deref()
            .or(final_host.as_deref());
        for cand in extract_xoxc_candidates_from_body(&body, fallback_dom) {
            all_candidates.insert(cand.workspace.domain.clone(), cand);
        }
        // If the user requested a specific workspace and we already matched it, stop probing.
        if let Some(hint) = workspace_domain_hint.map(normalize_slack_domain)
            && let Some(found) = all_candidates.get(&hint)
        {
            return Ok(SlackXoxcBootstrapOutcome::Resolved(found.clone()));
        }
    }

    if let Some(hint) = workspace_domain_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let norm = normalize_slack_domain(hint);
        if let Some(found) = all_candidates.get(&norm) {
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
        _ => Ok(SlackXoxcBootstrapOutcome::SelectWorkspace(
            list.into_iter().map(|c| c.workspace).collect(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_validation_rejects_bad_tokens_without_echoing_secret() {
        let bad = validate_slack_credentials("xoxb-leak-me-12345", "xoxd-validcookie123");
        let err = bad.unwrap_err();
        assert_eq!(err.code(), "invalid_slack_credentials");
        assert!(!err.message().contains("leak-me"));

        let bad_cookie = validate_slack_credentials("xoxc-validtoken123", "xoxd-bad;cookie");
        let err2 = bad_cookie.unwrap_err();
        assert_eq!(err2.code(), "invalid_slack_credentials");
        assert!(!err2.message().contains("bad;cookie"));

        let ok = validate_slack_credentials("xoxc-123456-abcdef", "xoxd%2D987654%2Fxyz").unwrap();
        assert_eq!(ok.xoxc, "xoxc-123456-abcdef");
        assert_eq!(ok.xoxd, "xoxd-987654/xyz");
        let dbg = format!("{ok:?}");
        assert!(!dbg.contains("123456"));
        assert!(!dbg.contains("987654"));
    }

    #[test]
    fn extracts_single_and_multi_workspace_xoxc_candidates() {
        let html = r#"<script>var boot_data = {"api_token":"xoxc-1111111111-2222222222","team_id":"T01234567","team_name":"Acme Corp","team_domain":"acme"};</script>"#;
        let single = extract_xoxc_candidates_from_body(html, None);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].workspace.team_id, "T01234567");
        assert_eq!(single[0].workspace.team_name, "Acme Corp");
        assert_eq!(single[0].workspace.domain, "acme.slack.com");
        assert_eq!(single[0].xoxc, "xoxc-1111111111-2222222222");

        let multi_json = r#"{"teams":{"T11111111":{"name":"Alpha","domain":"alpha","token":"xoxc-alpha-token-123456"},"T22222222":{"name":"Beta","domain":"beta","token":"xoxc-beta-token-987654"}}}"#;
        let multi = extract_xoxc_candidates_from_body(multi_json, None);
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].workspace.domain, "alpha.slack.com");
        assert_eq!(multi[1].workspace.domain, "beta.slack.com");
    }

    #[test]
    fn classifies_expired_session_error_codes() {
        for code in [
            "invalid_auth",
            "token_revoked",
            "token_expired",
            "account_inactive",
            "not_authed",
            "ekm_access_denied",
        ] {
            assert!(is_slack_session_expired_code(code));
        }
        assert!(!is_slack_session_expired_code("channel_not_found"));
    }
}
