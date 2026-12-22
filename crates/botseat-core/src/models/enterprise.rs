//! Domain 8 models: Voice, virtual computers, host machines, usage, handover, enterprise collab.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    AccountingStatus, CollabDirection, ComputerLifecycleState, ComputerRole, EnterpriseAssetKind,
    HostDeviceKind, SpaceType, VoiceSessionStatus,
};
use crate::ids::{SessionId, UserId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VoiceSession {
    pub id: Uuid,
    pub owner_user_id: UserId,
    pub channel_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub participant_bot_ids: Value,
    pub mode: String,
    pub provider_id: String,
    pub provider_metadata: Value,
    pub status: VoiceSessionStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VoiceTurn {
    pub id: Uuid,
    pub session_id: Uuid,
    pub sequence: i32,
    pub generation: i64,
    pub speaker_bot_id: Option<Uuid>,
    pub status: String,
    pub transcript_user: Option<String>,
    pub transcript_assistant: Option<String>,
    pub screen_control_meta: Option<Value>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Computer {
    pub id: Uuid,
    pub owner_user_id: UserId,
    pub enterprise_id: Option<String>,
    pub name: String,
    pub role: ComputerRole,
    pub lifecycle_state: ComputerLifecycleState,
    pub isolation_rank: i32,
    pub base_url: String,
    #[serde(skip_serializing)]
    pub control_token_enc: Option<Vec<u8>>,
    pub control_epoch: i64,
    pub capabilities: Value,
    pub browser_profile_mode: String,
    pub image_ref: Option<String>,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostMachine {
    pub id: Uuid,
    pub owner_user_id: UserId,
    pub machine_id: Uuid,
    pub device_kind: HostDeviceKind,
    pub hardware_fingerprint_hash: String,
    pub display_name: String,
    pub transport: String,
    pub bridge_url: Option<String>,
    #[serde(skip_serializing)]
    pub credential_hash: String,
    pub auth_session_id: Option<SessionId>,
    pub enabled: bool,
    pub capabilities: Value,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostMachineGrant {
    pub id: Uuid,
    pub machine_id: Uuid,
    pub owner_user_id: UserId,
    pub scope_type: String,
    pub scope_id: String,
    pub allowed_capabilities: Vec<String>,
    pub allow_browser_egress: bool,
    pub allow_host_shell: bool,
    pub allow_file_transfer: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelUsageRecord {
    pub id: Uuid,
    pub invocation_id: String,
    pub space_mode: SpaceType,
    pub space_id: String,
    pub owner_user_id: UserId,
    pub bot_id: Option<Uuid>,
    pub ownership_epoch: i32,
    pub run_id: Option<Uuid>,
    pub subagent_id: Option<Uuid>,
    pub capability: String,
    pub task_kind: String,
    pub runtime_engine: String,
    pub adapter_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub accounting_status: AccountingStatus,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cost_micros: Option<i64>,
    pub reported_to_hub_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotHandover {
    pub handover_id: String,
    pub bot_id: Uuid,
    pub enterprise_id: String,
    pub direction: String,
    pub trigger_type: String,
    pub source_owner_user_id: UserId,
    pub target_owner_user_id: UserId,
    pub source_epoch: i32,
    pub target_epoch: i32,
    pub status: String,
    pub idempotency_key: String,
    pub handover_format: String,
    pub bundle_sha256: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnterpriseChannelBinding {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub enterprise_id: String,
    pub hub_channel_id: String,
    pub project_id: Option<String>,
    pub after_sequence: i64,
    pub last_synced_sequence: i64,
    pub history_visible_from_seq: i64,
    pub member_role: String,
    pub permissions: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnterpriseDelegation {
    pub id: Uuid,
    pub hub_delegation_id: String,
    pub direction: CollabDirection,
    pub idempotency_key: String,
    pub enterprise_id: String,
    pub outcome_id: Option<Uuid>,
    pub work_item_id: Option<Uuid>,
    pub contract_revision_id: Option<Uuid>,
    pub origin_initiator_user_id: UserId,
    pub origin_outcome_ref: Option<String>,
    pub origin_scope_ceiling: Value,
    pub parent_delegation_id: Option<Uuid>,
    pub sender_user_id: UserId,
    pub recipient_user_id: UserId,
    pub status: String,
    pub acceptance_lock_version: i32,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnterpriseDelegationRule {
    pub id: Uuid,
    pub enterprise_id: String,
    pub owner_user_id: UserId,
    pub name: String,
    pub hub_rule_id: Option<String>,
    pub allowed_sender_user_ids: Vec<String>,
    pub allowed_project_ids: Vec<String>,
    pub max_risk_level: String,
    pub executor_bot_id: Option<Uuid>,
    pub enabled: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub match_count: i32,
    pub last_matched_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnterpriseCollabEvent {
    pub id: Uuid,
    pub direction: CollabDirection,
    pub enterprise_id: String,
    pub dedupe_key: String,
    pub event_type: String,
    pub hub_delegation_id: Option<String>,
    pub hub_channel_id: Option<String>,
    pub payload: Value,
    pub status: String,
    pub attempts: i32,
    pub available_at: DateTime<Utc>,
    pub processed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnterpriseAsset {
    pub id: Uuid,
    pub asset_kind: EnterpriseAssetKind,
    pub enterprise_id: String,
    pub owner_user_id: UserId,
    pub bot_id: Option<Uuid>,
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    pub asset_key: String,
    pub asset_version: String,
    pub policy_version: Option<String>,
    pub policy_status: String,
    pub content_sha256: Option<String>,
    pub local_rel_path: Option<String>,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
