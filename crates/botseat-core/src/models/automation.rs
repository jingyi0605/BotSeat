//! Domain 6 models: Routines, webhooks, calendar feeds/sync accounts, full-text search documents.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{RoutineExecutionKind, RoutineScheduleKind};
use crate::ids::UserId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Routine {
    pub id: Uuid,
    pub bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub executor_bot_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    pub prompt: String,
    pub schedule_kind: RoutineScheduleKind,
    pub cron_expression: Option<String>,
    pub interval_seconds: Option<i32>,
    pub timezone_mode: String,
    pub timezone: Option<String>,
    pub trigger_config: Value,
    pub required_isolation_rank: i32,
    pub target_computer_id: Option<Uuid>,
    pub desktop_required: bool,
    pub enabled: bool,
    pub current_revision: i32,
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoutineRevision {
    pub id: Uuid,
    pub routine_id: Uuid,
    pub revision: i32,
    pub snapshot: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoutineExecution {
    pub id: Uuid,
    pub routine_id: Uuid,
    pub routine_revision_id: Uuid,
    pub run_id: Option<Uuid>,
    pub channel_message_id: Option<Uuid>,
    pub kind: RoutineExecutionKind,
    pub status: String,
    pub dedupe_key: Option<String>,
    pub scheduled_for: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
}

fn default_webhook_status() -> String {
    "connected".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutomationWebhook {
    pub id: Uuid,
    pub owner_user_id: UserId,
    pub source_kind: String,
    pub name: String,
    pub routine_id: Uuid,
    #[serde(skip_serializing)]
    pub token_hash: String,
    #[serde(skip_serializing)]
    pub secret_enc: Option<Vec<u8>>,
    pub callback_url: Option<String>,
    pub remote_webhook_id: Option<String>,
    #[serde(default)]
    pub configuration: Value,
    #[serde(default = "default_webhook_status")]
    pub status: String,
    #[serde(default)]
    pub status_message: Option<String>,
    pub enabled: bool,
    pub last_triggered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarFeed {
    pub id: Uuid,
    pub owner_id: UserId,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub name: String,
    pub scope: Value,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarSyncAccount {
    pub id: Uuid,
    pub owner_id: UserId,
    pub username: String,
    #[serde(skip_serializing)]
    pub secret_hash: String,
    pub label: Option<String>,
    pub resources: Value,
    pub client_props: Value,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchDocument {
    pub id: Uuid,
    pub entity_type: String,
    pub entity_id: String,
    pub owner_id: UserId,
    pub bot_id: Option<Uuid>,
    pub title: String,
    pub body: String,
    pub updated_at: DateTime<Utc>,
}
