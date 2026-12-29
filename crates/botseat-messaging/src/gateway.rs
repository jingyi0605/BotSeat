//! Unified `ModelStreamGateway` trait, Plan B1 production `RoutedLlmGateway` factory,
//! and shared streaming types (`FP-060`).

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::inference::{
    InferenceApiFormat, InferenceFallbackRecord, ModelErrorCategory, ModelErrorClassification,
    ReasoningLevel, provider_template_id,
};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::oauth_dpop::DpopJwk;
use crate::pi_bridge_client::PiBridgeGateway;
use crate::pure_rust_gateway::PureRustGateway;

pub type InferenceEventStream =
    Pin<Box<dyn Stream<Item = Result<InferenceStreamEvent, GatewayError>> + Send>>;

/// Embedded image input attached to a chat message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageImage {
    pub mime_type: String,
    pub data_base64: String,
}

/// Tool call recorded in message history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Canonical chat message across all 4 LLM protocols.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<MessageToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImage>,
}

/// Tool definition passed to the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub parameters: Value,
}

/// Authentication material passed to an upstream protocol adapter.
#[derive(Debug, Clone, Default)]
pub struct ProviderAuthMaterial {
    pub api_key: Option<String>,
    pub oauth_access_token: Option<String>,
    pub chatgpt_account_id: Option<String>,
    pub dpop_key: Option<DpopJwk>,
    pub dpop_nonce: Option<String>,
}

/// Enterprise Hub short-lived execution lease headers (strictly `X-BotSeat-*` / `X-Hub-*`, NO `OUTCOMEGO_*`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseHubLease {
    pub gateway_url: String,
    pub execution_lease: String,
    pub invocation_token: Option<String>,
    pub invocation_id: String,
    pub capability_slot: String,
    pub enterprise_id: String,
    pub member_id: String,
}

/// Protocol-aware prompt cache hints passed from the worker's Epoch prefix freezer
/// (`Spec 004.2` §3.2.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCacheHints {
    /// Stable session/epoch cache key (e.g. `botseat:{botId}:{channelId}:e{epoch}`) used by OpenAI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    /// Byte length of Layer 0 static platform prompt inside the system message so Anthropic can
    /// place separate `ephemeral` breakpoints on Layer 0 and Layer 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer0_system_chars: Option<usize>,
    /// Enable explicit Anthropic `cache_control` breakpoints (strictly <= 4).
    #[serde(default)]
    pub enable_breakpoints: bool,
    /// Current Compaction Epoch for observability logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_epoch: Option<i32>,
    /// Frozen prefix SHA-256 short hex for observability correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_prefix_sha: Option<String>,
}

/// Unified streaming inference request.
#[derive(Debug, Clone)]
pub struct InferenceRequest {
    pub invocation_id: String,
    pub provider_id: String,
    pub api_format: InferenceApiFormat,
    pub base_url: String,
    pub model_id: String,
    pub reasoning: Option<ReasoningLevel>,
    pub max_tokens: Option<u32>,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
    pub auth: ProviderAuthMaterial,
    pub extra_headers: BTreeMap<String, String>,
    pub fallback_record: Option<InferenceFallbackRecord>,
    pub cache_hints: Option<PromptCacheHints>,
}

/// Token usage reported at end of a model turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageMetrics {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
}

impl UsageMetrics {
    pub fn is_known(&self) -> bool {
        self.input_tokens.is_some() || self.output_tokens.is_some()
    }
}

/// Standardized stream events emitted by every protocol adapter and `pi-model-bridge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InferenceStreamEvent {
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    ToolCallDelta {
        id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(rename = "argumentsDelta", default)]
        arguments_delta: String,
    },
    Done {
        #[serde(rename = "finishReason", default)]
        finish_reason: Option<String>,
        #[serde(default)]
        usage: Option<UsageMetrics>,
        #[serde(default)]
        fallback: Option<InferenceFallbackRecord>,
    },
}

/// Discovered model metadata cached in `inference_providers.models_json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    #[serde(default)]
    pub reasoning_levels: Vec<ReasoningLevel>,
    #[serde(default)]
    pub supports_image_input: bool,
    #[serde(default)]
    pub supports_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_per_million_input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_per_million_output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub powered_by: Option<String>,
}

/// Classified gateway error carrying exact 429 vs 402 semantics and sanitized message.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct GatewayError {
    pub classification: ModelErrorClassification,
    pub message: String,
}

impl GatewayError {
    pub fn from_classification(
        classification: ModelErrorClassification,
        message: impl Into<String>,
    ) -> Self {
        Self {
            classification,
            message: message.into(),
        }
    }

    pub fn simple(category: ModelErrorCategory, message: impl Into<String>) -> Self {
        Self {
            classification: ModelErrorClassification {
                category,
                contract_code: category.contract_code(),
                http_status: category.default_http_status(),
                allow_account_failover: category.allow_account_failover(),
                allow_bounded_transient_retry: category.allow_bounded_transient_retry(),
                retryable_by_queue: false,
                retry_after_secs: None,
            },
            message: message.into(),
        }
    }
}

/// Core Plan B1 `ModelStreamGateway` trait implemented by `PureRustGateway`, `PiBridgeGateway`,
/// and `RoutedLlmGateway`.
#[async_trait]
pub trait ModelStreamGateway: Send + Sync {
    async fn stream_turn(
        &self,
        req: InferenceRequest,
    ) -> Result<InferenceEventStream, GatewayError>;

    async fn list_models(
        &self,
        provider_id: &str,
        api_format: InferenceApiFormat,
        base_url: &str,
        auth: &ProviderAuthMaterial,
    ) -> Result<Vec<DiscoveredModel>, GatewayError>;
}

/// Routing policy for Plan B1 production `RoutedLlmGateway`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayRoutingBackend {
    PureRust,
    PiBridge,
}

/// Production Plan B1 Gateway Factory (`PureRustGateway` + optional personal-only `PiBridgeGateway`).
///
/// Hard invariants:
/// - **Enterprise space**: `pi_bridge` is ALWAYS `None`; NEVER constructs or wakes `pi-model-bridge`.
/// - **Personal space**: routes subscription OAuth providers (`openai-codex`, `claude-code`),
///   cross-provider thinking history, and complex multi-vendor requests to `PiBridgeGateway` when
///   configured, while routing simple direct/local endpoints and DPoP `google-interactions` to
///   `PureRustGateway`.
#[derive(Clone)]
pub struct RoutedLlmGateway {
    is_enterprise: bool,
    pure_rust: Arc<PureRustGateway>,
    pi_bridge: Option<Arc<PiBridgeGateway>>,
}

impl RoutedLlmGateway {
    /// Construct an enterprise-space gateway: strictly PureRust ONLY (`pi_bridge = None`, 0 processes).
    pub fn enterprise(pure_rust: Arc<PureRustGateway>) -> Self {
        Self {
            is_enterprise: true,
            pure_rust,
            pi_bridge: None,
        }
    }

    /// Construct a personal-space gateway with an optional lazy-leased `PiBridgeGateway`.
    pub fn personal(
        pure_rust: Arc<PureRustGateway>,
        pi_bridge: Option<Arc<PiBridgeGateway>>,
    ) -> Self {
        Self {
            is_enterprise: false,
            pure_rust,
            pi_bridge: pi_bridge.filter(|b| !b.is_enterprise()),
        }
    }

    /// Build from space mode flag, guaranteeing enterprise spaces NEVER attach a `PiBridgeGateway`.
    pub fn for_space(
        is_enterprise: bool,
        pure_rust: Arc<PureRustGateway>,
        pi_bridge: Option<Arc<PiBridgeGateway>>,
    ) -> Self {
        if is_enterprise {
            Self::enterprise(pure_rust)
        } else {
            Self::personal(pure_rust, pi_bridge)
        }
    }

    pub fn is_enterprise(&self) -> bool {
        self.is_enterprise
    }

    pub fn has_pi_bridge(&self) -> bool {
        self.pi_bridge.is_some()
    }

    pub fn pure_rust(&self) -> &PureRustGateway {
        &self.pure_rust
    }

    pub fn pi_bridge(&self) -> Option<&PiBridgeGateway> {
        self.pi_bridge.as_deref()
    }

    /// Returns `true` if the conversation contains thinking blocks emitted by a different provider.
    fn has_cross_provider_thinking(req: &InferenceRequest) -> bool {
        req.messages.iter().any(|m| {
            m.thinking.is_some()
                && m.source_provider
                    .as_deref()
                    .is_some_and(|sp| sp != req.provider_id)
        })
    }

    /// Returns `true` for personal-space ordinary API-key calls (non-subscription, non-OAuth,
    /// no cross-provider thinking rewrite required) that may gracefully fall back to
    /// `PureRustGateway` if `pi-model-bridge` fails to start or respond.
    pub fn can_fallback_to_pure_rust(&self, req: &InferenceRequest) -> bool {
        if self.is_enterprise {
            return false;
        }
        let is_subscription_provider = matches!(
            provider_template_id(&req.provider_id),
            "openai-codex" | "claude-code" | "google-ai-ultra"
        );
        let is_subscription_protocol = matches!(
            req.api_format,
            InferenceApiFormat::OpenaiCodexResponses | InferenceApiFormat::GoogleInteractions
        );
        !is_subscription_provider
            && !is_subscription_protocol
            && req.auth.oauth_access_token.is_none()
            && !Self::has_cross_provider_thinking(req)
    }

    /// Determine which backend handles `req` according to Plan B1 rules.
    pub fn select_backend(&self, req: &InferenceRequest) -> GatewayRoutingBackend {
        if self.is_enterprise || self.pi_bridge.is_none() {
            return GatewayRoutingBackend::PureRust;
        }
        // Route subscription OAuth providers (including Google AI Ultra `google-interactions`),
        // cross-provider thinking histories, and built-in multi-vendor protocols through
        // `pi-model-bridge` (wrapping MIT `@earendil-works/pi-ai` & `@earendil-works/pi-coding-agent`).
        let has_cross_provider_thinking = Self::has_cross_provider_thinking(req);
        let is_subscription_or_builtin = matches!(
            provider_template_id(&req.provider_id),
            "openai-codex"
                | "claude-code"
                | "google-ai-ultra"
                | "anthropic"
                | "openai"
                | "openrouter"
        ) || req.api_format
            == InferenceApiFormat::GoogleInteractions;
        if has_cross_provider_thinking
            || is_subscription_or_builtin
            || req.auth.oauth_access_token.is_some()
        {
            GatewayRoutingBackend::PiBridge
        } else {
            GatewayRoutingBackend::PureRust
        }
    }
}

#[async_trait]
impl ModelStreamGateway for RoutedLlmGateway {
    async fn stream_turn(
        &self,
        req: InferenceRequest,
    ) -> Result<InferenceEventStream, GatewayError> {
        match self.select_backend(&req) {
            GatewayRoutingBackend::PiBridge => {
                if let Some(bridge) = &self.pi_bridge {
                    if self.can_fallback_to_pure_rust(&req) {
                        match bridge.stream_turn(req.clone()).await {
                            Ok(stream) => Ok(stream),
                            Err(err) => {
                                tracing::warn!(
                                    provider_id = %req.provider_id,
                                    model_id = %req.model_id,
                                    invocation_id = %req.invocation_id,
                                    error = %err.message,
                                    "pi-model-bridge failed for personal non-subscription API-key call; gracefully falling back to PureRustGateway"
                                );
                                self.pure_rust.stream_turn(req).await
                            }
                        }
                    } else {
                        bridge.stream_turn(req).await
                    }
                } else {
                    self.pure_rust.stream_turn(req).await
                }
            }
            GatewayRoutingBackend::PureRust => self.pure_rust.stream_turn(req).await,
        }
    }

    async fn list_models(
        &self,
        provider_id: &str,
        api_format: InferenceApiFormat,
        base_url: &str,
        auth: &ProviderAuthMaterial,
    ) -> Result<Vec<DiscoveredModel>, GatewayError> {
        if !self.is_enterprise
            && let Some(bridge) = &self.pi_bridge
            && provider_template_id(provider_id) == "google-ai-ultra"
            && let Ok(models) = bridge
                .list_models(provider_id, api_format, base_url, auth)
                .await
            && !models.is_empty()
        {
            return Ok(models);
        }
        self.pure_rust
            .list_models(provider_id, api_format, base_url, auth)
            .await
    }
}

/// Build the canonical enterprise Hub `POST /api/v1/models/usage-reports` JSON payload.
/// Reports exact canonical `runtimeEngine` (`"native"` / `"acp"`); NEVER disguises as `"pi"`.
pub fn build_hub_usage_reports_payload(
    records: &[botseat_core::models::ModelUsageRecord],
) -> serde_json::Value {
    let reports: Vec<serde_json::Value> = records
        .iter()
        .map(|r| {
            serde_json::json!({
                "invocationId": r.invocation_id,
                "spaceId": r.space_id,
                "memberId": r.owner_user_id,
                "capabilitySlot": r.capability,
                "taskKind": r.task_kind,
                "runtimeEngine": r.runtime_engine,
                "accountingStatus": r.accounting_status.as_str(),
                "inputTokens": r.input_tokens,
                "outputTokens": r.output_tokens,
                "cacheReadTokens": r.cache_read_tokens,
                "cacheWriteTokens": r.cache_write_tokens,
                "reasoningTokens": r.reasoning_tokens,
                "createdAt": r.created_at.to_rfc3339(),
            })
        })
        .collect();
    serde_json::json!({ "reports": reports })
}

/// Single canonical HTTP uploader for enterprise usage batches (`POST /api/v1/models/usage-reports`),
/// shared by both `botseat-worker::UsageProjectionService` and `botseat-server::HubModelClient`.
pub async fn post_hub_usage_reports(
    http: &reqwest::Client,
    hub_url: &str,
    hub_instance_token: Option<&str>,
    records: &[botseat_core::models::ModelUsageRecord],
) -> Result<usize, String> {
    if records.is_empty() {
        return Ok(0);
    }
    let url = format!(
        "{}/api/v1/models/usage-reports",
        hub_url.trim_end_matches('/')
    );
    let payload = build_hub_usage_reports_payload(records);
    let mut req = http
        .post(&url)
        .json(&payload)
        .timeout(std::time::Duration::from_secs(15));
    if let Some(tok) = hub_instance_token.filter(|s| !s.trim().is_empty()) {
        req = req.bearer_auth(tok);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Hub usage report transport error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Hub usage-reports returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    Ok(records.len())
}
