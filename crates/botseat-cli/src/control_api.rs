//! Loopback HTTP client for `worker` control-plane endpoints (`redirect::Policy::none()`).

use std::time::Duration;

use reqwest::{Client, Method, StatusCode, redirect};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::errors::{CliError, CliResult, DeployErrorCode};

/// Strict read-only `botseat model usage --json` whitelist (Spec 003 Requirement 6.3).
/// Never exposes costs, budgets, quotas, model routing, or other employees' usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageWhitelist {
    pub space_mode: String,
    pub space_id: Option<String>,
    pub status: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub window_label: Option<String>,
    pub updated_at: Option<String>,
}

/// Parsed response from `GET /api/v0/health`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
    #[serde(default)]
    pub release: Option<HealthRelease>,
    #[serde(default)]
    pub runtime: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthRelease {
    pub release_version: Option<String>,
}

/// Parsed response from `GET /api/v0/internal/busy-bots`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyBotsResponse {
    #[serde(default)]
    pub busy_count: u64,
    #[serde(default)]
    pub busy_bot_ids: Vec<String>,
    #[serde(default)]
    pub busy_bot_names: Vec<String>,
}

/// Format an `OutcomeGo`-aligned user-facing message when bots are actively working during an update.
pub fn format_update_busy_message(names: &[String]) -> String {
    let known: Vec<&str> = names
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let subject = match known.len() {
        0 => "An agent is still working".to_owned(),
        1 => format!("{} is still working", known[0]),
        _ => format!(
            "{} and {} are still working",
            known[..known.len() - 1].join(", "),
            known[known.len() - 1]
        ),
    };
    let pronoun = if known.len() > 1 { "they're" } else { "it's" };
    format!("{subject}. Nothing changed; try again when {pronoun} done.")
}

/// Server update request polled by background `UpdateAgent`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdateRequest {
    pub request_id: String,
    #[serde(default)]
    pub target_version: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub target_channel: Option<String>,
    #[serde(default)]
    pub allow_prerelease: bool,
    #[serde(default = "default_true")]
    pub when_idle: bool,
}

fn default_true() -> bool {
    true
}

/// Loopback client communicating with `worker` on `http://127.0.0.1:<api_port>`.
#[derive(Debug, Clone)]
pub struct ControlApiClient {
    base_url: String,
    control_token: String,
    client: Client,
}

impl ControlApiClient {
    pub fn new(
        api_port: u16,
        control_token: impl Into<String>,
        timeout: Duration,
    ) -> CliResult<Self> {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .build()
            .map_err(|e| CliError::unknown(format!("Failed to initialize HTTP client: {e}")))?;
        Ok(Self {
            base_url: format!("http://127.0.0.1:{api_port}"),
            control_token: control_token.into(),
            client,
        })
    }

    pub fn with_base_url(
        base_url: impl Into<String>,
        control_token: impl Into<String>,
        timeout: Duration,
    ) -> CliResult<Self> {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .build()
            .map_err(|e| CliError::unknown(format!("Failed to initialize HTTP client: {e}")))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            control_token: control_token.into(),
            client,
        })
    }

    /// `GET /api/v0/health` (unauthenticated).
    pub async fn health(&self) -> CliResult<HealthResponse> {
        let url = format!("{}/api/v0/health", self.base_url);
        let resp = self.client.get(&url).send().await.map_err(|e| {
            CliError::new(
                DeployErrorCode::StatusNotReady,
                format!("Health probe failed: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(CliError::new(
                DeployErrorCode::StatusNotReady,
                format!("Health endpoint returned HTTP {}", resp.status()),
            ));
        }
        resp.json::<HealthResponse>().await.map_err(|e| {
            CliError::new(
                DeployErrorCode::StatusNotReady,
                format!("Invalid health JSON response: {e}"),
            )
        })
    }

    /// `GET /api/v0/internal/busy-bots` for `--when-idle` upgrade gate.
    /// Accepts both canonical `{ "bots": [{ "botId", "name", "runIds" }] }` and legacy
    /// `{ "busyCount", "busyBotIds" }` payloads.
    pub async fn busy_bots(&self) -> CliResult<BusyBotsResponse> {
        let val = self
            .request_json(Method::GET, "/api/v0/internal/busy-bots", None)
            .await?;
        if let Some(bots) = val.get("bots").and_then(Value::as_array) {
            let mut ids = Vec::with_capacity(bots.len());
            let mut names = Vec::with_capacity(bots.len());
            for entry in bots {
                if let Some(id) = entry
                    .get("botId")
                    .or_else(|| entry.get("bot_id"))
                    .and_then(Value::as_str)
                {
                    ids.push(id.to_owned());
                }
                if let Some(name) = entry.get("name").and_then(Value::as_str) {
                    names.push(name.to_owned());
                }
            }
            return Ok(BusyBotsResponse {
                busy_count: bots.len() as u64,
                busy_bot_ids: ids,
                busy_bot_names: names,
            });
        }

        let busy_count = val
            .get("busyCount")
            .or_else(|| val.get("busy_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let busy_bot_ids = val
            .get("busyBotIds")
            .or_else(|| val.get("busy_bot_ids"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok(BusyBotsResponse {
            busy_count,
            busy_bot_ids,
            busy_bot_names: Vec::new(),
        })
    }

    /// `POST /api/v0/internal/system/update-agent` heartbeat & update request dequeue.
    pub async fn poll_update_agent(
        &self,
        payload: &Value,
    ) -> CliResult<Option<ServerUpdateRequest>> {
        let val = self
            .request_json(
                Method::POST,
                "/api/v0/internal/system/update-agent",
                Some(payload),
            )
            .await?;
        let req_val = val.get("request").cloned().unwrap_or(Value::Null);
        if req_val.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(req_val)?))
    }

    /// `GET /api/v0/internal/workspace/token-usage` filtered strictly to the 8-field whitelist.
    pub async fn token_usage_whitelist(
        &self,
        fallback_space_mode: &str,
    ) -> CliResult<ModelUsageWhitelist> {
        let val = self
            .request_json(Method::GET, "/api/v0/internal/workspace/token-usage", None)
            .await?;
        Ok(filter_usage_whitelist(&val, fallback_space_mode))
    }

    /// Generic authenticated JSON request to worker control plane.
    pub async fn request_json(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> CliResult<Value> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.request(method, &url);
        if !self.control_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.control_token));
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            CliError::new(
                DeployErrorCode::StatusNotReady,
                format!("Control plane request {path} failed: {e}"),
            )
        })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            if status == StatusCode::FORBIDDEN && text.contains("enterprise_model_managed_by_hub") {
                return Err(CliError::enterprise_model_managed());
            }
            return Err(CliError::unknown(format!(
                "Control plane {path} returned HTTP {status}: {text}"
            )));
        }
        if text.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(&text)
            .map_err(|e| CliError::unknown(format!("Invalid JSON from {path}: {e}")))
    }
}

/// Strictly project arbitrary server usage payload onto the 8 allowed personal read-only fields.
pub fn filter_usage_whitelist(raw: &Value, fallback_space_mode: &str) -> ModelUsageWhitelist {
    let str_opt = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| raw.get(*k).and_then(Value::as_str).map(ToOwned::to_owned))
    };
    let u64_val = |keys: &[&str]| -> u64 {
        keys.iter()
            .find_map(|k| raw.get(*k).and_then(Value::as_u64))
            .unwrap_or(0)
    };
    ModelUsageWhitelist {
        space_mode: str_opt(&["spaceMode", "space_mode"])
            .unwrap_or_else(|| fallback_space_mode.to_owned()),
        space_id: str_opt(&["spaceId", "space_id"]),
        status: str_opt(&["status"]).unwrap_or_else(|| "known".to_owned()),
        total_tokens: u64_val(&["totalTokens", "total_tokens"]),
        input_tokens: u64_val(&["inputTokens", "input_tokens"]),
        output_tokens: u64_val(&["outputTokens", "output_tokens"]),
        window_label: str_opt(&["windowLabel", "window_label"]),
        updated_at: str_opt(&["updatedAt", "updated_at"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_whitelist_strips_cost_budget_quota_and_routing_fields() {
        let raw = serde_json::json!({
            "spaceMode": "enterprise",
            "spaceId": "ent-42",
            "status": "known",
            "totalTokens": 12000,
            "inputTokens": 8000,
            "outputTokens": 4000,
            "windowLabel": "2026-12",
            "updatedAt": "2026-12-22T00:00:00Z",
            "costUsd": 99.5,
            "budgetLimit": 500,
            "quotaRemaining": 1000,
            "modelRouting": {"default": "secret-model"},
            "otherUsers": ["bob"]
        });
        let filtered = filter_usage_whitelist(&raw, "personal");
        let serialized = serde_json::to_string(&filtered).unwrap();
        assert!(!serialized.contains("costUsd"));
        assert!(!serialized.contains("budgetLimit"));
        assert!(!serialized.contains("quotaRemaining"));
        assert!(!serialized.contains("modelRouting"));
        assert!(!serialized.contains("otherUsers"));
        assert_eq!(filtered.total_tokens, 12000);
        assert_eq!(filtered.space_mode, "enterprise");
    }

    #[test]
    fn formats_busy_bots_messages_cleanly() {
        assert_eq!(
            format_update_busy_message(&["Scout".to_owned()]),
            "Scout is still working. Nothing changed; try again when it's done."
        );
        assert_eq!(
            format_update_busy_message(&["Scout".to_owned(), "Planner".to_owned()]),
            "Scout and Planner are still working. Nothing changed; try again when they're done."
        );
    }
}
