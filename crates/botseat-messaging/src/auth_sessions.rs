//! 5-state OAuth / API Key provider authentication session manager (`FP-062`).
//!
//! Invariants:
//! - States: `running`, `waiting`, `connected`, `failed`, `cancelled`.
//! - At most 1 active session per provider; at most 64 global sessions (evicting oldest terminal).
//! - Unfinished sessions auto-cancel after 15 minutes; terminal sessions cleaned up after 30 minutes.
//! - `notices` accept ONLY credential-free `https:` URLs (retaining latest 8).
//! - Real PKCE S256 authorization URL + real HTTP `token_url` authorization-code exchange and
//!   `refresh_token` rotation (with RFC 9449 DPoP proof & `peruserquota` scope enforcement for
//!   `google-ai-ultra`). ZERO fake tokens or placeholder URLs!

use botseat_core::inference::provider_template_id;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use botseat_core::web_tools::is_safe_https_notice_url;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::oauth_dpop::{
    DpopJwk, OAuthProviderConfig, OAuthTokenBundle, PkcePair, build_oauth_authorize_url,
    default_oauth_provider_config, exchange_oauth_authorization_code, generate_dpop_jwk,
    generate_pkce_pair, refresh_oauth_token,
};

pub const MAX_AUTH_SESSIONS: usize = 64;
pub const AUTH_SESSION_ACTIVE_TIMEOUT_MINS: i64 = 15;
pub const AUTH_SESSION_TERMINAL_TTL_MINS: i64 = 30;
pub const MAX_SESSION_NOTICES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthSessionStatus {
    Running,
    Waiting,
    Connected,
    Failed,
    Cancelled,
}

impl AuthSessionStatus {
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Connected | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    ApiKey,
    Oauth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPrompt {
    /// `"text"` | `"secret"` | `"select"` | `"manual_code"`
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthNotice {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Public client-facing view of an authentication session (NEVER includes secrets or private keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionView {
    pub session_id: String,
    pub provider_id: String,
    pub method: AuthMethod,
    pub status: AuthSessionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorization_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<AuthPrompt>,
    pub notices: Vec<AuthNotice>,
    pub messages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub powered_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct AuthSessionRecord {
    completion: Arc<Mutex<()>>,
    session_id: String,
    provider_id: String,
    method: AuthMethod,
    status: AuthSessionStatus,
    authorization_url: Option<String>,
    device_code: Option<String>,
    prompt: Option<AuthPrompt>,
    notices: Vec<AuthNotice>,
    messages: Vec<String>,
    powered_by: Option<String>,
    error: Option<String>,
    oauth_config: Option<OAuthProviderConfig>,
    redirect_uri: Option<String>,
    pkce: Option<PkcePair>,
    dpop_key: Option<DpopJwk>,
    oauth_state: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl AuthSessionRecord {
    fn to_view(&self) -> AuthSessionView {
        AuthSessionView {
            session_id: self.session_id.clone(),
            provider_id: self.provider_id.clone(),
            method: self.method,
            status: self.status,
            authorization_url: self.authorization_url.clone(),
            device_code: self.device_code.clone(),
            prompt: self.prompt.clone(),
            notices: self.notices.clone(),
            messages: self.messages.clone(),
            powered_by: self.powered_by.clone(),
            error: self.error.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    fn push_notice(&mut self, title: impl Into<String>, url: Option<String>) {
        let safe_url = url.filter(|u| is_safe_https_notice_url(u));
        self.notices.push(AuthNotice {
            title: title.into(),
            url: safe_url,
        });
        if self.notices.len() > MAX_SESSION_NOTICES {
            let drain_n = self.notices.len() - MAX_SESSION_NOTICES;
            self.notices.drain(0..drain_n);
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthSessionResponseOutcome {
    pub view: AuthSessionView,
    pub credentials: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct AuthSessionManager {
    inner: Arc<Mutex<HashMap<String, AuthSessionRecord>>>,
    oauth_overrides: Arc<Mutex<HashMap<String, OAuthProviderConfig>>>,
    http: reqwest::Client,
}

impl Default for AuthSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthSessionManager {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(StdDuration::from_secs(10))
            .timeout(StdDuration::from_secs(20))
            .build()
            .expect("build OAuth reqwest client");
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            oauth_overrides: Arc::new(Mutex::new(HashMap::new())),
            http,
        }
    }

    /// Register a provider OAuth endpoint/client override (used for custom endpoints and local Mock OAuth servers).
    pub async fn set_oauth_provider_override(&self, cfg: OAuthProviderConfig) {
        let mut map = self.oauth_overrides.lock().await;
        map.insert(cfg.provider_id.clone(), cfg);
    }

    pub async fn resolve_oauth_config(
        &self,
        provider_id: &str,
    ) -> Result<OAuthProviderConfig, String> {
        let overrides = self.oauth_overrides.lock().await;
        if let Some(cfg) = overrides
            .get(provider_id)
            .or_else(|| overrides.get(provider_template_id(provider_id)))
        {
            return Ok(cfg.clone());
        }
        drop(overrides);
        default_oauth_provider_config(provider_id)
    }

    /// Refresh an existing stored OAuth token bundle using the provider's real `token_url`.
    pub async fn refresh_provider_oauth(
        &self,
        provider_id: &str,
        existing: &OAuthTokenBundle,
    ) -> Result<OAuthTokenBundle, String> {
        let cfg = self.resolve_oauth_config(provider_id).await?;
        refresh_oauth_token(&self.http, &cfg, existing).await
    }

    /// Create a new API Key or OAuth authentication session for `provider_id`.
    pub async fn start_session(
        &self,
        provider_id: &str,
        method: AuthMethod,
        redirect_uri: Option<&str>,
    ) -> Result<AuthSessionView, String> {
        self.start_session_at(provider_id, method, redirect_uri, Utc::now())
            .await
    }

    pub async fn start_session_at(
        &self,
        provider_id: &str,
        method: AuthMethod,
        redirect_uri: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<AuthSessionView, String> {
        let oauth_cfg = if method == AuthMethod::Oauth {
            Some(self.resolve_oauth_config(provider_id).await?)
        } else {
            None
        };

        let mut map = self.inner.lock().await;
        Self::prune_locked(&mut map, now);

        // Enforce max 1 active session per provider
        if map
            .values()
            .any(|s| s.provider_id == provider_id && !s.status.is_terminal())
        {
            return Err(format!(
                "An active authentication session is already running for provider '{provider_id}'"
            ));
        }

        // Enforce global cap of 64 sessions (evict oldest terminal sessions first)
        while map.len() >= MAX_AUTH_SESSIONS {
            let oldest_terminal = map
                .values()
                .filter(|s| s.status.is_terminal())
                .min_by_key(|s| s.updated_at)
                .map(|s| s.session_id.clone());
            match oldest_terminal {
                Some(id) => {
                    map.remove(&id);
                }
                None => {
                    return Err("Maximum concurrent auth sessions (64) reached".to_owned());
                }
            }
        }

        let session_id = format!("auth-{}", Uuid::new_v4());
        let powered_by = oauth_cfg
            .as_ref()
            .and_then(|c| c.powered_by.clone())
            .or_else(|| {
                if provider_template_id(provider_id) == "google-ai-ultra" {
                    Some("pi".to_owned())
                } else {
                    None
                }
            });

        let mut rec = AuthSessionRecord {
            completion: Arc::default(),
            session_id: session_id.clone(),
            provider_id: provider_id.to_owned(),
            method,
            status: AuthSessionStatus::Waiting,
            authorization_url: None,
            device_code: None,
            prompt: None,
            notices: Vec::new(),
            messages: Vec::new(),
            powered_by,
            error: None,
            oauth_config: None,
            redirect_uri: None,
            pkce: None,
            dpop_key: None,
            oauth_state: None,
            created_at: now,
            updated_at: now,
        };

        match method {
            AuthMethod::ApiKey => {
                rec.prompt = Some(AuthPrompt {
                    kind: "secret".to_owned(),
                    message: format!("Enter API key for {provider_id}"),
                    options: Vec::new(),
                });
                rec.messages
                    .push(format!("Waiting for API key for {provider_id}"));
            }
            AuthMethod::Oauth => {
                let cfg = oauth_cfg.expect("oauth_cfg resolved above");
                let pkce = generate_pkce_pair()?;
                let state = Uuid::new_v4().simple().to_string();
                let effective_redirect = redirect_uri
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&cfg.default_redirect_uri)
                    .to_owned();

                if cfg.use_dpop {
                    rec.dpop_key = Some(generate_dpop_jwk()?);
                }
                if provider_template_id(provider_id) == "google-ai-ultra" {
                    rec.push_notice(
                        "Google AI Ultra uses peruserquota scope and RFC 9449 DPoP binding",
                        Some("https://ai.google.dev/gemini-api/terms".to_owned()),
                    );
                }

                rec.authorization_url = Some(build_oauth_authorize_url(
                    &cfg,
                    &pkce,
                    &state,
                    &effective_redirect,
                )?);
                rec.oauth_config = Some(cfg);
                rec.redirect_uri = Some(effective_redirect);
                rec.pkce = Some(pkce);
                rec.oauth_state = Some(state);
                rec.prompt = Some(AuthPrompt {
                    kind: "manual_code".to_owned(),
                    message:
                        "Complete browser login or paste the callback URL / authorization code"
                            .to_owned(),
                    options: Vec::new(),
                });
                rec.messages.push(
                    "Waiting for OAuth browser callback or manual authorization code".to_owned(),
                );
            }
        }

        let view = rec.to_view();
        map.insert(session_id, rec);
        Ok(view)
    }

    pub async fn get_session(&self, session_id: &str) -> Option<AuthSessionView> {
        self.get_session_at(session_id, Utc::now()).await
    }

    pub async fn get_session_at(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Option<AuthSessionView> {
        let mut map = self.inner.lock().await;
        Self::prune_locked(&mut map, now);
        map.get(session_id).map(AuthSessionRecord::to_view)
    }

    /// Submit a user response (API key, OAuth callback URL, or manual authorization code).
    /// For OAuth sessions, performs a REAL HTTP PKCE token exchange (and RFC 9449 DPoP proof
    /// for `google-ai-ultra`) against `oauth_config.token_url`.
    pub async fn respond(
        &self,
        session_id: &str,
        value: &str,
        _extra_credentials: Option<Value>,
    ) -> Result<AuthSessionResponseOutcome, String> {
        self.respond_at(session_id, value, _extra_credentials, Utc::now())
            .await
    }

    pub async fn respond_at(
        &self,
        session_id: &str,
        value: &str,
        _extra_credentials: Option<Value>,
        now: DateTime<Utc>,
    ) -> Result<AuthSessionResponseOutcome, String> {
        let mut outcome = self.prepare_response_at(session_id, value, now).await?;
        if outcome.credentials.is_some() {
            outcome.view = self.finish_response(session_id, true).await?;
        }
        Ok(outcome)
    }

    /// Keep the public session running while the caller validates and stores credentials.
    pub async fn prepare_response_at(
        &self,
        session_id: &str,
        value: &str,
        now: DateTime<Utc>,
    ) -> Result<AuthSessionResponseOutcome, String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err("Response value must not be empty".to_owned());
        }

        // Phase 1: transition to `running` and extract immutable exchange parameters without holding lock during HTTP I/O
        let oauth_exchange_ctx = {
            let mut map = self.inner.lock().await;
            Self::prune_locked(&mut map, now);

            let rec = map
                .get_mut(session_id)
                .ok_or_else(|| format!("Auth session '{session_id}' not found"))?;
            if rec.status != AuthSessionStatus::Waiting {
                return Err(format!(
                    "Auth session '{session_id}' cannot accept a response in state '{:?}'",
                    rec.status
                ));
            }

            if rec.method == AuthMethod::ApiKey {
                let creds = json!({
                    "kind": "api_key",
                    "apiKey": trimmed,
                });
                rec.status = AuthSessionStatus::Running;
                rec.prompt = None;
                rec.updated_at = now;
                return Ok(AuthSessionResponseOutcome {
                    view: rec.to_view(),
                    credentials: Some(creds),
                });
            }

            // OAuth callback / manual code parsing + strict state validation
            let (code, got_state, callback_error) = parse_oauth_response_input(trimmed);
            if let Some(err_code) = callback_error {
                rec.status = AuthSessionStatus::Failed;
                rec.error = Some(format!("OAuth provider returned error: {err_code}"));
                rec.prompt = None;
                rec.updated_at = now;
                return Ok(AuthSessionResponseOutcome {
                    view: rec.to_view(),
                    credentials: None,
                });
            }

            let expected_state = rec.oauth_state.clone().unwrap_or_default();
            if let Some(st) = got_state.as_deref()
                && st != expected_state
            {
                rec.status = AuthSessionStatus::Failed;
                rec.error = Some("OAuth state mismatch".to_owned());
                rec.prompt = None;
                rec.updated_at = now;
                return Ok(AuthSessionResponseOutcome {
                    view: rec.to_view(),
                    credentials: None,
                });
            }

            let auth_code = match code {
                Some(c) if !c.trim().is_empty() => c,
                _ => {
                    rec.status = AuthSessionStatus::Failed;
                    rec.error = Some("Missing OAuth authorization code".to_owned());
                    rec.prompt = None;
                    rec.updated_at = now;
                    return Ok(AuthSessionResponseOutcome {
                        view: rec.to_view(),
                        credentials: None,
                    });
                }
            };

            rec.status = AuthSessionStatus::Running;
            rec.updated_at = now;

            (
                rec.oauth_config
                    .clone()
                    .ok_or_else(|| "Missing OAuth provider configuration".to_owned())?,
                auth_code,
                rec.pkce
                    .as_ref()
                    .map(|p| p.verifier.clone())
                    .ok_or_else(|| "Missing PKCE verifier".to_owned())?,
                rec.redirect_uri.clone().unwrap_or_default(),
                expected_state,
                rec.dpop_key.clone(),
            )
        };

        // Phase 2: execute real HTTP PKCE + optional RFC 9449 DPoP exchange
        let (cfg, auth_code, verifier, redirect_uri, state, dpop_key) = oauth_exchange_ctx;
        let exchange_res = exchange_oauth_authorization_code(
            &self.http,
            &cfg,
            &auth_code,
            &verifier,
            &redirect_uri,
            &state,
            dpop_key.as_ref(),
        )
        .await;

        // Phase 3: update session state atomically
        let mut map = self.inner.lock().await;
        let rec = map
            .get_mut(session_id)
            .ok_or_else(|| format!("Auth session '{session_id}' vanished during exchange"))?;
        rec.updated_at = Utc::now();
        rec.prompt = None;

        if rec.status == AuthSessionStatus::Cancelled {
            return Ok(AuthSessionResponseOutcome {
                view: rec.to_view(),
                credentials: None,
            });
        }
        match exchange_res {
            Ok(bundle) => {
                let creds = serde_json::to_value(&bundle)
                    .map_err(|e| format!("Failed serializing OAuth credentials: {e}"))?;
                rec.status = AuthSessionStatus::Running;
                rec.messages
                    .push("OAuth token exchange completed".to_owned());
                Ok(AuthSessionResponseOutcome {
                    view: rec.to_view(),
                    credentials: Some(creds),
                })
            }
            Err(err) => {
                rec.status = AuthSessionStatus::Failed;
                rec.error = Some(err);
                Ok(AuthSessionResponseOutcome {
                    view: rec.to_view(),
                    credentials: None,
                })
            }
        }
    }

    /// Publish a terminal status only once persistence has succeeded or failed.
    pub async fn finish_response(
        &self,
        session_id: &str,
        saved: bool,
    ) -> Result<AuthSessionView, String> {
        let mut map = self.inner.lock().await;
        let rec = map
            .get_mut(session_id)
            .ok_or_else(|| "Auth session not found".to_owned())?;
        if rec.status == AuthSessionStatus::Running {
            rec.updated_at = Utc::now();
            if saved {
                rec.status = AuthSessionStatus::Connected;
                rec.messages.push("Credentials saved".to_owned());
            } else {
                rec.status = AuthSessionStatus::Failed;
                rec.error = Some("Could not validate or store provider credentials".to_owned());
            }
        }
        Ok(rec.to_view())
    }

    /// Push a sanitized notice onto a running/waiting session (non-https or credentialed URLs are stripped).
    pub async fn add_notice(&self, session_id: &str, title: &str, url: Option<String>) {
        let mut map = self.inner.lock().await;
        if let Some(rec) = map.get_mut(session_id) {
            rec.push_notice(title, url);
        }
    }

    /// Serialize cancellation with the final database write and its status update.
    /// Token exchange and model discovery run outside this per-session lock.
    pub async fn lock_completion(
        &self,
        session_id: &str,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let completion = {
            let mut map = self.inner.lock().await;
            Self::prune_locked(&mut map, Utc::now());
            map.get(session_id)?.completion.clone()
        };
        Some(completion.lock_owned().await)
    }

    pub async fn cancel(&self, session_id: &str) -> Option<AuthSessionView> {
        let _completion = self.lock_completion(session_id).await?;
        let mut map = self.inner.lock().await;
        let now = Utc::now();
        Self::prune_locked(&mut map, now);
        let rec = map.get_mut(session_id)?;
        if !rec.status.is_terminal() {
            rec.status = AuthSessionStatus::Cancelled;
            rec.prompt = None;
            rec.updated_at = now;
        }
        Some(rec.to_view())
    }

    fn prune_locked(map: &mut HashMap<String, AuthSessionRecord>, now: DateTime<Utc>) {
        let active_cutoff = now - Duration::minutes(AUTH_SESSION_ACTIVE_TIMEOUT_MINS);
        let terminal_cutoff = now - Duration::minutes(AUTH_SESSION_TERMINAL_TTL_MINS);

        for rec in map.values_mut() {
            if !rec.status.is_terminal()
                && rec.created_at <= active_cutoff
                && rec.completion.try_lock().is_ok()
            {
                rec.status = AuthSessionStatus::Cancelled;
                rec.prompt = None;
                rec.error = Some("Authentication session timed out after 15 minutes".to_owned());
                rec.updated_at = now;
            }
        }
        map.retain(|_, rec| !(rec.status.is_terminal() && rec.updated_at <= terminal_cutoff));
    }
}

/// Parse callback URL (`http://...?code=...&state=...`), `code#state`, query string, or raw code.
fn parse_oauth_response_input(raw: &str) -> (Option<String>, Option<String>, Option<String>) {
    if let Ok(parsed) = url::Url::parse(raw) {
        let mut code = None;
        let mut state = None;
        let mut err = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                _ => {}
            }
        }
        return (code, state, err);
    }
    if let Some((c, s)) = raw.split_once('#') {
        return (Some(c.trim().to_owned()), Some(s.trim().to_owned()), None);
    }
    if raw.contains("code=") {
        let mut code = None;
        let mut state = None;
        let mut err = None;
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                _ => {}
            }
        }
        return (code, state, err);
    }
    (Some(raw.to_owned()), None, None)
}
