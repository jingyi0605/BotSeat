//! Pure state machines for Outcome contract revisions and 5-tier credibility acceptance.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::{ContractRevisionStatus, EvidenceCredibility, ReviewResult, VerificationMethod};
use crate::error::CoreError;
use crate::ids::UserId;
use crate::space::OwnershipGuard;

/// Actor context performing an Outcome governance operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeActor {
    pub user_id: UserId,
    pub is_bot: bool,
    pub via_bot_handover_only: bool,
}

impl OutcomeActor {
    pub fn owner(user_id: impl Into<UserId>) -> Self {
        Self {
            user_id: user_id.into(),
            is_bot: false,
            via_bot_handover_only: false,
        }
    }
}

/// Pure state of a single Outcome contract revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContractRevisionState {
    pub outcome_owner_id: UserId,
    pub revision: i32,
    pub status: ContractRevisionStatus,
    pub approved_by: Option<UserId>,
    /// Incremented by schedule-only updates (`/due`, `/schedule`) without mutating contract revision.
    pub schedule_revision: i32,
}

impl ContractRevisionState {
    pub fn new_draft(outcome_owner_id: impl Into<UserId>, revision: i32) -> Self {
        Self {
            outcome_owner_id: outcome_owner_id.into(),
            revision,
            status: ContractRevisionStatus::Draft,
            approved_by: None,
            schedule_revision: 1,
        }
    }

    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            ContractRevisionStatus::Superseded | ContractRevisionStatus::Closed
        )
    }
}

/// Commands accepted by `ContractRevisionFsm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ContractRevisionEvent {
    SubmitForApproval,
    ReturnToDraft,
    Approve {
        actor: OutcomeActor,
    },
    Supersede,
    Close,
    /// Orthogonal schedule adjustment (`/due` or `/work-items/:wid/schedule`) that must not break contract freeze.
    UpdateSchedule {
        actor: OutcomeActor,
    },
}

/// Pure state machine governing Outcome contract revision lifecycle.
pub struct ContractRevisionFsm;

impl ContractRevisionFsm {
    pub fn transition(
        state: &ContractRevisionState,
        event: &ContractRevisionEvent,
    ) -> Result<ContractRevisionState, CoreError> {
        if state.is_terminal() {
            return Err(CoreError::conflict(
                "invalid_contract_transition",
                format!(
                    "Contract revision {} is in terminal state '{}'",
                    state.revision,
                    state.status.as_str()
                ),
            ));
        }

        let mut next = state.clone();
        match (state.status, event) {
            (ContractRevisionStatus::Draft, ContractRevisionEvent::SubmitForApproval) => {
                next.status = ContractRevisionStatus::PendingApproval;
                Ok(next)
            }
            (ContractRevisionStatus::PendingApproval, ContractRevisionEvent::ReturnToDraft) => {
                next.status = ContractRevisionStatus::Draft;
                Ok(next)
            }
            (ContractRevisionStatus::PendingApproval, ContractRevisionEvent::Approve { actor }) => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                next.status = ContractRevisionStatus::Approved;
                next.approved_by = Some(actor.user_id.clone());
                Ok(next)
            }
            (ContractRevisionStatus::Approved, ContractRevisionEvent::Supersede) => {
                next.status = ContractRevisionStatus::Superseded;
                Ok(next)
            }
            (
                ContractRevisionStatus::Draft
                | ContractRevisionStatus::PendingApproval
                | ContractRevisionStatus::Approved,
                ContractRevisionEvent::Close,
            ) => {
                next.status = ContractRevisionStatus::Closed;
                Ok(next)
            }
            (
                ContractRevisionStatus::Draft
                | ContractRevisionStatus::PendingApproval
                | ContractRevisionStatus::Approved,
                ContractRevisionEvent::UpdateSchedule { actor },
            ) => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                // Schedule adjustments are strictly orthogonal to contract status and revision number.
                next.schedule_revision = next.schedule_revision.saturating_add(1);
                Ok(next)
            }
            (current, _) => Err(CoreError::conflict(
                "invalid_contract_transition",
                format!(
                    "Transition is not permitted from contract revision status '{}'",
                    current.as_str()
                ),
            )),
        }
    }
}

/// Criterion specification plus its latest review and collected evidence tiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CriterionEvaluation {
    pub criterion_id: Uuid,
    pub required: bool,
    pub verification_method: VerificationMethod,
    pub review_result: Option<ReviewResult>,
    pub user_confirmed: bool,
    pub waived_by_approved_successor: bool,
    pub evidence_credibilities: Vec<EvidenceCredibility>,
}

/// Pure 5-tier credibility predicate: verifies whether a `PASS` review has sufficient support.
/// `agent_report` and `ai_prereview` alone NEVER satisfy a required `PASS` unless `human_review`
/// is explicitly confirmed by the owner (`user_confirmed == true`).
pub fn pass_is_supported(
    verification_method: VerificationMethod,
    credibilities: &[EvidenceCredibility],
    user_confirmed: bool,
) -> bool {
    if credibilities
        .iter()
        .any(EvidenceCredibility::can_independently_support_pass)
    {
        return true;
    }
    matches!(verification_method, VerificationMethod::HumanReview) && user_confirmed
}

/// Pure acceptance gate state for an Outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeAcceptanceStatus {
    InProgress,
    ReworkRequested,
    Accepted,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeAcceptanceState {
    pub outcome_owner_id: UserId,
    pub contract_revision: i32,
    pub contract_status: ContractRevisionStatus,
    pub acceptance_status: OutcomeAcceptanceStatus,
    pub unfinished_work_items: u32,
    pub unresolved_decisions: u32,
    pub unfinished_human_cards: u32,
    pub criteria: Vec<CriterionEvaluation>,
    pub rework_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum OutcomeAcceptanceEvent {
    Accept { actor: OutcomeActor },
    RequestRework { actor: OutcomeActor },
    Cancel { actor: OutcomeActor },
}

/// Pure state machine governing Outcome acceptance, credibility checks, and rework.
pub struct OutcomeAcceptanceFsm;

impl OutcomeAcceptanceFsm {
    pub fn transition(
        state: &OutcomeAcceptanceState,
        event: &OutcomeAcceptanceEvent,
    ) -> Result<OutcomeAcceptanceState, CoreError> {
        if matches!(
            state.acceptance_status,
            OutcomeAcceptanceStatus::Accepted | OutcomeAcceptanceStatus::Cancelled
        ) {
            return Err(CoreError::conflict(
                "invalid_outcome_transition",
                "Outcome is already in a terminal acceptance state",
            ));
        }

        let mut next = state.clone();
        match event {
            OutcomeAcceptanceEvent::Accept { actor } => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                if state.contract_status != ContractRevisionStatus::Approved {
                    return Err(CoreError::conflict(
                        "contract_revision_not_approved",
                        "Outcome cannot be accepted without an approved contract revision",
                    ));
                }
                if state.unfinished_work_items > 0
                    || state.unresolved_decisions > 0
                    || state.unfinished_human_cards > 0
                {
                    return Err(CoreError::conflict(
                        "outcome_has_blocking_work",
                        "Cannot accept Outcome while work items, decisions, or human action cards remain open",
                    ));
                }
                for c in &state.criteria {
                    if !c.required {
                        continue;
                    }
                    match c.review_result {
                        Some(ReviewResult::Pass) => {
                            if !pass_is_supported(
                                c.verification_method,
                                &c.evidence_credibilities,
                                c.user_confirmed,
                            ) {
                                return Err(CoreError::unprocessable(
                                    "evidence_missing",
                                    "PASS requires deterministic/human/external evidence or explicit human_review confirmation",
                                )
                                .with_details(serde_json::json!({
                                    "criterionId": c.criterion_id,
                                })));
                            }
                        }
                        Some(ReviewResult::WaivedByApprovedChange) => {
                            if !c.waived_by_approved_successor {
                                return Err(CoreError::unprocessable(
                                    "waiver_unverified",
                                    "WAIVED_BY_APPROVED_CHANGE requires an approved successor revision waiving this criterion",
                                ));
                            }
                        }
                        _ => {
                            return Err(CoreError::unprocessable(
                                "review_incomplete",
                                "All required acceptance criteria must PASS or be validly waived before acceptance",
                            )
                            .with_details(serde_json::json!({
                                "criterionId": c.criterion_id,
                            })));
                        }
                    }
                }
                next.acceptance_status = OutcomeAcceptanceStatus::Accepted;
                Ok(next)
            }
            OutcomeAcceptanceEvent::RequestRework { actor } => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                if state.contract_status != ContractRevisionStatus::Approved {
                    return Err(CoreError::conflict(
                        "rework_not_allowed",
                        "Rework requires an approved contract revision",
                    ));
                }
                next.acceptance_status = OutcomeAcceptanceStatus::ReworkRequested;
                next.rework_count = next.rework_count.saturating_add(1);
                Ok(next)
            }
            OutcomeAcceptanceEvent::Cancel { actor } => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                next.acceptance_status = OutcomeAcceptanceStatus::Cancelled;
                Ok(next)
            }
        }
    }
}
