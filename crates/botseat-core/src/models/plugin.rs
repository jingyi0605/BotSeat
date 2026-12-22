//! Domain 7 models: Plugins, external messaging, approval requests, and process secrets.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    ApprovalKind, ApprovalStatus, ExternalOutboundStatus, PluginConnectionStatus,
    PluginInstallationStatus, PluginInvocationStatus,
};
use crate::ids::UserId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginSource {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub url: String,
    pub enabled: bool,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub catalog_cache: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginInstallation {
    pub id: Uuid,
    pub plugin_key: String,
    pub version: String,
    pub source_id: Option<Uuid>,
    pub status: PluginInstallationStatus,
    pub manifest: Value,
    pub install_path: String,
    pub sha256: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginDraft {
    pub id: Uuid,
    pub plugin_key: String,
    pub source_kind: String,
    pub manifest: Value,
    pub archive_sha256: Option<String>,
    pub validation_errors: Value,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginConnection {
    pub id: Uuid,
    pub plugin_key: String,
    pub account_label: String,
    pub status: PluginConnectionStatus,
    pub config: Value,
    #[serde(skip_serializing)]
    pub secrets_enc: Option<Vec<u8>>,
    pub device_link_state: Option<Value>,
    pub poll_lease_owner: Option<String>,
    pub poll_lease_expires_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginInvocation {
    pub id: Uuid,
    pub call_id: String,
    pub connection_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub tool_name: String,
    pub status: PluginInvocationStatus,
    pub duration_ms: Option<i32>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginWorkItem {
    pub id: Uuid,
    pub connection_id: Uuid,
    pub external_id: String,
    pub agent_type: Option<String>,
    pub bot_id: Option<Uuid>,
    pub state: String,
    pub attention: Option<String>,
    pub summary: Value,
    pub updated_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginActivity {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
    pub plugin_key: String,
    pub bot_id: Option<Uuid>,
    pub kind: String,
    pub summary: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalMessagingBinding {
    pub id: Uuid,
    pub platform: String,
    pub connection_id: Uuid,
    pub bot_id: Uuid,
    pub enabled: bool,
    pub inbound_cursor: Option<String>,
    pub poll_lease_owner: Option<String>,
    pub poll_lease_expires_at: Option<DateTime<Utc>>,
    pub reply_window_hours: Option<i32>,
    pub config: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalChannelMapping {
    pub id: Uuid,
    pub platform: String,
    pub connection_id: Uuid,
    pub external_chat_id: String,
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    pub last_inbound_at: Option<DateTime<Utc>>,
    pub window_reminder_sent_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalMessageReceipt {
    pub id: Uuid,
    pub connection_id: Uuid,
    pub provider_message_id: String,
    pub content_hash: String,
    pub channel_message_id: Option<Uuid>,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalOutboundDelivery {
    pub id: Uuid,
    pub connection_id: Uuid,
    pub mapping_id: Uuid,
    pub delivery_key: String,
    pub source_message_id: Option<Uuid>,
    pub status: ExternalOutboundStatus,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub provider_message_id: Option<String>,
    pub payload: Value,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ApprovalRequest {
    pub id: Uuid,
    pub kind: ApprovalKind,
    pub owner_user_id: UserId,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub source_call_id: Option<String>,
    pub status: ApprovalStatus,
    pub policy_version: Option<i64>,
    pub read_lease_digest: Option<String>,
    pub request_payload: Value,
    pub decision_payload: Option<Value>,
    pub expires_at: Option<DateTime<Utc>>,
    pub decided_at: Option<DateTime<Utc>>,
    pub consumed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessSecret {
    pub owner_key: String,
    pub name: String,
    pub bot_id: Option<Uuid>,
    pub protected: bool,
    #[serde(skip_serializing)]
    pub secret_enc: Vec<u8>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
