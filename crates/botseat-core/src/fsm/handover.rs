//! Pure state machine for enterprise Bot single-owner handover protocol (Spec 011 §4.2.2).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{EnterpriseLifecycle, SpaceType};
use crate::error::CoreError;
use crate::ids::UserId;
use crate::space::OwnershipGuard;

/// Pure state of a Bot participating in enterprise ownership & two-phase handover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BotHandoverState {
    pub space_type: SpaceType,
    pub owner_user_id: UserId,
    pub ownership_epoch: i32,
    pub lifecycle: EnterpriseLifecycle,
    pub active_runs: u32,
    pub staged_target_owner: Option<UserId>,
    pub staged_target_epoch: Option<i32>,
}

impl BotHandoverState {
    pub fn active_enterprise(owner_user_id: impl Into<UserId>, ownership_epoch: i32) -> Self {
        Self {
            space_type: SpaceType::Enterprise,
            owner_user_id: owner_user_id.into(),
            ownership_epoch: ownership_epoch.max(1),
            lifecycle: EnterpriseLifecycle::Active,
            active_runs: 0,
            staged_target_owner: None,
            staged_target_epoch: None,
        }
    }

    pub fn personal(owner_user_id: impl Into<UserId>) -> Self {
        Self {
            space_type: SpaceType::Personal,
            owner_user_id: owner_user_id.into(),
            ownership_epoch: 1,
            lifecycle: EnterpriseLifecycle::Active,
            active_runs: 0,
            staged_target_owner: None,
            staged_target_epoch: None,
        }
    }
}

/// Two-phase handover protocol commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum BotHandoverEvent {
    /// Source side freezes bot (cancels runs/routines and blocks access).
    Freeze,
    /// Source side unfreezes bot back to Active (only before export).
    Unfreeze,
    /// Source side finishes draining all active runs while frozen.
    DrainRunsComplete,
    /// Source side exports sanitized bundle (requires Frozen AND active_runs == 0).
    Export,
    /// Source side rolls back an un-committed export back to Frozen.
    RollbackExport,
    /// Source side permanently marks bot as Transferred after Hub commit.
    FinalizeSourceCleanup,
    /// Target side stages an incoming handover bundle in invisible HandoverPending state.
    StageImport {
        target_owner: UserId,
        target_epoch: i32,
    },
    /// Target side cleans up an un-activated staged import.
    CleanupStaged,
    /// Target side activates staged bot after Hub authority commit receipt.
    Activate { authority_committed: bool },
}

/// Pure state machine enforcing zero dual-control window and strictly increasing `ownership_epoch`.
pub struct BotHandoverFsm;

impl BotHandoverFsm {
    pub fn transition(
        state: &BotHandoverState,
        event: &BotHandoverEvent,
    ) -> Result<BotHandoverState, CoreError> {
        OwnershipGuard::check_enterprise_handover_target(state.space_type)?;

        let mut next = state.clone();
        match event {
            BotHandoverEvent::Freeze => match state.lifecycle {
                EnterpriseLifecycle::Active => {
                    next.lifecycle = EnterpriseLifecycle::Frozen;
                    Ok(next)
                }
                EnterpriseLifecycle::Frozen => Ok(next),
                EnterpriseLifecycle::Transferred => Err(CoreError::forbidden(
                    "bot_transferred",
                    "Transferred bot cannot be frozen by former owner",
                )),
                EnterpriseLifecycle::HandoverPending => Err(CoreError::conflict(
                    "handover_in_progress",
                    "Bot is already in handover_pending state",
                )),
            },
            BotHandoverEvent::Unfreeze => match state.lifecycle {
                EnterpriseLifecycle::Frozen => {
                    next.lifecycle = EnterpriseLifecycle::Active;
                    Ok(next)
                }
                _ => Err(CoreError::conflict(
                    "bot_not_frozen",
                    "Only a frozen bot may be unfrozen",
                )),
            },
            BotHandoverEvent::DrainRunsComplete => match state.lifecycle {
                EnterpriseLifecycle::Frozen => {
                    next.active_runs = 0;
                    Ok(next)
                }
                _ => Err(CoreError::conflict(
                    "bot_not_frozen",
                    "Bot must be frozen before draining runs for handover",
                )),
            },
            BotHandoverEvent::Export => {
                if state.lifecycle != EnterpriseLifecycle::Frozen {
                    return Err(CoreError::conflict(
                        "bot_not_frozen",
                        "Bot must be frozen before exporting handover bundle",
                    ));
                }
                if state.active_runs > 0 {
                    return Err(CoreError::conflict(
                        "bot_runs_not_drained",
                        "Cannot export bot while active runs remain undrained",
                    ));
                }
                next.lifecycle = EnterpriseLifecycle::HandoverPending;
                Ok(next)
            }
            BotHandoverEvent::RollbackExport => {
                if state.lifecycle != EnterpriseLifecycle::HandoverPending
                    || state.staged_target_owner.is_some()
                {
                    return Err(CoreError::conflict(
                        "invalid_handover_transition",
                        "RollbackExport is only valid for an exporting source bot",
                    ));
                }
                next.lifecycle = EnterpriseLifecycle::Frozen;
                Ok(next)
            }
            BotHandoverEvent::FinalizeSourceCleanup => {
                if state.lifecycle != EnterpriseLifecycle::HandoverPending
                    || state.staged_target_owner.is_some()
                {
                    return Err(CoreError::conflict(
                        "invalid_handover_transition",
                        "FinalizeSourceCleanup is only valid after source export",
                    ));
                }
                next.lifecycle = EnterpriseLifecycle::Transferred;
                next.active_runs = 0;
                Ok(next)
            }
            BotHandoverEvent::StageImport {
                target_owner,
                target_epoch,
            } => {
                if target_owner.trim().is_empty() {
                    return Err(CoreError::validation(
                        "handover_assignee_invalid",
                        "Target owner user ID must be non-empty",
                    ));
                }
                if *target_epoch <= state.ownership_epoch || *target_epoch < 2 {
                    return Err(CoreError::conflict(
                        "ownership_epoch_stale",
                        "Target ownership epoch must be >= 2 and strictly greater than current epoch",
                    ));
                }
                if state.lifecycle == EnterpriseLifecycle::HandoverPending
                    && state.staged_target_owner.is_none()
                {
                    return Err(CoreError::conflict(
                        "handover_in_progress",
                        "Cannot stage import onto a bot currently exporting as source",
                    ));
                }
                next.lifecycle = EnterpriseLifecycle::HandoverPending;
                next.staged_target_owner = Some(target_owner.clone());
                next.staged_target_epoch = Some(*target_epoch);
                next.active_runs = 0;
                Ok(next)
            }
            BotHandoverEvent::CleanupStaged => {
                if state.lifecycle != EnterpriseLifecycle::HandoverPending
                    || state.staged_target_owner.is_none()
                {
                    return Err(CoreError::conflict(
                        "invalid_handover_transition",
                        "No staged import exists to clean up",
                    ));
                }
                next.staged_target_owner = None;
                next.staged_target_epoch = None;
                next.lifecycle = EnterpriseLifecycle::Transferred;
                Ok(next)
            }
            BotHandoverEvent::Activate {
                authority_committed,
            } => {
                if state.lifecycle != EnterpriseLifecycle::HandoverPending {
                    return Err(CoreError::conflict(
                        "invalid_handover_transition",
                        "Bot must be staged in handover_pending before activation",
                    ));
                }
                if !authority_committed {
                    return Err(CoreError::conflict(
                        "authority_unverified",
                        "Cannot activate staged bot without a committed Hub authority receipt",
                    ));
                }
                let (Some(target_owner), Some(target_epoch)) =
                    (&state.staged_target_owner, state.staged_target_epoch)
                else {
                    return Err(CoreError::conflict(
                        "invalid_handover_transition",
                        "Missing staged target owner or target epoch",
                    ));
                };
                if target_epoch <= state.ownership_epoch {
                    return Err(CoreError::conflict(
                        "ownership_epoch_stale",
                        "Staged target epoch is not strictly greater than current epoch",
                    ));
                }
                next.owner_user_id = target_owner.clone();
                next.ownership_epoch = target_epoch;
                next.lifecycle = EnterpriseLifecycle::Active;
                next.staged_target_owner = None;
                next.staged_target_epoch = None;
                next.active_runs = 0;
                Ok(next)
            }
        }
    }
}
