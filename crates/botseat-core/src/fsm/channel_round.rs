//! Pure state machine for multi-bot group chat relay rounds (`channel_rounds` / `channel_deliveries`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::{ChannelDeliveryStatus, ChannelRoundStatus};
use crate::error::CoreError;

/// Ordered delivery slot for one bot inside a relay round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelayDeliverySlot {
    pub bot_id: Uuid,
    pub ordinal: i32,
    pub status: ChannelDeliveryStatus,
}

/// Pure state of a multi-bot channel relay round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChannelRoundState {
    pub status: ChannelRoundStatus,
    pub current_ordinal: i32,
    pub deliveries: Vec<RelayDeliverySlot>,
}

impl ChannelRoundState {
    pub fn queued(bot_ids: Vec<Uuid>) -> Result<Self, CoreError> {
        if bot_ids.is_empty() {
            return Err(CoreError::validation(
                "empty_relay_round",
                "Channel round requires at least one target bot",
            ));
        }
        let deliveries = bot_ids
            .into_iter()
            .enumerate()
            .map(|(idx, bot_id)| RelayDeliverySlot {
                bot_id,
                ordinal: idx as i32,
                status: ChannelDeliveryStatus::Pending,
            })
            .collect();
        Ok(Self {
            status: ChannelRoundStatus::Queued,
            current_ordinal: 0,
            deliveries,
        })
    }

    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            ChannelRoundStatus::Completed | ChannelRoundStatus::Failed
        )
    }
}

/// Relay round progression events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ChannelRoundEvent {
    StartNextDelivery,
    CompleteCurrentDelivery,
    FailCurrentDelivery,
    SkipCurrentDelivery,
    StopRound,
}

/// Pure state machine enforcing sequential relay ordering and clean stop semantics.
pub struct ChannelRoundFsm;

impl ChannelRoundFsm {
    pub fn transition(
        state: &ChannelRoundState,
        event: &ChannelRoundEvent,
    ) -> Result<ChannelRoundState, CoreError> {
        if state.is_terminal() {
            return Err(CoreError::conflict(
                "channel_round_terminal",
                format!(
                    "Channel round is already in terminal state '{}'",
                    state.status.as_str()
                ),
            ));
        }

        let mut next = state.clone();
        let idx = usize::try_from(next.current_ordinal).map_err(|_| {
            CoreError::conflict("invalid_round_ordinal", "Invalid negative round ordinal")
        })?;

        match event {
            ChannelRoundEvent::StartNextDelivery => {
                let slot = next.deliveries.get_mut(idx).ok_or_else(|| {
                    CoreError::conflict("no_pending_deliveries", "No remaining deliveries to start")
                })?;
                if !matches!(
                    slot.status,
                    ChannelDeliveryStatus::Pending | ChannelDeliveryStatus::Queued
                ) {
                    return Err(CoreError::conflict(
                        "delivery_already_active",
                        "Current delivery slot is already processing or finalized",
                    ));
                }
                next.status = ChannelRoundStatus::Running;
                slot.status = ChannelDeliveryStatus::Processing;
                Ok(next)
            }
            ChannelRoundEvent::CompleteCurrentDelivery => {
                let slot = next.deliveries.get_mut(idx).ok_or_else(|| {
                    CoreError::conflict("invalid_round_ordinal", "Current delivery slot not found")
                })?;
                if slot.status != ChannelDeliveryStatus::Processing {
                    return Err(CoreError::conflict(
                        "delivery_not_processing",
                        "Only a processing delivery may complete",
                    ));
                }
                slot.status = ChannelDeliveryStatus::Completed;
                next.current_ordinal += 1;
                if (next.current_ordinal as usize) >= next.deliveries.len() {
                    next.status = ChannelRoundStatus::Completed;
                }
                Ok(next)
            }
            ChannelRoundEvent::SkipCurrentDelivery => {
                let slot = next.deliveries.get_mut(idx).ok_or_else(|| {
                    CoreError::conflict("invalid_round_ordinal", "Current delivery slot not found")
                })?;
                if !matches!(
                    slot.status,
                    ChannelDeliveryStatus::Pending
                        | ChannelDeliveryStatus::Queued
                        | ChannelDeliveryStatus::Processing
                ) {
                    return Err(CoreError::conflict(
                        "delivery_already_finalized",
                        "Cannot skip an already finalized delivery",
                    ));
                }
                slot.status = ChannelDeliveryStatus::Skipped;
                next.current_ordinal += 1;
                if (next.current_ordinal as usize) >= next.deliveries.len() {
                    next.status = ChannelRoundStatus::Completed;
                } else {
                    next.status = ChannelRoundStatus::Running;
                }
                Ok(next)
            }
            ChannelRoundEvent::FailCurrentDelivery => {
                let slot = next.deliveries.get_mut(idx).ok_or_else(|| {
                    CoreError::conflict("invalid_round_ordinal", "Current delivery slot not found")
                })?;
                if slot.status != ChannelDeliveryStatus::Processing {
                    return Err(CoreError::conflict(
                        "delivery_not_processing",
                        "Only a processing delivery may fail",
                    ));
                }
                slot.status = ChannelDeliveryStatus::Failed;
                for remaining in next.deliveries.iter_mut().skip(idx + 1) {
                    if matches!(
                        remaining.status,
                        ChannelDeliveryStatus::Pending | ChannelDeliveryStatus::Queued
                    ) {
                        remaining.status = ChannelDeliveryStatus::Skipped;
                    }
                }
                next.status = ChannelRoundStatus::Failed;
                Ok(next)
            }
            ChannelRoundEvent::StopRound => {
                for slot in &mut next.deliveries {
                    if matches!(
                        slot.status,
                        ChannelDeliveryStatus::Pending
                            | ChannelDeliveryStatus::Queued
                            | ChannelDeliveryStatus::Processing
                    ) {
                        slot.status = ChannelDeliveryStatus::Skipped;
                    }
                }
                next.status = ChannelRoundStatus::Completed;
                Ok(next)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::new_uuid_v7;

    #[test]
    fn relays_bots_sequentially_and_supports_stop_and_fail() {
        let b1 = new_uuid_v7();
        let b2 = new_uuid_v7();
        let b3 = new_uuid_v7();

        assert!(ChannelRoundState::queued(vec![]).is_err());

        let r0 = ChannelRoundState::queued(vec![b1, b2, b3]).unwrap();
        let r1 = ChannelRoundFsm::transition(&r0, &ChannelRoundEvent::StartNextDelivery).unwrap();
        assert_eq!(r1.status, ChannelRoundStatus::Running);
        assert_eq!(r1.deliveries[0].status, ChannelDeliveryStatus::Processing);

        // Cannot double-start current delivery
        assert!(ChannelRoundFsm::transition(&r1, &ChannelRoundEvent::StartNextDelivery).is_err());

        let r2 =
            ChannelRoundFsm::transition(&r1, &ChannelRoundEvent::CompleteCurrentDelivery).unwrap();
        assert_eq!(r2.current_ordinal, 1);
        assert_eq!(r2.deliveries[0].status, ChannelDeliveryStatus::Completed);

        // Skip b2 and complete b3
        let r3 = ChannelRoundFsm::transition(&r2, &ChannelRoundEvent::SkipCurrentDelivery).unwrap();
        assert_eq!(r3.deliveries[1].status, ChannelDeliveryStatus::Skipped);
        assert_eq!(r3.current_ordinal, 2);

        let r4 = ChannelRoundFsm::transition(&r3, &ChannelRoundEvent::StartNextDelivery).unwrap();
        let r5 =
            ChannelRoundFsm::transition(&r4, &ChannelRoundEvent::CompleteCurrentDelivery).unwrap();
        assert_eq!(r5.status, ChannelRoundStatus::Completed);
        assert!(r5.is_terminal());
        assert!(ChannelRoundFsm::transition(&r5, &ChannelRoundEvent::StopRound).is_err());

        // Stop mid-round skips remaining bots
        let s0 = ChannelRoundState::queued(vec![b1, b2]).unwrap();
        let s1 = ChannelRoundFsm::transition(&s0, &ChannelRoundEvent::StartNextDelivery).unwrap();
        let s2 = ChannelRoundFsm::transition(&s1, &ChannelRoundEvent::StopRound).unwrap();
        assert_eq!(s2.status, ChannelRoundStatus::Completed);
        assert!(
            s2.deliveries
                .iter()
                .all(|d| d.status == ChannelDeliveryStatus::Skipped)
        );

        // Fail marks round failed and skips tail
        let f0 = ChannelRoundState::queued(vec![b1, b2]).unwrap();
        let f1 = ChannelRoundFsm::transition(&f0, &ChannelRoundEvent::StartNextDelivery).unwrap();
        let f2 = ChannelRoundFsm::transition(&f1, &ChannelRoundEvent::FailCurrentDelivery).unwrap();
        assert_eq!(f2.status, ChannelRoundStatus::Failed);
        assert_eq!(f2.deliveries[0].status, ChannelDeliveryStatus::Failed);
        assert_eq!(f2.deliveries[1].status, ChannelDeliveryStatus::Skipped);
    }
}
