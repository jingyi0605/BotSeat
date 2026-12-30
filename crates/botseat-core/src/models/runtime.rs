//! Domain 4 models: Context sessions, runs, leases, retired tombstones, events, job queue, push.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    BotTaskDeliveryMode, BotTaskStatus, ContextContinuity, JobQueueName, JobStatus, OutboxStatus,
    PushPlatform, RunItemKind, RunStatus, SideEffectState, SubagentMessageSenderKind,
};
use crate::ids::{SessionId, UserId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContextSession {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub scope: String,
    pub scope_id: String,
    pub continuity: ContextContinuity,
    pub runtime_session_id: Option<String>,
    pub runtime_session_path: Option<String>,
    pub inference_provider: Option<String>,
    pub inference_model: Option<String>,
    pub compaction_epoch: i32,
    pub last_archive_id: Option<String>,
    pub prompt_snapshot: Value,
    pub compactions: Value,
    pub file_states: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Run {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub context_session_id: Option<Uuid>,
    pub user_message_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub delivery_id: Option<Uuid>,
    pub group_task_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub outcome_work_item_id: Option<Uuid>,
    pub outcome_thread_id: Option<Uuid>,
    pub origin: String,
    pub status: RunStatus,
    pub runtime_turn_id: Option<String>,
    pub runtime_engine: String,
    pub runtime_adapter_id: Option<String>,
    pub ownership_epoch: i32,
    pub target_computer_id: Option<Uuid>,
    pub required_isolation_rank: i32,
    pub desktop_required: bool,
    pub working_directory: Option<String>,
    pub external_side_effect_state: SideEffectState,
    pub pause_reason_code: Option<String>,
    pub request_progress: Option<Value>,
    pub request_next_check_at: Option<DateTime<Utc>>,
    pub memory_review_pending: bool,
    pub background_work_pending: bool,
    pub inference_provider: Option<String>,
    pub inference_model: Option<String>,
    pub inference_fallback: Option<Value>,
    pub result_summary: Option<Value>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunItem {
    pub id: Uuid,
    pub run_id: Uuid,
    pub sequence: i32,
    pub kind: RunItemKind,
    pub status: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunSideEffect {
    pub id: Uuid,
    pub action_id: String,
    pub run_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub computer_id: Option<Uuid>,
    pub action_type: String,
    pub classification: String,
    pub target_summary: Option<String>,
    pub external_ref: Option<String>,
    pub state: SideEffectState,
    pub verification_decision: Option<String>,
    pub verified_by_user_id: Option<UserId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutomationResult {
    pub run_id: Uuid,
    pub message: String,
    pub wake_run_id: Option<Uuid>,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotRunLease {
    pub bot_id: Uuid,
    pub scope: String,
    pub run_id: Uuid,
    pub lease_token: Uuid,
    pub owner_worker_id: String,
    pub expires_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetiredAgent {
    pub bot_id: Uuid,
    pub enterprise_id: Option<String>,
    pub source_owner_user_id: Option<UserId>,
    pub target_epoch: i32,
    pub cleanup_status: String,
    pub pending_cleanup: Value,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub retired_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Subagent {
    pub id: Uuid,
    pub parent_bot_id: Uuid,
    pub child_bot_id: Option<Uuid>,
    pub parent_run_id: Uuid,
    pub request_run_id: Option<Uuid>,
    pub parent_channel_id: Option<Uuid>,
    pub current_run_id: Option<Uuid>,
    pub launch_call_id: String,
    pub subagent_type: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_reasoning: Option<String>,
    pub description: Option<String>,
    pub prompt: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_generation: Option<i64>,
    pub attempts_json: Value,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Durable user-facing parallel task (`bot_tasks` table, Spec 023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotTask {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub owner_user_id: UserId,
    pub ownership_epoch: i32,
    pub origin_channel_id: Uuid,
    pub origin_message_id: Option<Uuid>,
    pub assignment_no: i32,
    pub generation: i64,
    pub delivery_mode: BotTaskDeliveryMode,
    pub viewed_generation: i64,
    pub result_ref: Option<Value>,
    pub active_subagent_id: Option<Uuid>,
    pub latest_run_id: Option<Uuid>,
    pub title: String,
    pub status: BotTaskStatus,
    pub workspace_subdir: String,
    pub result_summary: Option<String>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// Persisted step-boundary steering message (`subagent_messages` table, Spec 023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentMessage {
    pub id: Uuid,
    pub subagent_id: Uuid,
    pub task_id: Option<Uuid>,
    pub sender_kind: SubagentMessageSenderKind,
    pub client_id: String,
    pub sequence: i64,
    pub content: String,
    pub consumed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Strictly commit-ordered product event envelope (`events` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProductEvent {
    pub sequence: i64,
    pub topic: String,
    pub entity_id: Option<String>,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

impl ProductEvent {
    /// Decimal string representation matching wire protocol regex `^\d+$`.
    pub fn sequence_string(&self) -> String {
        self.sequence.to_string()
    }
}

/// Input payload for appending a commit-ordered event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NewEvent {
    pub topic: String,
    pub entity_id: Option<String>,
    pub payload: Value,
}

/// Native PostgreSQL 17 `job_queue` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobRecord {
    pub id: Uuid,
    pub queue_name: JobQueueName,
    pub dedupe_key: Option<String>,
    pub status: JobStatus,
    pub priority: i32,
    pub payload: Value,
    pub run_at: DateTime<Utc>,
    pub attempts: i32,
    pub max_attempts: i32,
    pub lease_token: Option<Uuid>,
    pub locked_by: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Enqueue parameters for `job_queue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnqueueJob {
    pub queue_name: JobQueueName,
    pub dedupe_key: Option<String>,
    pub priority: i32,
    pub payload: Value,
    pub run_at: Option<DateTime<Utc>>,
    pub max_attempts: i32,
}

impl EnqueueJob {
    pub fn new(queue_name: JobQueueName, payload: Value) -> Self {
        Self {
            queue_name,
            dedupe_key: None,
            priority: 0,
            payload,
            run_at: None,
            max_attempts: 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutboxDelivery {
    pub id: Uuid,
    pub channel_key: String,
    pub topic: String,
    pub entity_id: Option<String>,
    pub payload: Value,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub available_at: DateTime<Utc>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushDevice {
    pub id: Uuid,
    pub user_id: UserId,
    pub installation_id: String,
    pub platform: PushPlatform,
    pub token: String,
    pub auth_required: bool,
    pub auth_session_id: Option<SessionId>,
    pub apns_environment: Option<String>,
    pub apns_topic: Option<String>,
    pub active: bool,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
