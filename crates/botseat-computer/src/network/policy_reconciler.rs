//! Reconciles `ComputerNetworkPolicy` + local private model endpoints into kernel rules,
//! skipping redundant reloads when unchanged and retaining last good rules on error (`FP-053`).

use std::sync::Mutex;

use botseat_core::network_policy::{
    ComputerNetworkPolicy, PrivateModelEndpoint, extract_private_model_endpoints,
};
use serde::{Deserialize, Serialize};

use crate::network::nft_rules::{NftRulePlan, render_nftables_ruleset};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyApplyStatus {
    pub state: String,
    pub applied_revision: Option<i64>,
    pub policy_revision: i64,
    pub model_endpoint_count: usize,
    pub error: Option<String>,
}

struct ReconcilerState {
    last_applied_policy: Option<ComputerNetworkPolicy>,
    last_applied_endpoints: Vec<PrivateModelEndpoint>,
    last_good_ruleset: Option<String>,
    status: PolicyApplyStatus,
}

pub struct NetworkPolicyReconciler {
    inner: Mutex<ReconcilerState>,
}

impl Default for NetworkPolicyReconciler {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkPolicyReconciler {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ReconcilerState {
                last_applied_policy: None,
                last_applied_endpoints: Vec::new(),
                last_good_ruleset: None,
                status: PolicyApplyStatus {
                    state: "pending".to_owned(),
                    applied_revision: None,
                    policy_revision: 1,
                    model_endpoint_count: 0,
                    error: None,
                },
            }),
        }
    }

    pub fn status(&self) -> PolicyApplyStatus {
        self.inner.lock().expect("reconciler mutex").status.clone()
    }

    pub fn last_good_ruleset(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("reconciler mutex")
            .last_good_ruleset
            .clone()
    }

    pub fn last_applied_policy(&self) -> Option<ComputerNetworkPolicy> {
        self.inner
            .lock()
            .expect("reconciler mutex")
            .last_applied_policy
            .clone()
    }

    /// Reconcile policy + model URLs; returns `Ok(true)` if kernel rules were actually re-applied,
    /// `Ok(false)` if unchanged (e.g., cloud-only model refresh), or `Err` while retaining the
    /// previous known-good ruleset and reporting `state = "error"`.
    pub fn reconcile_with<F>(
        &self,
        policy: &ComputerNetworkPolicy,
        model_base_urls: &[String],
        mut apply_fn: F,
    ) -> Result<bool, String>
    where
        F: FnMut(&NftRulePlan) -> Result<(), String>,
    {
        let private_eps = extract_private_model_endpoints(model_base_urls);
        let mut guard = self.inner.lock().expect("reconciler mutex");

        if guard.last_applied_policy.as_ref() == Some(policy)
            && guard.last_applied_endpoints == private_eps
            && guard.status.state == "applied"
        {
            return Ok(false);
        }

        guard.status.state = "applying".to_owned();
        guard.status.policy_revision = policy.revision;
        guard.status.model_endpoint_count = private_eps.len();

        let plan = render_nftables_ruleset(policy, &private_eps, None, 8787, None);
        match apply_fn(&plan) {
            Ok(()) => {
                guard.last_applied_policy = Some(policy.clone());
                guard.last_applied_endpoints = private_eps;
                guard.last_good_ruleset = Some(plan.ruleset);
                guard.status = PolicyApplyStatus {
                    state: "applied".to_owned(),
                    applied_revision: Some(policy.revision),
                    policy_revision: policy.revision,
                    model_endpoint_count: plan.model_endpoint_count,
                    error: None,
                };
                Ok(true)
            }
            Err(err) => {
                // Keep last_good_ruleset untouched and report honest error state.
                guard.status.state = "error".to_owned();
                guard.status.error = Some(err.clone());
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_reload_on_cloud_model_change_and_retains_last_good_on_error() {
        let rec = NetworkPolicyReconciler::new();
        let pol = ComputerNetworkPolicy::default();

        let mut applies = 0usize;
        assert!(
            rec.reconcile_with(&pol, &["http://192.168.1.10:11434/v1".into()], |_| {
                applies += 1;
                Ok(())
            })
            .unwrap()
        );
        assert_eq!(applies, 1);

        // Adding a cloud URL does not change private endpoints -> MUST skip kernel reload!
        assert!(
            !rec.reconcile_with(
                &pol,
                &[
                    "http://192.168.1.10:11434/v1".into(),
                    "https://api.openai.com/v1".into()
                ],
                |_| {
                    applies += 1;
                    Ok(())
                }
            )
            .unwrap()
        );
        assert_eq!(applies, 1);

        let good_snapshot = rec.last_good_ruleset().unwrap();

        // Failed apply on revision 2 preserves last good ruleset & reports state="error"
        let mut pol2 = pol.clone();
        pol2.revision = 2;
        assert!(
            rec.reconcile_with(&pol2, &[], |_| Err("nft failed".into()))
                .is_err()
        );
        assert_eq!(rec.status().state, "error");
        assert_eq!(rec.status().applied_revision, Some(1));
        assert_eq!(rec.last_good_ruleset().unwrap(), good_snapshot);
    }
}
