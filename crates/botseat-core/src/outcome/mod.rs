//! Pure, zero-IO Outcome domain engine (`FP-038` .. `FP-043`).

pub mod errors;
pub mod evidence;
pub mod kinds;
pub mod plan;
pub mod status;

pub use errors::OutcomeErrors;
pub use evidence::{
    CriterionAcceptanceRecord, FrozenDecisionOption, PrereviewCriterionSuggestion, PrereviewReport,
    SanitizedDecisionOptions, VALID_DECISION_REASON_CODES, VALID_RESOLUTION_EFFECTS,
    required_criteria_satisfied, sanitize_and_freeze_decision_options,
    validate_criterion_review_submission, validate_prereview_report,
    validate_task_review_rejection,
};
pub use kinds::{
    CreateOutcomeValidation, MAX_NOTE_MEMORY_SUMMARY_CHARS, OutcomeAction, OutcomeActionTransition,
    build_note_memory_summary, evaluate_outcome_action, initial_status_for_kind,
    is_terminal_status, truncate_chars, valid_statuses_for_kind, validate_convert_outcome,
    validate_create_outcome,
};
pub use plan::{
    ContractBoundaries, ContractConflict, ContractCriterionInput, ContractDraft, DeferPolicy,
    ExistingWorkItemLockInfo, MAX_ESTIMATE_MINUTES, MAX_PLAN_TASKS, PlanTask, WorkItemNature,
    compute_contract_hash, detect_contract_conflicts, resolve_outcome_turn_model,
    validate_defer_work_item, validate_plan_dag, validate_post_approval_plan_update,
    validate_work_item_schedule_edit,
};
pub use status::{
    OutcomeThreadTurnMode, StandardOutcomeFacts, TurnAccessGuard, derive_standard_outcome_status,
    is_valid_persisted_work_item_status, is_work_item_satisfied, is_work_item_terminal,
    map_internal_outcome_to_public_goal_topic, standard_status_priority,
    validate_human_work_item_transition,
};
