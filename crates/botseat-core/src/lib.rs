//! Zero-IO pure domain models, error contracts, space guards, and state machines for BotSeat.

pub mod bot;
pub mod calendar;
pub mod chat;
pub mod enterprise;
pub mod enums;
pub mod error;
pub mod event_topics;
pub mod execution_env;
pub mod fsm;
pub mod group;
pub mod host_bridge;
pub mod ids;
pub mod image_generation;
pub mod inference;
pub mod library;
pub mod memory;
pub mod model_governance;
pub mod models;
pub mod network_policy;
pub mod os_sandbox;
pub mod outcome;
pub mod plugin_triggers;
pub mod plugins;
pub mod prompt_sections;
pub mod push;
pub mod rfb;
pub mod routine;
pub mod sandbox;
pub mod session_reference;
pub mod space;
pub mod space_env;
pub mod storage;
pub mod storage_policy;
pub mod subagent;
pub mod task_overview;
pub mod tool_contracts;
pub mod transcription;
pub mod voice;
pub mod web_tools;

pub use enums::*;
pub use error::{ApiErrorBody, ApiErrorEnvelope, CoreError, normalize_enterprise_error_code};
pub use ids::{
    SessionId, UserId, new_id_string, new_uuid_v7, sha256_hex, space_partition_key_sha256,
    validate_client_request_id, validate_control_id,
};
pub use plugins::{
    DefaultEnterprisePluginPolicyHook, ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
    EnterprisePluginPolicyHook, PluginPolicyAction, PluginPolicyRequest,
};
pub use space::{
    ENTERPRISE_EXIT_NOTICE_CAPABILITY, MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES, OwnershipGuard,
    SpaceContext, SpacePolicyGuard,
};
pub use space_env::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, SpaceEnvResolver};
