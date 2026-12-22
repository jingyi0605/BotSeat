//! Declarative plugin work-tracking 7-state reducer, HMAC-SHA256 webhook verification,
//! Bot attribution folding, and dynamic agent icon validation (`FP-074`, Requirement 7).

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use ring::hmac;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use subtle::ConstantTimeEq;

/// Maximum webhook body size: 64 KiB.
pub const MAX_WEBHOOK_PAYLOAD_BYTES: usize = 64 * 1024;
/// Maximum allowed timestamp skew for signed webhooks: ±300 seconds.
pub const MAX_WEBHOOK_TIMESTAMP_SKEW_SECS: i64 = 300;
/// Maximum size for dynamic agent icon Base64 data URL (64 KiB).
pub const MAX_AGENT_ICON_DATA_URL_BYTES: usize = 64 * 1024;

/// 7 universal work item states produced by the declarative reducer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemState {
    Working,
    WaitingOwner,
    Failed,
    Interrupted,
    Completed,
    Ended,
    Idle,
}

impl WorkItemState {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::WaitingOwner => "waiting_owner",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Completed => "completed",
            Self::Ended => "ended",
            Self::Idle => "idle",
        }
    }
}

/// 3 universal attention reasons surfaced in Needs-Me.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkAttentionReason {
    Question,
    Permission,
    Error,
}

impl WorkAttentionReason {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Permission => "permission",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RawExternalWorkSession {
    pub external_id: String,
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub raw_status: String,
    #[serde(default)]
    pub has_pending_question: bool,
    #[serde(default)]
    pub has_pending_permission: bool,
    #[serde(default)]
    pub has_error: bool,
    #[serde(default)]
    pub is_subagent: bool,
    #[serde(default)]
    pub is_blank: bool,
    #[serde(default)]
    pub agent_type: Option<String>,
    #[serde(default)]
    pub agent_icon_data_url: Option<String>,
    #[serde(default)]
    pub revision: u32,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReducedWorkItem {
    pub external_id: String,
    pub state: WorkItemState,
    pub attention: Option<WorkAttentionReason>,
    pub agent_type: Option<String>,
    pub agent_icon_data_url: Option<String>,
    pub revision: u32,
}

/// Declarative reducer mapping raw external session descriptors into the 7 universal states
/// and 3 attention reasons, skipping subagents / blank sessions (`skipWhen`).
pub fn reduce_external_work_session(raw: &RawExternalWorkSession) -> Option<ReducedWorkItem> {
    if raw.is_subagent || raw.is_blank || raw.external_id.trim().is_empty() {
        return None;
    }

    let norm = raw.raw_status.trim().to_ascii_lowercase();
    let (state, attention) = if raw.has_pending_permission {
        (
            WorkItemState::WaitingOwner,
            Some(WorkAttentionReason::Permission),
        )
    } else if raw.has_pending_question {
        (
            WorkItemState::WaitingOwner,
            Some(WorkAttentionReason::Question),
        )
    } else if raw.has_error || matches!(norm.as_str(), "failed" | "error" | "crashed") {
        (WorkItemState::Failed, Some(WorkAttentionReason::Error))
    } else {
        match norm.as_str() {
            "running" | "working" | "in_progress" | "active" | "streaming" => {
                (WorkItemState::Working, None)
            }
            "waiting" | "waiting_owner" | "needs_input" | "blocked" => (
                WorkItemState::WaitingOwner,
                Some(WorkAttentionReason::Question),
            ),
            "interrupted" | "cancelled" | "aborted" | "stopped" => {
                (WorkItemState::Interrupted, None)
            }
            "completed" | "done" | "succeeded" | "finished" => (WorkItemState::Completed, None),
            "ended" | "closed" | "archived" => (WorkItemState::Ended, None),
            _ => (WorkItemState::Idle, None),
        }
    };

    let validated_icon = raw
        .agent_icon_data_url
        .as_deref()
        .and_then(validate_agent_icon_data_url);

    Some(ReducedWorkItem {
        external_id: raw.external_id.clone(),
        state,
        attention,
        agent_type: raw.agent_type.clone(),
        agent_icon_data_url: validated_icon,
        revision: raw.revision.max(1),
    })
}

/// Validate a dynamic Base64 image Data URL (`agentIconsPath`); invalid or oversized icons return `None`.
pub fn validate_agent_icon_data_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_AGENT_ICON_DATA_URL_BYTES {
        return None;
    }
    let valid_prefix = trimmed.starts_with("data:image/png;base64,")
        || trimmed.starts_with("data:image/jpeg;base64,")
        || trimmed.starts_with("data:image/webp;base64,")
        || trimmed.starts_with("data:image/svg+xml;base64,");
    if !valid_prefix {
        return None;
    }
    let (_, b64_part) = trimmed.split_once(";base64,")?;
    if b64_part.is_empty() {
        return None;
    }
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(b64_part)
        .ok()?;
    Some(trimmed.to_owned())
}

/// Compute `hmac-sha256-timestamp-dot-body` hex signature: `HMAC_SHA256(secret, "{timestamp}.{body}")`.
pub fn sign_plugin_webhook(secret: &[u8], timestamp_secs: i64, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(timestamp_secs.to_string().as_bytes());
    ctx.update(b".");
    ctx.update(body);
    hex::encode(ctx.sign().as_ref())
}

/// Verify an incoming plugin webhook payload:
/// - body size ≤ 64 KiB
/// - timestamp within ±300 seconds of `now`
/// - constant-time HMAC-SHA256 verification of `"{timestamp}.{body}"`.
pub fn verify_plugin_webhook(
    secret: &[u8],
    timestamp_secs: i64,
    provided_signature_hex: &str,
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<(), CoreError> {
    if body.len() > MAX_WEBHOOK_PAYLOAD_BYTES {
        return Err(CoreError::validation(
            "webhook_payload_too_large",
            format!("Webhook payload exceeds {MAX_WEBHOOK_PAYLOAD_BYTES} bytes"),
        ));
    }
    let skew = (now.timestamp() - timestamp_secs).abs();
    if skew > MAX_WEBHOOK_TIMESTAMP_SKEW_SECS {
        return Err(CoreError::unauthorized(
            "invalid_webhook_signature",
            format!(
                "Webhook timestamp skew {skew}s exceeds allowed ±{MAX_WEBHOOK_TIMESTAMP_SKEW_SECS}s window"
            ),
        ));
    }
    let provided_clean = provided_signature_hex
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(provided_signature_hex.trim());
    let provided_bytes = hex::decode(provided_clean).map_err(|_| {
        CoreError::unauthorized(
            "invalid_webhook_signature",
            "Malformed hex webhook signature",
        )
    })?;
    let expected_hex = sign_plugin_webhook(secret, timestamp_secs, body);
    let expected_bytes = hex::decode(&expected_hex).unwrap_or_default();

    if provided_bytes.len() != expected_bytes.len()
        || !bool::from(provided_bytes.ct_eq(&expected_bytes))
    {
        return Err(CoreError::unauthorized(
            "invalid_webhook_signature",
            "Webhook HMAC-SHA256 signature verification failed",
        ));
    }
    Ok(())
}

/// Attribution decision derived strictly from local `plugin_invocations` (never trusting remote claims).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkAttribution {
    Bot,
    External,
}

/// Decide whether a work item should enter Needs-Me immediately, wait for a handover window
/// (when owned by a Bot with event subscription), or be suppressed because already acknowledged.
pub fn should_surface_in_needs_me(
    attention: Option<WorkAttentionReason>,
    revision: u32,
    acked_revision: u32,
    attribution: WorkAttribution,
    bot_subscribed_to_events: bool,
    elapsed_since_attention_secs: i64,
    handover_window_secs: i64,
) -> bool {
    if attention.is_none() || revision <= acked_revision {
        return false;
    }
    if attribution == WorkAttribution::Bot
        && bot_subscribed_to_events
        && elapsed_since_attention_secs < handover_window_secs
    {
        return false;
    }
    true
}
