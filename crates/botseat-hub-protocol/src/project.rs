//! Project space seats, group chat messages, structured mentions, and task/deliverable wire DTOs (`Hub Spec 014`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Authorization lifecycle status of an employee instance seat inside a project space (`Hub Spec 014` §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProjectSeatStatus {
    /// Seat created or reset (e.g., primary bot changed / handover); can receive messages, cannot post.
    PendingAuthorization,
    /// Owner explicitly authorized the primary bot for this project space.
    Authorized,
    /// Owner revoked authorization for this project space; can receive messages, cannot post.
    Revoked,
    /// Terminal state after administrator removed the seat/member or member was deactivated.
    Removed,
}

impl ProjectSeatStatus {
    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::PendingAuthorization => "PENDING_AUTHORIZATION",
            Self::Authorized => "AUTHORIZED",
            Self::Revoked => "REVOKED",
            Self::Removed => "REMOVED",
        }
    }

    /// Parse canonical wire status string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING_AUTHORIZATION" => Some(Self::PendingAuthorization),
            "AUTHORIZED" => Some(Self::Authorized),
            "REVOKED" => Some(Self::Revoked),
            "REMOVED" => Some(Self::Removed),
            _ => None,
        }
    }
}

/// Relationship between the current employee and a project space returned by `GET /api/v1/me/workspaces`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectParticipation {
    /// Employee is an active non-guest human participant or seat owner in this project.
    Member,
    /// Employee is not a participant, but the project is visible via `ENTERPRISE_DISCOVERABLE`.
    Discoverable,
}

/// Project seat binding an employee instance's primary bot to a project space (`Hub Spec 014` §3.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSeat {
    pub seat_id: String,
    pub project_id: String,
    pub instance_id: String,
    pub owner_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_epoch: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mention_handle: Option<String>,
    pub status: ProjectSeatStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_health: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Employee-facing project space summary returned by `GET /api/v1/me/workspaces` (`Hub Spec 014` §3.2.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub project_id: String,
    pub enterprise_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Project lifecycle status, e.g. `"ACTIVE"` | `"ARCHIVED"`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility_scope: Option<String>,
    /// Project group chat channel identifier (`None` for discoverable non-member entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_channel_id: Option<String>,
    pub participation: ProjectParticipation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_role: Option<String>,
    #[serde(default)]
    pub my_seats: Vec<ProjectSeat>,
    #[serde(default)]
    pub pending_task_count: i64,
    #[serde(default)]
    pub seat_count: i64,
    #[serde(default)]
    pub authorized_seat_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_round_limit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_text_limit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_backfill_limit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Kind of sender who posted a project group chat message (`Hub Spec 014` §3.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProjectSenderKind {
    Human,
    PrimaryBot,
    System,
}

/// Classification of a message posted in a project group chat (`Hub Spec 014` §3.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMessageType {
    Text,
    TaskCard,
    DeliveryCard,
    DecisionRequest,
    System,
}

/// Structured `@` mention target inside a project group chat message (`Hub Spec 014` §3.2.4).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MentionTarget {
    #[serde(rename_all = "camelCase")]
    Seat {
        seat_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Member {
        member_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
}

/// Reference linking a structured card message to its delegation, delivery, or discussion messages.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCardRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_version: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework_round: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referenced_message_ids: Vec<String>,
}

/// Pair-discussion convergence indicator attached to inbound project messages (`Hub Spec 014` §2.3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairRoundInfo {
    pub current: i32,
    pub limit: i32,
    #[serde(rename = "final")]
    pub is_final: bool,
}

/// Canonical project group chat message DTO (`Hub Spec 014` §3.2.8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMessage {
    pub message_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    pub sequence: i64,
    pub sender_kind: ProjectSenderKind,
    pub sender_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_seat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_bot_id: Option<String>,
    pub sender_display: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display: Option<String>,
    pub message_type: ProjectMessageType,
    pub content: String,
    #[serde(default)]
    pub mentions: Vec<MentionTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_ref: Option<ProjectCardRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_round: Option<PairRoundInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    pub created_at: String,
}

/// Owner authorization action for a project seat (`Hub Spec 014` §2.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeatAuthorizationAction {
    Authorize,
    Revoke,
}

/// Request sent to Hub `POST /api/v1/projects/{id}/seats/{seatId}/authorization`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SeatAuthorizationRequest {
    pub action: SeatAuthorizationAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_epoch: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_avatar_ref: Option<String>,
}

/// Request sent to Hub `POST /api/v1/projects/{id}/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PostProjectMessageRequest {
    pub client_request_id: String,
    pub content: String,
    /// Explicit structured mentions; when omitted (`None`), Hub resolves `@handle` tokens from `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<MentionTarget>>,
}

/// Request sent to Hub `POST /api/v1/projects/{id}/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AssignProjectTaskRequest {
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_seat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_handle: Option<String>,
    pub title: String,
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptance_criteria: Vec<String>,
}

/// Authorized evidence reference attached to a project deliverable submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEvidenceRef {
    pub evidence_id: String,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub source_type: String,
}

/// Request sent to Hub `POST /api/v1/projects/{id}/tasks/{delegationId}/deliveries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubmitProjectDeliverableRequest {
    pub idempotency_key: String,
    pub summary: String,
    #[serde(default)]
    pub evidence_refs: Vec<ProjectEvidenceRef>,
}

/// Review decision for a project deliverable (`Hub Spec 014` §3.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectDeliverableReviewDecision {
    Accept,
    Rework,
    Reject,
}

/// Request sent to Hub `POST /api/v1/projects/{id}/deliveries/{deliveryId}/review`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewProjectDeliverableRequest {
    pub decision: ProjectDeliverableReviewDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_lock_version: Option<i32>,
}

/// Request sent by an instance to Hub `PUT /api/v1/internal/instances/{instanceId}/primary-bot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportPrimaryBotRequest {
    pub primary_bot_id: String,
    pub ownership_epoch: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_display_name: Option<String>,
}

// ============================================================================
// Project Space Knowledge Base & Schedule Registry (`Hub Spec 015` §3.3)
// ============================================================================

/// Maximum UTF-8 byte length returned by `GET .../knowledge/{itemId}/content?mode=text` (64 KiB).
pub const PROJECT_KNOWLEDGE_TEXT_MAX_BYTES: usize = 64 * 1024;

/// Origin of a project knowledge item (`Hub Spec 015` §3.2 / §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProjectKnowledgeSourceKind {
    Upload,
    Delivery,
}

impl ProjectKnowledgeSourceKind {
    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Upload => "UPLOAD",
            Self::Delivery => "DELIVERY",
        }
    }

    /// Parse canonical wire string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "UPLOAD" => Some(Self::Upload),
            "DELIVERY" => Some(Self::Delivery),
            _ => None,
        }
    }
}

/// Uploader identity attached to a `ProjectKnowledgeItemView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeUploader {
    pub member_id: String,
    pub display_name: String,
}

/// Storage configuration summary returned with project knowledge listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeStorageInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub configured: bool,
}

/// Single file entry in a project space knowledge base (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeItemView {
    pub item_id: String,
    pub project_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    #[serde(default)]
    pub uploaded_by: Option<ProjectKnowledgeUploader>,
    pub source_kind: ProjectKnowledgeSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_delivery_id: Option<String>,
    #[serde(default)]
    pub can_delete: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Paginated response returned by `GET /api/v1/projects/{id}/knowledge` (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeListResult {
    #[serde(default)]
    pub items: Vec<ProjectKnowledgeItemView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub storage: ProjectKnowledgeStorageInfo,
}

/// Text-mode content response returned by `GET /api/v1/projects/{id}/knowledge/{itemId}/content?mode=text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeTextContent {
    pub item_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub content: String,
    pub truncated: bool,
}

/// Action carried by `project.knowledge_changed` inbound events (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKnowledgeChangeAction {
    Added,
    Deleted,
}

/// Payload carried by `project.knowledge_changed` inbound events (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKnowledgeChangedEvent {
    pub project_id: String,
    pub item_id: String,
    pub action: ProjectKnowledgeChangeAction,
}

/// Schedule trigger kind for a registered project routine (`Hub Spec 015` §3.2 / §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectScheduleKind {
    Cron,
    Interval,
}

impl ProjectScheduleKind {
    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::Interval => "interval",
        }
    }

    /// Parse canonical wire string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cron" => Some(Self::Cron),
            "interval" => Some(Self::Interval),
            _ => None,
        }
    }
}

/// Lifecycle state of a registered project routine (`Hub Spec 015` §3.2 / §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectScheduleStatus {
    Enabled,
    Disabled,
    Paused,
}

impl ProjectScheduleStatus {
    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Paused => "paused",
        }
    }

    /// Parse canonical wire string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "enabled" => Some(Self::Enabled),
            "disabled" => Some(Self::Disabled),
            "paused" => Some(Self::Paused),
            _ => None,
        }
    }
}

/// Execution outcome reported by an instance for a project routine run (`Hub Spec 015` §3.2 / §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectScheduleRunStatus {
    Succeeded,
    Failed,
    SkippedUnauthorized,
    SkippedPaused,
}

impl ProjectScheduleRunStatus {
    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::SkippedUnauthorized => "skipped_unauthorized",
            Self::SkippedPaused => "skipped_paused",
        }
    }

    /// Parse canonical wire string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "skipped_unauthorized" => Some(Self::SkippedUnauthorized),
            "skipped_paused" => Some(Self::SkippedPaused),
            _ => None,
        }
    }
}

/// Registered project routine summary returned by Hub (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScheduleView {
    pub schedule_id: String,
    pub project_id: String,
    pub seat_id: String,
    pub routine_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_display_name: Option<String>,
    pub owner_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default)]
    pub owned_by_me: bool,
    pub name: String,
    #[serde(default)]
    pub prompt_summary: String,
    pub schedule_kind: ProjectScheduleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron_expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub status: ProjectScheduleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<ProjectScheduleRunStatus>,
    pub updated_at: String,
}

/// Response returned by `GET /api/v1/projects/{id}/schedules` (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScheduleListResult {
    #[serde(default)]
    pub schedules: Vec<ProjectScheduleView>,
}

fn default_schedule_enabled() -> bool {
    true
}

/// Request sent by an instance to `PUT /api/v1/projects/{id}/schedules/{routineRef}` (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScheduleUpsert {
    pub seat_id: String,
    pub name: String,
    #[serde(default)]
    pub prompt_summary: String,
    pub schedule_kind: ProjectScheduleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron_expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default = "default_schedule_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
}

/// Request sent by an instance to `POST /api/v1/projects/{id}/schedules/{routineRef}/runs` (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScheduleRunReport {
    pub seat_id: String,
    pub status: ProjectScheduleRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
}

/// Action carried by `project.schedule_changed` inbound events (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectScheduleChangeAction {
    Upserted,
    Deleted,
    Paused,
}

/// Payload carried by `project.schedule_changed` inbound events (`Hub Spec 015` §3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScheduleChangedEvent {
    pub project_id: String,
    pub seat_id: String,
    pub routine_ref: String,
    pub action: ProjectScheduleChangeAction,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn seat_status_wire_round_trip() {
        let cases = [
            (
                ProjectSeatStatus::PendingAuthorization,
                "PENDING_AUTHORIZATION",
            ),
            (ProjectSeatStatus::Authorized, "AUTHORIZED"),
            (ProjectSeatStatus::Revoked, "REVOKED"),
            (ProjectSeatStatus::Removed, "REMOVED"),
        ];
        for (status, expected) in cases {
            assert_eq!(status.as_str(), expected);
            assert_eq!(ProjectSeatStatus::parse(expected), Some(status));
            assert_eq!(
                ProjectSeatStatus::parse(&expected.to_ascii_lowercase()),
                Some(status)
            );
            let encoded = serde_json::to_string(&status).expect("serialize status");
            assert_eq!(encoded, format!("\"{expected}\""));
            let decoded: ProjectSeatStatus =
                serde_json::from_str(&encoded).expect("deserialize status");
            assert_eq!(decoded, status);
        }
        assert_eq!(ProjectSeatStatus::parse("UNKNOWN"), None);
    }

    #[test]
    fn project_summary_and_seat_round_trip() {
        let seat = ProjectSeat {
            seat_id: "seat-1".to_owned(),
            project_id: "proj-1".to_owned(),
            instance_id: "inst-1".to_owned(),
            owner_member_id: "mem-1".to_owned(),
            owner_display_name: Some("Alice".to_owned()),
            primary_bot_id: Some("bot-primary-1".to_owned()),
            ownership_epoch: Some(2),
            bot_display_name: Some("Jarvis".to_owned()),
            mention_handle: Some("Jarvis-Alice".to_owned()),
            status: ProjectSeatStatus::Authorized,
            authorized_at: Some("2026-12-31T08:00:00Z".to_owned()),
            authorized_by: Some("mem-1".to_owned()),
            revoked_at: None,
            instance_health: Some("healthy".to_owned()),
            created_at: Some("2026-12-31T07:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T08:00:00Z".to_owned()),
        };
        let summary = ProjectSummary {
            project_id: "proj-1".to_owned(),
            enterprise_id: "ent-1".to_owned(),
            name: "Alpha".to_owned(),
            description: Some("Cross-instance collaboration".to_owned()),
            status: "ACTIVE".to_owned(),
            visibility_scope: Some("PRIVATE".to_owned()),
            chat_channel_id: Some("chan-1".to_owned()),
            participation: ProjectParticipation::Member,
            my_role: Some("PROJECT_MEMBER".to_owned()),
            my_seats: vec![seat],
            pending_task_count: 3,
            seat_count: 2,
            authorized_seat_count: 2,
            pair_round_limit: Some(5),
            seat_text_limit: Some(20),
            history_backfill_limit: Some(200),
            updated_at: Some("2026-12-31T08:00:00Z".to_owned()),
        };

        let val = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(val["participation"], json!("member"));
        assert_eq!(val["myRole"], json!("PROJECT_MEMBER"));
        assert_eq!(val["mySeats"][0]["status"], json!("AUTHORIZED"));
        assert_eq!(val["mySeats"][0]["mentionHandle"], json!("Jarvis-Alice"));

        let decoded: ProjectSummary = serde_json::from_value(val).expect("deserialize summary");
        assert_eq!(decoded, summary);

        let discoverable: ProjectSummary = serde_json::from_value(json!({
            "projectId": "proj-2",
            "enterpriseId": "ent-1",
            "name": "Open Project",
            "status": "ACTIVE",
            "participation": "discoverable"
        }))
        .expect("deserialize discoverable summary");
        assert_eq!(
            discoverable.participation,
            ProjectParticipation::Discoverable
        );
        assert!(discoverable.my_role.is_none());
        assert!(discoverable.my_seats.is_empty());
    }

    #[test]
    fn project_message_mentions_and_pair_round_round_trip() {
        let msg = ProjectMessage {
            message_id: "msg-10".to_owned(),
            project_id: "proj-1".to_owned(),
            channel_id: Some("chan-1".to_owned()),
            sequence: 42,
            sender_kind: ProjectSenderKind::PrimaryBot,
            sender_member_id: "mem-1".to_owned(),
            sender_seat_id: Some("seat-1".to_owned()),
            sender_instance_id: Some("inst-1".to_owned()),
            sender_bot_id: Some("bot-1".to_owned()),
            sender_display: "Jarvis".to_owned(),
            owner_display: Some("Alice".to_owned()),
            message_type: ProjectMessageType::DeliveryCard,
            content: "@Friday-Bob Deliverable submitted".to_owned(),
            mentions: vec![
                MentionTarget::Seat {
                    seat_id: "seat-2".to_owned(),
                    handle: Some("Friday-Bob".to_owned()),
                    display_name: None,
                },
                MentionTarget::Member {
                    member_id: "mem-2".to_owned(),
                    display_name: Some("Bob".to_owned()),
                },
            ],
            card_ref: Some(ProjectCardRef {
                delegation_id: Some("del-1".to_owned()),
                delivery_id: Some("dlv-1".to_owned()),
                delivery_version: Some(1),
                rework_round: Some(0),
                referenced_message_ids: vec![],
            }),
            card_status: Some("delivered".to_owned()),
            pair_round: Some(PairRoundInfo {
                current: 5,
                limit: 5,
                is_final: true,
            }),
            client_request_id: Some("req-42".to_owned()),
            metadata: Some(json!({ "version": 1 })),
            created_at: "2026-12-31T09:00:00Z".to_owned(),
        };

        let val = serde_json::to_value(&msg).expect("serialize message");
        assert_eq!(val["senderKind"], json!("PRIMARY_BOT"));
        assert_eq!(val["messageType"], json!("delivery_card"));
        assert_eq!(
            val["mentions"][0],
            json!({ "kind": "seat", "seatId": "seat-2", "handle": "Friday-Bob" })
        );
        assert_eq!(
            val["mentions"][1],
            json!({ "kind": "member", "memberId": "mem-2", "displayName": "Bob" })
        );
        assert_eq!(
            val["pairRound"],
            json!({ "current": 5, "limit": 5, "final": true })
        );
        assert_eq!(val["cardRef"]["delegationId"], json!("del-1"));
        assert_eq!(val["cardRef"]["deliveryId"], json!("dlv-1"));

        let decoded: ProjectMessage = serde_json::from_value(val).expect("deserialize message");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn request_dtos_round_trip() {
        let auth_req = SeatAuthorizationRequest {
            action: SeatAuthorizationAction::Authorize,
            primary_bot_id: Some("bot-1".to_owned()),
            ownership_epoch: Some(1),
            bot_display_name: Some("Jarvis".to_owned()),
            bot_avatar_ref: Some(r#"{"icon":"robot-v1-cat-0-1-0-0","color":"teal"}"#.to_owned()),
        };
        let auth_val = serde_json::to_value(&auth_req).expect("serialize auth_req");
        assert_eq!(auth_val["action"], json!("authorize"));
        assert_eq!(
            auth_val["botAvatarRef"],
            json!(r#"{"icon":"robot-v1-cat-0-1-0-0","color":"teal"}"#)
        );
        assert_eq!(
            serde_json::from_value::<SeatAuthorizationRequest>(auth_val).expect("decode auth_req"),
            auth_req
        );

        let post_req = PostProjectMessageRequest {
            client_request_id: "c-1".to_owned(),
            content: "hello".to_owned(),
            mentions: None,
        };
        let post_val = serde_json::to_value(&post_req).expect("serialize post_req");
        assert!(post_val.get("mentions").is_none());
        assert_eq!(
            serde_json::from_value::<PostProjectMessageRequest>(post_val).expect("decode post_req"),
            post_req
        );

        let assign_req = AssignProjectTaskRequest {
            idempotency_key: "idem-1".to_owned(),
            target_seat_id: None,
            target_handle: Some("Friday-Bob".to_owned()),
            title: "Build API".to_owned(),
            instructions: "Implement endpoints".to_owned(),
            risk_level: Some("low".to_owned()),
            acceptance_criteria: vec!["Tests pass".to_owned()],
        };
        let assign_val = serde_json::to_value(&assign_req).expect("serialize assign_req");
        assert_eq!(assign_val["targetHandle"], json!("Friday-Bob"));
        assert_eq!(
            serde_json::from_value::<AssignProjectTaskRequest>(assign_val)
                .expect("decode assign_req"),
            assign_req
        );

        let submit_req = SubmitProjectDeliverableRequest {
            idempotency_key: "idem-2".to_owned(),
            summary: "Completed endpoints".to_owned(),
            evidence_refs: vec![ProjectEvidenceRef {
                evidence_id: "ev-1".to_owned(),
                title: "CI log".to_owned(),
                summary: "All tests green".to_owned(),
                content_hash: Some("sha256:abc".to_owned()),
                source_type: "test_report".to_owned(),
            }],
        };
        let submit_val = serde_json::to_value(&submit_req).expect("serialize submit_req");
        assert_eq!(
            serde_json::from_value::<SubmitProjectDeliverableRequest>(submit_val)
                .expect("decode submit_req"),
            submit_req
        );

        let review_req = ReviewProjectDeliverableRequest {
            decision: ProjectDeliverableReviewDecision::Rework,
            comment: Some("Add edge case test".to_owned()),
            expected_lock_version: Some(2),
        };
        let review_val = serde_json::to_value(&review_req).expect("serialize review_req");
        assert_eq!(review_val["decision"], json!("rework"));
        assert_eq!(
            serde_json::from_value::<ReviewProjectDeliverableRequest>(review_val)
                .expect("decode review_req"),
            review_req
        );

        let report_req = ReportPrimaryBotRequest {
            primary_bot_id: "bot-2".to_owned(),
            ownership_epoch: 3,
            bot_display_name: Some("Nova".to_owned()),
        };
        let report_val = serde_json::to_value(&report_req).expect("serialize report_req");
        assert_eq!(
            serde_json::from_value::<ReportPrimaryBotRequest>(report_val)
                .expect("decode report_req"),
            report_req
        );
    }

    #[test]
    fn project_knowledge_dtos_camel_case_round_trip() {
        for (kind, wire) in [
            (ProjectKnowledgeSourceKind::Upload, "UPLOAD"),
            (ProjectKnowledgeSourceKind::Delivery, "DELIVERY"),
        ] {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(ProjectKnowledgeSourceKind::parse(wire), Some(kind));
            assert_eq!(
                ProjectKnowledgeSourceKind::parse(&wire.to_ascii_lowercase()),
                Some(kind)
            );
        }
        assert_eq!(ProjectKnowledgeSourceKind::parse("OTHER"), None);

        let item = ProjectKnowledgeItemView {
            item_id: "item-1".to_owned(),
            project_id: "proj-1".to_owned(),
            file_name: "architecture.md".to_owned(),
            mime_type: "text/markdown".to_owned(),
            size_bytes: 2048,
            sha256: "deadbeef".to_owned(),
            uploaded_by: Some(ProjectKnowledgeUploader {
                member_id: "mem-1".to_owned(),
                display_name: "Alice".to_owned(),
            }),
            source_kind: ProjectKnowledgeSourceKind::Delivery,
            source_delivery_id: Some("dlv-1".to_owned()),
            can_delete: true,
            created_at: "2026-12-31T10:00:00Z".to_owned(),
            updated_at: "2026-12-31T10:05:00Z".to_owned(),
        };
        let list = ProjectKnowledgeListResult {
            items: vec![item],
            next_cursor: Some("cursor-2".to_owned()),
            storage: ProjectKnowledgeStorageInfo {
                name: Some("S3 Primary".to_owned()),
                configured: true,
            },
        };
        let list_val = serde_json::to_value(&list).expect("serialize knowledge list");
        assert_eq!(list_val["nextCursor"], json!("cursor-2"));
        assert_eq!(list_val["storage"]["name"], json!("S3 Primary"));
        assert_eq!(list_val["storage"]["configured"], json!(true));
        assert_eq!(list_val["items"][0]["itemId"], json!("item-1"));
        assert_eq!(list_val["items"][0]["fileName"], json!("architecture.md"));
        assert_eq!(list_val["items"][0]["sizeBytes"], json!(2048));
        assert_eq!(list_val["items"][0]["sourceKind"], json!("DELIVERY"));
        assert_eq!(list_val["items"][0]["sourceDeliveryId"], json!("dlv-1"));
        assert_eq!(list_val["items"][0]["canDelete"], json!(true));
        assert_eq!(
            list_val["items"][0]["uploadedBy"],
            json!({ "memberId": "mem-1", "displayName": "Alice" })
        );
        assert_eq!(
            serde_json::from_value::<ProjectKnowledgeListResult>(list_val)
                .expect("deserialize knowledge list"),
            list
        );

        let system_item: ProjectKnowledgeItemView = serde_json::from_value(json!({
            "itemId": "item-2",
            "projectId": "proj-1",
            "fileName": "notes.txt",
            "mimeType": "text/plain",
            "sizeBytes": 12,
            "sha256": "abc123",
            "uploadedBy": null,
            "sourceKind": "UPLOAD",
            "canDelete": false,
            "createdAt": "2026-12-31T10:00:00Z",
            "updatedAt": "2026-12-31T10:00:00Z"
        }))
        .expect("deserialize null uploader item");
        assert!(system_item.uploaded_by.is_none());
        assert_eq!(system_item.source_kind, ProjectKnowledgeSourceKind::Upload);
        let serialized_null = serde_json::to_value(&system_item).expect("re-serialize null item");
        assert_eq!(serialized_null["uploadedBy"], Value::Null);

        let text = ProjectKnowledgeTextContent {
            item_id: "item-1".to_owned(),
            file_name: "architecture.md".to_owned(),
            mime_type: "text/markdown".to_owned(),
            size_bytes: 90_000,
            content: "# Heading\nBody".to_owned(),
            truncated: true,
        };
        let text_val = serde_json::to_value(&text).expect("serialize text content");
        assert_eq!(text_val["itemId"], json!("item-1"));
        assert_eq!(text_val["sizeBytes"], json!(90_000));
        assert_eq!(text_val["truncated"], json!(true));
        assert_eq!(
            serde_json::from_value::<ProjectKnowledgeTextContent>(text_val)
                .expect("deserialize text content"),
            text
        );

        let ev = ProjectKnowledgeChangedEvent {
            project_id: "proj-1".to_owned(),
            item_id: "item-1".to_owned(),
            action: ProjectKnowledgeChangeAction::Added,
        };
        let ev_val = serde_json::to_value(&ev).expect("serialize knowledge changed");
        assert_eq!(
            ev_val,
            json!({ "projectId": "proj-1", "itemId": "item-1", "action": "added" })
        );
        assert_eq!(
            serde_json::from_value::<ProjectKnowledgeChangedEvent>(ev_val)
                .expect("deserialize knowledge changed"),
            ev
        );
    }

    #[test]
    fn project_schedule_dtos_camel_case_round_trip() {
        for (kind, wire) in [
            (ProjectScheduleKind::Cron, "cron"),
            (ProjectScheduleKind::Interval, "interval"),
        ] {
            assert_eq!(kind.as_str(), wire);
            assert_eq!(ProjectScheduleKind::parse(wire), Some(kind));
        }
        for (status, wire) in [
            (ProjectScheduleStatus::Enabled, "enabled"),
            (ProjectScheduleStatus::Disabled, "disabled"),
            (ProjectScheduleStatus::Paused, "paused"),
        ] {
            assert_eq!(status.as_str(), wire);
            assert_eq!(ProjectScheduleStatus::parse(wire), Some(status));
        }
        for (run_status, wire) in [
            (ProjectScheduleRunStatus::Succeeded, "succeeded"),
            (ProjectScheduleRunStatus::Failed, "failed"),
            (
                ProjectScheduleRunStatus::SkippedUnauthorized,
                "skipped_unauthorized",
            ),
            (ProjectScheduleRunStatus::SkippedPaused, "skipped_paused"),
        ] {
            assert_eq!(run_status.as_str(), wire);
            assert_eq!(ProjectScheduleRunStatus::parse(wire), Some(run_status));
        }

        let view = ProjectScheduleView {
            schedule_id: "sched-1".to_owned(),
            project_id: "proj-1".to_owned(),
            seat_id: "seat-1".to_owned(),
            routine_ref: "rt-1".to_owned(),
            bot_display_name: Some("Jarvis".to_owned()),
            owner_member_id: "mem-1".to_owned(),
            owner_display_name: Some("Alice".to_owned()),
            owned_by_me: true,
            name: "Daily standup".to_owned(),
            prompt_summary: "Summarize project progress".to_owned(),
            schedule_kind: ProjectScheduleKind::Cron,
            cron_expression: Some("0 9 * * 1-5".to_owned()),
            interval_seconds: None,
            timezone: Some("Asia/Shanghai".to_owned()),
            status: ProjectScheduleStatus::Enabled,
            next_run_at: Some("2027-01-01T01:00:00Z".to_owned()),
            last_run_at: Some("2026-12-31T01:00:00Z".to_owned()),
            last_run_status: Some(ProjectScheduleRunStatus::Succeeded),
            updated_at: "2026-12-31T01:05:00Z".to_owned(),
        };
        let list = ProjectScheduleListResult {
            schedules: vec![view],
        };
        let list_val = serde_json::to_value(&list).expect("serialize schedule list");
        assert_eq!(list_val["schedules"][0]["scheduleId"], json!("sched-1"));
        assert_eq!(list_val["schedules"][0]["routineRef"], json!("rt-1"));
        assert_eq!(list_val["schedules"][0]["ownedByMe"], json!(true));
        assert_eq!(list_val["schedules"][0]["scheduleKind"], json!("cron"));
        assert_eq!(
            list_val["schedules"][0]["cronExpression"],
            json!("0 9 * * 1-5")
        );
        assert_eq!(list_val["schedules"][0]["status"], json!("enabled"));
        assert_eq!(
            list_val["schedules"][0]["lastRunStatus"],
            json!("succeeded")
        );
        assert_eq!(
            serde_json::from_value::<ProjectScheduleListResult>(list_val)
                .expect("deserialize schedule list"),
            list
        );

        let upsert = ProjectScheduleUpsert {
            seat_id: "seat-1".to_owned(),
            name: "Hourly check".to_owned(),
            prompt_summary: "Check open tasks".to_owned(),
            schedule_kind: ProjectScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(3600),
            timezone: Some("UTC".to_owned()),
            enabled: true,
            next_run_at: Some("2026-12-31T12:00:00Z".to_owned()),
        };
        let upsert_val = serde_json::to_value(&upsert).expect("serialize upsert");
        assert_eq!(upsert_val["seatId"], json!("seat-1"));
        assert_eq!(upsert_val["scheduleKind"], json!("interval"));
        assert_eq!(upsert_val["intervalSeconds"], json!(3600));
        assert_eq!(upsert_val["enabled"], json!(true));
        assert!(upsert_val.get("status").is_none());
        assert!(upsert_val.get("cronExpression").is_none());
        assert_eq!(
            serde_json::from_value::<ProjectScheduleUpsert>(upsert_val)
                .expect("deserialize upsert"),
            upsert
        );

        let report = ProjectScheduleRunReport {
            seat_id: "seat-1".to_owned(),
            status: ProjectScheduleRunStatus::SkippedUnauthorized,
            ran_at: Some("2026-12-31T12:00:00Z".to_owned()),
            next_run_at: Some("2026-12-31T13:00:00Z".to_owned()),
        };
        let report_val = serde_json::to_value(&report).expect("serialize run report");
        assert_eq!(report_val["seatId"], json!("seat-1"));
        assert_eq!(report_val["status"], json!("skipped_unauthorized"));
        assert!(report_val.get("errorSummary").is_none());
        assert_eq!(
            serde_json::from_value::<ProjectScheduleRunReport>(report_val)
                .expect("deserialize run report"),
            report
        );

        let ev = ProjectScheduleChangedEvent {
            project_id: "proj-1".to_owned(),
            seat_id: "seat-1".to_owned(),
            routine_ref: "rt-1".to_owned(),
            action: ProjectScheduleChangeAction::Paused,
        };
        let ev_val = serde_json::to_value(&ev).expect("serialize schedule changed");
        assert_eq!(
            ev_val,
            json!({
                "projectId": "proj-1",
                "seatId": "seat-1",
                "routineRef": "rt-1",
                "action": "paused"
            })
        );
        assert_eq!(
            serde_json::from_value::<ProjectScheduleChangedEvent>(ev_val)
                .expect("deserialize schedule changed"),
            ev
        );
    }

    #[test]
    fn json_schemas_generate_without_error() {
        let _ = schemars::schema_for!(ProjectSeatStatus);
        let _ = schemars::schema_for!(ProjectSeat);
        let _ = schemars::schema_for!(ProjectSummary);
        let _ = schemars::schema_for!(ProjectMessage);
        let _ = schemars::schema_for!(MentionTarget);
        let _ = schemars::schema_for!(SeatAuthorizationRequest);
        let _ = schemars::schema_for!(PostProjectMessageRequest);
        let _ = schemars::schema_for!(AssignProjectTaskRequest);
        let _ = schemars::schema_for!(SubmitProjectDeliverableRequest);
        let _ = schemars::schema_for!(ReviewProjectDeliverableRequest);
        let _ = schemars::schema_for!(ReportPrimaryBotRequest);
        let _ = schemars::schema_for!(ProjectKnowledgeItemView);
        let _ = schemars::schema_for!(ProjectKnowledgeListResult);
        let _ = schemars::schema_for!(ProjectKnowledgeTextContent);
        let _ = schemars::schema_for!(ProjectKnowledgeChangedEvent);
        let _ = schemars::schema_for!(ProjectScheduleView);
        let _ = schemars::schema_for!(ProjectScheduleListResult);
        let _ = schemars::schema_for!(ProjectScheduleUpsert);
        let _ = schemars::schema_for!(ProjectScheduleRunReport);
        let _ = schemars::schema_for!(ProjectScheduleChangedEvent);
    }
}
