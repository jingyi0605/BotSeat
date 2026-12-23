//! Domain 5 models: Assets, Outcomes, contracts, criteria, work items, receipts, evidence, decisions, library.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{
    ContractRevisionStatus, DecisionStatus, EvidenceCredibility, HumanReceiptStatus,
    LibraryEntryKind, LibraryOrigin, OutcomeKind, OutcomeOutputKind, OutcomeThreadRole,
    ReviewResult, VerificationMethod, WorkItemExecutorType,
};
use crate::ids::UserId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Asset {
    pub sha256: String,
    pub byte_size: i64,
    pub mime_type: String,
    pub original_name: Option<String>,
    pub storage_path: String,
    pub ref_count: i32,
    pub created_at: DateTime<Utc>,
    pub last_accessed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outcome {
    pub id: Uuid,
    pub owner_id: UserId,
    pub owner_user_id: Option<UserId>,
    pub enterprise_id: Option<String>,
    pub kind: OutcomeKind,
    pub status: String,
    pub urgency: String,
    pub executor: String,
    pub lead_bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub title: String,
    pub summary: Option<String>,
    pub revision: i32,
    pub current_contract_revision: i32,
    pub due_at: Option<DateTime<Utc>>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub brief_cache: Option<Value>,
    pub metadata: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeThread {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub role: OutcomeThreadRole,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeThreadTurn {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub sequence: i32,
    pub run_id: Option<Uuid>,
    pub client_request_id: Option<String>,
    pub purpose: String,
    pub status: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeContractRevision {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub revision: i32,
    pub status: ContractRevisionStatus,
    pub plan_mode: String,
    pub goal_statement: String,
    pub deliverables: Value,
    pub approved_by: Option<UserId>,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeCriterion {
    pub id: Uuid,
    pub contract_revision_id: Uuid,
    pub ordinal: i32,
    pub statement: String,
    pub required: bool,
    pub verification_method: VerificationMethod,
    pub evidence_required: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeWorkItem {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub contract_revision_id: Uuid,
    pub ordinal: i32,
    pub plan_key: String,
    pub bot_id: Option<Uuid>,
    pub executor_type: WorkItemExecutorType,
    pub kind: String,
    pub title: String,
    pub instructions: Option<String>,
    pub status: String,
    pub status_reason: Option<String>,
    pub progress: i32,
    pub retry_count: i32,
    pub depends_on: Value,
    pub required_isolation_rank: i32,
    pub target_computer_id: Option<Uuid>,
    pub desktop_required: bool,
    pub working_directory: Option<String>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeHumanActionCard {
    pub work_item_id: Uuid,
    pub purpose: String,
    pub prerequisites: Value,
    pub steps: Value,
    pub input_fields: Value,
    pub evidence_requirements: Value,
    pub references_json: Value,
    pub requested_by_work_item_id: Option<Uuid>,
    pub source_decision_id: Option<Uuid>,
    pub draft: Option<Value>,
    pub started_by: Option<UserId>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeHumanReceipt {
    pub id: Uuid,
    pub work_item_id: Uuid,
    pub outcome_id: Uuid,
    pub sequence: i32,
    pub submitted_by: UserId,
    pub payload: Value,
    pub asset_refs: Value,
    pub source_refs: Value,
    pub observations: Option<String>,
    pub status: HumanReceiptStatus,
    pub review_comment: Option<String>,
    pub submitted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeOutput {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub work_item_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub kind: OutcomeOutputKind,
    pub title: Option<String>,
    pub content: Option<String>,
    pub content_ref: Option<String>,
    pub asset_sha256: Option<String>,
    pub file_meta: Option<Value>,
    pub dedupe_key: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeEvidence {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub contract_revision_id: Uuid,
    pub criterion_id: Uuid,
    pub work_item_id: Option<Uuid>,
    pub output_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub source_type: String,
    pub source_ref: Option<String>,
    pub content_summary: Option<String>,
    pub content_hash: Option<String>,
    pub credibility: EvidenceCredibility,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeReview {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub contract_revision_id: Uuid,
    pub criterion_id: Uuid,
    pub sequence: i32,
    pub result: ReviewResult,
    pub evidence_ids: Value,
    pub user_confirmed: bool,
    pub comment: Option<String>,
    pub reviewed_by: UserId,
    pub reviewed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeDecision {
    pub id: Uuid,
    pub outcome_id: Uuid,
    pub contract_revision_id: Uuid,
    pub run_id: Option<Uuid>,
    pub work_item_id: Option<Uuid>,
    pub idempotency_key: Option<String>,
    pub status: DecisionStatus,
    pub reason_code: String,
    pub completed_summary: Option<String>,
    pub problem_summary: Option<String>,
    pub next_step_summary: Option<String>,
    pub recommendation: Option<String>,
    pub options: Value,
    pub resolution: Option<Value>,
    pub resolved_by: Option<UserId>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeAutoAcceptRule {
    pub id: Uuid,
    pub owner_id: UserId,
    pub name: String,
    pub routine_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    pub source_kind: Option<String>,
    pub enabled: bool,
    pub match_count: i32,
    pub last_matched_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LibraryEntry {
    pub id: Uuid,
    pub owner_id: UserId,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    pub kind: LibraryEntryKind,
    pub source_kind: String,
    pub origin: LibraryOrigin,
    pub dedupe_key: Option<String>,
    pub title: String,
    pub search_snippet: Option<String>,
    pub asset_sha256: Option<String>,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub pinned: bool,
    pub last_opened_at: Option<DateTime<Utc>>,
    pub system_tags: Vec<String>,
    pub custom_tags: Vec<String>,
    pub outcome_links: Value,
    pub trashed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub trash_purge_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub archive_purge_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
