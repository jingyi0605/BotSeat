//! Production `DaemonOutcomeTurnExecutor` implementing `outcome::OutcomeTurnExecutor`.
//!
//! Drives Spec 006 `planner`/`reviewer` thread turns and Agent work-item executions via
//! `NativeAgentLoop` + `RoutedModelRuntime` (Spec 008) + `TurnAccessGuard` (role & `research_readonly`
//! enforcement) + real PostgreSQL 17 Outcome tool persistence (`OutcomeRepo`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use botseat_core::enums::{
    ContractRevisionStatus, DecisionStatus, EvidenceCredibility, JobQueueName, OutcomeKind,
    OutcomeOutputKind, OutcomeThreadRole, ReviewResult, VerificationMethod, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    EnqueueJob, Outcome, OutcomeContractRevision, OutcomeCriterion, OutcomeDecision,
    OutcomeEvidence, OutcomeReview, OutcomeWorkItem,
};
use botseat_core::outcome::{
    ExistingWorkItemLockInfo, FrozenDecisionOption, OutcomeErrors, OutcomeThreadTurnMode, PlanTask,
    PrereviewReport, TurnAccessGuard, WorkItemNature, sanitize_and_freeze_decision_options,
    validate_plan_dag, validate_post_approval_plan_update, validate_prereview_report,
    validate_task_review_rejection,
};
use botseat_core::{CoreError, EnterprisePluginPolicyHook};
use botseat_db::{
    DbError, JobQueueRepo, OutcomeEventMeta, OutcomeRepo, RuntimeRepo, Spec005BotRepo,
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_loop::{AgentTurnConfig, CustomToolHandler, NativeAgentLoop, ToolDescriptor};
use crate::model_provider::{RoutedModelRuntime, TurnModelContext};
use crate::outcome::dispatcher::{
    OutcomeTurnContext, OutcomeTurnExecutor, TurnExecutionOutcome, WorkItemExecutionContext,
    WorkItemExecutionOutcome, WorkItemOutputPayload,
};
use crate::plugins::DbPluginToolBridge;
use crate::runtime::WakeupCallback;
use crate::sandbox::{NoneDriver, SandboxExecutionDriver};
use crate::spec005::executor::build_running_run;

/// Production `OutcomeTurnExecutor` mounted on `botseat-daemon`.
pub struct DaemonOutcomeTurnExecutor {
    pool: PgPool,
    model_runtime: Arc<RoutedModelRuntime>,
    plugin_policy_hook: Option<Arc<dyn EnterprisePluginPolicyHook>>,
    internal_server_url: Option<String>,
    control_token: Option<String>,
    wakeup: Option<WakeupCallback>,
}

impl DaemonOutcomeTurnExecutor {
    pub fn new(pool: PgPool, model_runtime: Arc<RoutedModelRuntime>) -> Self {
        Self {
            pool,
            model_runtime,
            plugin_policy_hook: None,
            internal_server_url: None,
            control_token: None,
            wakeup: None,
        }
    }

    pub fn with_plugin_policy_hook(mut self, hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        self.plugin_policy_hook = Some(hook);
        self
    }

    pub fn with_internal_server(
        mut self,
        internal_server_url: String,
        control_token: Option<String>,
    ) -> Self {
        self.internal_server_url = Some(internal_server_url);
        self.control_token = control_token;
        self
    }

    pub fn with_wakeup(mut self, wakeup: WakeupCallback) -> Self {
        self.wakeup = Some(wakeup);
        self
    }

    fn notify_wakeup(&self) {
        if let Some(cb) = &self.wakeup {
            cb();
        }
    }

    fn build_plugin_bridge(
        &self,
        owner_user_id: &str,
        bot_id: Option<Uuid>,
    ) -> Arc<DbPluginToolBridge> {
        let mut bridge = DbPluginToolBridge::new(
            self.pool.clone(),
            self.model_runtime.auth_secret().to_vec(),
            owner_user_id.to_owned(),
            self.model_runtime.space_type(),
            self.model_runtime.enterprise_id().map(str::to_owned),
        )
        .with_bot_id(bot_id)
        .with_internal_server(self.internal_server_url.clone(), self.control_token.clone());
        if let Some(hook) = &self.plugin_policy_hook {
            bridge = bridge.with_policy_hook(Arc::clone(hook));
        }
        Arc::new(bridge)
    }
}

fn nature_to_str(nature: WorkItemNature) -> &'static str {
    match nature {
        WorkItemNature::Action => "action",
        WorkItemNature::Deliverable => "deliverable",
    }
}

fn resolve_role_and_mode(plan_mode: &str) -> (OutcomeThreadRole, OutcomeThreadTurnMode) {
    match plan_mode.trim().to_ascii_lowercase().as_str() {
        "triage" => (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::Triage),
        "advice" => (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::Advice),
        "owner_message" => (
            OutcomeThreadRole::Planner,
            OutcomeThreadTurnMode::OwnerMessage,
        ),
        "review_task" => (
            OutcomeThreadRole::Reviewer,
            OutcomeThreadTurnMode::ReviewTask,
        ),
        "review" => (OutcomeThreadRole::Reviewer, OutcomeThreadTurnMode::Review),
        _ => (
            OutcomeThreadRole::Planner,
            OutcomeThreadTurnMode::ContractPlan,
        ),
    }
}

fn outcome_thread_tool_schema(name: &str) -> Value {
    match name {
        "GetOutcome" | "ListOutcomes" => json!({ "type": "object", "properties": {} }),
        "SaveOutcomeContract" => json!({
            "type": "object",
            "properties": {
                "goalStatement": { "type": "string" },
                "deliverables": { "type": "array", "items": { "type": "object" } },
                "criteria": { "type": "array", "items": { "type": "object" } },
                "tasks": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["goalStatement"]
        }),
        "SavePlan" => json!({
            "type": "object",
            "properties": {
                "tasks": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["tasks"]
        }),
        "ClassifyOutcome" => json!({
            "type": "object",
            "properties": {
                "strategy": { "type": "string", "enum": ["single_convert", "split_from_note"] },
                "targetKind": { "type": "string", "enum": ["todo", "standard", "tracked", "scheduled_once", "explore_idea", "note"] },
                "title": { "type": "string" },
                "description": { "type": "string" },
                "botId": { "type": "string" },
                "splitItems": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["strategy"]
        }),
        "SavePlanAdvice" => json!({
            "type": "object",
            "properties": {
                "advice": { "type": "string" },
                "risks": { "type": "array", "items": { "type": "string" } },
                "recommendations": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["advice"]
        }),
        "ReviewTaskResult" => json!({
            "type": "object",
            "properties": {
                "workItemId": { "type": "string" },
                "verdict": { "type": "string", "enum": ["pass", "reject"] },
                "findings": { "type": "array", "items": { "type": "string" } },
                "note": { "type": "string" }
            },
            "required": ["workItemId", "verdict"]
        }),
        "SubmitPrereview" => json!({
            "type": "object",
            "properties": {
                "report": { "type": "object" }
            },
            "required": ["report"]
        }),
        _ => json!({
            "type": "object",
            "properties": {},
            "additionalProperties": true
        }),
    }
}

struct PlanTurnToolHandler {
    pool: PgPool,
    outcome_id: Uuid,
    actor_id: String,
    role: OutcomeThreadRole,
    mode: OutcomeThreadTurnMode,
    outcome_status: String,
    executed_tools: Arc<Mutex<Vec<String>>>,
    wakeup: Option<WakeupCallback>,
}

#[async_trait]
impl CustomToolHandler for PlanTurnToolHandler {
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        TurnAccessGuard::allowed_internal_tools(self.role, self.mode, &self.outcome_status)
            .iter()
            .map(|name| ToolDescriptor {
                name: (*name).to_owned(),
                namespace: "outcome".to_owned(),
                description: format!("Outcome thread tool {name}"),
                parameters: outcome_thread_tool_schema(name),
                requires_sandbox: false,
                untrusted_output: false,
            })
            .collect()
    }

    async fn handle_tool(
        &self,
        _call_id: &str,
        tool_name: &str,
        args: &Value,
        _cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError> {
        // Strictly enforce Spec 006 `TurnAccessGuard` (`research_readonly` dichotomy)
        TurnAccessGuard::check_tool_invocation(
            self.role,
            self.mode,
            &self.outcome_status,
            tool_name,
            false,
            false,
        )?;

        let out = match tool_name {
            "GetOutcome" => {
                let repo = OutcomeRepo::new(self.pool.clone());
                let outcome = repo
                    .get_outcome(self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                let revs = repo
                    .list_contract_revisions(self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let items = repo
                    .list_work_items_for_outcome(self.outcome_id, None, None)
                    .await
                    .map_err(|e| e.to_core_error())?;
                json!({
                    "outcome": outcome,
                    "revisions": revs,
                    "workItems": items,
                })
                .to_string()
            }
            "SaveOutcomeContract" => {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;

                let latest =
                    OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, self.outcome_id)
                        .await
                        .map_err(|e| e.to_core_error())?;
                let next_rev_num = latest.as_ref().map(|r| r.revision + 1).unwrap_or(1);

                let goal_statement = args
                    .get("goalStatement")
                    .or_else(|| args.get("goalSummary"))
                    .or_else(|| args.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or(&outcome.title)
                    .to_owned();
                let deliverables = args
                    .get("deliverables")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let raw_tasks = args.get("tasks").cloned().unwrap_or_else(|| json!([]));
                let tasks: Vec<PlanTask> = serde_json::from_value(raw_tasks).unwrap_or_default();

                let now = Utc::now();
                let rev = OutcomeContractRevision {
                    id: new_uuid_v7(),
                    outcome_id: self.outcome_id,
                    revision: next_rev_num,
                    status: ContractRevisionStatus::Draft,
                    plan_mode: "contract_plan".to_owned(),
                    goal_statement: goal_statement.clone(),
                    deliverables,
                    approved_by: None,
                    approved_at: None,
                    created_at: now,
                };
                OutcomeRepo::insert_contract_revision_in_tx(&mut tx, &rev)
                    .await
                    .map_err(|e| e.to_core_error())?;

                // Insert acceptance criteria (guaranteeing at least 1 required criterion so
                // the drafted contract revision is genuinely approvable by the owner).
                let mut criteria_to_insert: Vec<OutcomeCriterion> = args
                    .get("criteria")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .map(|(idx, c)| {
                                let stmt = c
                                    .get("statement")
                                    .and_then(Value::as_str)
                                    .unwrap_or(&goal_statement)
                                    .to_owned();
                                let required =
                                    c.get("required").and_then(Value::as_bool).unwrap_or(true);
                                let vm = match c
                                    .get("verificationMethod")
                                    .and_then(Value::as_str)
                                    .unwrap_or("human_review")
                                {
                                    "deterministic_check" => VerificationMethod::DeterministicCheck,
                                    _ => VerificationMethod::HumanReview,
                                };
                                let ev_req = c
                                    .get("evidenceRequired")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                OutcomeCriterion {
                                    id: new_uuid_v7(),
                                    contract_revision_id: rev.id,
                                    ordinal: (idx as i32) + 1,
                                    statement: stmt,
                                    required,
                                    verification_method: vm,
                                    evidence_required: ev_req,
                                    created_at: now,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if criteria_to_insert.is_empty() {
                    criteria_to_insert.push(OutcomeCriterion {
                        id: new_uuid_v7(),
                        contract_revision_id: rev.id,
                        ordinal: 1,
                        statement: goal_statement.clone(),
                        required: true,
                        verification_method: VerificationMethod::HumanReview,
                        evidence_required: false,
                        created_at: now,
                    });
                }
                let mut required_ordinals = Vec::new();
                for crit in &criteria_to_insert {
                    if crit.required {
                        required_ordinals.push(crit.ordinal);
                    }
                    OutcomeRepo::insert_criterion_in_tx(&mut tx, crit)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }

                if !tasks.is_empty() {
                    validate_plan_dag(&tasks, &required_ordinals)?;
                }

                for (idx, task) in tasks.iter().enumerate() {
                    let wi = OutcomeWorkItem {
                        id: new_uuid_v7(),
                        outcome_id: self.outcome_id,
                        contract_revision_id: rev.id,
                        ordinal: (idx as i32) + 1,
                        plan_key: task.key.clone(),
                        bot_id: task.bot_id.or(outcome.lead_bot_id),
                        executor_type: task.executor_type,
                        kind: nature_to_str(task.nature).to_owned(),
                        title: task.title.clone(),
                        instructions: task.instructions.clone(),
                        status: "queued".to_owned(),
                        status_reason: None,
                        progress: 0,
                        retry_count: 0,
                        depends_on: json!(task.depends_on),
                        required_isolation_rank: 0,
                        target_computer_id: None,
                        desktop_required: false,
                        working_directory: None,
                        scheduled_at: task.start_at,
                        started_at: None,
                        completed_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    OutcomeRepo::insert_work_item_in_tx(&mut tx, &wi)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }

                outcome.current_contract_revision = next_rev_num;
                let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_CONTRACT_REVISION_CREATED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(next_rev_num),
                        work_item_id: None,
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({
                            "revision": next_rev_num,
                            "contractRevisionId": rev.id,
                            "taskCount": tasks.len(),
                        }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "contractRevision": rev.revision, "contractRevisionId": rev.id, "taskCount": tasks.len() }).to_string()
            }
            "SavePlan" => {
                let raw_tasks = args.get("tasks").cloned().unwrap_or_else(|| json!([]));
                let tasks: Vec<PlanTask> = serde_json::from_value(raw_tasks).map_err(|e| {
                    CoreError::validation(
                        "invalid_tool_args",
                        format!("Invalid SavePlan tasks: {e}"),
                    )
                })?;
                validate_plan_dag(&tasks, &[])?;

                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;

                let rev =
                    match OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, self.outcome_id)
                        .await
                        .map_err(|e| e.to_core_error())?
                    {
                        Some(r) => r,
                        None => {
                            let r = OutcomeContractRevision {
                                id: new_uuid_v7(),
                                outcome_id: self.outcome_id,
                                revision: 1,
                                status: ContractRevisionStatus::Draft,
                                plan_mode: "contract_plan".to_owned(),
                                goal_statement: outcome.title.clone(),
                                deliverables: json!([]),
                                approved_by: None,
                                approved_at: None,
                                created_at: Utc::now(),
                            };
                            OutcomeRepo::insert_contract_revision_in_tx(&mut tx, &r)
                                .await
                                .map_err(|e| e.to_core_error())?;
                            r
                        }
                    };

                let existing = OutcomeRepo::list_work_items_for_revision_in_tx(&mut tx, rev.id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                if rev.status == ContractRevisionStatus::Approved {
                    let lock_infos: Vec<ExistingWorkItemLockInfo> = existing
                        .iter()
                        .map(|w| ExistingWorkItemLockInfo {
                            plan_key: w.plan_key.clone(),
                            status: w.status.clone(),
                            title: w.title.clone(),
                            instructions: w.instructions.clone(),
                            bot_id: w.bot_id,
                            depends_on: w
                                .depends_on
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                        .collect();
                    validate_post_approval_plan_update(&lock_infos, &tasks)?;
                }

                let existing_keys: std::collections::HashSet<&str> =
                    existing.iter().map(|w| w.plan_key.as_str()).collect();
                let base_ordinal = existing.len() as i32;
                let now = Utc::now();
                let mut inserted = 0usize;
                for task in &tasks {
                    if existing_keys.contains(task.key.as_str()) {
                        continue;
                    }
                    inserted += 1;
                    let wi = OutcomeWorkItem {
                        id: new_uuid_v7(),
                        outcome_id: self.outcome_id,
                        contract_revision_id: rev.id,
                        ordinal: base_ordinal + (inserted as i32),
                        plan_key: task.key.clone(),
                        bot_id: task.bot_id.or(outcome.lead_bot_id),
                        executor_type: task.executor_type,
                        kind: nature_to_str(task.nature).to_owned(),
                        title: task.title.clone(),
                        instructions: task.instructions.clone(),
                        status: "queued".to_owned(),
                        status_reason: None,
                        progress: 0,
                        retry_count: 0,
                        depends_on: json!(task.depends_on),
                        required_isolation_rank: 0,
                        target_computer_id: None,
                        desktop_required: false,
                        working_directory: None,
                        scheduled_at: task.start_at,
                        started_at: None,
                        completed_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    OutcomeRepo::insert_work_item_in_tx(&mut tx, &wi)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "saved": true, "contractRevision": rev.revision, "inserted": inserted })
                    .to_string()
            }
            "ListOutcomes" => {
                let repo = OutcomeRepo::new(self.pool.clone());
                let current = repo
                    .get_outcome(self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                let all = repo
                    .list_outcomes_by_owner(&current.owner_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let items: Vec<Value> = all
                    .into_iter()
                    .map(|o| {
                        json!({
                            "id": o.id,
                            "kind": o.kind.as_str(),
                            "title": o.title,
                            "status": o.status,
                            "revision": o.revision,
                            "currentContractRevision": o.current_contract_revision,
                        })
                    })
                    .collect();
                json!({ "outcomes": items }).to_string()
            }
            "ClassifyOutcome" => {
                let strategy = args
                    .get("strategy")
                    .and_then(Value::as_str)
                    .unwrap_or("single_convert");
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut source = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;

                let resp_json = if strategy == "single_convert" {
                    let raw_kind = args
                        .get("targetKind")
                        .or_else(|| args.get("target_kind"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            OutcomeErrors::invalid_request("single_convert requires targetKind")
                        })?;
                    let tk: OutcomeKind = raw_kind.parse().map_err(|_| {
                        OutcomeErrors::invalid_request(format!("Invalid targetKind '{raw_kind}'"))
                    })?;
                    source.kind = tk;
                    source.status = match tk {
                        OutcomeKind::Todo => "open".to_owned(),
                        OutcomeKind::Standard => "draft".to_owned(),
                        OutcomeKind::Tracked => "running".to_owned(),
                        OutcomeKind::ScheduledOnce => "scheduled".to_owned(),
                        OutcomeKind::ExploreIdea => "draft".to_owned(),
                        OutcomeKind::Note => "active".to_owned(),
                    };
                    if let Some(t) = args
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        source.title = t.to_owned();
                    }
                    if let Some(bid) = args
                        .get("botId")
                        .or_else(|| args.get("bot_id"))
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok())
                    {
                        source.lead_bot_id = Some(bid);
                    }
                    if let Some(obj) = source.metadata.as_object_mut() {
                        obj.insert("triageStatus".to_owned(), json!("classified"));
                        if let Some(d) = args.get("description").and_then(Value::as_str) {
                            obj.insert("description".to_owned(), json!(d));
                        }
                        if let Some(s) = args.get("scheduledAt").and_then(Value::as_str) {
                            obj.insert("scheduledAt".to_owned(), json!(s));
                        }
                    }
                    let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &source, None)
                        .await
                        .map_err(|e| e.to_core_error())?;
                    OutcomeRepo::emit_outcome_event_in_tx(
                        &mut tx,
                        &OutcomeEventMeta {
                            internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                            outcome_id: self.outcome_id,
                            contract_revision: Some(updated.current_contract_revision),
                            work_item_id: None,
                            run_id: None,
                            actor_id: &self.actor_id,
                            correlation_id: None,
                            idempotency_key: None,
                            payload: json!({
                                "strategy": "single_convert",
                                "kind": updated.kind.as_str(),
                                "status": updated.status,
                            }),
                        },
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    json!({
                        "strategy": "single_convert",
                        "outcomeId": updated.id,
                        "kind": updated.kind.as_str(),
                        "status": updated.status,
                        "title": updated.title,
                    })
                } else if strategy == "split_from_note" {
                    let split_items = args
                        .get("splitItems")
                        .or_else(|| args.get("split_items"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if split_items.is_empty() {
                        return Err(OutcomeErrors::invalid_request(
                            "split_from_note requires at least one split item",
                        ));
                    }
                    let now = Utc::now();
                    let mut child_ids = Vec::with_capacity(split_items.len());
                    for item in &split_items {
                        let raw_kind = item.get("kind").and_then(Value::as_str).unwrap_or("todo");
                        let tk: OutcomeKind = raw_kind.parse().map_err(|_| {
                            OutcomeErrors::invalid_request(format!(
                                "Invalid split item kind '{raw_kind}'"
                            ))
                        })?;
                        let title = item
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                OutcomeErrors::invalid_request("Split item requires title")
                            })?;
                        let bid = item
                            .get("botId")
                            .or_else(|| item.get("bot_id"))
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok());
                        let status = match tk {
                            OutcomeKind::Todo => "open",
                            OutcomeKind::Standard => "draft",
                            OutcomeKind::Tracked => "running",
                            OutcomeKind::ScheduledOnce => "scheduled",
                            OutcomeKind::ExploreIdea => "draft",
                            OutcomeKind::Note => "active",
                        };
                        let cid = new_uuid_v7();
                        let child = Outcome {
                            id: cid,
                            owner_id: source.owner_id.clone(),
                            owner_user_id: source.owner_user_id.clone(),
                            enterprise_id: source.enterprise_id.clone(),
                            kind: tk,
                            status: status.to_owned(),
                            urgency: "normal".to_owned(),
                            executor: if bid.is_some() { "bot" } else { "human" }.to_owned(),
                            lead_bot_id: bid.or(source.lead_bot_id),
                            channel_id: source.channel_id,
                            title: title.to_owned(),
                            summary: item
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            revision: 1,
                            current_contract_revision: 0,
                            due_at: None,
                            accepted_at: None,
                            brief_cache: None,
                            metadata: json!({
                                "parentOutcomeId": source.id,
                                "description": item.get("description"),
                                "scheduledAt": item.get("scheduledAt"),
                            }),
                            created_at: now,
                            updated_at: now,
                            archived_at: None,
                        };
                        OutcomeRepo::insert_outcome_in_tx(&mut tx, &child)
                            .await
                            .map_err(|e| e.to_core_error())?;
                        child_ids.push(cid);
                    }
                    if let Some(obj) = source.metadata.as_object_mut() {
                        obj.insert("triageStatus".to_owned(), json!("split"));
                    }
                    let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &source, None)
                        .await
                        .map_err(|e| e.to_core_error())?;
                    json!({
                        "strategy": "split_from_note",
                        "sourceOutcomeId": source.id,
                        "childOutcomeIds": child_ids,
                    })
                } else {
                    return Err(OutcomeErrors::invalid_request(
                        "strategy must be 'single_convert' or 'split_from_note'",
                    ));
                };

                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                resp_json.to_string()
            }
            "SavePlanAdvice" => {
                let advice = args
                    .get("advice")
                    .or_else(|| args.get("summary"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_tool_args",
                            "SavePlanAdvice requires non-empty 'advice' or 'summary'",
                        )
                    })?;
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;

                let recorded_at = Utc::now();
                let entry = json!({
                    "advice": advice,
                    "risks": args.get("risks").cloned().unwrap_or_else(|| json!([])),
                    "recommendations": args.get("recommendations").cloned().unwrap_or_else(|| json!([])),
                    "recordedBy": self.actor_id,
                    "recordedAt": recorded_at,
                });
                if let Some(obj) = outcome.metadata.as_object_mut() {
                    obj.insert("planAdvice".to_owned(), entry.clone());
                    let hist = obj
                        .entry("planAdviceHistory".to_owned())
                        .or_insert_with(|| json!([]));
                    if let Some(arr) = hist.as_array_mut() {
                        arr.push(entry.clone());
                    }
                }
                let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None)
                    .await
                    .map_err(|e| e.to_core_error())?;

                let planner_thread = OutcomeRepo::get_or_create_thread_in_tx(
                    &mut tx,
                    self.outcome_id,
                    OutcomeThreadRole::Planner,
                    updated.lead_bot_id,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                let turn = OutcomeRepo::append_turn_in_tx(
                    &mut tx,
                    planner_thread.id,
                    None,
                    None,
                    "advice",
                    "completed",
                    &entry,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(updated.current_contract_revision),
                        work_item_id: None,
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({
                            "planAdviceSaved": true,
                            "turnId": turn.id,
                            "advice": advice,
                        }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "saved": true, "turnId": turn.id, "advice": advice }).to_string()
            }
            "CancelOutcome" => {
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("Cancelled by planner");
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                if matches!(outcome.status.as_str(), "accepted" | "cancelled") {
                    return Err(OutcomeErrors::outcome_terminal(
                        "Outcome is already in a terminal state",
                    ));
                }
                outcome.status = "cancelled".to_owned();
                if let Some(obj) = outcome.metadata.as_object_mut() {
                    obj.insert("cancelReason".to_owned(), json!(reason));
                }
                let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None)
                    .await
                    .map_err(|e| e.to_core_error())?;
                sqlx::query(
                    "UPDATE outcome_work_items SET status = 'cancelled', status_reason = 'outcome_cancelled', updated_at = now() WHERE outcome_id = $1 AND status IN ('queued', 'running', 'waiting_decision', 'waiting_human')",
                )
                .bind(self.outcome_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(updated.current_contract_revision),
                        work_item_id: None,
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({ "status": "cancelled", "reason": reason }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "cancelled": true, "outcomeId": self.outcome_id }).to_string()
            }
            "AcceptOutcome" => {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                if outcome.status != "review_pending" {
                    return Err(OutcomeErrors::invalid_request(
                        "AcceptOutcome is only permitted when outcome status is 'review_pending'",
                    ));
                }
                outcome.status = "accepted".to_owned();
                outcome.accepted_at = Some(Utc::now());
                let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_ACCEPTED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(updated.current_contract_revision),
                        work_item_id: None,
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({ "status": "accepted" }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "accepted": true, "status": "accepted" }).to_string()
            }
            "RequestOutcomeRework" => {
                let comment = args
                    .get("comment")
                    .or_else(|| args.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        OutcomeErrors::invalid_request(
                            "RequestOutcomeRework requires non-empty 'comment' or 'reason'",
                        )
                    })?;
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                let rev =
                    OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, self.outcome_id)
                        .await
                        .map_err(|e| e.to_core_error())?
                        .ok_or_else(|| {
                            OutcomeErrors::contract_revision_not_approved(
                                "RequestOutcomeRework requires an approved contract revision",
                            )
                        })?;
                let next_ord: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
                )
                .bind(rev.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                let rework_id = new_uuid_v7();
                let now = Utc::now();
                OutcomeRepo::insert_work_item_in_tx(
                    &mut tx,
                    &OutcomeWorkItem {
                        id: rework_id,
                        outcome_id: self.outcome_id,
                        contract_revision_id: rev.id,
                        ordinal: next_ord,
                        plan_key: format!("rework_{}", &rework_id.simple().to_string()[..8]),
                        bot_id: outcome.lead_bot_id,
                        executor_type: WorkItemExecutorType::Agent,
                        kind: "rework".to_owned(),
                        title: format!("Rework: {}", outcome.title),
                        instructions: Some(comment.to_owned()),
                        status: "queued".to_owned(),
                        status_reason: Some("owner_rework_requested".to_owned()),
                        progress: 0,
                        retry_count: 0,
                        depends_on: json!([]),
                        required_isolation_rank: 0,
                        target_computer_id: None,
                        desktop_required: false,
                        working_directory: None,
                        scheduled_at: None,
                        started_at: None,
                        completed_at: None,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx,
                    self.outcome_id,
                    &self.actor_id,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "dispatch_work_items",
                        "outcomeId": self.outcome_id,
                        "workItemId": rework_id,
                        "actorId": self.actor_id,
                    }),
                );
                job.dedupe_key = Some(format!("outcome-rework-dispatch:{rework_id}"));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_WORK_ITEM_CREATED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(rev.revision),
                        work_item_id: Some(rework_id),
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({ "kind": "rework", "comment": comment }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({ "reworkWorkItemId": rework_id, "comment": comment }).to_string()
            }
            "ReviewTaskResult" => {
                let wi_id = args
                    .get("workItemId")
                    .or_else(|| args.get("work_item_id"))
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_tool_args",
                            "ReviewTaskResult requires workItemId",
                        )
                    })?;
                let verdict = args
                    .get("verdict")
                    .and_then(Value::as_str)
                    .unwrap_or("pass");
                if !matches!(verdict, "pass" | "reject") {
                    return Err(OutcomeErrors::invalid_request(
                        "verdict must be 'pass' or 'reject'",
                    ));
                }
                let findings: Vec<String> = args
                    .get("findings")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let note = args.get("note").and_then(Value::as_str).map(str::to_owned);
                let explicit_criterion_id = args
                    .get("criterionId")
                    .or_else(|| args.get("criterion_id"))
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());

                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wi_id])
                    .await
                    .map_err(|e| e.to_core_error())?;
                let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::outcome_not_found)?;
                let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wi_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .filter(|w| w.outcome_id == self.outcome_id)
                    .ok_or_else(OutcomeErrors::work_item_not_found)?;

                let reviewer_thread = OutcomeRepo::get_or_create_thread_in_tx(
                    &mut tx,
                    self.outcome_id,
                    OutcomeThreadRole::Reviewer,
                    outcome.lead_bot_id,
                )
                .await
                .map_err(|e| e.to_core_error())?;

                let mut spawned_rework_id = None;
                if verdict == "reject" {
                    let nature = if wi.kind == "action" {
                        WorkItemNature::Action
                    } else {
                        WorkItemNature::Deliverable
                    };
                    let prev_rejects = outcome
                        .metadata
                        .get("taskReviewRejectCounts")
                        .and_then(|m| m.get(wi_id.to_string()))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    let effective_findings = if findings.is_empty() {
                        vec!["Review rejected deliverable".to_owned()]
                    } else {
                        findings.clone()
                    };
                    validate_task_review_rejection(
                        wi.executor_type,
                        nature,
                        prev_rejects,
                        &effective_findings,
                    )?;

                    if let Some(obj) = outcome.metadata.as_object_mut() {
                        let counts = obj
                            .entry("taskReviewRejectCounts".to_owned())
                            .or_insert_with(|| json!({}));
                        if let Some(map) = counts.as_object_mut() {
                            map.insert(wi_id.to_string(), json!(prev_rejects + 1));
                        }
                    }
                    let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None)
                        .await
                        .map_err(|e| e.to_core_error())?;

                    let next_ord: i32 = sqlx::query_scalar(
                        "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
                    )
                    .bind(wi.contract_revision_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                    let rework_id = new_uuid_v7();
                    let now = Utc::now();
                    let clean_instructions = format!(
                        "Please address the following review findings for '{}': {}",
                        wi.title,
                        effective_findings.join("; ")
                    );
                    OutcomeRepo::insert_work_item_in_tx(
                        &mut tx,
                        &OutcomeWorkItem {
                            id: rework_id,
                            outcome_id: self.outcome_id,
                            contract_revision_id: wi.contract_revision_id,
                            ordinal: next_ord,
                            plan_key: format!("rework_{}", &rework_id.simple().to_string()[..8]),
                            bot_id: wi.bot_id,
                            executor_type: WorkItemExecutorType::Agent,
                            kind: "rework".to_owned(),
                            title: format!("Rework: {}", wi.title),
                            instructions: Some(clean_instructions),
                            status: "queued".to_owned(),
                            status_reason: Some("task_review_rejected".to_owned()),
                            progress: 0,
                            retry_count: 0,
                            depends_on: json!([]),
                            required_isolation_rank: wi.required_isolation_rank,
                            target_computer_id: wi.target_computer_id,
                            desktop_required: wi.desktop_required,
                            working_directory: wi.working_directory.clone(),
                            scheduled_at: None,
                            started_at: None,
                            completed_at: None,
                            created_at: now,
                            updated_at: now,
                        },
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    spawned_rework_id = Some(rework_id);
                    let mut rework_job = EnqueueJob::new(
                        JobQueueName::Outcome,
                        json!({
                            "kind": "dispatch_work_items",
                            "outcomeId": self.outcome_id,
                            "workItemId": rework_id,
                            "actorId": self.actor_id,
                        }),
                    );
                    rework_job.dedupe_key = Some(format!("outcome-rework-dispatch:{rework_id}"));
                    JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &rework_job)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }

                // Persist real `outcome_reviews` row linked to the target (or first) contract criterion
                let criteria =
                    OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, wi.contract_revision_id)
                        .await
                        .map_err(|e| e.to_core_error())?;
                let target_crit_id = explicit_criterion_id
                    .filter(|cid| criteria.iter().any(|c| c.id == *cid))
                    .or_else(|| criteria.first().map(|c| c.id));
                let mut review_id = None;
                if let Some(crit_id) = target_crit_id {
                    let rev_rec = OutcomeReview {
                        id: new_uuid_v7(),
                        outcome_id: self.outcome_id,
                        contract_revision_id: wi.contract_revision_id,
                        criterion_id: crit_id,
                        sequence: 0,
                        result: if verdict == "pass" {
                            ReviewResult::Pass
                        } else {
                            ReviewResult::Fail
                        },
                        evidence_ids: json!([]),
                        user_confirmed: false,
                        comment: if findings.is_empty() {
                            note.clone()
                        } else {
                            Some(findings.join("; "))
                        },
                        reviewed_by: self.actor_id.clone(),
                        reviewed_at: Utc::now(),
                    };
                    let saved = OutcomeRepo::insert_review_in_tx(&mut tx, &rev_rec)
                        .await
                        .map_err(|e| e.to_core_error())?;
                    review_id = Some(saved.id);
                }

                let turn = OutcomeRepo::append_turn_in_tx(
                    &mut tx,
                    reviewer_thread.id,
                    None,
                    None,
                    "review_task",
                    "completed",
                    &json!({
                        "workItemId": wi_id,
                        "verdict": verdict,
                        "findings": findings,
                        "privateNote": note,
                        "reviewId": review_id,
                        "spawnedReworkId": spawned_rework_id,
                    }),
                )
                .await
                .map_err(|e| e.to_core_error())?;
                let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx,
                    self.outcome_id,
                    &self.actor_id,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_TASK_REVIEW_DECIDED,
                        outcome_id: self.outcome_id,
                        contract_revision: Some(outcome.current_contract_revision),
                        work_item_id: Some(wi_id),
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({
                            "verdict": verdict,
                            "reviewId": review_id,
                            "turnId": turn.id,
                            "spawnedReworkId": spawned_rework_id,
                        }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                json!({
                    "workItemId": wi_id,
                    "verdict": verdict,
                    "reviewId": review_id,
                    "turnId": turn.id,
                    "spawnedReworkId": spawned_rework_id,
                })
                .to_string()
            }
            "SubmitPrereview" => {
                let report: PrereviewReport = serde_json::from_value(
                    args.get("report").cloned().unwrap_or_else(|| args.clone()),
                )
                .map_err(|e| {
                    CoreError::validation(
                        "invalid_tool_args",
                        format!("Invalid PrereviewReport: {e}"),
                    )
                })?;
                validate_prereview_report(&report)?;
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                let rev = OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?
                    .ok_or_else(OutcomeErrors::contract_revision_not_found)?;
                let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let first_criterion_id = criteria.first().map(|c| c.id).unwrap_or_else(new_uuid_v7);
                let ev = OutcomeEvidence {
                    id: new_uuid_v7(),
                    outcome_id: self.outcome_id,
                    contract_revision_id: rev.id,
                    criterion_id: first_criterion_id,
                    work_item_id: None,
                    output_id: None,
                    run_id: None,
                    source_type: "ai_prereview".to_owned(),
                    source_ref: None,
                    content_summary: report.headline.clone(),
                    content_hash: None,
                    credibility: EvidenceCredibility::AiPrereview,
                    created_at: Utc::now(),
                };
                OutcomeRepo::insert_evidence_in_tx(&mut tx, &ev)
                    .await
                    .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                json!({ "submitted": true, "evidenceId": ev.id }).to_string()
            }
            _ => return Ok(None),
        };

        if let Ok(mut list) = self.executed_tools.lock() {
            list.push(tool_name.to_owned());
        }
        Ok(Some(out))
    }
}

struct WorkItemToolHandler {
    pool: PgPool,
    outcome_id: Uuid,
    contract_revision_id: Uuid,
    work_item_id: Uuid,
    actor_id: String,
    outputs: Arc<Mutex<Vec<WorkItemOutputPayload>>>,
    suspended: Arc<std::sync::atomic::AtomicBool>,
    wakeup: Option<WakeupCallback>,
}

#[async_trait]
impl CustomToolHandler for WorkItemToolHandler {
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        vec![
            ToolDescriptor {
                name: "ReportOutcomeProgress".to_owned(),
                namespace: "outcome".to_owned(),
                description: "Update progress (0-100) for the active Outcome work item".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "progress": { "type": "integer", "minimum": 0, "maximum": 100 },
                        "stage": { "type": "string", "description": "Short description of current stage" }
                    },
                    "required": ["progress"]
                }),
                requires_sandbox: false,
                untrusted_output: false,
            },
            ToolDescriptor {
                name: "ProduceOutput".to_owned(),
                namespace: "outcome".to_owned(),
                description:
                    "Record a deliverable output (text/markdown/json/file) for this work item"
                        .to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "Output title" },
                        "kind": { "type": "string", "enum": ["markdown", "text", "json", "file"] },
                        "content": { "type": "string", "description": "Output content body" }
                    },
                    "required": ["title", "content"]
                }),
                requires_sandbox: false,
                untrusted_output: false,
            },
            ToolDescriptor {
                name: "RequestOutcomeDecision".to_owned(),
                namespace: "outcome".to_owned(),
                description: "Suspend the work item and ask the owner to choose from 1-4 options"
                    .to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "reasonCode": {
                            "type": "string",
                            "enum": [
                                "ambiguous_requirement",
                                "scope_exceeded",
                                "credential_access_required",
                                "missed_schedule",
                                "external_result_unknown",
                                "blocked_dependency"
                            ]
                        },
                        "problemSummary": { "type": "string" },
                        "recommendation": { "type": "string" },
                        "options": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 4,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "optionId": { "type": "string" },
                                    "label": { "type": "string" },
                                    "description": { "type": "string" },
                                    "resolutionEffect": {
                                        "type": "string",
                                        "enum": [
                                            "plan_only",
                                            "scope_change",
                                            "acceptance_change",
                                            "cancel_branch",
                                            "manual_action"
                                        ]
                                    },
                                    "contractSnapshot": { "type": "object" },
                                    "manualActionSnapshot": { "type": "object" }
                                },
                                "required": ["optionId", "label", "resolutionEffect"]
                            }
                        }
                    },
                    "required": ["reasonCode", "options"]
                }),
                requires_sandbox: false,
                untrusted_output: false,
            },
        ]
    }

    async fn handle_tool(
        &self,
        _call_id: &str,
        tool_name: &str,
        args: &Value,
        _cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError> {
        match tool_name {
            "ReportOutcomeProgress" => {
                let progress = args
                    .get("progress")
                    .and_then(Value::as_i64)
                    .unwrap_or(50)
                    .clamp(0, 100) as i32;
                let stage = args.get("stage").and_then(Value::as_str);
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[self.work_item_id])
                    .await
                    .map_err(|e| e.to_core_error())?;
                let updated = OutcomeRepo::update_work_item_progress_in_tx(
                    &mut tx,
                    self.work_item_id,
                    progress,
                    stage,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_PROGRESS_UPDATED,
                        outcome_id: self.outcome_id,
                        contract_revision: None,
                        work_item_id: Some(self.work_item_id),
                        run_id: None,
                        actor_id: &self.actor_id,
                        correlation_id: None,
                        idempotency_key: None,
                        payload: json!({ "progress": updated.progress, "stage": stage }),
                    },
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                Ok(Some(json!({ "progress": updated.progress }).to_string()))
            }
            "ProduceOutput" => {
                let kind = match args
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("final_result")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "file" => OutcomeOutputKind::File,
                    _ => OutcomeOutputKind::FinalResult,
                };
                let title = args.get("title").and_then(Value::as_str).map(str::to_owned);
                let content = args
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let content_ref = args
                    .get("contentRef")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let file_meta = args.get("fileMeta").cloned();
                if let Ok(mut guard) = self.outputs.lock() {
                    guard.push(WorkItemOutputPayload {
                        kind,
                        title: title.clone(),
                        content,
                        content_ref,
                        file_meta,
                    });
                }
                Ok(Some(
                    json!({ "recorded": true, "title": title, "kind": kind.as_str() }).to_string(),
                ))
            }
            "RequestOutcomeDecision" => {
                let reason_code = args
                    .get("reasonCode")
                    .and_then(Value::as_str)
                    .unwrap_or("agent_decision_required");
                let raw_options: Vec<FrozenDecisionOption> = args
                    .get("options")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let frozen = sanitize_and_freeze_decision_options(reason_code, raw_options, false)?;
                let dec_id = new_uuid_v7();
                let now = Utc::now();
                let dec = OutcomeDecision {
                    id: dec_id,
                    outcome_id: self.outcome_id,
                    contract_revision_id: self.contract_revision_id,
                    run_id: None,
                    work_item_id: Some(self.work_item_id),
                    idempotency_key: args
                        .get("idempotencyKey")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    status: DecisionStatus::Open,
                    reason_code: reason_code.to_owned(),
                    completed_summary: args
                        .get("completedSummary")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    problem_summary: args
                        .get("problemSummary")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    next_step_summary: args
                        .get("nextStepSummary")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    recommendation: args
                        .get("recommendation")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    options: serde_json::to_value(&frozen.options).unwrap_or_else(|_| json!([])),
                    resolution: None,
                    resolved_by: None,
                    resolved_at: None,
                    expires_at: Some(now + Duration::hours(24)),
                    created_at: now,
                };
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, self.outcome_id)
                    .await
                    .map_err(|e| e.to_core_error())?;
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[self.work_item_id])
                    .await
                    .map_err(|e| e.to_core_error())?;
                let _ = OutcomeRepo::insert_decision_if_absent_in_tx(&mut tx, &dec)
                    .await
                    .map_err(|e| e.to_core_error())?;
                let _ = OutcomeRepo::update_work_item_status_in_tx(
                    &mut tx,
                    self.work_item_id,
                    "waiting_decision",
                    Some(reason_code),
                    false,
                    false,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx,
                    self.outcome_id,
                    &self.actor_id,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                tx.commit()
                    .await
                    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                self.suspended
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(cb) = &self.wakeup {
                    cb();
                }
                Ok(Some(
                    json!({ "decisionId": dec_id, "suspended": true }).to_string(),
                ))
            }
            _ => Ok(None),
        }
    }
}

#[async_trait]
impl OutcomeTurnExecutor for DaemonOutcomeTurnExecutor {
    async fn execute_plan_turn(
        &self,
        ctx: &OutcomeTurnContext,
    ) -> Result<TurnExecutionOutcome, DbError> {
        let repo = OutcomeRepo::new(self.pool.clone());
        let outcome = repo
            .get_outcome(ctx.outcome_id)
            .await?
            .ok_or_else(|| DbError::Core(OutcomeErrors::outcome_not_found()))?;

        let (role, mode) = resolve_role_and_mode(&ctx.plan_mode);
        let allowed_tools: Vec<String> =
            TurnAccessGuard::allowed_internal_tools(role, mode, &outcome.status)
                .iter()
                .map(|s| (*s).to_owned())
                .collect();

        let executed_tools = Arc::new(Mutex::new(Vec::new()));
        let plan_handler = Arc::new(PlanTurnToolHandler {
            pool: self.pool.clone(),
            outcome_id: ctx.outcome_id,
            actor_id: ctx.actor_id.clone(),
            role,
            mode,
            outcome_status: outcome.status.clone(),
            executed_tools: Arc::clone(&executed_tools),
            wakeup: self.wakeup.clone(),
        });

        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: outcome.owner_id.clone(),
            bot_id: outcome.lead_bot_id,
            run_id: None,
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some(format!("outcome_{}", ctx.plan_mode)),
            has_routine_origin: false,
            model_override: None,
            voice_stream: None,
            preview_publisher: None,
            cache_hints: None,
        });

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let mut agent_loop =
            NativeAgentLoop::new(model_provider, sandbox).with_custom_tool_handler(plan_handler);

        let cfg = AgentTurnConfig {
            run_id: new_uuid_v7(),
            bot_id: outcome
                .lead_bot_id
                .map(|u| u.to_string())
                .unwrap_or_else(|| "outcome-planner".to_owned()),
            system_prompt: Some(format!(
                "You are the Outcome {} running in mode '{}' under strict research_readonly rules. Allowed tools: {}. Never call SendToUser or ApproveContract.",
                role.as_str(),
                ctx.plan_mode,
                allowed_tools.join(", ")
            )),
            allowed_tools: Some(allowed_tools),
            ..AgentTurnConfig::default()
        };

        let prompt = format!(
            "Outcome ID: {}\nTitle: {}\nKind: {}\nStatus: {}\nPlan Mode: {}\nMetadata: {}\n\nUse the allowed Outcome tools to complete this {} turn.",
            outcome.id,
            outcome.title,
            outcome.kind.as_str(),
            outcome.status,
            ctx.plan_mode,
            outcome.metadata,
            ctx.plan_mode
        );

        let turn_res = agent_loop
            .run_turn(&cfg, &prompt, None, None, CancellationToken::new())
            .await
            .map_err(DbError::Core)?;

        self.notify_wakeup();
        let tools_used = executed_tools.lock().map(|g| g.clone()).unwrap_or_default();

        Ok(TurnExecutionOutcome {
            status: "completed".to_owned(),
            payload: json!({
                "planMode": ctx.plan_mode,
                "accessMode": ctx.access_mode,
                "role": role.as_str(),
                "summary": turn_res.final_text,
                "stepsExecuted": turn_res.steps_executed,
                "toolsUsed": tools_used,
            }),
        })
    }

    async fn execute_work_item(
        &self,
        ctx: &WorkItemExecutionContext,
    ) -> Result<WorkItemExecutionOutcome, DbError> {
        let repo = OutcomeRepo::new(self.pool.clone());
        let outcome = repo
            .get_outcome(ctx.outcome_id)
            .await?
            .ok_or_else(|| DbError::Core(OutcomeErrors::outcome_not_found()))?;

        let bot_id = ctx.work_item.bot_id.or(outcome.lead_bot_id);
        let run_id = new_uuid_v7();
        let runtime_repo = RuntimeRepo::new(self.pool.clone());

        let (owner_user_id, bot_instructions, bot_model, inserted_run) = if let Some(bid) = bot_id {
            let bot = Spec005BotRepo::new(self.pool.clone()).get_bot(bid).await?;
            let (owner, instr, model, epoch) = match bot {
                Some(b) => {
                    let m = b
                        .inference_config
                        .as_ref()
                        .and_then(|v| v.get("modelId").or_else(|| v.get("model")))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    (b.owner_user_id, b.instructions, m, b.ownership_epoch)
                }
                None => (outcome.owner_id.clone(), String::new(), None, 1),
            };
            let mut run =
                build_running_run(run_id, bid, epoch, "outcome_work_item", None, None, None);
            run.outcome_id = Some(ctx.outcome_id);
            run.outcome_work_item_id = Some(ctx.work_item.id);
            runtime_repo.insert_run(&run).await?;
            (owner, instr, model, true)
        } else {
            (outcome.owner_id.clone(), String::new(), None, false)
        };

        let model_override = if self.model_runtime.is_enterprise() {
            None
        } else {
            bot_model
        };
        let model_provider = self.model_runtime.provider_for_turn(TurnModelContext {
            owner_user_id: owner_user_id.clone(),
            bot_id,
            run_id: if inserted_run { Some(run_id) } else { None },
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some("outcome_work_item".to_owned()),
            has_routine_origin: false,
            model_override,
            voice_stream: None,
            preview_publisher: None,
            cache_hints: None,
        });

        let collected_outputs = Arc::new(Mutex::new(Vec::<WorkItemOutputPayload>::new()));
        let suspended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wi_handler = Arc::new(WorkItemToolHandler {
            pool: self.pool.clone(),
            outcome_id: ctx.outcome_id,
            contract_revision_id: ctx.contract_revision_id,
            work_item_id: ctx.work_item.id,
            actor_id: ctx.actor_id.clone(),
            outputs: Arc::clone(&collected_outputs),
            suspended: Arc::clone(&suspended),
            wakeup: self.wakeup.clone(),
        });

        let sandbox: Arc<dyn SandboxExecutionDriver> = Arc::new(NoneDriver);
        let plugin_bridge = self.build_plugin_bridge(&owner_user_id, bot_id);
        let mut agent_loop = NativeAgentLoop::new(model_provider, sandbox)
            .with_plugin_tool_bridge(plugin_bridge)
            .with_custom_tool_handler(wi_handler);
        if inserted_run {
            agent_loop = agent_loop.with_pg_pool(self.pool.clone());
        }

        let cfg = AgentTurnConfig {
            run_id,
            bot_id: bot_id
                .map(|u| u.to_string())
                .unwrap_or_else(|| "outcome-worker".to_owned()),
            system_prompt: Some(format!(
                "{}\n\nYou are executing an approved Outcome work item. Use ReportOutcomeProgress and ProduceOutput to deliver verifiable results.",
                bot_instructions
            )),
            ..AgentTurnConfig::default()
        };

        let prompt = format!(
            "Outcome: {}\nWork Item: {} (planKey: {}, kind: {}, executor: {})\nDescription: {}\n\nExecute this work item and produce the final deliverable.",
            outcome.title,
            ctx.work_item.title,
            ctx.work_item.plan_key,
            ctx.work_item.kind,
            ctx.work_item.executor_type.as_str(),
            ctx.work_item.instructions.as_deref().unwrap_or("(none)")
        );

        match agent_loop
            .run_turn(&cfg, &prompt, None, None, CancellationToken::new())
            .await
        {
            Ok(turn_res) => {
                if inserted_run {
                    let _ = runtime_repo
                        .update_run_status(
                            run_id,
                            "completed",
                            Some(json!({ "text": turn_res.final_text, "workItemId": ctx.work_item.id })),
                            None,
                        )
                        .await;
                }
                if suspended.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(WorkItemExecutionOutcome::Running);
                }

                let mut outputs = collected_outputs
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                if outputs.is_empty() && !turn_res.final_text.trim().is_empty() {
                    outputs.push(WorkItemOutputPayload {
                        kind: OutcomeOutputKind::FinalResult,
                        title: Some(format!("{} Result", ctx.work_item.title)),
                        content: Some(turn_res.final_text.trim().to_owned()),
                        content_ref: None,
                        file_meta: None,
                    });
                }
                Ok(WorkItemExecutionOutcome::Completed { outputs })
            }
            Err(err) => {
                let reason = err.to_string();
                if inserted_run {
                    let _ = runtime_repo
                        .update_run_status(run_id, "failed", None, Some(&reason))
                        .await;
                }
                Ok(WorkItemExecutionOutcome::Failed { reason })
            }
        }
    }
}
