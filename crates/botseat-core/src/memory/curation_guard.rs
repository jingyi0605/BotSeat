//! Server-side hard guardrails for daily memory curation turns (`Spec 005` §2.7 / §3.2.2).

use serde::{Deserialize, Serialize};

pub const MAX_CURATION_WRITE_BUDGET: u32 = 10;

/// Compute the maximum retire budget for a curation turn: `clamp(floor(total * 0.20), 3, 30)`.
pub fn compute_curation_retire_budget(initial_active_count: u32) -> u32 {
    let twenty_percent = initial_active_count / 5;
    twenty_percent.clamp(3, 30)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurationActionDecision {
    Allowed,
    Refused { reason: String, mark_partial: bool },
}

/// Mutable per-turn guardrail state enforced in server tool dispatch during curation runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCurationGuardState {
    pub initial_active_count: u32,
    pub max_retire_budget: u32,
    pub retired_count: u32,
    pub max_write_budget: u32,
    pub written_count: u32,
    pub wake_parent_used: bool,
    pub hit_guardrail: bool,
}

impl MemoryCurationGuardState {
    pub fn new(initial_active_count: u32) -> Self {
        Self {
            initial_active_count,
            max_retire_budget: compute_curation_retire_budget(initial_active_count),
            retired_count: 0,
            max_write_budget: MAX_CURATION_WRITE_BUDGET,
            written_count: 0,
            wake_parent_used: false,
            hit_guardrail: false,
        }
    }

    /// Check and record a `RetireMemory` attempt during a curation run.
    pub fn try_retire(&mut self, fact_origin: &str) -> CurationActionDecision {
        if fact_origin.eq_ignore_ascii_case("owner") {
            return CurationActionDecision::Refused {
                reason: "curation cannot retire owner-authored memory facts".to_owned(),
                mark_partial: false,
            };
        }
        if self.retired_count >= self.max_retire_budget {
            self.hit_guardrail = true;
            return CurationActionDecision::Refused {
                reason: format!(
                    "curation retire budget exhausted ({}/{})",
                    self.retired_count, self.max_retire_budget
                ),
                mark_partial: true,
            };
        }
        self.retired_count += 1;
        CurationActionDecision::Allowed
    }

    /// Check and record an `UpdateMemory` action during a curation run.
    /// `forget` and `replace` are unconditionally forbidden during curation.
    pub fn try_update_memory(&mut self, action: &str) -> CurationActionDecision {
        let lower = action.trim().to_ascii_lowercase();
        if lower == "forget" || lower == "replace" {
            return CurationActionDecision::Refused {
                reason: format!(
                    "curation forbids '{lower}'; use RetireMemory and add merged facts instead"
                ),
                mark_partial: false,
            };
        }
        if self.written_count >= self.max_write_budget {
            self.hit_guardrail = true;
            return CurationActionDecision::Refused {
                reason: format!(
                    "curation write budget exhausted ({}/{})",
                    self.written_count, self.max_write_budget
                ),
                mark_partial: true,
            };
        }
        self.written_count += 1;
        CurationActionDecision::Allowed
    }

    /// Allow `WakeParent` at most once per curation run to report unresolvable contradictions.
    pub fn try_wake_parent(&mut self) -> CurationActionDecision {
        if self.wake_parent_used {
            return CurationActionDecision::Refused {
                reason: "WakeParent can be invoked at most once per curation run".to_owned(),
                mark_partial: false,
            };
        }
        self.wake_parent_used = true;
        CurationActionDecision::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_budget_bounds_and_enforces_guardrails() {
        assert_eq!(compute_curation_retire_budget(0), 3);
        assert_eq!(compute_curation_retire_budget(10), 3);
        assert_eq!(compute_curation_retire_budget(50), 10);
        assert_eq!(compute_curation_retire_budget(200), 30);
        assert_eq!(compute_curation_retire_budget(1_000), 30);

        let mut guard = MemoryCurationGuardState::new(10);
        // Owner fact cannot be retired
        assert!(matches!(
            guard.try_retire("owner"),
            CurationActionDecision::Refused {
                mark_partial: false,
                ..
            }
        ));
        // Retire up to budget 3
        for _ in 0..3 {
            assert_eq!(guard.try_retire("extract"), CurationActionDecision::Allowed);
        }
        assert!(matches!(
            guard.try_retire("tool"),
            CurationActionDecision::Refused {
                mark_partial: true,
                ..
            }
        ));
        assert!(guard.hit_guardrail);

        // forget / replace always refused
        assert!(matches!(
            guard.try_update_memory("forget"),
            CurationActionDecision::Refused { .. }
        ));
        assert!(matches!(
            guard.try_update_memory("replace"),
            CurationActionDecision::Refused { .. }
        ));

        // write budget max 10
        for _ in 0..10 {
            assert_eq!(
                guard.try_update_memory("add"),
                CurationActionDecision::Allowed
            );
        }
        assert!(matches!(
            guard.try_update_memory("add"),
            CurationActionDecision::Refused {
                mark_partial: true,
                ..
            }
        ));

        // wake parent max 1
        assert_eq!(guard.try_wake_parent(), CurationActionDecision::Allowed);
        assert!(matches!(
            guard.try_wake_parent(),
            CurationActionDecision::Refused { .. }
        ));
    }
}
