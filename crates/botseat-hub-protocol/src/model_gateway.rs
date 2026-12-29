//! Enterprise model governance, 16 capability slots, execution leases, and read-only token usage DTOs.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// All 16 controlled AI capability slots routed through Hub in enterprise mode (`FP-078`).
pub const ENTERPRISE_CAPABILITY_SLOTS: [&str; 16] = [
    "chat",
    "planning",
    "review",
    "background",
    "compression",
    "automation",
    "image_gen",
    "image_edit",
    "realtime_stt",
    "realtime_tts",
    "voice_narration",
    "transcription",
    "plugin",
    "template_import",
    "acp",
    "cli",
];

/// Exact 8 JSON keys permitted in `PersonalEnterpriseTokenUsageView`.
pub const ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS: [&str; 8] = [
    "spaceMode",
    "spaceId",
    "status",
    "totalTokens",
    "inputTokens",
    "outputTokens",
    "windowLabel",
    "updatedAt",
];

/// Strictly typed 8-field employee read-only token usage view.
/// By construction, NEVER contains providerId, modelId, account, cost, budget, quota, or peer data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalEnterpriseTokenUsageView {
    pub space_mode: String,
    pub space_id: String,
    pub status: String,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub window_label: String,
    pub updated_at: Option<String>,
}

/// Workspace model policy returned by `GET /api/workspace/model-policy` and Hub `GET /api/v1/models/workspace-policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceModelPolicyView {
    pub space_mode: String,
    pub model_source_mode: String,
    pub allow_model_configuration: bool,
    pub hide_model_settings: bool,
    pub policy_confirmed: bool,
    pub enabled_capabilities: Vec<String>,
}

/// Request sent to Hub `POST /api/v1/models/authorize-invocation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeInvocationRequest {
    pub enterprise_id: String,
    pub member_id: String,
    pub capability_slot: String,
    pub invocation_id: String,
    /// `"native"` | `"acp"` (honest reporting; zero `native -> pi` disguise).
    pub runtime_engine: String,
    #[serde(default)]
    pub bot_id: Option<String>,
}

/// Response returned by Hub `POST /api/v1/models/authorize-invocation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeInvocationResponse {
    pub allowed: bool,
    #[serde(default)]
    pub execution_lease: Option<String>,
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub deny_code: Option<String>,
    #[serde(default)]
    pub deny_reason: Option<String>,
}

/// Single idempotent usage record reported to Hub `POST /api/v1/models/usage-reports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageReportItem {
    pub invocation_id: String,
    pub enterprise_id: String,
    pub member_id: String,
    pub capability_slot: String,
    pub runtime_engine: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    pub recorded_at: String,
}

/// Batch wrapper for `POST /api/v1/models/usage-reports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageReportBatch {
    pub reports: Vec<ModelUsageReportItem>,
}
