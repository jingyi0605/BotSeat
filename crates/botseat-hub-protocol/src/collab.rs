//! Cross-employee collaboration & bidirectional delegation lifecycle event wire types (`FP-079`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical inbound collaboration event types pushed by Hub to
/// `POST /api/internal/enterprise/collab/events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum InboundCollabEventType {
    /// New delegation arrived at recipient instance.
    DelegationReceived,
    /// Recipient accepted (or accepted with narrowed scope) an outbound delegation.
    DelegationAccepted,
    /// Recipient rejected/declined an outbound delegation.
    DelegationRejected,
    /// Recipient reported progress on an outbound delegation.
    DelegationProgress,
    /// Enterprise policy paused an active delegation.
    DelegationPausedPolicy,
    /// Recipient submitted delivery for an outbound delegation.
    DelegationDelivered,
    /// Initiator verified and accepted the delivery.
    DelegationVerifiedAccepted,
    /// Initiator requested rework on the delivery.
    DelegationReworkRequested,
    /// Initiator cancelled the delegation.
    DelegationCancelled,
    /// Hub/admin revoked and aborted the delegation.
    DelegationRevokedAborted,
    /// Recipient forwarded the delegation downstream.
    DelegationForwarded,
    /// New message posted in a project space group chat (`Hub Spec 014`).
    ProjectMessagePosted,
    /// Task or delivery card status updated in a project space group chat (`Hub Spec 014`).
    ProjectCardUpdated,
    /// Project seat added, authorized, revoked, transferred, or removed (`Hub Spec 014`).
    ProjectSeatChanged,
    /// Project space lifecycle state changed (`Hub Spec 014`).
    ProjectStateChanged,
    /// Project space knowledge base item added or deleted (`Hub Spec 015`).
    ProjectKnowledgeChanged,
    /// Project space registered schedule upserted, deleted, or paused (`Hub Spec 015`).
    ProjectScheduleChanged,
}

impl InboundCollabEventType {
    /// Parse canonical wire event type string (supporting clean aliases for Hub interoperability).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "delegation.received" => Some(Self::DelegationReceived),
            "delegation.accepted" | "delegation.narrowed" => Some(Self::DelegationAccepted),
            "delegation.rejected" | "delegation.declined" => Some(Self::DelegationRejected),
            "delegation.progress" | "delegation.in_progress" => Some(Self::DelegationProgress),
            "delegation.paused_policy" => Some(Self::DelegationPausedPolicy),
            "delegation.delivered" => Some(Self::DelegationDelivered),
            "delegation.verified_accepted" | "delegation.completed" => {
                Some(Self::DelegationVerifiedAccepted)
            }
            "delegation.rework_requested" | "delegation.rework" => {
                Some(Self::DelegationReworkRequested)
            }
            "delegation.cancelled" => Some(Self::DelegationCancelled),
            "delegation.revoked" | "delegation.revoked_aborted" => {
                Some(Self::DelegationRevokedAborted)
            }
            "delegation.forwarded" => Some(Self::DelegationForwarded),
            "project.message_posted" => Some(Self::ProjectMessagePosted),
            "project.card_updated" => Some(Self::ProjectCardUpdated),
            "project.seat_changed" => Some(Self::ProjectSeatChanged),
            "project.state_changed" => Some(Self::ProjectStateChanged),
            "project.knowledge_changed" => Some(Self::ProjectKnowledgeChanged),
            "project.schedule_changed" => Some(Self::ProjectScheduleChanged),
            _ => None,
        }
    }

    /// Canonical wire string representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DelegationReceived => "delegation.received",
            Self::DelegationAccepted => "delegation.accepted",
            Self::DelegationRejected => "delegation.rejected",
            Self::DelegationProgress => "delegation.progress",
            Self::DelegationPausedPolicy => "delegation.paused_policy",
            Self::DelegationDelivered => "delegation.delivered",
            Self::DelegationVerifiedAccepted => "delegation.verified_accepted",
            Self::DelegationReworkRequested => "delegation.rework_requested",
            Self::DelegationCancelled => "delegation.cancelled",
            Self::DelegationRevokedAborted => "delegation.revoked_aborted",
            Self::DelegationForwarded => "delegation.forwarded",
            Self::ProjectMessagePosted => "project.message_posted",
            Self::ProjectCardUpdated => "project.card_updated",
            Self::ProjectSeatChanged => "project.seat_changed",
            Self::ProjectStateChanged => "project.state_changed",
            Self::ProjectKnowledgeChanged => "project.knowledge_changed",
            Self::ProjectScheduleChanged => "project.schedule_changed",
        }
    }

    /// Returns `true` for project space events (`Hub Spec 014`, `Hub Spec 015`).
    pub const fn is_project_event(&self) -> bool {
        matches!(
            self,
            Self::ProjectMessagePosted
                | Self::ProjectCardUpdated
                | Self::ProjectSeatChanged
                | Self::ProjectStateChanged
                | Self::ProjectKnowledgeChanged
                | Self::ProjectScheduleChanged
        )
    }

    /// Target local `enterprise_delegations.status` value for lifecycle update events.
    /// Returns `None` for creation (`delegation.received`), metadata-only (`delegation.forwarded`),
    /// and project space (`project.*`) events.
    pub const fn target_delegation_status(&self) -> Option<&'static str> {
        match self {
            Self::DelegationReceived
            | Self::DelegationForwarded
            | Self::ProjectMessagePosted
            | Self::ProjectCardUpdated
            | Self::ProjectSeatChanged
            | Self::ProjectStateChanged
            | Self::ProjectKnowledgeChanged
            | Self::ProjectScheduleChanged => None,
            Self::DelegationAccepted => Some("accepted"),
            Self::DelegationRejected => Some("rejected"),
            Self::DelegationProgress => Some("in_progress"),
            Self::DelegationPausedPolicy => Some("paused_policy"),
            Self::DelegationDelivered => Some("delivered"),
            Self::DelegationVerifiedAccepted => Some("verified_accepted"),
            Self::DelegationReworkRequested => Some("rework_requested"),
            Self::DelegationCancelled => Some("cancelled"),
            Self::DelegationRevokedAborted => Some("revoked_aborted"),
        }
    }
}

/// Single inbound collaboration event pushed by Hub to an employee instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundHubCollabEvent {
    pub hub_event_id: String,
    pub event_type: String,
    #[serde(default)]
    pub hub_delegation_id: Option<String>,
    #[serde(default)]
    pub hub_channel_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
}

/// Batch or single-event envelope accepted by `POST /api/internal/enterprise/collab/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundCollabEventsBatch {
    #[serde(default)]
    pub events: Vec<InboundHubCollabEvent>,
    #[serde(flatten)]
    pub single: Option<InboundHubCollabEvent>,
}

/// Revocation instruction pushed by Hub to `POST /api/internal/enterprise/collab/revocations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboundRevocationRequest {
    pub revocation_id: String,
    /// `"member.revoked"` | `"project.member_removed"` | `"member.offboarded"` | `"delegation.revoked"`
    pub revocation_type: String,
    #[serde(default)]
    pub target_user_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub hub_delegation_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Acknowledgment sent by employee instance to Hub `POST /api/v1/collab/revocations/abort-ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RevocationAbortAckRequest {
    pub revocation_id: String,
    pub enterprise_id: String,
    pub aborted_delegation_ids: Vec<String>,
    pub acknowledged_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_outbound_callback_events_and_aliases() {
        assert_eq!(
            InboundCollabEventType::parse("delegation.delivered")
                .and_then(|e| e.target_delegation_status()),
            Some("delivered")
        );
        assert_eq!(
            InboundCollabEventType::parse("delegation.declined")
                .and_then(|e| e.target_delegation_status()),
            Some("rejected")
        );
        assert_eq!(
            InboundCollabEventType::parse("delegation.completed")
                .and_then(|e| e.target_delegation_status()),
            Some("verified_accepted")
        );
        assert_eq!(
            InboundCollabEventType::parse("delegation.rework")
                .and_then(|e| e.target_delegation_status()),
            Some("rework_requested")
        );
        assert_eq!(
            InboundCollabEventType::parse("delegation.narrowed")
                .and_then(|e| e.target_delegation_status()),
            Some("accepted")
        );
    }

    #[test]
    fn parses_project_space_events_and_wire_strings() {
        let cases = [
            (
                InboundCollabEventType::ProjectMessagePosted,
                "project.message_posted",
            ),
            (
                InboundCollabEventType::ProjectCardUpdated,
                "project.card_updated",
            ),
            (
                InboundCollabEventType::ProjectSeatChanged,
                "project.seat_changed",
            ),
            (
                InboundCollabEventType::ProjectStateChanged,
                "project.state_changed",
            ),
            (
                InboundCollabEventType::ProjectKnowledgeChanged,
                "project.knowledge_changed",
            ),
            (
                InboundCollabEventType::ProjectScheduleChanged,
                "project.schedule_changed",
            ),
        ];
        for (variant, wire) in cases {
            assert_eq!(variant.as_str(), wire);
            assert_eq!(InboundCollabEventType::parse(wire), Some(variant));
            assert_eq!(
                InboundCollabEventType::parse(&format!("  {}  ", wire.to_ascii_uppercase())),
                Some(variant)
            );
            assert!(variant.is_project_event());
            assert_eq!(variant.target_delegation_status(), None);
        }
        assert!(!InboundCollabEventType::DelegationReceived.is_project_event());
        assert_eq!(InboundCollabEventType::parse("project.unknown"), None);
    }
}

/// Addressed wake-ups contain references only. Fetch the scoped content at execution time.
pub const PROJECT_STOPPED: &str = "project.stopped";
pub const PROJECT_MENTION: &str = "project.mentioned";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectMention {
    #[serde(default)]
    pub from_owner: bool,
    pub sender_seat_id: Option<String>,
    pub project_id: String,
    pub seat_id: String,
    pub bot_id: String,
    pub ownership_epoch: i32,
    pub message_id: String,
    pub version: i64,
}
