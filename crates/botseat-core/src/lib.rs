//! Zero-IO pure domain models, error contracts, space guards, and state machines for BotSeat.

pub mod enums;
pub mod error;
pub mod fsm;
pub mod ids;
pub mod models;
pub mod space;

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
