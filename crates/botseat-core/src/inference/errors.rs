//! 16 standardized capability slots, 13-category LLM error classifier (strictly separating
//! HTTP 429 transient rate limits from HTTP 402 quota exhaustion), fallback tracing, and
//! secret redaction (`FP-060`, `FP-062`, Enterprise governance).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 16 standardized capability slots authorized by BotSeat Hub in enterprise spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelCapabilitySlot {
    Chat,
    Planning,
    Review,
    Background,
    Compression,
    Automation,
    ImageGen,
    ImageEdit,
    RealtimeStt,
    RealtimeTts,
    VoiceNarration,
    Transcription,
    Plugin,
    TemplateImport,
    Acp,
    Cli,
}

impl ModelCapabilitySlot {
    pub const ALL: &'static [ModelCapabilitySlot] = &[
        Self::Chat,
        Self::Planning,
        Self::Review,
        Self::Background,
        Self::Compression,
        Self::Automation,
        Self::ImageGen,
        Self::ImageEdit,
        Self::RealtimeStt,
        Self::RealtimeTts,
        Self::VoiceNarration,
        Self::Transcription,
        Self::Plugin,
        Self::TemplateImport,
        Self::Acp,
        Self::Cli,
    ];

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Planning => "planning",
            Self::Review => "review",
            Self::Background => "background",
            Self::Compression => "compression",
            Self::Automation => "automation",
            Self::ImageGen => "image_gen",
            Self::ImageEdit => "image_edit",
            Self::RealtimeStt => "realtime_stt",
            Self::RealtimeTts => "realtime_tts",
            Self::VoiceNarration => "voice_narration",
            Self::Transcription => "transcription",
            Self::Plugin => "plugin",
            Self::TemplateImport => "template_import",
            Self::Acp => "acp",
            Self::Cli => "cli",
        }
    }
}

/// 13 canonical LLM & model governance error categories (`Spec 008` §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelErrorCategory {
    RateLimited,
    AccountQuotaExhausted,
    AuthInvalid,
    TransientNetwork,
    BudgetExhausted,
    CapabilityDisabled,
    NoAvailableModel,
    HubUnreachable,
    PolicyUnconfirmed,
    AuthRevoked,
    AcpAdmissionDenied,
    PausedNeedsVerification,
    Cancelled,
}

impl ModelErrorCategory {
    pub const fn contract_code(&self) -> &'static str {
        match self {
            Self::RateLimited => "rate_limited",
            Self::AccountQuotaExhausted => "quota_exhausted",
            Self::AuthInvalid => "auth_invalid",
            Self::TransientNetwork => "transient_stream_stall",
            Self::BudgetExhausted => "budget_exhausted",
            Self::CapabilityDisabled => "capability_disabled",
            Self::NoAvailableModel => "no_available_model",
            Self::HubUnreachable => "hub_unreachable",
            Self::PolicyUnconfirmed => "policy_unconfirmed",
            Self::AuthRevoked => "owner_revoked",
            Self::AcpAdmissionDenied => "acp_admission_denied",
            Self::PausedNeedsVerification => "paused_needs_verification",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn default_http_status(&self) -> u16 {
        match self {
            Self::RateLimited => 429,
            Self::AccountQuotaExhausted => 402,
            Self::AuthInvalid => 401,
            Self::TransientNetwork => 503,
            Self::BudgetExhausted => 402,
            Self::CapabilityDisabled => 403,
            Self::NoAvailableModel => 503,
            Self::HubUnreachable => 503,
            Self::PolicyUnconfirmed => 503,
            Self::AuthRevoked => 403,
            Self::AcpAdmissionDenied => 403,
            Self::PausedNeedsVerification => 409,
            Self::Cancelled => 499,
        }
    }

    /// Whether personal `AccountPool` is allowed to failover to another healthy slot.
    pub const fn allow_account_failover(&self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::AccountQuotaExhausted | Self::AuthInvalid
        )
    }

    /// Model business / rate / quota / governance failures MUST NEVER be amplified by job-queue retries.
    pub const fn retryable_by_queue(&self) -> bool {
        false
    }

    /// Whether a single attempt may apply bounded transient backoff retry.
    pub const fn allow_bounded_transient_retry(&self) -> bool {
        matches!(self, Self::RateLimited | Self::TransientNetwork)
    }
}

/// Structured output of `classify_model_error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelErrorClassification {
    pub category: ModelErrorCategory,
    pub contract_code: &'static str,
    pub http_status: u16,
    pub allow_account_failover: bool,
    pub allow_bounded_transient_retry: bool,
    pub retryable_by_queue: bool,
    pub retry_after_secs: Option<u64>,
}

/// Classify an upstream HTTP status + error code/body into one of the 13 canonical categories.
///
/// Strictly separates HTTP `429` transient rate limits (`RateLimited`, 60s cooldown) from
/// HTTP `402` / `insufficient_quota` / monthly quota exhaustion (`AccountQuotaExhausted`, 30m cooldown).
pub fn classify_model_error(
    http_status: Option<u16>,
    error_code: Option<&str>,
    message: &str,
    retry_after_secs: Option<u64>,
) -> ModelErrorClassification {
    let code_lc = error_code.unwrap_or_default().trim().to_ascii_lowercase();
    let msg_lc = message.to_ascii_lowercase();

    let category = if code_lc == "cancelled" || http_status == Some(499) {
        ModelErrorCategory::Cancelled
    } else if code_lc == "paused_needs_verification" {
        ModelErrorCategory::PausedNeedsVerification
    } else if code_lc == "acp_admission_denied" {
        ModelErrorCategory::AcpAdmissionDenied
    } else if matches!(
        code_lc.as_str(),
        "auth_revoked" | "owner_revoked" | "ownership_stale" | "ownership_epoch_mismatch"
    ) {
        ModelErrorCategory::AuthRevoked
    } else if matches!(
        code_lc.as_str(),
        "policy_unconfirmed" | "cost_bearer_unknown" | "enterprise_policy_unverified"
    ) {
        ModelErrorCategory::PolicyUnconfirmed
    } else if matches!(
        code_lc.as_str(),
        "hub_unreachable" | "hub_unreachable_fail_closed"
    ) {
        ModelErrorCategory::HubUnreachable
    } else if code_lc == "capability_disabled"
        || code_lc == "freeusagelimiterror"
        || msg_lc.contains("freeusagelimiterror")
        || msg_lc.contains("free usage limit reached")
    {
        ModelErrorCategory::CapabilityDisabled
    } else if code_lc == "no_available_model" {
        ModelErrorCategory::NoAvailableModel
    } else if code_lc == "budget_exhausted" {
        ModelErrorCategory::BudgetExhausted
    } else if is_quota_exhausted(http_status, &code_lc, &msg_lc) {
        ModelErrorCategory::AccountQuotaExhausted
    } else if http_status == Some(429)
        || code_lc == "rate_limited"
        || code_lc == "rate_limit_exceeded"
        || code_lc == "too_many_requests"
        || msg_lc.contains("rate limit")
        || msg_lc.contains("too many requests")
    {
        ModelErrorCategory::RateLimited
    } else if matches!(http_status, Some(401 | 403))
        || matches!(
            code_lc.as_str(),
            "auth_invalid"
                | "invalid_api_key"
                | "authentication_error"
                | "permission_error"
                | "service_disabled"
        )
        || msg_lc.contains("invalid api key")
        || msg_lc.contains("unauthorized")
    {
        ModelErrorCategory::AuthInvalid
    } else if matches!(http_status, Some(408 | 500 | 502 | 503 | 504 | 529))
        || http_status.is_none()
        || msg_lc.contains("overloaded")
        || msg_lc.contains("timeout")
        || msg_lc.contains("connection reset")
    {
        ModelErrorCategory::TransientNetwork
    } else {
        ModelErrorCategory::NoAvailableModel
    };

    ModelErrorClassification {
        category,
        contract_code: category.contract_code(),
        http_status: category.default_http_status(),
        allow_account_failover: category.allow_account_failover(),
        allow_bounded_transient_retry: category.allow_bounded_transient_retry(),
        retryable_by_queue: category.retryable_by_queue(),
        retry_after_secs,
    }
}

fn is_quota_exhausted(http_status: Option<u16>, code_lc: &str, msg_lc: &str) -> bool {
    http_status == Some(402)
        || matches!(
            code_lc,
            "insufficient_quota"
                | "quota_exhausted"
                | "account_quota_exhausted"
                | "billing_hard_limit_reached"
                | "credit_balance_too_low"
        )
        || msg_lc.contains("insufficient_quota")
        || msg_lc.contains("insufficient quota")
        || msg_lc.contains("quota exceeded")
        || msg_lc.contains("monthly quota")
        || msg_lc.contains("credit balance is too low")
        || msg_lc.contains("billing hard limit")
}

/// Structured record emitted whenever inference config falls back across scopes
/// (`routine` -> `routine_default` -> `role` -> `bot` -> `global`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InferenceFallbackRecord {
    pub from_layer: String,
    pub to_layer: String,
    pub requested_provider_id: Option<String>,
    pub requested_model_id: Option<String>,
    pub resolved_provider_id: String,
    pub resolved_model_id: String,
    pub reason: String,
}

/// Replace all known secrets with `[redacted]`.
pub fn redact_secrets(input: &str, secrets: &[&str]) -> String {
    let mut out = input.to_owned();
    for secret in secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 4 {
            out = out.replace(trimmed, "[redacted]");
        }
    }
    out
}

/// Redact known secrets, strip ASCII control characters, and truncate to `<= 500` chars.
pub fn sanitize_error_message(input: &str, secrets: &[&str]) -> String {
    let redacted = redact_secrets(input, secrets);
    let cleaned: String = redacted
        .chars()
        .map(|c| if c.is_control() && c != ' ' { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars().take(500) {
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_429_rate_limit_from_402_quota_exhausted() {
        let r429 = classify_model_error(
            Some(429),
            Some("rate_limit_exceeded"),
            "Too many requests per minute",
            Some(12),
        );
        assert_eq!(r429.category, ModelErrorCategory::RateLimited);
        assert!(r429.allow_account_failover);
        assert!(r429.allow_bounded_transient_retry);
        assert!(!r429.retryable_by_queue);
        assert_eq!(r429.retry_after_secs, Some(12));

        // Even if upstream sends HTTP 429 with `insufficient_quota`, classify as quota exhaustion
        let q429 = classify_model_error(
            Some(429),
            Some("insufficient_quota"),
            "You exceeded your current quota",
            None,
        );
        assert_eq!(q429.category, ModelErrorCategory::AccountQuotaExhausted);
        assert!(q429.allow_account_failover);
        assert!(!q429.allow_bounded_transient_retry);
        assert!(!q429.retryable_by_queue);

        let q402 = classify_model_error(Some(402), None, "Payment required", None);
        assert_eq!(q402.category, ModelErrorCategory::AccountQuotaExhausted);
        assert_eq!(q402.contract_code, "quota_exhausted");

        // Free-tier model restriction (HTTP 403 FreeUsageLimitError) must NOT mark valid keys AuthInvalid
        let free_limit = classify_model_error(
            Some(403),
            Some("FreeUsageLimitError"),
            r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode"}}"#,
            None,
        );
        assert_eq!(free_limit.category, ModelErrorCategory::CapabilityDisabled);
        assert!(!free_limit.allow_account_failover);
    }

    #[test]
    fn redacts_secrets_and_truncates_error_messages() {
        let msg = format!(
            "Upstream failed with key sk-secret-123456\n\r\t{}",
            "x".repeat(600)
        );
        let safe = sanitize_error_message(&msg, &["sk-secret-123456"]);
        assert!(!safe.contains("sk-secret-123456"));
        assert!(safe.contains("[redacted]"));
        assert!(safe.chars().count() <= 500);
        assert!(!safe.contains('\n'));
    }
}
