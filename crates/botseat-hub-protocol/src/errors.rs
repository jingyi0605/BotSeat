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

// Project space & primary-bot group chat (`Hub Spec 014` §5.1)
pub const ERR_SEAT_NOT_AUTHORIZED: &str = "seat_not_authorized";
pub const ERR_PRIMARY_BOT_REQUIRED: &str = "primary_bot_required";
pub const ERR_PROJECT_ARCHIVED: &str = "project_archived";
pub const ERR_PROJECT_ACCESS_FORBIDDEN: &str = "project_access_forbidden";
pub const ERR_PAIR_DECISION_REQUIRED: &str = "pair_decision_required";
pub const ERR_GUEST_ACTION_FORBIDDEN: &str = "guest_action_forbidden";
pub const ERR_GUEST_CANNOT_HOLD_SEAT: &str = "guest_cannot_hold_seat";
pub const ERR_MENTION_TARGET_NOT_FOUND: &str = "mention_target_not_found";
pub const ERR_INSTANCE_NOT_OWNED_BY_MEMBER: &str = "instance_not_owned_by_member";
pub const ERR_ADMIN_CANNOT_JOIN_PROJECT: &str = "admin_cannot_join_project";
pub const ERR_ADMIN_CANNOT_POST: &str = "admin_cannot_post";

// Project knowledge base & schedule registry (`Hub Spec 015` §5.1)
pub const ERR_PROJECT_STORAGE_NOT_CONFIGURED: &str = "project_storage_not_configured";
pub const ERR_PROJECT_STORAGE_UNAVAILABLE: &str = "project_storage_unavailable";
pub const ERR_PROJECT_KNOWLEDGE_TOO_LARGE: &str = "project_knowledge_too_large";
pub const ERR_PROJECT_KNOWLEDGE_NOT_FOUND: &str = "project_knowledge_not_found";
pub const ERR_UNSUPPORTED_MEDIA_TYPE: &str = "unsupported_media_type";
pub const ERR_STORAGE_REPOSITORY_IN_USE: &str = "storage_repository_in_use";
pub const ERR_STORAGE_PROBE_FAILED: &str = "storage_probe_failed";
pub const ERR_PROJECT_SCHEDULE_SEAT_MISMATCH: &str = "project_schedule_seat_mismatch";

// Unified CVAD-style Policy Engine (`Hub Spec 017`)
pub const ERR_CLIENT_PLATFORM_FORBIDDEN: &str = "client_platform_forbidden";
pub const ERR_SESSION_LIMIT_EXCEEDED: &str = "session_limit_exceeded";
pub const ERR_POLICY_TOOL_FORBIDDEN: &str = "policy_tool_forbidden";
pub const ERR_POLICY_FORBIDDEN: &str = "policy_forbidden";
pub const ERR_POLICY_HOST_BRIDGE_FORBIDDEN: &str = "policy_host_bridge_forbidden";
pub const ERR_POLICY_OUTBOUND_FORBIDDEN: &str = "policy_outbound_forbidden";
pub const ERR_POLICY_CREDENTIAL_FORBIDDEN: &str = "policy_credential_forbidden";
pub const ERR_POLICY_AUTOMATION_LIMIT: &str = "policy_automation_limit";
pub const ERR_POLICY_COMPUTER_ACCESS_FORBIDDEN: &str = "policy_computer_access_forbidden";
pub const ERR_POLICY_CALENDAR_FORBIDDEN: &str = "policy_calendar_forbidden";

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
