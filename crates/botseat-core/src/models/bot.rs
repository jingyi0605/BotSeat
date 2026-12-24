//! Domain 2 models: Bots, identity revisions, internal bot todos, memory, and skills.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    BotStatus, BotTodoStatus, EnterpriseLifecycle, MemoryScope, MemoryTier, MemoryVisibility,
    SpaceType,
};
use crate::ids::UserId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Bot {
    pub id: Uuid,
    pub owner_user_id: UserId,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub instructions: String,
    pub voice: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub named_by: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
    pub status: BotStatus,
    pub onboarding_status: String,
    pub space_type: SpaceType,
    pub enterprise_lifecycle: EnterpriseLifecycle,
    pub freeze_reason: Option<String>,
    pub ownership_epoch: i32,
    pub environment_mode: String,
    pub target_computer_id: Option<Uuid>,
    pub required_isolation_rank: i32,
    pub default_working_directory: Option<String>,
    pub inference_config: Option<Value>,
    pub drafting_policy: Value,
    pub template_recipe: Option<Value>,
    pub notify_level: String,
    pub preferences: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}

impl Bot {
    /// Whether this bot is currently active for its owner:
    /// not archived (`archived_at.is_none()`), in `BotStatus::Active`,
    /// and in `EnterpriseLifecycle::Active`.
    pub fn is_active(&self) -> bool {
        self.archived_at.is_none()
            && self.status == BotStatus::Active
            && self.enterprise_lifecycle == EnterpriseLifecycle::Active
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotIdentityRevision {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub ownership_epoch: i32,
    pub content: String,
    pub source: String,
    pub run_id: Option<Uuid>,
    pub restored_from_id: Option<Uuid>,
    pub actor_user_id: Option<UserId>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotTodoItem {
    pub bot_id: Uuid,
    pub id: String,
    pub content: String,
    pub status: BotTodoStatus,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryFact {
    pub id: Uuid,
    pub bot_id: Option<Uuid>,
    pub owner_user_id: UserId,
    pub namespace: String,
    pub scope: MemoryScope,
    pub tier: MemoryTier,
    pub visibility_class: MemoryVisibility,
    pub fact: String,
    pub fact_hash: String,
    pub logical_id: String,
    pub source_ordinal: i32,
    pub importance: f32,
    pub origin: String,
    pub turn_id: Option<String>,
    pub source_outcome_id: Option<Uuid>,
    pub ownership_epoch: i32,
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRevision {
    pub scope: String,
    pub revision: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemorySnapshot {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub seq: i64,
    pub kind: String,
    pub source: String,
    pub run_id: Option<Uuid>,
    pub restored_from_seq: Option<i64>,
    pub ownership_epoch: i32,
    pub actor_user_id: Option<UserId>,
    pub fact_count: i32,
    pub facts: Value,
    pub changes: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryCuration {
    pub bot_id: Uuid,
    pub enabled: bool,
    pub schedule_time: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub active_run_id: Option<Uuid>,
    pub lease_owner_id: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub last_run_id: Option<Uuid>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub last_skip_reason: Option<String>,
    pub last_error: Option<String>,
    /// Dream apply mode: `auto` applies dream edits immediately, `review` stores proposals.
    #[serde(default = "default_dream_apply_mode")]
    pub apply_mode: String,
    /// Highest `channel_messages.sequence` already reviewed by a finished dream.
    #[serde(default)]
    pub dream_message_cursor: i64,
    /// Dream run whose proposals still wait for the owner's review.
    #[serde(default)]
    pub pending_review_run_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn default_dream_apply_mode() -> String {
    "auto".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SavedSkill {
    pub id: Uuid,
    pub bot_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub frontmatter: Value,
    pub body: String,
    pub source_plugin_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
