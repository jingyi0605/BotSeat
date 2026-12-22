//! Contract conflict detection, deterministic content hashing, PlanTask DAG validation,
//! post-approval lock checks, orthogonal schedule/defer validation, and model precedence (`FP-039`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{SpaceType, VerificationMethod, WorkItemExecutorType};
use crate::error::CoreError;
use crate::ids::sha256_hex;
use crate::outcome::errors::OutcomeErrors;
use crate::space::{SpaceContext, SpacePolicyGuard};

/// Maximum number of tasks allowed in a single `SavePlan` call.
pub const MAX_PLAN_TASKS: usize = 20;
/// Maximum estimate in minutes for a work item (7 days = 10,080 minutes).
pub const MAX_ESTIMATE_MINUTES: i32 = 10_080;

/// Contract criterion input inside a contract revision draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContractCriterionInput {
    pub ordinal: i32,
    pub statement: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default = "default_verification_method")]
    pub verification_method: VerificationMethod,
    #[serde(default = "default_true")]
    pub evidence_required: bool,
}

fn default_true() -> bool {
    true
}

fn default_verification_method() -> VerificationMethod {
    VerificationMethod::HumanReview
}

/// Included / excluded boundaries in a contract revision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContractBoundaries {
    #[serde(default)]
    pub included: Vec<String>,
    #[serde(default)]
    pub excluded: Vec<String>,
}

/// Structured contract payload persisted in `outcome_contract_revisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContractDraft {
    pub title: String,
    pub goal_statement: String,
    #[serde(default)]
    pub goal: Vec<String>,
    #[serde(default)]
    pub boundaries: ContractBoundaries,
    #[serde(default)]
    pub criteria: Vec<ContractCriterionInput>,
    #[serde(default)]
    pub execution_bot_id: Option<Uuid>,
    #[serde(default)]
    pub budget: Option<Value>,
}

/// Blocking or advisory conflict detected on a contract draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContractConflict {
    pub code: String,
    pub blocking: bool,
    pub message: String,
}

/// Detect blocking contract conflicts (`missing_acceptance`, `goal_boundary_conflict`,
/// `ambiguous_scope`) before creating or approving a revision.
pub fn detect_contract_conflicts(
    draft: &ContractDraft,
) -> Result<Vec<ContractConflict>, CoreError> {
    if draft.title.trim().is_empty() {
        return Err(OutcomeErrors::contract_title_required(
            "Contract revision title must not be empty",
        ));
    }

    let mut conflicts = Vec::new();

    if draft.goal_statement.trim().is_empty() && draft.goal.iter().all(|g| g.trim().is_empty()) {
        conflicts.push(ContractConflict {
            code: "ambiguous_scope".to_owned(),
            blocking: true,
            message: "Contract goal statement is empty or ambiguous".to_owned(),
        });
    }

    let has_required_criteria = draft
        .criteria
        .iter()
        .any(|c| c.required && !c.statement.trim().is_empty());
    if !has_required_criteria {
        conflicts.push(ContractConflict {
            code: "missing_acceptance".to_owned(),
            blocking: true,
            message: "Contract must define at least one required acceptance criterion".to_owned(),
        });
    }

    // Check overlap between included & excluded boundaries or goal & excluded boundaries
    let excluded_norm: BTreeSet<String> = draft
        .boundaries
        .excluded
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    for inc in &draft.boundaries.included {
        let norm = inc.trim().to_ascii_lowercase();
        if !norm.is_empty() && excluded_norm.contains(&norm) {
            conflicts.push(ContractConflict {
                code: "goal_boundary_conflict".to_owned(),
                blocking: true,
                message: format!(
                    "Boundary item '{}' appears in both included and excluded",
                    inc.trim()
                ),
            });
        }
    }

    let goal_norm = draft.goal_statement.trim().to_ascii_lowercase();
    for excl in &excluded_norm {
        if !excl.is_empty() && excl.len() >= 4 && goal_norm == *excl {
            conflicts.push(ContractConflict {
                code: "goal_boundary_conflict".to_owned(),
                blocking: true,
                message: format!("Goal statement directly contradicts excluded boundary '{excl}'"),
            });
        }
    }

    Ok(conflicts)
}

/// Compute a deterministic SHA-256 hash over normalized contract content (excluding schedule fields).
pub fn compute_contract_hash(draft: &ContractDraft) -> String {
    let mut criteria_norm: Vec<(i32, String, bool, &str, bool)> = draft
        .criteria
        .iter()
        .map(|c| {
            (
                c.ordinal,
                c.statement.trim().to_owned(),
                c.required,
                c.verification_method.as_str(),
                c.evidence_required,
            )
        })
        .collect();
    criteria_norm.sort_by_key(|c| c.0);

    let canonical = serde_json::json!({
        "title": draft.title.trim(),
        "goalStatement": draft.goal_statement.trim(),
        "goal": draft.goal.iter().map(|s| s.trim()).collect::<Vec<_>>(),
        "included": draft.boundaries.included.iter().map(|s| s.trim()).collect::<Vec<_>>(),
        "excluded": draft.boundaries.excluded.iter().map(|s| s.trim()).collect::<Vec<_>>(),
        "criteria": criteria_norm,
        "executionBotId": draft.execution_bot_id,
        "budget": draft.budget,
    });
    let serialized = serde_json::to_vec(&canonical).unwrap_or_default();
    sha256_hex(&serialized)
}

/// Nature of an execution task: `deliverable` supports 1x auto-review rejection;
/// `action` has external side effects and must NEVER be auto-rejected/reworked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemNature {
    Deliverable,
    Action,
}

/// A task node inside an Outcome execution plan (`SavePlan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanTask {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default = "default_executor_type")]
    pub executor_type: WorkItemExecutorType,
    #[serde(default = "default_nature")]
    pub nature: WorkItemNature,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub criterion_ordinals: Vec<i32>,
    #[serde(default)]
    pub start_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub estimate_minutes: Option<i32>,
}

fn default_executor_type() -> WorkItemExecutorType {
    WorkItemExecutorType::Agent
}

fn default_nature() -> WorkItemNature {
    WorkItemNature::Deliverable
}

/// Validate a task plan DAG (`FP-039` Req 2.3):
/// - 1..=20 tasks
/// - unique non-empty keys
/// - all `depends_on` references exist and graph is acyclic (`plan_cycle`)
/// - all `required_criterion_ordinals` are covered (`plan_uncovered_criteria`)
/// - schedule bounds (`dueAt >= startAt`, `estimateMinutes in 1..=10080`)
///
/// Returns keys in deterministic topological order.
pub fn validate_plan_dag(
    tasks: &[PlanTask],
    required_criterion_ordinals: &[i32],
) -> Result<Vec<String>, CoreError> {
    if tasks.is_empty() {
        return Err(OutcomeErrors::invalid_request(
            "Plan must contain at least one task",
        ));
    }
    if tasks.len() > MAX_PLAN_TASKS {
        return Err(OutcomeErrors::invalid_request(format!(
            "Plan exceeds maximum of {MAX_PLAN_TASKS} tasks"
        )));
    }

    let mut keys = BTreeSet::new();
    for task in tasks {
        let k = task.key.trim();
        if k.is_empty() || k.len() > 64 {
            return Err(OutcomeErrors::invalid_request(
                "Plan task key must be 1..=64 characters",
            ));
        }
        if !keys.insert(k.to_owned()) {
            return Err(OutcomeErrors::invalid_request(format!(
                "Duplicate plan task key '{k}'"
            )));
        }
        if task.title.trim().is_empty() {
            return Err(OutcomeErrors::invalid_request(format!(
                "Plan task '{k}' must have a non-empty title"
            )));
        }
        if let (Some(start), Some(due)) = (task.start_at, task.due_at)
            && due < start
        {
            return Err(OutcomeErrors::invalid_schedule(format!(
                "Plan task '{k}' has dueAt earlier than startAt"
            )));
        }
        if let Some(est) = task.estimate_minutes
            && !(1..=MAX_ESTIMATE_MINUTES).contains(&est)
        {
            return Err(OutcomeErrors::invalid_schedule(format!(
                "Plan task '{k}' estimateMinutes must be within 1..={MAX_ESTIMATE_MINUTES}"
            )));
        }
    }

    // Build adjacency list and in-degrees for Kahn's algorithm.
    let mut in_degree: BTreeMap<String, usize> = keys.iter().map(|k| (k.clone(), 0)).collect();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for task in tasks {
        let k = task.key.trim().to_owned();
        let mut seen_deps = BTreeSet::new();
        for dep in &task.depends_on {
            let d = dep.trim();
            if d == k {
                return Err(OutcomeErrors::plan_cycle(format!(
                    "Plan task '{k}' cannot depend on itself"
                )));
            }
            if !keys.contains(d) {
                return Err(OutcomeErrors::invalid_request(format!(
                    "Plan task '{k}' depends on unknown task '{d}'"
                )));
            }
            if seen_deps.insert(d.to_owned()) {
                *in_degree.entry(k.clone()).or_insert(0) += 1;
                dependents.entry(d.to_owned()).or_default().push(k.clone());
            }
        }
    }

    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter_map(|(k, &deg)| if deg == 0 { Some(k.clone()) } else { None })
        .collect();
    let mut topo = Vec::with_capacity(tasks.len());

    while let Some(node) = queue.pop_front() {
        topo.push(node.clone());
        if let Some(children) = dependents.get(&node) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
    }

    if topo.len() != tasks.len() {
        return Err(OutcomeErrors::plan_cycle(
            "Task plan contains a dependency cycle",
        ));
    }

    // Verify all required criteria are covered by at least one task.
    if !required_criterion_ordinals.is_empty() {
        let covered: BTreeSet<i32> = tasks
            .iter()
            .flat_map(|t| t.criterion_ordinals.iter().copied())
            .collect();
        let uncovered: Vec<i32> = required_criterion_ordinals
            .iter()
            .copied()
            .filter(|ord| !covered.contains(ord))
            .collect();
        if !uncovered.is_empty() {
            return Err(OutcomeErrors::plan_uncovered_criteria(
                "Plan does not cover all required acceptance criteria",
                serde_json::json!({ "uncoveredCriteria": uncovered }),
            ));
        }
    }

    Ok(topo)
}

/// Existing work item snapshot for validating post-approval `SavePlan` mutations (`FP-039` Req 2.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingWorkItemLockInfo {
    pub plan_key: String,
    pub status: String,
    pub title: String,
    pub instructions: Option<String>,
    pub bot_id: Option<Uuid>,
    pub depends_on: Vec<String>,
}

/// Enforce that once a contract is approved, `SavePlan` may only add new tasks or modify/remove
/// tasks still in `queued` status. Modifying or removing started/completed tasks returns `409 plan_task_locked`.
pub fn validate_post_approval_plan_update(
    existing_items: &[ExistingWorkItemLockInfo],
    proposed_tasks: &[PlanTask],
) -> Result<(), CoreError> {
    let proposed_map: BTreeMap<&str, &PlanTask> =
        proposed_tasks.iter().map(|t| (t.key.trim(), t)).collect();

    for item in existing_items {
        if item.status == "queued" {
            continue;
        }
        let Some(proposed) = proposed_map.get(item.plan_key.as_str()) else {
            return Err(OutcomeErrors::plan_task_locked(format!(
                "Cannot remove started/finished task '{}' (status '{}')",
                item.plan_key, item.status
            )));
        };
        let mut existing_deps = item.depends_on.clone();
        existing_deps.sort();
        let mut proposed_deps = proposed.depends_on.clone();
        proposed_deps.sort();

        if proposed.title.trim() != item.title.trim()
            || proposed.instructions.as_deref().map(str::trim)
                != item.instructions.as_deref().map(str::trim)
            || proposed.bot_id != item.bot_id
            || proposed_deps != existing_deps
        {
            return Err(OutcomeErrors::plan_task_locked(format!(
                "Cannot modify started/finished task '{}' (status '{}')",
                item.plan_key, item.status
            )));
        }
    }
    Ok(())
}

/// Validate orthogonal schedule update (`PUT /work-items/:wid/schedule`) (`FP-039` Req 2.5).
pub fn validate_work_item_schedule_edit(
    executor_type: WorkItemExecutorType,
    status: &str,
    has_submitted_receipt: bool,
    scheduled_at: Option<DateTime<Utc>>,
    due_at: Option<DateTime<Utc>>,
    estimate_minutes: Option<i32>,
) -> Result<(), CoreError> {
    match executor_type {
        WorkItemExecutorType::Agent | WorkItemExecutorType::RemoteDelegation => {
            if status != "queued" {
                return Err(OutcomeErrors::schedule_not_editable(format!(
                    "Agent work item schedule can only be edited while 'queued' (current: '{status}')"
                )));
            }
        }
        WorkItemExecutorType::Human => {
            if has_submitted_receipt
                || matches!(
                    status,
                    "submitted" | "review_pending" | "accepted" | "cancelled"
                )
            {
                return Err(OutcomeErrors::schedule_not_editable(
                    "Human work item schedule cannot be edited after receipt submission",
                ));
            }
        }
    }
    if let (Some(s), Some(d)) = (scheduled_at, due_at)
        && d < s
    {
        return Err(OutcomeErrors::invalid_schedule(
            "dueAt must not be earlier than scheduledAt",
        ));
    }
    if let Some(est) = estimate_minutes
        && !(1..=MAX_ESTIMATE_MINUTES).contains(&est)
    {
        return Err(OutcomeErrors::invalid_schedule(format!(
            "estimateMinutes must be within 1..={MAX_ESTIMATE_MINUTES}"
        )));
    }
    Ok(())
}

/// Policy constraints for `DeferWorkItem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeferPolicy {
    pub max_defers: u32,
    pub max_defer_hours: i64,
}

impl Default for DeferPolicy {
    fn default() -> Self {
        Self {
            max_defers: 3,
            max_defer_hours: 168, // 7 days
        }
    }
}

/// Validate `DeferWorkItem` invocation against policy without touching the contract (`FP-039` Req 2.5).
pub fn validate_defer_work_item(
    current_defer_count: u32,
    now: DateTime<Utc>,
    resume_at: DateTime<Utc>,
    policy: DeferPolicy,
) -> Result<(), CoreError> {
    if current_defer_count >= policy.max_defers {
        return Err(OutcomeErrors::defer_limit_reached(format!(
            "Work item has reached the maximum defer limit of {}",
            policy.max_defers
        )));
    }
    if resume_at <= now {
        return Err(OutcomeErrors::invalid_schedule(
            "resumeAt must be strictly in the future",
        ));
    }
    if resume_at > now + Duration::hours(policy.max_defer_hours) {
        return Err(OutcomeErrors::invalid_schedule(format!(
            "resumeAt exceeds maximum defer window of {} hours",
            policy.max_defer_hours
        )));
    }
    Ok(())
}

/// Resolve the effective inference model for an Outcome thread turn following strict precedence:
/// `subagent_parent_model > role_override_model > bot_model > global_default_model`.
/// In Enterprise spaces, any employee-supplied custom role/model override is rejected with `403`.
pub fn resolve_outcome_turn_model(
    space_ctx: &SpaceContext,
    subagent_parent_model: Option<&str>,
    role_override_model: Option<&str>,
    bot_model: Option<&str>,
    global_default_model: Option<&str>,
) -> Result<Option<String>, CoreError> {
    if space_ctx.space_type == SpaceType::Enterprise && role_override_model.is_some() {
        SpacePolicyGuard::check_model_config_write(space_ctx)?;
    }
    let chosen = subagent_parent_model
        .or(role_override_model)
        .or(bot_model)
        .or(global_default_model)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(chosen)
}
