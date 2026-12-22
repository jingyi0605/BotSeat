//! Standard Outcome 12-state priority derivation, dual-track work-item FSM,
//! `research_readonly` tool guard, and 24-topic internal `outcome.*` -> public `goal.*` mapping.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{ContractRevisionStatus, OutcomeThreadRole, WorkItemExecutorType};
use crate::error::CoreError;
use crate::event_topics;
use crate::outcome::errors::OutcomeErrors;

/// Fact snapshot used to derive the authoritative status of a `standard` Outcome.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StandardOutcomeFacts {
    pub is_cancelled: bool,
    pub is_accepted: bool,
    pub is_paused: bool,
    pub active_decisions: u32,
    pub unfinished_human_items: u32,
    pub total_work_items: u32,
    pub completed_work_items: u32,
    pub failed_work_items: u32,
    pub active_work_items: u32,
    pub has_active_replan: bool,
    pub has_active_planning_turn: bool,
    pub latest_contract_status: Option<ContractRevisionStatus>,
}

/// Derive the authoritative status for a `standard` Outcome using the strict 12-level priority order
/// defined in Spec 006 §4.2.1:
/// 1. `cancelled` -> 2. `accepted` -> 3. `paused` -> 4. `decision_pending` ->
/// 5. `human_action_pending` -> 6. `review_pending` -> 7. `failed` -> 8. `running` ->
/// 9. `approved` -> 10. `pending_approval` -> 11. `planning` -> 12. `draft`.
pub fn derive_standard_outcome_status(facts: &StandardOutcomeFacts) -> &'static str {
    if facts.is_cancelled {
        return "cancelled";
    }
    if facts.is_accepted {
        return "accepted";
    }
    if facts.is_paused {
        return "paused";
    }
    if facts.active_decisions > 0 {
        return "decision_pending";
    }
    if facts.unfinished_human_items > 0 {
        return "human_action_pending";
    }
    let all_items_terminal =
        facts.total_work_items > 0 && facts.active_work_items == 0 && facts.failed_work_items == 0;
    if all_items_terminal && facts.completed_work_items > 0 && !facts.has_active_replan {
        return "review_pending";
    }
    if facts.active_work_items == 0 && facts.failed_work_items > 0 && !facts.has_active_replan {
        return "failed";
    }
    if facts.active_work_items > 0 || facts.has_active_replan {
        return "running";
    }
    if facts.latest_contract_status == Some(ContractRevisionStatus::Approved) {
        return "approved";
    }
    if facts.latest_contract_status == Some(ContractRevisionStatus::PendingApproval) {
        return "pending_approval";
    }
    if facts.has_active_planning_turn {
        return "planning";
    }
    "draft"
}

/// Priority rank (1 = highest, 12 = lowest) of each standard Outcome status.
pub fn standard_status_priority(status: &str) -> u8 {
    match status {
        "cancelled" => 1,
        "accepted" => 2,
        "paused" => 3,
        "decision_pending" => 4,
        "human_action_pending" => 5,
        "review_pending" => 6,
        "failed" => 7,
        "running" => 8,
        "approved" => 9,
        "pending_approval" => 10,
        "planning" => 11,
        "draft" => 12,
        _ => 99,
    }
}

/// Whether a work-item status is persisted and valid for the given executor type.
/// Note: derived display states (`waiting_dependency`, `scheduled`, `deferred`, `missed_schedule`)
/// MUST NEVER be persisted as `outcome_work_items.status`.
pub fn is_valid_persisted_work_item_status(
    executor_type: WorkItemExecutorType,
    status: &str,
) -> bool {
    match executor_type {
        WorkItemExecutorType::Agent | WorkItemExecutorType::RemoteDelegation => matches!(
            status,
            "queued"
                | "running"
                | "waiting_decision"
                | "waiting_human"
                | "retry_pending"
                | "needs_review"
                | "completed"
                | "failed"
                | "cancelled"
        ),
        WorkItemExecutorType::Human => matches!(
            status,
            "pending"
                | "ready"
                | "in_progress"
                | "paused"
                | "submitted"
                | "review_pending"
                | "accepted"
                | "rejected"
                | "cancelled"
        ),
    }
}

/// Whether a persisted work item status is terminal.
pub fn is_work_item_terminal(executor_type: WorkItemExecutorType, status: &str) -> bool {
    match executor_type {
        WorkItemExecutorType::Agent | WorkItemExecutorType::RemoteDelegation => {
            matches!(status, "completed" | "failed" | "cancelled")
        }
        WorkItemExecutorType::Human => matches!(status, "accepted" | "cancelled"),
    }
}

/// Whether a persisted work item counts as successfully finished for dependency unblocking.
pub fn is_work_item_satisfied(status: &str) -> bool {
    matches!(status, "completed" | "accepted")
}

/// Validate Human work item state transition (`FP-041` §4.2.3).
pub fn validate_human_work_item_transition(current: &str, target: &str) -> Result<(), CoreError> {
    let ok = matches!(
        (current, target),
        ("pending" | "ready" | "paused" | "rejected", "in_progress")
            | ("in_progress", "paused")
            | ("in_progress" | "paused" | "ready" | "pending", "submitted")
            | ("submitted", "review_pending" | "accepted" | "rejected")
            | ("review_pending", "accepted" | "rejected")
            | (
                "pending"
                    | "ready"
                    | "in_progress"
                    | "paused"
                    | "submitted"
                    | "review_pending"
                    | "rejected",
                "cancelled"
            )
    );
    if !ok {
        return Err(OutcomeErrors::human_work_item_not_active(format!(
            "Human work item cannot transition from '{current}' to '{target}'"
        )));
    }
    Ok(())
}

/// Outcome thread planning/review turn mode (`docs/api-and-state-machines.md` §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeThreadTurnMode {
    Triage,
    Advice,
    ContractPlan,
    OwnerMessage,
    ReviewTask,
    Review,
}

/// Pure tool-access guard enforcing `research_readonly` dichotomy:
/// - ALLOWS internal planning/review state-writing tools strictly authorized by `(role, mode)`
/// - HARD-FORBIDS external side-effect tools (shell write, workspace write, non-readonly MCP,
///   `SendToUser`, direct contract approval, or model configuration mutation).
pub struct TurnAccessGuard;

impl TurnAccessGuard {
    /// Internal Outcome state tools allowed per `(role, mode)`.
    pub fn allowed_internal_tools(
        role: OutcomeThreadRole,
        mode: OutcomeThreadTurnMode,
        outcome_status: &str,
    ) -> &'static [&'static str] {
        match (role, mode) {
            (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::Triage) => &[
                "GetOutcome",
                "ListOutcomes",
                "SavePlanAdvice",
                "ClassifyOutcome",
            ],
            (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::Advice) => {
                &["GetOutcome", "ListOutcomes", "SavePlanAdvice"]
            }
            (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::ContractPlan) => &[
                "SaveOutcomeContract",
                "SavePlan",
                "CancelOutcome",
                "GetOutcome",
                "ListOutcomes",
                "SavePlanAdvice",
            ],
            (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::OwnerMessage) => {
                if outcome_status == "review_pending" {
                    &[
                        "SaveOutcomeContract",
                        "SavePlan",
                        "CancelOutcome",
                        "GetOutcome",
                        "ListOutcomes",
                        "SavePlanAdvice",
                        "AcceptOutcome",
                        "RequestOutcomeRework",
                    ]
                } else {
                    &[
                        "SaveOutcomeContract",
                        "SavePlan",
                        "CancelOutcome",
                        "GetOutcome",
                        "ListOutcomes",
                        "SavePlanAdvice",
                    ]
                }
            }
            (OutcomeThreadRole::Reviewer, OutcomeThreadTurnMode::ReviewTask) => {
                &["GetOutcome", "ReviewTaskResult"]
            }
            (OutcomeThreadRole::Reviewer, OutcomeThreadTurnMode::Review) => {
                &["GetOutcome", "SubmitPrereview"]
            }
            _ => &[],
        }
    }

    /// Check whether an Outcome thread turn (`research_readonly`) may invoke `tool_name`.
    pub fn check_tool_invocation(
        role: OutcomeThreadRole,
        mode: OutcomeThreadTurnMode,
        outcome_status: &str,
        tool_name: &str,
        is_readonly_mcp_or_knowledge: bool,
        is_external_side_effect: bool,
    ) -> Result<(), CoreError> {
        // Never allow any agent tool to directly approve contracts or send messages to users.
        if matches!(
            tool_name,
            "ApproveContract" | "ApproveOutcomeContract" | "SendToUser" | "ConfigureModel"
        ) {
            return Err(OutcomeErrors::outcome_thread_tool_forbidden(format!(
                "Tool '{tool_name}' is strictly forbidden in Outcome threads"
            )));
        }

        // Internal authorized planning/review tools are explicitly permitted under research_readonly.
        if Self::allowed_internal_tools(role, mode, outcome_status).contains(&tool_name) {
            return Ok(());
        }

        // External side-effect actions are hard-forbidden under research_readonly.
        if is_external_side_effect {
            return Err(OutcomeErrors::readonly_action_forbidden(format!(
                "External side-effect tool '{tool_name}' is forbidden in research_readonly mode"
            )));
        }

        if is_readonly_mcp_or_knowledge {
            return Ok(());
        }

        // Non-readonly MCP or unknown tool is rejected.
        if tool_name.starts_with("mcp:") || tool_name.starts_with("connector:") {
            return Err(OutcomeErrors::readonly_mcp_tool_required(format!(
                "Only read-only MCP tools are permitted in research_readonly mode (got '{tool_name}')"
            )));
        }

        Err(OutcomeErrors::outcome_thread_tool_forbidden(format!(
            "Tool '{tool_name}' is not permitted for role '{}' in mode '{mode:?}'",
            role.as_str()
        )))
    }
}

/// Deterministic projection mapping every internal `outcome.*` domain topic (24 topics)
/// to its public client-visible `goal.*` topic (Spec 006 `docs/api-and-state-machines.md` §3).
pub fn map_internal_outcome_to_public_goal_topic(internal_topic: &str) -> Option<&'static str> {
    match internal_topic {
        event_topics::OUTCOME_STATUS_CHANGED => Some(event_topics::GOAL_STATUS_CHANGED),
        event_topics::OUTCOME_PROGRESS_UPDATED
        | event_topics::OUTCOME_WORK_ITEM_CREATED
        | event_topics::OUTCOME_WORK_ITEM_UPDATED
        | event_topics::OUTCOME_OUTPUT_RECORDED => Some(event_topics::GOAL_PROGRESS_UPDATED),
        event_topics::OUTCOME_SCHEDULE_CHANGED | event_topics::OUTCOME_CALENDAR_SYNC_WRITE => {
            Some(event_topics::GOAL_SCHEDULE_CHANGED)
        }
        event_topics::OUTCOME_CREATED
        | event_topics::OUTCOME_CONTRACT_REVISION_CREATED
        | event_topics::OUTCOME_CONTRACT_REVISION_APPROVED
        | event_topics::OUTCOME_PLAN_SAVED
        | event_topics::OUTCOME_REPLAN_REQUESTED
        | event_topics::OUTCOME_TASK_REVIEW_DECIDED
        | event_topics::OUTCOME_REVIEW_REQUIRED
        | event_topics::OUTCOME_PREREVIEW_SUBMITTED
        | event_topics::OUTCOME_REVIEW_RECORDED
        | event_topics::OUTCOME_DECISION_REQUIRED
        | event_topics::OUTCOME_DECISION_RESOLVED
        | event_topics::OUTCOME_DECISION_CLOSED
        | event_topics::OUTCOME_HUMAN_ACTION_REQUIRED
        | event_topics::OUTCOME_HUMAN_RECEIPT_SUBMITTED
        | event_topics::OUTCOME_ACCEPTED
        | event_topics::OUTCOME_RECOVERED
        | event_topics::OUTCOME_OWNER_REASSIGNED => Some(event_topics::GOAL_UPDATED),
        _ => None,
    }
}
