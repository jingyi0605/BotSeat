//! Zero-IO pure domain models, error contracts, space guards, and state machines for BotSeat.

pub mod bot;
pub mod calendar;
pub mod chat;
pub mod enums;
pub mod error;
pub mod event_topics;
pub mod fsm;
pub mod group;
pub mod ids;
pub mod memory;
pub mod models;
pub mod routine;
pub mod space;
pub mod space_env;
pub mod subagent;

pub use enums::*;
pub use error::{ApiErrorBody, ApiErrorEnvelope, CoreError, normalize_enterprise_error_code};
pub use ids::{
    SessionId, UserId, new_id_string, new_uuid_v7, sha256_hex, space_partition_key_sha256,
    validate_client_request_id, validate_control_id,
};
pub use space::{
    ENTERPRISE_EXIT_NOTICE_CAPABILITY, MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES, OwnershipGuard,
    SpaceContext, SpacePolicyGuard,
};
pub use space_env::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, SpaceEnvResolver};
