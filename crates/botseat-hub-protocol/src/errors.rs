//! Stable cross-repository enterprise protocol error codes and error type.

use thiserror::Error;

pub const ERR_ENTERPRISE_CAPABILITY_MISSING: &str = "enterprise_capability_missing";
pub const ERR_HUB_ENTERPRISE_HEADER_MISMATCH: &str = "hub_enterprise_header_mismatch";
pub const ERR_HUB_MEMBER_HEADER_MISMATCH: &str = "hub_member_header_mismatch";
pub const ERR_ENTERPRISE_MODEL_MANAGED_BY_HUB: &str = "enterprise_model_managed_by_hub";
pub const ERR_POLICY_UNCONFIRMED: &str = "policy_unconfirmed";
pub const ERR_ENTERPRISE_COLLAB_DISABLED: &str = "enterprise_collab_disabled";
pub const ERR_OUTBOUND_PRIVACY_VIOLATION: &str = "outbound_privacy_violation";
pub const ERR_DELEGATION_LATE_RECEIPT_REJECTED: &str = "delegation_late_receipt_rejected";
pub const ERR_DELEGATION_INVALID_TRANSITION: &str = "delegation_invalid_transition";
pub const ERR_OWNERSHIP_EPOCH_STALE: &str = "ownership_epoch_stale";
pub const ERR_PERSONAL_BOT_ENTERPRISE_ACTION_FORBIDDEN: &str =
    "personal_bot_enterprise_action_forbidden";
pub const ERR_PRIVACY_SEPARATION_UNCERTAIN: &str = "privacy_separation_uncertain";
pub const ERR_OUTCOME_ACCEPTANCE_FORBIDDEN: &str = "outcome_acceptance_forbidden";
pub const ERR_AUTHORITY_UNVERIFIED: &str = "authority_unverified";
pub const ERR_ENTERPRISE_TEMPLATES_DISABLED: &str = "enterprise_templates_disabled";
pub const ERR_ENTERPRISE_SKILLS_DISABLED: &str = "enterprise_skills_disabled";
pub const ERR_ENTERPRISE_PLUGIN_POLICY_UNAVAILABLE: &str = "enterprise_plugin_policy_unavailable";
pub const ERR_ENTERPRISE_PLUGIN_NOT_AUTHORIZED: &str = "enterprise_plugin_not_authorized";
pub const ERR_ENTERPRISE_PLUGIN_DISABLED: &str = "enterprise_plugin_disabled";
pub const ERR_ENTERPRISE_PLUGIN_REVOKED: &str = "enterprise_plugin_revoked";
pub const ERR_ENTERPRISE_CUSTOM_MCP_BLOCKED: &str = "enterprise_custom_mcp_blocked";
pub const ERR_ENTERPRISE_PLUGIN_SOURCE_BLOCKED: &str = "enterprise_plugin_source_blocked";
pub const ERR_PLUGIN_RUNTIME_UNAVAILABLE: &str = "plugin_runtime_unavailable";

/// Errors produced by pure wire-protocol validation or optional cryptographic helpers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    #[error("invalid proxy context encoding: {0}")]
    InvalidEncoding(String),
    #[error("invalid Ed25519 signature")]
    InvalidSignature,
    #[error("invalid signing key material: {0}")]
    InvalidKey(String),
    #[error("invalid issuedAt timestamp: {0}")]
    InvalidTimestamp(String),
    #[error("proxy context timestamp outside allowed ±{max_skew_secs}s window")]
    ClockSkewExceeded { max_skew_secs: i64 },
}
