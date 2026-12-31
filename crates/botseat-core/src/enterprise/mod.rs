//! Pure, zero-IO enterprise domain logic for Spec 011 (`FP-077` .. `FP-082`).
//!
//! Strictly adheres to the 2026-12-22 architecture decision:
//! - Single canonical `BOTSEAT_*` / `x-botseat-*` prefix only (zero legacy `OUTCOMEGO_*`).
//! - Zero IO, zero async, zero external dependencies beyond `botseat-core`'s 8 pure crates.

pub mod delegation_origin;
pub mod handover_bundle;
pub mod outbound_sanitizer;
pub mod plugin_policy;
pub mod policy;
pub mod runtime_policy_eval;
pub mod space;
pub mod template_sanitizer;

pub use botseat_hub_protocol::policy::EffectivePolicySnapshot;
pub use delegation_origin::{
    DelegationScope, ForwardDelegationInput, OriginChain, is_terminal_delegation_status,
    validate_delegation_transition, validate_forward_delegation_origin_chain,
};
pub use handover_bundle::{
    HANDOVER_BUNDLE_FORBIDDEN_PROFILE_KEYS, HANDOVER_BUNDLE_FORBIDDEN_TOP_KEYS,
    HandoverAuthorityReceipt, HandoverBusinessMemory, HandoverPausedRoutine, HandoverProfile,
    HandoverSavedSkill, SanitizedBotHandoverBundle, UncertainSideEffect, canonical_json_bytes,
    compute_handover_bundle_sha256, scan_handover_privacy_separation,
    validate_sanitized_bot_handover_bundle,
};
pub use outbound_sanitizer::{
    DelegationAuthorizedEvidenceRef, MinimalHandoverManifestPayload, OutboundCollabSanitizer,
    PendingVerificationItem, SanitizedDelegationDeliveryPayload,
};
pub use plugin_policy::{
    DEFAULT_BLOCKED_ENTERPRISE_PLUGINS, DEFAULT_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
    EffectiveEnterprisePluginPolicy, EnterpriseMcpConfig, EnterprisePluginPolicyStatus,
    HubEffectivePluginItem, MAX_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
    MIN_ENTERPRISE_PLUGIN_POLICY_TTL_MS, SynthesizedEnterpriseMcpDefinition,
    clamp_plugin_policy_ttl_ms, is_default_blocked_enterprise_plugin,
    normalize_enterprise_plugin_key, synthesize_enterprise_mcp_definition,
};
pub use policy::{
    EnterprisePolicyDirective, KNOWN_MANDATORY_POLICY_TYPES, PolicyEnforcement,
    find_unknown_mandatory_policies, is_known_mandatory_policy_type,
};
pub use runtime_policy_eval::{
    AgentPolicyOp, AutomationOp, CalendarPolicyOp, ComputerAccessOp, ComputerNetworkOp,
    CredentialOp, FileTransferAction, HostBridgeOp, MandatoryDirectiveOverlay, MemoryPolicyOp,
    MessagingOp, PolicyDenial, PrivacyPolicyOp, PushNotifyOp, StoragePolicyOp, ToolPolicyDecision,
    VoicePolicyOp,
};
pub use space::{
    EXECUTION_ENVIRONMENT_CAPABILITIES, EnterpriseRuntimePolicy,
    MANDATORY_ENTERPRISE_COLLAB_CAPABILITIES, MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES,
    RuntimePolicySnapshot, SpacePartitionKey, compute_effective_mandatory_client_capabilities,
    normalize_space_origin,
};
pub use template_sanitizer::{
    TemplateKind, TemplateSanitizationBlocker, TemplateSanitizationReport, TemplateSanitizer,
    WorkflowNodeSpec, detect_workflow_dag_cycle,
};
