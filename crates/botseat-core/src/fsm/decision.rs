//! Pure state machine for Outcome decision cards (`outcome_decisions`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::DecisionStatus;
use crate::error::CoreError;
use crate::fsm::outcome::OutcomeActor;
use crate::ids::UserId;
use crate::space::OwnershipGuard;

/// Server-frozen decision option stored in `outcome_decisions.options`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DecisionOption {
    pub option_id: String,
    pub effect: String,
    pub requires_snapshot: bool,
    pub has_snapshot: bool,
}

/// Pure state of a Decision card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DecisionState {
    pub outcome_owner_id: UserId,
    pub contract_revision: i32,
    pub status: DecisionStatus,
    pub options: Vec<DecisionOption>,
    pub resolved_option_id: Option<String>,
    pub resolved_by: Option<UserId>,
}

impl DecisionState {
    pub fn open(
        outcome_owner_id: impl Into<UserId>,
        contract_revision: i32,
        options: Vec<DecisionOption>,
    ) -> Result<Self, CoreError> {
        if options.is_empty() {
            return Err(CoreError::validation(
                "decision_options_empty",
                "Decision card must contain at least one server-authorized option",
            ));
        }
        for opt in &options {
            if opt.requires_snapshot && !opt.has_snapshot {
                return Err(CoreError::validation(
                    "decision_option_snapshot_missing",
                    format!(
                        "Option '{}' requires an authoritative snapshot",
                        opt.option_id
                    ),
                ));
            }
        }
        Ok(Self {
            outcome_owner_id: outcome_owner_id.into(),
            contract_revision,
            status: DecisionStatus::Open,
            options,
            resolved_option_id: None,
            resolved_by: None,
        })
    }

    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            DecisionStatus::Resolved | DecisionStatus::Withdrawn | DecisionStatus::Expired
        )
    }
}

/// Commands accepted by `DecisionFsm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DecisionEvent {
    Present,
    Resolve {
        actor: OutcomeActor,
        option_id: String,
        expected_contract_revision: i32,
    },
    Withdraw {
        actor: OutcomeActor,
    },
    Expire,
}

/// Pure state machine governing Decision card lifecycle and single-resolution finality.
pub struct DecisionFsm;

impl DecisionFsm {
    pub fn transition(
        state: &DecisionState,
        event: &DecisionEvent,
    ) -> Result<DecisionState, CoreError> {
        if state.is_terminal() {
            return Err(CoreError::conflict(
                "decision_already_resolved",
                format!(
                    "Decision card is already in terminal state '{}'",
                    state.status.as_str()
                ),
            ));
        }

        let mut next = state.clone();
        match (state.status, event) {
            (DecisionStatus::Open, DecisionEvent::Present) => {
                next.status = DecisionStatus::Presented;
                Ok(next)
            }
            (DecisionStatus::Presented, DecisionEvent::Present) => {
                // Presenting an already-presented card is idempotent.
                Ok(next)
            }
            (
                DecisionStatus::Open | DecisionStatus::Presented,
                DecisionEvent::Resolve {
                    actor,
                    option_id,
                    expected_contract_revision,
                },
            ) => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                if *expected_contract_revision != state.contract_revision {
                    return Err(CoreError::conflict(
                        "contract_revision_conflict",
                        "Decision contract revision does not match expectedContractRevision",
                    ));
                }
                let matched = state.options.iter().find(|o| o.option_id == *option_id);
                if matched.is_none() {
                    return Err(CoreError::validation(
                        "invalid_decision_option",
                        format!(
                            "Option '{}' is not in the server-frozen option set",
                            option_id
                        ),
                    ));
                }
                next.status = DecisionStatus::Resolved;
                next.resolved_option_id = Some(option_id.clone());
                next.resolved_by = Some(actor.user_id.clone());
                Ok(next)
            }
            (
                DecisionStatus::Open | DecisionStatus::Presented,
                DecisionEvent::Withdraw { actor },
            ) => {
                OwnershipGuard::check_outcome_acceptance(
                    &actor.user_id,
                    &state.outcome_owner_id,
                    actor.is_bot,
                    actor.via_bot_handover_only,
                )?;
                next.status = DecisionStatus::Withdrawn;
                Ok(next)
            }
            (DecisionStatus::Open | DecisionStatus::Presented, DecisionEvent::Expire) => {
                next.status = DecisionStatus::Expired;
                Ok(next)
            }
            _ => Err(CoreError::conflict(
                "decision_already_resolved",
                "Decision cannot transition from terminal state",
            )),
        }
    }
}
