//! Pure state machine for virtual computer screen control leases (Spec 007 §4.2).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::ids::validate_control_id;

/// Current mode of the screen control lease for a single bot slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControlLeaseMode {
    /// Bot holds default graphical/CDP input; viewers are read-only.
    AgentActive,
    /// Atomic persistence in flight; both Agent and Viewer input are blocked.
    Transitioning {
        previous_owner: Option<String>,
        target_owner: Option<String>,
    },
    /// Exclusive human viewer holds keyboard/pointer/clipboard input at `generation`.
    ViewerActive { owner: String },
}

/// Pure screen control lease state (`~/.botseat/computer-control.json` record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControlLeaseState {
    pub generation: u64,
    pub mode: ControlLeaseMode,
}

impl Default for ControlLeaseState {
    fn default() -> Self {
        Self {
            generation: 0,
            mode: ControlLeaseMode::AgentActive,
        }
    }
}

impl ControlLeaseState {
    /// Returns the single currently active viewer controller, if any.
    pub fn active_viewer(&self) -> Option<&str> {
        match &self.mode {
            ControlLeaseMode::ViewerActive { owner } => Some(owner.as_str()),
            ControlLeaseMode::AgentActive | ControlLeaseMode::Transitioning { .. } => None,
        }
    }

    /// Whether the Bot agent is currently permitted to emit graphical/CDP input.
    pub const fn agent_may_input(&self) -> bool {
        matches!(self.mode, ControlLeaseMode::AgentActive)
    }

    /// Authorize a viewer keyboard/pointer input frame against current owner and generation.
    pub fn authorize_viewer_input(
        &self,
        control_id: &str,
        generation: u64,
    ) -> Result<(), CoreError> {
        match &self.mode {
            ControlLeaseMode::ViewerActive { owner }
                if owner == control_id && self.generation == generation =>
            {
                Ok(())
            }
            _ => Err(CoreError::stale_control_generation(
                generation,
                self.generation,
            )),
        }
    }
}

/// Commands accepted by `ControlLeaseFsm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ControlLeaseEvent {
    BeginTakeover {
        control_id: String,
        force: bool,
    },
    BeginRelease {
        control_id: String,
        generation: u64,
    },
    /// Called once temporary file + fsync + atomic rename succeeds.
    CommitPersist,
    /// Called if disk persistence fails before atomic rename; restores previous owner without bumping generation.
    AbortPersist,
    /// Immediate revocation during environment drain or screen destruction.
    ForceClear,
}

/// Pure state machine guaranteeing single active controller and strictly monotonic `generation`.
pub struct ControlLeaseFsm;

impl ControlLeaseFsm {
    pub fn transition(
        state: &ControlLeaseState,
        event: &ControlLeaseEvent,
    ) -> Result<ControlLeaseState, CoreError> {
        let mut next = state.clone();
        match event {
            ControlLeaseEvent::BeginTakeover { control_id, force } => {
                validate_control_id(control_id)?;
                match &state.mode {
                    ControlLeaseMode::AgentActive => {
                        next.mode = ControlLeaseMode::Transitioning {
                            previous_owner: None,
                            target_owner: Some(control_id.clone()),
                        };
                        Ok(next)
                    }
                    ControlLeaseMode::ViewerActive { owner } => {
                        if owner != control_id && !force {
                            return Err(CoreError::conflict(
                                "screen_control_busy",
                                "Another viewer currently holds screen control; pass force=true to preempt",
                            ));
                        }
                        next.mode = ControlLeaseMode::Transitioning {
                            previous_owner: Some(owner.clone()),
                            target_owner: Some(control_id.clone()),
                        };
                        Ok(next)
                    }
                    ControlLeaseMode::Transitioning { .. } => Err(CoreError::conflict(
                        "screen_control_transitioning",
                        "A screen control transition is already in progress",
                    )),
                }
            }
            ControlLeaseEvent::BeginRelease {
                control_id,
                generation,
            } => {
                validate_control_id(control_id)?;
                match &state.mode {
                    ControlLeaseMode::ViewerActive { owner }
                        if owner == control_id && state.generation == *generation =>
                    {
                        next.mode = ControlLeaseMode::Transitioning {
                            previous_owner: Some(owner.clone()),
                            target_owner: None,
                        };
                        Ok(next)
                    }
                    _ => Err(CoreError::stale_control_generation(
                        *generation,
                        state.generation,
                    )),
                }
            }
            ControlLeaseEvent::CommitPersist => match &state.mode {
                ControlLeaseMode::Transitioning { target_owner, .. } => {
                    next.generation = next.generation.checked_add(1).ok_or_else(|| {
                        CoreError::conflict("generation_overflow", "Control generation overflow")
                    })?;
                    next.mode = match target_owner {
                        Some(owner) => ControlLeaseMode::ViewerActive {
                            owner: owner.clone(),
                        },
                        None => ControlLeaseMode::AgentActive,
                    };
                    Ok(next)
                }
                _ => Err(CoreError::conflict(
                    "invalid_control_transition",
                    "CommitPersist is only valid during Transitioning",
                )),
            },
            ControlLeaseEvent::AbortPersist => match &state.mode {
                ControlLeaseMode::Transitioning { previous_owner, .. } => {
                    next.mode = match previous_owner {
                        Some(owner) => ControlLeaseMode::ViewerActive {
                            owner: owner.clone(),
                        },
                        None => ControlLeaseMode::AgentActive,
                    };
                    Ok(next)
                }
                _ => Err(CoreError::conflict(
                    "invalid_control_transition",
                    "AbortPersist is only valid during Transitioning",
                )),
            },
            ControlLeaseEvent::ForceClear => {
                next.generation = next.generation.checked_add(1).ok_or_else(|| {
                    CoreError::conflict("generation_overflow", "Control generation overflow")
                })?;
                next.mode = ControlLeaseMode::AgentActive;
                Ok(next)
            }
        }
    }
}
