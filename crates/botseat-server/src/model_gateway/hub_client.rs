//! Enterprise BotSeat Hub model governance client (`Spec 008` Requirement 8).
//!
//! Strictly uses canonical `BOTSEAT_*` / `X-BotSeat-*` / `X-Hub-*` headers.
//! ZERO `OUTCOMEGO_*` / `x-outcomego-*` headers and ZERO `native -> pi` disguise mappings!

use std::time::{Duration, Instant};

use botseat_core::inference::BOTSEAT_CLIENT_USER_AGENT;
use botseat_core::model_governance::{
    PersonalEnterpriseTokenUsageView, WorkspaceModelGuard, WorkspaceModelPolicyView,
    sanitize_personal_enterprise_token_usage_view,
};
use botseat_core::models::ModelUsageRecord;
use botseat_messaging::{EnterpriseHubLease, post_hub_usage_reports};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};

const POLICY_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
struct CachedPolicy {
    policy: WorkspaceModelPolicyView,
    fetched_at: Instant,
}

/// Sanitized employee-only per-project token usage row (`Hub Spec 014` Req 10.3).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseProjectTokenUsageItem {
    pub project_id: String,
    pub project_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
}

/// Sanitized employee-only per-project token usage view returned by
/// `GET /api/v0/workspace/token-usage/projects`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseProjectTokenUsageView {
    pub status: String,
    pub window: String,
    pub projects: Vec<EnterpriseProjectTokenUsageItem>,
}

impl EnterpriseProjectTokenUsageView {
    pub fn unknown(window_label: &str) -> Self {
        Self {
            status: "unknown".to_owned(),
            window: window_label.to_owned(),
            projects: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct HubModelClient {
    client: reqwest::Client,
    policy_cache: Mutex<Option<CachedPolicy>>,
}

impl Default for HubModelClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HubModelClient {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(BOTSEAT_CLIENT_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(65))
            .build()
            .expect("build HubModelClient reqwest client");
        Self {
            client,
            policy_cache: Mutex::new(None),
        }
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Fetch `GET /api/v1/models/workspace-policy` with 15s cache.
    /// Fail-Closed: returns `policyConfirmed: false, enabledCapabilities: []` on any Hub failure.
    pub async fn get_workspace_policy(
        &self,
        config: &ServerConfig,
        force_refresh: bool,
    ) -> WorkspaceModelPolicyView {
        if !config.is_enterprise() {
            return WorkspaceModelGuard::personal_policy_view();
        }

        if !force_refresh {
            let guard = self.policy_cache.lock().await;
            if let Some(cached) = guard.as_ref()
                && cached.fetched_at.elapsed() < POLICY_CACHE_TTL
            {
                return cached.policy.clone();
            }
        }

        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return WorkspaceModelGuard::enterprise_fail_closed_policy_view();
        };

        let url = format!(
            "{}/api/v1/models/workspace-policy",
            hub_url.trim_end_matches('/')
        );
        let mut req = self.client.get(&url).timeout(Duration::from_secs(8));
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        if let Some(ent_id) = config.space_env.enterprise_id.as_deref() {
            req = req.header("x-botseat-enterprise-id", ent_id);
        }

        let view = match req.send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(val) => {
                    let caps = val
                        .get("enabledCapabilities")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let confirmed = val
                        .get("policyConfirmed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    WorkspaceModelPolicyView {
                        space_mode: "enterprise".to_owned(),
                        model_source_mode: "hub_managed".to_owned(),
                        allow_model_configuration: false,
                        hide_model_settings: true,
                        policy_confirmed: confirmed,
                        enabled_capabilities: if confirmed { caps } else { Vec::new() },
                    }
                }
                Err(_) => WorkspaceModelGuard::enterprise_fail_closed_policy_view(),
            },
            _ => WorkspaceModelGuard::enterprise_fail_closed_policy_view(),
        };

        if view.policy_confirmed {
            let mut guard = self.policy_cache.lock().await;
            *guard = Some(CachedPolicy {
                policy: view.clone(),
                fetched_at: Instant::now(),
            });
        }
        view
    }

    /// Request a short-lived execution lease from `POST /api/v1/models/authorize-invocation`.
    /// Fail-Closed: NEVER falls back to personal credentials or local providers!
    pub async fn authorize_invocation(
        &self,
        config: &ServerConfig,
        capability_slot: &str,
        member_id: &str,
        invocation_id: &str,
    ) -> ApiResult<EnterpriseHubLease> {
        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return Err(ApiError::unavailable(
                "policy_unconfirmed",
                "Enterprise Hub URL is not configured",
            ));
        };
        let enterprise_id = config.space_env.enterprise_id.clone().unwrap_or_default();

        let url = format!(
            "{}/api/v1/models/authorize-invocation",
            hub_url.trim_end_matches('/')
        );
        let mut req = self
            .client
            .post(&url)
            .json(&json!({
                "capabilitySlot": capability_slot,
                "enterpriseId": enterprise_id,
                "memberId": member_id,
                "invocationId": invocation_id,
            }))
            .timeout(Duration::from_secs(10));
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.bearer_auth(tok);
        }

        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable",
                format!("Enterprise Hub authorization unreachable: {e}"),
            )
        })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let code = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("code"))
                        .or_else(|| v.get("code"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| match status.as_u16() {
                    402 => "budget_exhausted".to_owned(),
                    403 => "capability_disabled".to_owned(),
                    412 => "policy_unconfirmed".to_owned(),
                    _ => "hub_unreachable".to_owned(),
                });
            return Err(ApiError::custom(
                status,
                code,
                "Enterprise Hub denied or could not authorize invocation",
                status.is_server_error(),
            ));
        }

        let val: Value = resp.json().await.map_err(|_| {
            ApiError::unavailable(
                "policy_unconfirmed",
                "Invalid JSON response from Enterprise Hub authorization",
            )
        })?;

        let gateway_url = val
            .get("gatewayUrl")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/api/v1/models/gateway", hub_url.trim_end_matches('/')));
        let execution_lease = val
            .get("executionLease")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                ApiError::unavailable(
                    "policy_unconfirmed",
                    "Enterprise Hub authorization missing executionLease",
                )
            })?
            .to_owned();
        let invocation_token = val
            .get("invocationToken")
            .and_then(Value::as_str)
            .map(str::to_owned);

        Ok(EnterpriseHubLease {
            gateway_url,
            execution_lease,
            invocation_token,
            invocation_id: invocation_id.to_owned(),
            capability_slot: capability_slot.to_owned(),
            enterprise_id,
            member_id: member_id.to_owned(),
        })
    }

    /// Build canonical Hub gateway request headers (strictly `X-Hub-*` / `X-BotSeat-*`, zero `OUTCOMEGO_*`).
    pub fn build_lease_headers(lease: &EnterpriseHubLease) -> HeaderMap {
        let mut h = HeaderMap::new();
        insert_hdr(&mut h, "x-hub-execution-lease", &lease.execution_lease);
        insert_hdr(&mut h, "x-botseat-capability-slot", &lease.capability_slot);
        insert_hdr(&mut h, "x-botseat-invocation-id", &lease.invocation_id);
        insert_hdr(&mut h, "x-botseat-enterprise-id", &lease.enterprise_id);
        insert_hdr(&mut h, "x-botseat-member-id", &lease.member_id);
        if let Some(tok) = lease.invocation_token.as_deref() {
            insert_hdr(&mut h, AUTHORIZATION.as_str(), &format!("Bearer {tok}"));
        }
        h
    }

    /// Forward a JSON request to `${lease.gateway_url}/v1/{subpath}` (e.g. `web/search`, `web/fetch`, `images/generations`).
    pub async fn forward_gateway_json(
        &self,
        lease: &EnterpriseHubLease,
        subpath: &str,
        body: &Value,
    ) -> ApiResult<Value> {
        let url = format!(
            "{}/v1/{}",
            lease.gateway_url.trim_end_matches('/'),
            subpath.trim_start_matches('/')
        );
        let mut headers = Self::build_lease_headers(lease);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let resp = self
            .client
            .post(&url)
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(|e| {
                ApiError::unavailable(
                    "hub_unreachable",
                    format!("Enterprise Hub gateway request failed: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::custom(
                status,
                "hub_gateway_error",
                format!(
                    "Enterprise Hub gateway returned HTTP {}: {}",
                    status.as_u16(),
                    &text[..text.len().min(200)]
                ),
                status.is_server_error(),
            ));
        }

        resp.json::<Value>().await.map_err(|_| {
            ApiError::unavailable(
                "hub_gateway_error",
                "Invalid JSON from Enterprise Hub gateway",
            )
        })
    }

    /// Fetch employee read-only token usage from `GET /api/v1/me/token-usage` and apply the strict
    /// 8-field whitelist sanitizer (`PersonalEnterpriseTokenUsageView`).
    /// Returns `status: "unknown", totalTokens: null` when Hub is unreachable.
    pub async fn fetch_employee_token_usage(
        &self,
        config: &ServerConfig,
        member_id: &str,
        window_label: &str,
    ) -> PersonalEnterpriseTokenUsageView {
        let space_id = config
            .space_env
            .enterprise_id
            .as_deref()
            .unwrap_or("enterprise");
        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return WorkspaceModelGuard::enterprise_unknown_token_usage(space_id, window_label);
        };

        let url = format!("{}/api/v1/me/token-usage", hub_url.trim_end_matches('/'));
        let mut req = self
            .client
            .get(&url)
            .query(&[("window", window_label), ("memberId", member_id)])
            .timeout(Duration::from_secs(8));
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        if let Some(ent_id) = config.space_env.enterprise_id.as_deref() {
            req = req.header("x-botseat-enterprise-id", ent_id);
        }
        req = req.header("x-botseat-member-id", member_id);

        match req.send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(val) => {
                    sanitize_personal_enterprise_token_usage_view(&val, space_id, window_label)
                }
                Err(_) => {
                    WorkspaceModelGuard::enterprise_unknown_token_usage(space_id, window_label)
                }
            },
            _ => WorkspaceModelGuard::enterprise_unknown_token_usage(space_id, window_label),
        }
    }

    /// Fetch caller's own read-only per-project token usage from
    /// `GET /api/v1/me/token-usage/projects?window=<label>` (`Hub Spec 014` Req 10.3).
    /// Applies strict field sanitization and returns `status: "unknown", projects: []`
    /// when Hub is unreachable.
    pub async fn fetch_employee_project_token_usage(
        &self,
        config: &ServerConfig,
        member_id: &str,
        window_label: &str,
    ) -> EnterpriseProjectTokenUsageView {
        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return EnterpriseProjectTokenUsageView::unknown(window_label);
        };

        let url = format!(
            "{}/api/v1/me/token-usage/projects",
            hub_url.trim_end_matches('/')
        );
        let mut req = self
            .client
            .get(&url)
            .query(&[("window", window_label), ("memberId", member_id)])
            .timeout(Duration::from_secs(8));
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        if let Some(ent_id) = config.space_env.enterprise_id.as_deref() {
            req = req.header("x-botseat-enterprise-id", ent_id);
        }
        req = req.header("x-botseat-member-id", member_id);

        match req.send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(val) => sanitize_enterprise_project_token_usage_view(&val, window_label),
                Err(_) => EnterpriseProjectTokenUsageView::unknown(window_label),
            },
            _ => EnterpriseProjectTokenUsageView::unknown(window_label),
        }
    }

    /// Batch-report enterprise usage records idempotently to `POST /api/v1/models/usage-reports`.
    /// Delegates to the single canonical `botseat_messaging::post_hub_usage_reports` implementation.
    pub async fn report_usage_batch(
        &self,
        config: &ServerConfig,
        records: &[ModelUsageRecord],
    ) -> ApiResult<usize> {
        if records.is_empty() {
            return Ok(0);
        }
        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return Err(ApiError::unavailable(
                "hub_unreachable",
                "Enterprise Hub URL not configured",
            ));
        };
        post_hub_usage_reports(
            &self.client,
            hub_url,
            config.space_env.hub_instance_token.as_deref(),
            records,
        )
        .await
        .map_err(|e| ApiError::unavailable("hub_unreachable", e))
    }
}

fn sanitize_enterprise_project_token_usage_view(
    raw: &Value,
    fallback_window: &str,
) -> EnterpriseProjectTokenUsageView {
    let window = raw
        .get("window")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_window)
        .to_owned();
    let projects = raw
        .get("projects")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let project_id = item
                        .get("projectId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?
                        .to_owned();
                    let project_name = item
                        .get("projectName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| project_id.clone());
                    let input_tokens = item
                        .get("inputTokens")
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                        .max(0);
                    let output_tokens = item
                        .get("outputTokens")
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                        .max(0);
                    let total_tokens = item
                        .get("totalTokens")
                        .and_then(Value::as_i64)
                        .unwrap_or(input_tokens.saturating_add(output_tokens))
                        .max(0);
                    Some(EnterpriseProjectTokenUsageItem {
                        project_id,
                        project_name,
                        input_tokens,
                        output_tokens,
                        total_tokens,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    EnterpriseProjectTokenUsageView {
        status: "ready".to_owned(),
        window,
        projects,
    }
}

fn insert_hdr(headers: &mut HeaderMap, name: &str, value: &str) {
    if let (Ok(n), Ok(v)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(n, v);
    }
}
