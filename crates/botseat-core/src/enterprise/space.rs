//! Enterprise space capability matrices and deterministic `SpacePartitionKey` (`FP-077`).

use std::collections::BTreeSet;
use std::sync::RwLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{SpacePolicyState, SpaceType};
use crate::error::CoreError;
use crate::ids::sha256_hex;
use crate::space::{ENTERPRISE_EXIT_NOTICE_CAPABILITY, MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES};

/// Mandatory instance-level capabilities declared by an enterprise employee instance.
pub const MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES: &[&str] = &[
    "enterprise_model_lock_v1",
    "enterprise_disconnect_fail_closed_v1",
    "bot_ownership_guard_v1",
    "enterprise_bot_handover_v1",
    "enterprise_model_governance_v1",
];

/// Mandatory cross-employee collaboration capabilities.
pub const MANDATORY_ENTERPRISE_COLLAB_CAPABILITIES: &[&str] = &[
    "collab.delegation_origin_chain",
    "collab.minimal_outbound_sanitizer",
    "collab.revocation_abort",
    "collab.handover_manifest_sync",
];

/// Execution environment capabilities declared to Hub.
pub const EXECUTION_ENVIRONMENT_CAPABILITIES: &[&str] = &[
    "multi_computer_routing",
    "multi_computer_routing_v1",
    "isolation_tier_enforcement",
    "isolation_tier_enforcement_v1",
    "reclaim_preservation_gate",
    "reclaim_preservation_gate_v1",
];

/// Compute the effective mandatory client capability union:
/// `baseline ∪ (restricted_expired | exiting ? { enterprise_exit_notice_v1 } : ∅) ∪ hub_dynamic`.
pub fn compute_effective_mandatory_client_capabilities(
    policy_state: SpacePolicyState,
    hub_dynamic_mandatory: &[String],
) -> Vec<String> {
    let mut set: BTreeSet<String> = MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if matches!(
        policy_state,
        SpacePolicyState::RestrictedExpired | SpacePolicyState::Exiting
    ) {
        set.insert(ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned());
    }
    for cap in hub_dynamic_mandatory {
        let trimmed = cap.trim();
        if !trimmed.is_empty() {
            set.insert(trimmed.to_owned());
        }
    }
    set.into_iter().collect()
}

/// Normalize a server origin URL for `SpacePartitionKey`, rejecting embedded credentials and
/// invalid schemes.
pub fn normalize_space_origin(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "invalid_space_origin",
            "Server origin must not be empty",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = lower.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        ("http", r)
    } else {
        return Err(CoreError::validation(
            "invalid_space_origin",
            "Server origin must start with http:// or https://",
        ));
    };

    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return Err(CoreError::validation(
            "invalid_space_origin",
            "Server origin host must not be empty",
        ));
    }
    if authority.contains('@') {
        return Err(CoreError::validation(
            "invalid_space_origin",
            "Server origin must not contain embedded user credentials",
        ));
    }
    for bad in ['|', '\r', '\n', '\0'] {
        if authority.contains(bad) {
            return Err(CoreError::validation(
                "invalid_space_origin",
                "Server origin contains forbidden delimiter characters",
            ));
        }
    }

    // Strip default port if explicitly given
    let normalized_authority = match (scheme, authority.rsplit_once(':')) {
        ("https", Some((host, "443"))) if !host.is_empty() => host,
        ("http", Some((host, "80"))) if !host.is_empty() => host,
        _ => authority,
    };

    Ok(format!("{scheme}://{normalized_authority}"))
}

fn validate_partition_segment(label: &str, value: &str) -> Result<String, CoreError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "invalid_partition_segment",
            format!("{label} must not be empty"),
        ));
    }
    for bad in ['|', '\r', '\n', '\0'] {
        if trimmed.contains(bad) {
            return Err(CoreError::validation(
                "invalid_partition_segment",
                format!("{label} contains forbidden delimiter characters"),
            ));
        }
    }
    Ok(trimmed.to_owned())
}

/// Canonical client-side/server-side storage partition key guaranteeing absolute isolation across
/// spaces, servers, enterprises, and users (`FP-077`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpacePartitionKey {
    pub raw: String,
    pub sha256: String,
}

impl SpacePartitionKey {
    /// Build a validated deterministic partition key following `hub-protocol-contract.md` §2.3:
    /// - Personal: `personal|<lowercase_origin>|__personal__|<userId_or___local__>`
    /// - Enterprise: `enterprise|<lowercase_origin>|<enterpriseId>|<userId>`
    pub fn build(
        space_type: SpaceType,
        server_origin: &str,
        enterprise_id: Option<&str>,
        user_id: Option<&str>,
    ) -> Result<Self, CoreError> {
        let origin = normalize_space_origin(server_origin)?;
        let (ent_seg, user_seg) = match space_type {
            SpaceType::Personal => {
                let u = match user_id.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(v) => validate_partition_segment("userId", v)?,
                    None => "__local__".to_owned(),
                };
                ("__personal__".to_owned(), u)
            }
            SpaceType::Enterprise => {
                let ent = enterprise_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_partition_segment",
                            "enterpriseId is required for enterprise partition keys",
                        )
                    })?;
                let u = user_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_partition_segment",
                            "userId is required for enterprise partition keys",
                        )
                    })?;
                (
                    validate_partition_segment("enterpriseId", ent)?,
                    validate_partition_segment("userId", u)?,
                )
            }
        };

        let raw = format!(
            "{}|{}|{}|{}",
            space_type.as_str(),
            origin,
            ent_seg,
            user_seg
        );
        let sha256 = sha256_hex(raw.as_bytes());
        Ok(Self { raw, sha256 })
    }
}

/// Immutable snapshot of runtime enterprise policy state & dynamic Hub mandatory capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicySnapshot {
    pub policy_state: SpacePolicyState,
    pub extra_mandatory_client_capabilities: Vec<String>,
    pub ownership_reconciled: bool,
    pub consecutive_directive_poll_failures: u32,
}

/// Thread-safe, zero-IO runtime enterprise policy container shared across `botseat-server`,
/// `botseat-worker`, and `botseat-daemon` (`FP-077`, `FP-080`, `FP-081`).
#[derive(Debug)]
pub struct EnterpriseRuntimePolicy {
    inner: RwLock<RuntimePolicySnapshot>,
}

impl EnterpriseRuntimePolicy {
    pub fn new(
        initial_policy_state: SpacePolicyState,
        extra_mandatory_client_capabilities: Vec<String>,
        ownership_reconciled: bool,
    ) -> Self {
        let mut caps = extra_mandatory_client_capabilities;
        caps.retain(|c| !c.trim().is_empty());
        caps.sort();
        caps.dedup();
        Self {
            inner: RwLock::new(RuntimePolicySnapshot {
                policy_state: initial_policy_state,
                extra_mandatory_client_capabilities: caps,
                ownership_reconciled,
                consecutive_directive_poll_failures: 0,
            }),
        }
    }

    pub fn snapshot(&self) -> RuntimePolicySnapshot {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn policy_state(&self) -> SpacePolicyState {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .policy_state
    }

    pub fn extra_mandatory_client_capabilities(&self) -> Vec<String> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .extra_mandatory_client_capabilities
            .clone()
    }

    pub fn is_ownership_reconciled(&self) -> bool {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ownership_reconciled
    }

    /// Whether background job queues and routines may execute for this instance.
    /// In enterprise mode, Fail-Closed whenever startup ownership reconciliation has not completed
    /// or `policy_state` is not `Active`.
    pub fn is_background_consumption_allowed(&self, is_enterprise: bool) -> bool {
        if !is_enterprise {
            return true;
        }
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.ownership_reconciled && guard.policy_state == SpacePolicyState::Active
    }

    pub fn set_policy_state(&self, state: SpacePolicyState) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.policy_state = state;
    }

    pub fn set_extra_mandatory_client_capabilities(&self, caps: Vec<String>) {
        let mut normalized: Vec<String> = caps
            .into_iter()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty())
            .collect();
        normalized.sort();
        normalized.dedup();
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.extra_mandatory_client_capabilities = normalized;
    }

    pub fn merge_extra_mandatory_client_capabilities(&self, caps: &[String]) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        for cap in caps {
            let trimmed = cap.trim();
            if !trimmed.is_empty()
                && !guard
                    .extra_mandatory_client_capabilities
                    .iter()
                    .any(|c| c == trimmed)
            {
                guard
                    .extra_mandatory_client_capabilities
                    .push(trimmed.to_owned());
            }
        }
        guard.extra_mandatory_client_capabilities.sort();
    }

    /// Mark startup ownership reconciliation verified and restore `Active` if previously `PausedUnverified`.
    pub fn mark_ownership_reconciled(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.ownership_reconciled = true;
        if guard.policy_state == SpacePolicyState::PausedUnverified {
            guard.policy_state = SpacePolicyState::Active;
        }
    }

    /// Fail-Closed when startup ownership reconciliation fails (`authority_unverified`).
    pub fn mark_ownership_unverified(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.ownership_reconciled = false;
        guard.policy_state = SpacePolicyState::PausedUnverified;
    }

    /// Reset consecutive poll failure counter on successful Hub directive/policy poll.
    pub fn record_directive_poll_success(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.consecutive_directive_poll_failures = 0;
        if guard.ownership_reconciled && guard.policy_state == SpacePolicyState::PausedUnverified {
            guard.policy_state = SpacePolicyState::Active;
        }
    }

    /// Record a failed Hub directive poll; degrades `policy_state` to `PausedUnverified`
    /// once consecutive failures reach `degrade_threshold` (clamped >= 1).
    pub fn record_directive_poll_failure(&self, degrade_threshold: u32) -> u32 {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.consecutive_directive_poll_failures =
            guard.consecutive_directive_poll_failures.saturating_add(1);
        if guard.consecutive_directive_poll_failures >= degrade_threshold.max(1)
            && guard.policy_state == SpacePolicyState::Active
        {
            guard.policy_state = SpacePolicyState::PausedUnverified;
        }
        guard.consecutive_directive_poll_failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_key_normalizes_origins_and_isolates_spaces() {
        let p1 = SpacePartitionKey::build(
            SpaceType::Personal,
            "HTTPS://Local.Example:443/path",
            None,
            None,
        )
        .unwrap();
        let p2 = SpacePartitionKey::build(
            SpaceType::Personal,
            "https://local.example",
            None,
            Some("__local__"),
        )
        .unwrap();
        assert_eq!(
            p1.raw,
            "personal|https://local.example|__personal__|__local__"
        );
        assert_eq!(p1, p2);
        assert_eq!(p1.sha256.len(), 64);

        let e1 = SpacePartitionKey::build(
            SpaceType::Enterprise,
            "https://hub.corp.example:443/",
            Some("ent-1"),
            Some("emp-a"),
        )
        .unwrap();
        let e2 = SpacePartitionKey::build(
            SpaceType::Enterprise,
            "https://hub.corp.example",
            Some("ent-2"),
            Some("emp-a"),
        )
        .unwrap();
        assert_eq!(e1.raw, "enterprise|https://hub.corp.example|ent-1|emp-a");
        assert_ne!(e1.sha256, e2.sha256);

        // Reject embedded credentials and pipe delimiters
        assert!(
            SpacePartitionKey::build(
                SpaceType::Personal,
                "https://user:pass@evil.example",
                None,
                Some("u1"),
            )
            .is_err()
        );
        assert!(
            SpacePartitionKey::build(
                SpaceType::Enterprise,
                "https://hub.example",
                Some("ent|bad"),
                Some("u1"),
            )
            .is_err()
        );
    }

    #[test]
    fn effective_mandatory_capabilities_union_handles_exit_and_dynamic() {
        let active = compute_effective_mandatory_client_capabilities(SpacePolicyState::Active, &[]);
        assert!(!active.contains(&ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned()));

        let exiting = compute_effective_mandatory_client_capabilities(
            SpacePolicyState::Exiting,
            &["custom_hub_cap_v2".to_owned()],
        );
        assert!(exiting.contains(&ENTERPRISE_EXIT_NOTICE_CAPABILITY.to_owned()));
        assert!(exiting.contains(&"custom_hub_cap_v2".to_owned()));
    }
}
