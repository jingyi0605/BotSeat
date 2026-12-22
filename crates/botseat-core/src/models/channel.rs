//! Domain 3 models: Channels, messages, notifications, relay rounds, and group tasks.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    ChannelDeliveryStatus, ChannelKind, ChannelRoundStatus, GroupMode, GroupTaskStatus,
    MessageSenderKind, MessageStatus,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Channel {
    pub id: Uuid,
    pub kind: ChannelKind,
    pub name: Option<String>,
    pub description: Option<String>,
    pub direct_key: Option<String>,
    pub group_mode: GroupMode,
    pub avatar_path: Option<String>,
    pub working_directory: Option<String>,
    pub notifications_muted: bool,
    pub muted_through_notification_seq: i64,
    pub hidden_from_sidebar: bool,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelMember {
    pub channel_id: Uuid,
    pub bot_id: Uuid,
    pub ordinal: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelMessage {
    pub id: Uuid,
    pub sequence: i64,
    pub channel_id: Uuid,
    pub sender_kind: MessageSenderKind,
    pub sender_bot_id: Option<Uuid>,
    pub source_run_id: Option<Uuid>,
    pub conversation_source: String,
    pub upstream_item_id: Option<String>,
    pub message_status: MessageStatus,
    pub client_id: Option<String>,
    pub client_id_scope: Option<String>,
    pub content: String,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelNotification {
    pub sequence: i64,
    pub key: String,
    pub channel_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub kind: String,
    pub message_sequence: Option<i64>,
    pub payload: Value,
    pub revoked: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelRound {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub trigger_message_id: Uuid,
    pub root_message_id: Option<Uuid>,
    pub round_index: i32,
    pub member_turn_offset: i32,
    pub initiator_bot_id: Option<Uuid>,
    pub status: ChannelRoundStatus,
    pub current_ordinal: i32,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelDelivery {
    pub id: Uuid,
    pub round_id: Uuid,
    pub bot_id: Uuid,
    pub ordinal: i32,
    pub status: ChannelDeliveryStatus,
    pub run_id: Option<Uuid>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelReadState {
    pub channel_id: Uuid,
    pub last_read_sequence: i64,
    pub last_read_notification_sequence: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupGoal {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub title: String,
    pub criteria: Option<String>,
    pub status: String,
    pub stages: Value,
    pub revision: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupTask {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub number: i32,
    pub parent_id: Option<Uuid>,
    pub title: String,
    pub title_key: String,
    pub description: Option<String>,
    pub status: GroupTaskStatus,
    pub revision: i32,
    pub creator_bot_id: Option<Uuid>,
    pub assignee_bot_id: Option<Uuid>,
    pub note: Option<String>,
    pub evidence: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupTaskRequest {
    pub request_id: String,
    pub task_id: Uuid,
    pub created_at: DateTime<Utc>,
}
