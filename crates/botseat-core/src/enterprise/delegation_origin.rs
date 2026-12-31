//! Cross-employee delegation state machine and `OriginChain` forwarding scope ceiling guard (`FP-079`).

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Default maximum forwarding depth if Hub does not specify a tighter ceiling.
pub const DEFAULT_MAX_FORWARD_DEPTH: u32 = 3;

/// Resource scope ceiling bound to a delegation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DelegationScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default)]
    pub allowed_resources: Vec<String>,
    #[serde(default = "default_max_forward_depth")]
    pub max_forward_depth: u32,
}

impl DelegationScope {
    /// Hub stores a u32 ceiling and saturates its hop counter. The maximum
    /// therefore represents an unbounded chain even on older Hub versions.
    pub const UNLIMITED_FORWARD_DEPTH: u32 = u32::MAX;

    pub fn permits_next_hop(&self, hop_count: u32) -> bool {
        self.max_forward_depth == Self::UNLIMITED_FORWARD_DEPTH
            || hop_count < self.max_forward_depth
    }
}

fn default_max_forward_depth() -> u32 {
    DEFAULT_MAX_FORWARD_DEPTH
}

/// Immutable origin provenance chain carried across delegation forwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OriginChain {
    pub origin_initiator_user_id: String,
    pub origin_outcome_ref: String,
    pub origin_scope_ceiling: DelegationScope,
    #[serde(default)]
    pub hop_count: u32,
    /// Ordered list of user IDs who have already handled this delegation (for cycle detection).
    #[serde(default)]
    pub visited_user_ids: Vec<String>,
}

/// Input parameters when a recipient forwards a delegation to a downstream colleague.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForwardDelegationInput {
    pub current_recipient_user_id: String,
    pub next_recipient_user_id: String,
    pub claimed_origin_initiator_user_id: Option<String>,
    pub claimed_origin_outcome_ref: Option<String>,
    pub requested_scope: DelegationScope,
}

/// Validate forwarding a delegation against its immutable `OriginChain`:
/// 1. `originInitiatorUserId` and `originOutcomeRef` MUST NOT be altered.
/// 2. Cycle detection: cannot forward back to initiator, self, or any already-visited member.
/// 3. Hop depth MUST NOT exceed `origin_scope_ceiling.max_forward_depth`.
/// 4. Project boundary MUST NOT be crossed (`projectId` locked when set on origin ceiling).
/// 5. `allowedResources` MUST be a subset of `origin_scope_ceiling.allowed_resources` (monotonically narrowed).
pub fn validate_forward_delegation_origin_chain(
    origin: &OriginChain,
    input: &ForwardDelegationInput,
) -> Result<OriginChain, CoreError> {
    if let Some(ref claimed_init) = input.claimed_origin_initiator_user_id
        && claimed_init.trim() != origin.origin_initiator_user_id.trim()
    {
        return Err(CoreError::forbidden(
            "delegation_origin_mismatch",
            "Forwarding cannot alter originInitiatorUserId",
        ));
    }
    if let Some(ref claimed_outcome) = input.claimed_origin_outcome_ref
        && claimed_outcome.trim() != origin.origin_outcome_ref.trim()
    {
        return Err(CoreError::forbidden(
            "delegation_origin_mismatch",
            "Forwarding cannot alter originOutcomeRef",
        ));
    }

    let next_user = input.next_recipient_user_id.trim();
    if next_user.is_empty() {
        return Err(CoreError::validation(
            "invalid_request",
            "nextRecipientUserId must not be empty",
        ));
    }

    // Cycle detection across origin initiator, current recipient, and visited chain
    if next_user == origin.origin_initiator_user_id.trim()
        || next_user == input.current_recipient_user_id.trim()
        || origin
            .visited_user_ids
            .iter()
            .any(|u| u.trim() == next_user)
    {
        return Err(CoreError::validation(
            "delegation_origin_mismatch",
            format!("Forwarding cycle detected: user '{next_user}' is already in the OriginChain"),
        ));
    }

    let max_depth = origin.origin_scope_ceiling.max_forward_depth;
    let next_hop = origin.hop_count.saturating_add(1);
    if !origin
        .origin_scope_ceiling
        .permits_next_hop(origin.hop_count)
    {
        return Err(CoreError::forbidden(
            "delegation_scope_exceeded",
            format!("Forwarding hop depth {next_hop} exceeds maxForwardDepth {max_depth}"),
        ));
    }

    // Project boundary enforcement
    if let Some(ref ceiling_project) = origin.origin_scope_ceiling.project_id
        && !ceiling_project.trim().is_empty()
    {
        match input.requested_scope.project_id.as_deref().map(str::trim) {
            Some(req_proj) if req_proj == ceiling_project.trim() => {}
            None => {}
            Some(_) => {
                return Err(CoreError::forbidden(
                    "delegation_scope_exceeded",
                    "Forwarded delegation cannot cross outside the origin projectId",
                ));
            }
        }
    }

    // Resource subset enforcement (monotonically narrowed)
    let ceiling_set: BTreeSet<&str> = origin
        .origin_scope_ceiling
        .allowed_resources
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if !ceiling_set.is_empty() {
        for res in &input.requested_scope.allowed_resources {
            let trimmed = res.trim();
            if !trimmed.is_empty() && !ceiling_set.contains(trimmed) {
                return Err(CoreError::forbidden(
                    "delegation_scope_exceeded",
                    format!("Requested resource '{trimmed}' exceeds originScopeCeiling"),
                ));
            }
        }
    }

    let mut next_visited = origin.visited_user_ids.clone();
    if !next_visited
        .iter()
        .any(|u| u.trim() == origin.origin_initiator_user_id.trim())
    {
        next_visited.push(origin.origin_initiator_user_id.clone());
    }
    if !next_visited
        .iter()
        .any(|u| u.trim() == input.current_recipient_user_id.trim())
    {
        next_visited.push(input.current_recipient_user_id.clone());
    }
    next_visited.push(next_user.to_owned());

    let narrowed_resources = if input.requested_scope.allowed_resources.is_empty() {
        origin.origin_scope_ceiling.allowed_resources.clone()
    } else {
        input.requested_scope.allowed_resources.clone()
    };

    Ok(OriginChain {
        origin_initiator_user_id: origin.origin_initiator_user_id.clone(),
        origin_outcome_ref: origin.origin_outcome_ref.clone(),
        origin_scope_ceiling: DelegationScope {
            project_id: origin.origin_scope_ceiling.project_id.clone(),
            allowed_resources: narrowed_resources,
            max_forward_depth: max_depth,
        },
        hop_count: next_hop,
        visited_user_ids: next_visited,
    })
}

/// Validate cross-employee delegation status transition (`design.md` §4.2.1).
pub fn validate_delegation_transition(current: &str, next: &str) -> Result<(), CoreError> {
    if is_terminal_delegation_status(current) {
        return Err(CoreError::conflict(
            "delegation_late_receipt_rejected",
            format!("Delegation is already in terminal state '{current}'"),
        ));
    }

    let allowed = matches!(
        (current, next),
        (
            "pending_acceptance",
            "accepted" | "rejected" | "cancelled" | "revoked_aborted"
        ) | (
            "accepted",
            "in_progress" | "delivered" | "paused_policy" | "cancelled" | "revoked_aborted"
        ) | (
            "in_progress",
            "in_progress" | "delivered" | "paused_policy" | "cancelled" | "revoked_aborted"
        ) | (
            "paused_policy",
            "in_progress" | "accepted" | "cancelled" | "revoked_aborted"
        ) | (
            "delivered",
            "verified_accepted" | "rework_requested" | "revoked_aborted"
        ) | (
            "rework_requested",
            "in_progress" | "delivered" | "cancelled" | "revoked_aborted"
        )
    );

    if !allowed {
        return Err(CoreError::conflict(
            "delegation_invalid_transition",
            format!("Invalid delegation state transition from '{current}' to '{next}'"),
        ));
    }
    Ok(())
}

pub fn is_terminal_delegation_status(status: &str) -> bool {
    matches!(
        status,
        "verified_accepted" | "rejected" | "cancelled" | "revoked_aborted"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_origin() -> OriginChain {
        OriginChain {
            origin_initiator_user_id: "emp-a".to_owned(),
            origin_outcome_ref: "outcome:123".to_owned(),
            origin_scope_ceiling: DelegationScope {
                project_id: Some("proj-alpha".to_owned()),
                allowed_resources: vec!["repo:web".to_owned(), "doc:spec".to_owned()],
                max_forward_depth: 2,
            },
            hop_count: 0,
            visited_user_ids: vec!["emp-a".to_owned()],
        }
    }

    #[test]
    fn unbounded_handoffs_preserve_cycle_checks_and_legacy_ceilings() {
        let mut chain = sample_origin();
        let mut input = ForwardDelegationInput {
            current_recipient_user_id: "emp-b".into(),
            next_recipient_user_id: "peer-1".into(),
            claimed_origin_initiator_user_id: None,
            claimed_origin_outcome_ref: None,
            requested_scope: DelegationScope::default(),
        };
        for limit in [0, 2] {
            chain.origin_scope_ceiling.max_forward_depth = limit;
            chain.hop_count = limit;
            let err = validate_forward_delegation_origin_chain(&chain, &input).unwrap_err();
            assert_eq!(err.code(), "delegation_scope_exceeded");
        }
        chain.hop_count = 0;
        chain.origin_scope_ceiling.max_forward_depth = DelegationScope::UNLIMITED_FORWARD_DEPTH;
        for hop in 1..=20 {
            input.next_recipient_user_id = format!("peer-{hop}");
            chain = validate_forward_delegation_origin_chain(&chain, &input).unwrap();
            assert_eq!(chain.hop_count, hop);
            input
                .current_recipient_user_id
                .clone_from(&input.next_recipient_user_id);
        }
        input.next_recipient_user_id = "peer-1".into();
        let err = validate_forward_delegation_origin_chain(&chain, &input).unwrap_err();
        assert_eq!(err.code(), "delegation_origin_mismatch");
        chain.hop_count = u32::MAX;
        input.next_recipient_user_id = "new-peer".into();
        assert!(validate_forward_delegation_origin_chain(&chain, &input).is_ok());
    }

    #[test]
    fn forward_narrows_scope_and_blocks_cycles_depth_and_escalation() {
        let origin = sample_origin();
        let hop1 = validate_forward_delegation_origin_chain(
            &origin,
            &ForwardDelegationInput {
                current_recipient_user_id: "emp-b".to_owned(),
                next_recipient_user_id: "emp-c".to_owned(),
                claimed_origin_initiator_user_id: Some("emp-a".to_owned()),
                claimed_origin_outcome_ref: Some("outcome:123".to_owned()),
                requested_scope: DelegationScope {
                    project_id: Some("proj-alpha".to_owned()),
                    allowed_resources: vec!["repo:web".to_owned()],
                    max_forward_depth: 2,
                },
            },
        )
        .unwrap();
        assert_eq!(hop1.hop_count, 1);
        assert_eq!(
            hop1.origin_scope_ceiling.allowed_resources,
            vec!["repo:web"]
        );

        // Escalating back to doc:spec on hop2 fails because hop1 narrowed ceiling
        let esc = validate_forward_delegation_origin_chain(
            &hop1,
            &ForwardDelegationInput {
                current_recipient_user_id: "emp-c".to_owned(),
                next_recipient_user_id: "emp-d".to_owned(),
                claimed_origin_initiator_user_id: None,
                claimed_origin_outcome_ref: None,
                requested_scope: DelegationScope {
                    project_id: Some("proj-alpha".to_owned()),
                    allowed_resources: vec!["doc:spec".to_owned()],
                    max_forward_depth: 2,
                },
            },
        )
        .unwrap_err();
        assert_eq!(esc.code(), "delegation_scope_exceeded");

        // Cycle back to emp-a or emp-b fails
        let cyc = validate_forward_delegation_origin_chain(
            &hop1,
            &ForwardDelegationInput {
                current_recipient_user_id: "emp-c".to_owned(),
                next_recipient_user_id: "emp-b".to_owned(),
                claimed_origin_initiator_user_id: None,
                claimed_origin_outcome_ref: None,
                requested_scope: DelegationScope::default(),
            },
        )
        .unwrap_err();
        assert_eq!(cyc.code(), "delegation_origin_mismatch");

        // Crossing project fails
        let proj = validate_forward_delegation_origin_chain(
            &origin,
            &ForwardDelegationInput {
                current_recipient_user_id: "emp-b".to_owned(),
                next_recipient_user_id: "emp-c".to_owned(),
                claimed_origin_initiator_user_id: None,
                claimed_origin_outcome_ref: None,
                requested_scope: DelegationScope {
                    project_id: Some("proj-other".to_owned()),
                    allowed_resources: vec!["repo:web".to_owned()],
                    max_forward_depth: 2,
                },
            },
        )
        .unwrap_err();
        assert_eq!(proj.code(), "delegation_scope_exceeded");
    }

    #[test]
    fn delegation_fsm_rejects_late_receipts_on_terminal_states() {
        assert!(validate_delegation_transition("pending_acceptance", "accepted").is_ok());
        assert!(validate_delegation_transition("delivered", "verified_accepted").is_ok());
        let late = validate_delegation_transition("verified_accepted", "delivered").unwrap_err();
        assert_eq!(late.code(), "delegation_late_receipt_rejected");
    }
}
