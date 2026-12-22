//! Space isolation policy guard and single-owner / ownership-epoch guards.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{EnterpriseLifecycle, MemoryVisibility, SpacePolicyState, SpaceType};
use crate::error::CoreError;
use crate::ids::UserId;

/// Mandatory client capabilities enforced for all enterprise sessions.
pub const MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES: &[&str] = &[
    "space_isolation_v1",
    "hide_model_settings_v1",
    "enterprise_disconnect_fail_closed_v1",
    "bot_ownership_guard_v1",
];

/// Additional mandatory client capability when an enterprise space is expiring or exiting.
pub const ENTERPRISE_EXIT_NOTICE_CAPABILITY: &str = "enterprise_exit_notice_v1";

/// Execution space context evaluated by `SpacePolicyGuard`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpaceContext {
    pub space_type: SpaceType,
    pub enterprise_id: Option<String>,
    pub policy_state: SpacePolicyState,
    pub owner_user_id: UserId,
}

impl SpaceContext {
    pub fn personal(owner_user_id: impl Into<UserId>) -> Self {
        Self {
            space_type: SpaceType::Personal,
            enterprise_id: None,
            policy_state: SpacePolicyState::Active,
            owner_user_id: owner_user_id.into(),
        }
    }

    pub fn enterprise(
        enterprise_id: impl Into<String>,
        owner_user_id: impl Into<UserId>,
        policy_state: SpacePolicyState,
    ) -> Self {
        Self {
            space_type: SpaceType::Enterprise,
            enterprise_id: Some(enterprise_id.into()),
            policy_state,
            owner_user_id: owner_user_id.into(),
        }
    }
}

/// Pure policy guard enforcing Personal vs. Enterprise boundaries.
pub struct SpacePolicyGuard;

impl SpacePolicyGuard {
    /// Reject adding, selecting, or modifying custom models inside an Enterprise space.
    pub fn check_model_config_write(ctx: &SpaceContext) -> Result<(), CoreError> {
        if ctx.space_type == SpaceType::Enterprise {
            return Err(CoreError::forbidden(
                "enterprise_model_managed_by_hub",
                "Custom model configuration is forbidden in enterprise spaces; models are managed by Hub",
            ));
        }
        Ok(())
    }

    /// Enforce fail-closed behavior when Enterprise Hub connectivity or policy cannot be verified.
    /// Never allows fallback to a personal server or personal model provider.
    pub fn check_enterprise_hub_ready(
        ctx: &SpaceContext,
        hub_connected: bool,
    ) -> Result<(), CoreError> {
        if ctx.space_type == SpaceType::Personal {
            return Ok(());
        }
        if !hub_connected {
            return Err(CoreError::unavailable(
                "hub_unreachable_fail_closed",
                "Enterprise Hub is unreachable; affected tasks are paused without personal fallback",
            ));
        }
        match ctx.policy_state {
            SpacePolicyState::Active => Ok(()),
            SpacePolicyState::PausedUnverified => Err(CoreError::unavailable(
                "enterprise_policy_unverified",
                "Enterprise authorization cannot be verified; affected tasks remain paused",
            )),
            SpacePolicyState::Revoked => Err(CoreError::forbidden(
                "enterprise_session_revoked",
                "Enterprise membership or session has been revoked",
            )),
            SpacePolicyState::RestrictedExpired => Err(CoreError::forbidden(
                "enterprise_restricted_expired",
                "Enterprise workspace is restricted or expired",
            )),
            SpacePolicyState::Exiting => Err(CoreError::forbidden(
                "enterprise_exiting",
                "Enterprise workspace is exiting",
            )),
        }
    }

    /// Verify a memory fact is eligible to be exported during an enterprise bot handover.
    /// Only `business_approved` memories belonging to the current ownership epoch may cross.
    pub fn check_memory_export_for_handover(
        visibility: MemoryVisibility,
        fact_epoch: i32,
        current_epoch: i32,
    ) -> Result<(), CoreError> {
        if visibility != MemoryVisibility::BusinessApproved {
            return Err(CoreError::forbidden(
                "handover_private_memory_forbidden",
                "personal_private memory facts must never be exported during handover",
            ));
        }
        if fact_epoch != current_epoch {
            return Err(CoreError::conflict(
                "ownership_epoch_stale",
                "Memory fact belongs to a stale ownership epoch and cannot be exported",
            ));
        }
        Ok(())
    }

    /// Check client capability declarations against the mandatory enterprise capability union.
    pub fn check_enterprise_client_capabilities(
        ctx: &SpaceContext,
        declared: &[String],
        extra_mandatory: &[String],
    ) -> Result<(), CoreError> {
        if ctx.space_type == SpaceType::Personal {
            return Ok(());
        }
        let declared_set: BTreeSet<&str> = declared.iter().map(String::as_str).collect();
        let mut required: BTreeSet<&str> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
            .iter()
            .copied()
            .collect();
        if matches!(
            ctx.policy_state,
            SpacePolicyState::RestrictedExpired | SpacePolicyState::Exiting
        ) {
            required.insert(ENTERPRISE_EXIT_NOTICE_CAPABILITY);
        }
        for cap in extra_mandatory {
            if !cap.trim().is_empty() {
                required.insert(cap.as_str());
            }
        }
        let missing: Vec<&str> = required
            .into_iter()
            .filter(|cap| !declared_set.contains(cap))
            .collect();
        if !missing.is_empty() {
            return Err(CoreError::upgrade_required(
                "enterprise_capability_missing",
                format!(
                    "Client upgrade required: missing mandatory enterprise capabilities ({})",
                    missing.join(", ")
                ),
            )
            .with_details(serde_json::json!({ "missingCapabilities": missing })));
        }
        Ok(())
    }
}

/// Pure guard enforcing single-owner bot exclusivity, ownership epoch monotonicity,
/// and independent Outcome acceptance authority.
pub struct OwnershipGuard;

impl OwnershipGuard {
    /// Enforce exclusive single-owner access to a bot at the current ownership epoch.
    pub fn check_bot_owner(
        actor_user_id: &str,
        bot_owner_user_id: &str,
        actor_epoch: i32,
        bot_epoch: i32,
        lifecycle: EnterpriseLifecycle,
    ) -> Result<(), CoreError> {
        match lifecycle {
            EnterpriseLifecycle::Transferred => {
                return Err(CoreError::forbidden(
                    "bot_transferred",
                    "Bot has been transferred to a new owner and is permanently inaccessible",
                ));
            }
            EnterpriseLifecycle::Frozen => {
                return Err(CoreError::conflict(
                    "bot_frozen",
                    "Bot is frozen and cannot execute user operations",
                ));
            }
            EnterpriseLifecycle::HandoverPending => {
                return Err(CoreError::conflict(
                    "handover_in_progress",
                    "Bot is currently staged or exporting for handover",
                ));
            }
            EnterpriseLifecycle::Active => {}
        }

        if actor_user_id != bot_owner_user_id {
            return Err(CoreError::forbidden(
                "bot_ownership_forbidden",
                "Each bot has a single exclusive owner; shared bot access is forbidden",
            ));
        }
        if actor_epoch != bot_epoch {
            return Err(CoreError::conflict(
                "ownership_epoch_stale",
                "Session ownership epoch is stale for this bot",
            )
            .with_details(serde_json::json!({
                "actorEpoch": actor_epoch,
                "botEpoch": bot_epoch,
            })));
        }
        Ok(())
    }

    /// Enforce that only the Outcome's direct owner may accept, review, or approve it.
    /// Bots and successors who only acquired the bot via handover are strictly rejected.
    pub fn check_outcome_acceptance(
        actor_user_id: &str,
        outcome_owner_id: &str,
        is_bot_actor: bool,
        via_bot_handover_only: bool,
    ) -> Result<(), CoreError> {
        if is_bot_actor || via_bot_handover_only || actor_user_id != outcome_owner_id {
            return Err(CoreError::forbidden(
                "outcome_acceptance_forbidden",
                "Only the Outcome owner may approve or accept this Outcome",
            ));
        }
        Ok(())
    }

    /// Reject enterprise handover operations against personal-space bots.
    pub fn check_enterprise_handover_target(space_type: SpaceType) -> Result<(), CoreError> {
        if space_type != SpaceType::Enterprise {
            return Err(CoreError::forbidden(
                "personal_bot_enterprise_action_forbidden",
                "Personal-space bots cannot participate in enterprise handover workflows",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enterprise_blocks_custom_models_and_fail_closes_on_disconnect() {
        let personal = SpaceContext::personal("u1");
        assert!(SpacePolicyGuard::check_model_config_write(&personal).is_ok());
        assert!(SpacePolicyGuard::check_enterprise_hub_ready(&personal, false).is_ok());

        let ent = SpaceContext::enterprise("ent-1", "emp-1", SpacePolicyState::Active);
        let model_err = SpacePolicyGuard::check_model_config_write(&ent).unwrap_err();
        assert_eq!(model_err.http_status(), 403);
        assert_eq!(model_err.code(), "enterprise_model_managed_by_hub");

        assert!(SpacePolicyGuard::check_enterprise_hub_ready(&ent, true).is_ok());
        let disc_err = SpacePolicyGuard::check_enterprise_hub_ready(&ent, false).unwrap_err();
        assert_eq!(disc_err.http_status(), 503);
        assert!(disc_err.retryable());

        let paused = SpaceContext::enterprise("ent-1", "emp-1", SpacePolicyState::PausedUnverified);
        assert_eq!(
            SpacePolicyGuard::check_enterprise_hub_ready(&paused, true)
                .unwrap_err()
                .http_status(),
            503
        );
    }

    #[test]
    fn enforces_memory_handover_visibility_and_client_capabilities() {
        assert!(
            SpacePolicyGuard::check_memory_export_for_handover(
                MemoryVisibility::BusinessApproved,
                2,
                2
            )
            .is_ok()
        );
        assert_eq!(
            SpacePolicyGuard::check_memory_export_for_handover(
                MemoryVisibility::PersonalPrivate,
                2,
                2
            )
            .unwrap_err()
            .http_status(),
            403
        );
        assert_eq!(
            SpacePolicyGuard::check_memory_export_for_handover(
                MemoryVisibility::BusinessApproved,
                1,
                2
            )
            .unwrap_err()
            .http_status(),
            409
        );

        let ent_exiting = SpaceContext::enterprise("ent-1", "emp-1", SpacePolicyState::Exiting);
        let baseline: Vec<String> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let err =
            SpacePolicyGuard::check_enterprise_client_capabilities(&ent_exiting, &baseline, &[])
                .unwrap_err();
        assert_eq!(err.http_status(), 426);

        let mut full = baseline;
        full.push(ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned());
        assert!(
            SpacePolicyGuard::check_enterprise_client_capabilities(&ent_exiting, &full, &[])
                .is_ok()
        );
    }

    #[test]
    fn enforces_single_owner_epoch_and_outcome_acceptance_boundary() {
        assert!(
            OwnershipGuard::check_bot_owner("u1", "u1", 1, 1, EnterpriseLifecycle::Active).is_ok()
        );
        assert_eq!(
            OwnershipGuard::check_bot_owner("u2", "u1", 1, 1, EnterpriseLifecycle::Active)
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            OwnershipGuard::check_bot_owner("u1", "u1", 1, 2, EnterpriseLifecycle::Active)
                .unwrap_err()
                .code(),
            "ownership_epoch_stale"
        );
        assert_eq!(
            OwnershipGuard::check_bot_owner("u1", "u1", 1, 1, EnterpriseLifecycle::Transferred)
                .unwrap_err()
                .code(),
            "bot_transferred"
        );

        assert!(OwnershipGuard::check_outcome_acceptance("u1", "u1", false, false).is_ok());
        assert_eq!(
            OwnershipGuard::check_outcome_acceptance("u1", "u1", true, false)
                .unwrap_err()
                .code(),
            "outcome_acceptance_forbidden"
        );
        assert_eq!(
            OwnershipGuard::check_outcome_acceptance("u1", "u1", false, true)
                .unwrap_err()
                .code(),
            "outcome_acceptance_forbidden"
        );
        assert_eq!(
            OwnershipGuard::check_enterprise_handover_target(SpaceType::Personal)
                .unwrap_err()
                .code(),
            "personal_bot_enterprise_action_forbidden"
        );
    }
}
