//! Canonical Spec 006 error constructors aligned 1:1 with `docs/api-and-state-machines.md` §4.

use serde_json::Value;

use crate::error::CoreError;

/// Convenience constructors for all Spec 006 Outcome and Library domain errors.
pub struct OutcomeErrors;

impl OutcomeErrors {
    // 400 Bad Request
    pub fn invalid_request(msg: impl Into<String>) -> CoreError {
        CoreError::validation("invalid_request", msg)
    }

    pub fn invalid_outcome_query(msg: impl Into<String>) -> CoreError {
        CoreError::validation("invalid_outcome_query", msg)
    }

    pub fn invalid_outcome_inbox_query(msg: impl Into<String>) -> CoreError {
        CoreError::validation("invalid_outcome_inbox_query", msg)
    }

    pub fn invalid_outcome_kind(msg: impl Into<String>) -> CoreError {
        CoreError::validation("invalid_outcome_kind", msg)
    }

    pub fn outcome_bot_required(msg: impl Into<String>) -> CoreError {
        CoreError::validation("outcome_bot_required", msg)
    }

    pub fn planning_input_too_large(msg: impl Into<String>) -> CoreError {
        CoreError::validation("planning_input_too_large", msg)
    }

    pub fn contract_title_required(msg: impl Into<String>) -> CoreError {
        CoreError::validation("contract_title_required", msg)
    }

    pub fn plan_cycle(msg: impl Into<String>) -> CoreError {
        CoreError::validation("plan_cycle", msg)
    }

    pub fn plan_uncovered_criteria(msg: impl Into<String>, details: Value) -> CoreError {
        CoreError::validation("plan_uncovered_criteria", msg).with_details(details)
    }

    pub fn prereview_incomplete(msg: impl Into<String>) -> CoreError {
        CoreError::validation("prereview_incomplete", msg)
    }

    pub fn review_not_rejectable(msg: impl Into<String>) -> CoreError {
        CoreError::validation("review_not_rejectable", msg)
    }

    pub fn invalid_schedule(msg: impl Into<String>) -> CoreError {
        CoreError::validation("invalid_schedule", msg)
    }

    pub fn output_not_a_file(msg: impl Into<String>) -> CoreError {
        CoreError::validation("output_not_a_file", msg)
    }

    // 403 Forbidden
    pub fn outcome_acceptance_forbidden(msg: impl Into<String>) -> CoreError {
        CoreError::forbidden("outcome_acceptance_forbidden", msg)
    }

    pub fn outcome_thread_tool_forbidden(msg: impl Into<String>) -> CoreError {
        CoreError::forbidden("outcome_thread_tool_forbidden", msg)
    }

    pub fn readonly_mcp_tool_required(msg: impl Into<String>) -> CoreError {
        CoreError::forbidden("readonly_mcp_tool_required", msg)
    }

    pub fn readonly_action_forbidden(msg: impl Into<String>) -> CoreError {
        CoreError::forbidden("readonly_action_forbidden", msg)
    }

    pub fn todo_authorization_required(msg: impl Into<String>) -> CoreError {
        CoreError::forbidden("todo_authorization_required", msg)
    }

    // 404 Not Found
    pub fn outcome_not_found() -> CoreError {
        CoreError::not_found("outcome_not_found", "Outcome not found")
    }

    pub fn contract_revision_not_found() -> CoreError {
        CoreError::not_found("contract_revision_not_found", "Contract revision not found")
    }

    pub fn work_item_not_found() -> CoreError {
        CoreError::not_found("work_item_not_found", "Work item not found")
    }

    pub fn decision_not_found() -> CoreError {
        CoreError::not_found("decision_not_found", "Decision not found")
    }

    pub fn receipt_asset_not_found(sha256: &str) -> CoreError {
        CoreError::not_found(
            "receipt_asset_not_found",
            format!("Referenced receipt asset '{sha256}' was not found"),
        )
    }

    pub fn library_entry_not_found() -> CoreError {
        CoreError::not_found("library_entry_not_found", "Library entry not found")
    }

    pub fn output_not_found() -> CoreError {
        CoreError::not_found("output_not_found", "Outcome output not found")
    }

    // 409 Conflict
    pub fn planning_conflict(msg: impl Into<String>, details: Value) -> CoreError {
        CoreError::conflict("planning_conflict", msg).with_details(details)
    }

    pub fn superseded_revision(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("superseded_revision", msg)
    }

    pub fn contract_revision_conflict(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("contract_revision_conflict", msg)
    }

    pub fn contract_revision_not_approved(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("contract_revision_not_approved", msg)
    }

    pub fn invalid_outcome_transition(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("invalid_outcome_transition", msg)
    }

    pub fn contract_unchanged() -> CoreError {
        CoreError::conflict(
            "contract_unchanged",
            "Contract revision content is identical to the current revision",
        )
    }

    pub fn idempotency_conflict() -> CoreError {
        CoreError::conflict(
            "idempotency_conflict",
            "clientRequestId was already used with a different request payload",
        )
    }

    pub fn request_in_progress() -> CoreError {
        CoreError::conflict(
            "request_in_progress",
            "An identical request with this clientRequestId is currently in progress",
        )
    }

    pub fn rework_not_allowed(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("rework_not_allowed", msg)
    }

    pub fn review_revision_conflict(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("review_revision_conflict", msg)
    }

    pub fn plan_revision_conflict(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("plan_revision_conflict", msg)
    }

    pub fn plan_task_locked(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("plan_task_locked", msg)
    }

    pub fn outcome_terminal(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("outcome_terminal", msg)
    }

    pub fn prereview_stale(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("prereview_stale", msg)
    }

    pub fn review_reject_exhausted(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("review_reject_exhausted", msg)
    }

    pub fn defer_limit_reached(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("defer_limit_reached", msg)
    }

    pub fn schedule_not_editable(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("schedule_not_editable", msg)
    }

    pub fn outcome_revision_conflict(expected: i32, actual: i32) -> CoreError {
        CoreError::conflict(
            "outcome_revision_conflict",
            format!("Expected outcome revision {expected}, but current revision is {actual}"),
        )
        .with_details(serde_json::json!({
            "expectedRevision": expected,
            "currentRevision": actual,
        }))
    }

    pub fn outcome_conversion_invalid(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("outcome_conversion_invalid", msg)
    }

    pub fn human_work_item_not_active(msg: impl Into<String>) -> CoreError {
        CoreError::conflict("human_work_item_not_active", msg)
    }

    pub fn library_entry_trashed() -> CoreError {
        CoreError::conflict(
            "library_entry_trashed",
            "Cannot modify tags or pin a trashed library entry",
        )
    }

    pub fn library_entry_archived() -> CoreError {
        CoreError::conflict(
            "library_entry_archived",
            "Archived library entries can only be downloaded or forwarded to another bot",
        )
    }

    pub fn library_materialize_not_allowed() -> CoreError {
        CoreError::conflict(
            "library_materialize_not_allowed",
            "Only outcome_output library entries can be materialized",
        )
    }

    pub fn library_delete_not_allowed() -> CoreError {
        CoreError::conflict(
            "library_delete_not_allowed",
            "Only trashed direct_upload library entries may be permanently deleted",
        )
    }

    pub fn library_system_link_locked() -> CoreError {
        CoreError::conflict(
            "library_system_link_locked",
            "System-generated outcome links cannot be manually removed",
        )
    }

    // 422 Unprocessable Entity
    pub fn evidence_missing(criterion_id: uuid::Uuid, msg: impl Into<String>) -> CoreError {
        CoreError::unprocessable("evidence_missing", msg)
            .with_details(serde_json::json!({ "criterionId": criterion_id }))
    }

    pub fn review_incomplete(msg: impl Into<String>, details: Value) -> CoreError {
        CoreError::unprocessable("review_incomplete", msg).with_details(details)
    }

    pub fn human_evidence_missing(missing: Vec<String>) -> CoreError {
        CoreError::unprocessable(
            "human_evidence_missing",
            "Required evidence items are missing from the human receipt",
        )
        .with_details(serde_json::json!({ "missingRequirements": missing }))
    }

    // 503 Service Unavailable
    pub fn outcome_dispatch_disabled() -> CoreError {
        CoreError::unavailable(
            "outcome_dispatch_disabled",
            "Outcome planning and execution dispatch is currently disabled",
        )
    }

    pub fn outcome_runtime_unavailable(msg: impl Into<String>) -> CoreError {
        CoreError::unavailable("outcome_runtime_unavailable", msg)
    }
}
