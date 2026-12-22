//! Coordinated group mode rules: 24-member routing, wake policy, tool stratification,
//! `DelegateGroupWork` validation, `GroupGoal` stage review FSM, and shared group memory (`FP-034`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::group::routing::{GroupMemberDescriptor, extract_mentioned_bot_ids, mentions_all};
use crate::group::tasks::normalize_group_task_title_key;

pub const MAX_COORDINATED_MEMBERS: usize = 24;
pub const MAX_DELEGATION_ASSIGNMENTS: usize = 30;
pub const MAX_GROUP_GOAL_TITLE_CHARS: usize = 200;
pub const MAX_GROUP_GOAL_CRITERIA_CHARS: usize = 4_000;
pub const MAX_GROUP_GOAL_STAGES: usize = 30;
pub const MAX_GROUP_MEMORY_CHARS: usize = 8_000;

/// Tools visible and callable ONLY by the coordinator bot in a coordinated group.
pub const COORDINATOR_ONLY_TOOLS: &[&str] = &[
    "DelegateGroupWork",
    "SetGroupGoal",
    "ReviewGroupStage",
    "UpdateGroupMemory",
];

/// Coordination tool exposed to ordinary members (and also callable by coordinator when reporting).
pub const MEMBER_ONLY_COORDINATION_TOOLS: &[&str] = &["ReportGroupWork"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WakePolicy {
    #[default]
    ChiefFirst,
    AllTurns,
}

impl WakePolicy {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ChiefFirst => "chief_first",
            Self::AllTurns => "all_turns",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "chief_first" => Ok(Self::ChiefFirst),
            "all_turns" => Ok(Self::AllTurns),
            other => Err(CoreError::validation(
                "invalid_request",
                format!("Invalid wakePolicy '{other}'; expected 'chief_first' or 'all_turns'"),
            )),
        }
    }
}

/// Pure router for user messages arriving in a `coordinated` group:
/// - `@all` -> all members
/// - `@member` -> only mentioned members
/// - no `@` -> `chief_first` wakes ONLY coordinator; `all_turns` wakes all members
pub fn resolve_coordinated_responder_ids(
    content: &str,
    members: &[GroupMemberDescriptor],
    coordinator_bot_id: Uuid,
    wake_policy: WakePolicy,
) -> Vec<Uuid> {
    let mut ordered = members.to_vec();
    ordered.sort_by_key(|m| (m.ordinal, m.bot_id));

    if mentions_all(content) {
        return ordered.into_iter().map(|m| m.bot_id).collect();
    }

    let mentioned = extract_mentioned_bot_ids(content, &ordered);
    if !mentioned.is_empty() {
        return mentioned;
    }

    match wake_policy {
        WakePolicy::ChiefFirst => {
            if ordered.iter().any(|m| m.bot_id == coordinator_bot_id) {
                vec![coordinator_bot_id]
            } else {
                ordered.first().map(|m| vec![m.bot_id]).unwrap_or_default()
            }
        }
        WakePolicy::AllTurns => ordered.into_iter().map(|m| m.bot_id).collect(),
    }
}

pub fn is_coordinator_only_tool(tool_name: &str) -> bool {
    COORDINATOR_ONLY_TOOLS.contains(&tool_name)
}

/// Return coordination tools visible to a bot in a coordinated group.
/// Ordinary members NEVER see `DelegateGroupWork`, `SetGroupGoal`, `ReviewGroupStage`, or `UpdateGroupMemory`.
pub fn visible_coordination_tools(is_coordinator: bool) -> Vec<&'static str> {
    if is_coordinator {
        let mut out = COORDINATOR_ONLY_TOOLS.to_vec();
        out.extend_from_slice(MEMBER_ONLY_COORDINATION_TOOLS);
        out
    } else {
        MEMBER_ONLY_COORDINATION_TOOLS.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationAssignmentInput {
    pub bot_id: Uuid,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Validate `DelegateGroupWork` assignments: 1..=30 items, unique normalized titles, valid member bot IDs.
pub fn validate_delegation_assignments(
    assignments: &[DelegationAssignmentInput],
    member_bot_ids: &BTreeSet<Uuid>,
) -> Result<(), CoreError> {
    if assignments.is_empty() || assignments.len() > MAX_DELEGATION_ASSIGNMENTS {
        return Err(CoreError::validation(
            "invalid_request",
            format!("DelegateGroupWork requires 1..={MAX_DELEGATION_ASSIGNMENTS} assignments"),
        ));
    }
    let mut seen_titles = BTreeSet::new();
    for a in assignments {
        if !member_bot_ids.contains(&a.bot_id) {
            return Err(CoreError::conflict(
                "group_task_assignee_invalid",
                format!("Assigned bot {} is not a member of this group", a.bot_id),
            ));
        }
        let key = normalize_group_task_title_key(&a.title);
        if key.is_empty() || a.title.chars().count() > 200 {
            return Err(CoreError::validation(
                "invalid_request",
                "Assignment title must be 1..=200 characters",
            ));
        }
        if !seen_titles.insert(key) {
            return Err(CoreError::conflict(
                "group_task_duplicate",
                format!("Duplicate assignment title '{}'", a.title),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupGoalStatus {
    Drafting,
    Active,
    Paused,
    Complete,
    Stopped,
}

impl GroupGoalStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Drafting => "drafting",
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Complete => "complete",
            Self::Stopped => "stopped",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "drafting" => Ok(Self::Drafting),
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "complete" => Ok(Self::Complete),
            "stopped" => Ok(Self::Stopped),
            other => Err(CoreError::validation(
                "invalid_request",
                format!("Invalid group goal status '{other}'"),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupGoalStageStatus {
    Pending,
    Passed,
    Rework,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupGoalStage {
    pub title: String,
    pub status: GroupGoalStageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupGoalReviewDecision {
    Pass { evidence: String },
    Rework { reason: String },
}

pub fn validate_group_goal_input(
    title: &str,
    criteria: Option<&str>,
    stages: &[String],
) -> Result<Vec<GroupGoalStage>, CoreError> {
    let tlen = title.trim().chars().count();
    if tlen == 0 || tlen > MAX_GROUP_GOAL_TITLE_CHARS {
        return Err(CoreError::validation(
            "invalid_request",
            format!("GroupGoal title must be 1..={MAX_GROUP_GOAL_TITLE_CHARS} chars"),
        ));
    }
    if let Some(c) = criteria
        && c.chars().count() > MAX_GROUP_GOAL_CRITERIA_CHARS
    {
        return Err(CoreError::validation(
            "invalid_request",
            format!("GroupGoal criteria exceeds {MAX_GROUP_GOAL_CRITERIA_CHARS} chars"),
        ));
    }
    if stages.len() > MAX_GROUP_GOAL_STAGES {
        return Err(CoreError::validation(
            "invalid_request",
            format!("GroupGoal stages cannot exceed {MAX_GROUP_GOAL_STAGES}"),
        ));
    }
    let mut out = Vec::with_capacity(stages.len());
    for s in stages {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_GROUP_GOAL_TITLE_CHARS {
            return Err(CoreError::validation(
                "invalid_request",
                format!("Each stage title must be 1..={MAX_GROUP_GOAL_TITLE_CHARS} chars"),
            ));
        }
        out.push(GroupGoalStage {
            title: trimmed.to_owned(),
            status: GroupGoalStageStatus::Pending,
            evidence: None,
            rework_reason: None,
        });
    }
    Ok(out)
}

/// Apply `ReviewGroupStage` to a `GroupGoal`.
/// - Rejects goals not in `drafting` or `active` status.
/// - `pass` requires non-empty `evidence`; `rework` requires non-empty `reason`.
/// - Automatically transitions goal status to `complete` when all stages are `passed`.
pub fn apply_group_goal_review(
    current_status: GroupGoalStatus,
    stages: &[GroupGoalStage],
    stage_index: usize,
    decision: GroupGoalReviewDecision,
) -> Result<(GroupGoalStatus, Vec<GroupGoalStage>), CoreError> {
    if !matches!(
        current_status,
        GroupGoalStatus::Drafting | GroupGoalStatus::Active
    ) {
        return Err(CoreError::conflict(
            "group_goal_not_reviewable",
            format!(
                "GroupGoal in status '{}' cannot be reviewed; reset via SetGroupGoal first",
                current_status.as_str()
            ),
        ));
    }
    if stage_index >= stages.len() {
        return Err(CoreError::validation(
            "invalid_request",
            format!(
                "stage_index {stage_index} out of bounds (len={})",
                stages.len()
            ),
        ));
    }

    let mut next_stages = stages.to_vec();
    match decision {
        GroupGoalReviewDecision::Pass { evidence } => {
            let trimmed = evidence.trim();
            if trimmed.is_empty() {
                return Err(CoreError::validation(
                    "invalid_request",
                    "ReviewGroupStage pass requires non-empty evidence",
                ));
            }
            next_stages[stage_index].status = GroupGoalStageStatus::Passed;
            next_stages[stage_index].evidence = Some(trimmed.to_owned());
            next_stages[stage_index].rework_reason = None;
        }
        GroupGoalReviewDecision::Rework { reason } => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                return Err(CoreError::validation(
                    "invalid_request",
                    "ReviewGroupStage rework requires non-empty reason",
                ));
            }
            next_stages[stage_index].status = GroupGoalStageStatus::Rework;
            next_stages[stage_index].rework_reason = Some(trimmed.to_owned());
        }
    }

    let all_passed = !next_stages.is_empty()
        && next_stages
            .iter()
            .all(|s| s.status == GroupGoalStageStatus::Passed);
    let next_status = if all_passed {
        GroupGoalStatus::Complete
    } else {
        GroupGoalStatus::Active
    };

    Ok((next_status, next_stages))
}

/// Validate shared group memory (`UpdateGroupMemory`, ≤ 8,000 chars).
pub fn validate_group_memory(content: &str) -> Result<String, CoreError> {
    if content.chars().count() > MAX_GROUP_MEMORY_CHARS {
        return Err(CoreError::validation(
            "invalid_request",
            format!("Group memory cannot exceed {MAX_GROUP_MEMORY_CHARS} characters"),
        ));
    }
    Ok(content.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinated_routing_and_tool_visibility_and_goal_review() {
        let chief = Uuid::now_v7();
        let m1 = Uuid::now_v7();
        let m2 = Uuid::now_v7();
        let members = vec![
            GroupMemberDescriptor {
                bot_id: chief,
                name: "Chief".to_owned(),
                ordinal: 0,
            },
            GroupMemberDescriptor {
                bot_id: m1,
                name: "Worker1".to_owned(),
                ordinal: 1,
            },
            GroupMemberDescriptor {
                bot_id: m2,
                name: "Worker2".to_owned(),
                ordinal: 2,
            },
        ];

        assert_eq!(
            resolve_coordinated_responder_ids(
                "Start project",
                &members,
                chief,
                WakePolicy::ChiefFirst
            ),
            vec![chief]
        );
        assert_eq!(
            resolve_coordinated_responder_ids(
                "Start project",
                &members,
                chief,
                WakePolicy::AllTurns
            ),
            vec![chief, m1, m2]
        );
        assert_eq!(
            resolve_coordinated_responder_ids(
                "Hey @Worker2",
                &members,
                chief,
                WakePolicy::ChiefFirst
            ),
            vec![m2]
        );
        assert_eq!(
            resolve_coordinated_responder_ids(
                "@all assemble",
                &members,
                chief,
                WakePolicy::ChiefFirst
            ),
            vec![chief, m1, m2]
        );

        let member_tools = visible_coordination_tools(false);
        assert_eq!(member_tools, vec!["ReportGroupWork"]);
        for coord_tool in COORDINATOR_ONLY_TOOLS {
            assert!(!member_tools.contains(coord_tool));
        }

        let stages = validate_group_goal_input(
            "Launch v2",
            Some("All tests pass"),
            &["Design".to_owned(), "Verify".to_owned()],
        )
        .unwrap();

        // Missing evidence rejected
        assert!(
            apply_group_goal_review(
                GroupGoalStatus::Drafting,
                &stages,
                0,
                GroupGoalReviewDecision::Pass {
                    evidence: "  ".to_owned()
                }
            )
            .is_err()
        );

        // Pass stage 0 -> active
        let (st1, stages1) = apply_group_goal_review(
            GroupGoalStatus::Drafting,
            &stages,
            0,
            GroupGoalReviewDecision::Pass {
                evidence: "Spec signed off".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(st1, GroupGoalStatus::Active);

        // Pass stage 1 -> complete
        let (st2, stages2) = apply_group_goal_review(
            st1,
            &stages1,
            1,
            GroupGoalReviewDecision::Pass {
                evidence: "CI green".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(st2, GroupGoalStatus::Complete);

        // Completed goal rejects further review
        assert!(
            apply_group_goal_review(
                st2,
                &stages2,
                0,
                GroupGoalReviewDecision::Rework {
                    reason: "late".to_owned()
                }
            )
            .is_err()
        );
    }
}
