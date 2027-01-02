//! Background Outcome execution dispatcher:
//! - Enforces atomic `planner` + `reviewer` concurrency cap of 5 under a global advisory lock (`P1-3`)
//! - Enforces atomic per-Bot execution concurrency cap of 2 across all Outcomes via `lock_bots_for_execution_in_tx` (`P1-3`)
//! - Exposes the `OutcomeTurnExecutor` async port trait for `Spec 007` runtime integration;
//!   when uninjected, honestly marks turns/work items `awaiting_runtime` instead of faking completion (`P1-4`)
//! - Never lets future-scheduled (`scheduled_at > now`) or `awaiting_reschedule` items consume Bot concurrency (`P1-2`)
//! - Detects `missed_schedule` on `action` work items past grace window without aborting transactions (`P1-2`)
//! - Expires overdue decisions with `outcome.decision.closed` events and work-item wakeups (`P1-5`)
//! - Materializes file outputs into `assets` & `library_entries` asynchronously with canonicalized symlink checks (`P2-2`).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use botseat_core::enums::{
    DecisionStatus, JobQueueName, LibraryEntryKind, LibraryOrigin, OutcomeOutputKind,
    SettingsNamespace, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::library::{LibraryOutcomeLink, OutcomeLinkRelation, derive_library_system_tags};
use botseat_core::models::{
    Asset, EnqueueJob, LibraryEntry, OutcomeDecision, OutcomeOutput, OutcomeWorkItem,
};
use botseat_core::outcome::{FrozenDecisionOption, sanitize_and_freeze_decision_options};
use botseat_core::task_overview::TaskPolicy;
use botseat_db::{DbError, IdentityRepo, JobQueueRepo, LibraryRepo, OutcomeEventMeta, OutcomeRepo};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Maximum concurrent active execution work items per Bot (`FP-039` Req 2.2).
pub const MAX_CONCURRENT_WORK_ITEMS_PER_BOT: i64 = 2;

/// File or text output produced by a work item execution.
#[derive(Debug, Clone)]
pub struct WorkItemOutputPayload {
    pub kind: OutcomeOutputKind,
    pub title: Option<String>,
    pub content: Option<String>,
    pub content_ref: Option<String>,
    pub file_meta: Option<Value>,
}

/// Context passed to an injected `OutcomeTurnExecutor` for `planner`/`reviewer` turns.
#[derive(Debug, Clone)]
pub struct OutcomeTurnContext {
    pub outcome_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub plan_mode: String,
    pub actor_id: String,
    pub access_mode: String,
}

/// Result returned by `OutcomeTurnExecutor::execute_plan_turn`.
#[derive(Debug, Clone)]
pub struct TurnExecutionOutcome {
    pub status: String,
    pub payload: Value,
}

/// Context passed to an injected `OutcomeTurnExecutor` for Agent work-item execution.
#[derive(Debug, Clone)]
pub struct WorkItemExecutionContext {
    pub outcome_id: Uuid,
    pub contract_revision_id: Uuid,
    pub work_item: OutcomeWorkItem,
    pub actor_id: String,
}

/// Settlement result returned by `OutcomeTurnExecutor::execute_work_item`.
#[derive(Debug, Clone)]
pub enum WorkItemExecutionOutcome {
    /// Execution was handed off to an asynchronous runtime and stays `running`.
    Running,
    /// Execution finished and produced zero or more outputs.
    Completed { outputs: Vec<WorkItemOutputPayload> },
    /// Execution failed with a diagnostic reason.
    Failed { reason: String },
}

/// Async runtime port injected by `Spec 007` (Agent Runtime) to execute Outcome
/// `planner`/`reviewer` turns and Agent work items (`P1-4`).
///
/// When not injected (`None`), worker jobs MUST NOT fabricate fake completions or
/// leave dangling `running` items; instead they honestly mark turns/items as
/// `awaiting_runtime`.
#[async_trait]
pub trait OutcomeTurnExecutor: Send + Sync {
    async fn execute_plan_turn(
        &self,
        ctx: &OutcomeTurnContext,
    ) -> Result<TurnExecutionOutcome, DbError>;

    async fn execute_work_item(
        &self,
        ctx: &WorkItemExecutionContext,
    ) -> Result<WorkItemExecutionOutcome, DbError>;
}

/// Summary of a single dispatch pass for a contract revision or outcome.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DispatchPassReport {
    pub dispatched_work_item_ids: Vec<Uuid>,
    pub completed_work_item_ids: Vec<Uuid>,
    pub awaiting_runtime_work_item_ids: Vec<Uuid>,
    pub missed_schedule_decision_ids: Vec<Uuid>,
    pub skipped_future_scheduled: usize,
    pub skipped_awaiting_reschedule: usize,
    pub skipped_dependency: usize,
    pub skipped_bot_capacity: usize,
}

/// Explicit prefixes remain deterministic. Free text must go through the planner.
pub async fn process_triage_job(
    pool: &PgPool,
    worker_id: &str,
    outcome_id: Uuid,
    turn_id: Option<Uuid>,
    actor_id: &str,
    executor: Option<&dyn OutcomeTurnExecutor>,
) -> Result<(), DbError> {
    use botseat_db::repos::outcome::triage::{Classification, can_classify, classify};
    let repo = OutcomeRepo::new(pool.clone());
    let Some(source) = repo.get_outcome(outcome_id).await? else {
        return Ok(());
    };
    if !can_classify(&source) {
        if let Some(tid) = turn_id
            && let Some(turn) = repo.get_turn(tid).await?
            && matches!(turn.status.as_str(), "queued" | "running")
        {
            let mut tx = pool.begin().await?;
            OutcomeRepo::update_turn_in_tx(
                &mut tx,
                tid,
                "completed",
                &json!({"planMode":"triage","skipped":true}),
            )
            .await?;
            tx.commit().await?;
        }
        return Ok(());
    }
    let text = source.metadata["intakeRawText"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ["todo:", "待办:", "待办："]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
        classify(pool, outcome_id, source.revision, Classification::todo()).await?;
        if let Some(tid) = turn_id {
            let mut tx = pool.begin().await?;
            OutcomeRepo::update_turn_in_tx(
                &mut tx,
                tid,
                "completed",
                &json!({"planMode":"triage","outcomeKind":"todo","outcomeStatus":"open"}),
            )
            .await?;
            tx.commit().await?;
        }
        return Ok(());
    }
    let scope = format!("outcome-thread:{outcome_id}");
    let lease = if let Some(bot) = source.lead_bot_id {
        let token = repo
            .acquire_bot_scope_lease(bot, &scope, new_uuid_v7(), worker_id, 300)
            .await?
            .ok_or_else(|| {
                botseat_core::CoreError::unavailable("planner_busy", "Planner lease in use")
            })?;
        Some((bot, token))
    } else {
        None
    };
    let result =
        process_plan_turn_job(pool, outcome_id, turn_id, "triage", actor_id, executor).await;
    if let Some((bot, token)) = lease {
        repo.release_bot_scope_lease(bot, &scope, token).await?;
    }
    result
}

/// Process a `plan_turn` job enforcing atomic `planner + reviewer` concurrency cap 5 (`P1-3`)
/// and honest `OutcomeTurnExecutor` runtime execution (`P1-4`).
pub async fn process_plan_turn_job(
    pool: &PgPool,
    outcome_id: Uuid,
    turn_id: Option<Uuid>,
    plan_mode: &str,
    actor_id: &str,
    executor: Option<&dyn OutcomeTurnExecutor>,
) -> Result<(), DbError> {
    let repo = OutcomeRepo::new(pool.clone());
    // A job may be replayed after its transaction committed but before acknowledgment.
    let original = if let Some(tid) = turn_id {
        let (turn, owner, _) = repo
            .get_turn_with_thread_info(tid)
            .await?
            .ok_or_else(botseat_core::outcome::OutcomeErrors::outcome_not_found)?;
        if owner != outcome_id {
            return Err(botseat_core::outcome::OutcomeErrors::invalid_request(
                "Mismatched Outcome turn",
            )
            .into());
        }
        if matches!(turn.status.as_str(), "completed" | "cancelled") {
            return Ok(());
        }
        Some(turn)
    } else {
        None
    };
    if !repo.try_claim_thread_turn_slot(turn_id).await? {
        return Err(DbError::Core(botseat_core::CoreError::unavailable(
            "planner_concurrency_limit",
            "Planner/Reviewer concurrency limit (5) reached",
        )));
    }

    if let Some(exec) = executor {
        let ctx = OutcomeTurnContext {
            outcome_id,
            turn_id,
            plan_mode: plan_mode.to_owned(),
            actor_id: actor_id.to_owned(),
            access_mode: "research_readonly".to_owned(),
        };
        let result = exec.execute_plan_turn(&ctx).await;
        let result = if plan_mode == "triage"
            && result.is_ok()
            && repo
                .get_outcome(outcome_id)
                .await?
                .as_ref()
                .is_some_and(botseat_db::repos::outcome::triage::can_classify)
        {
            Err(DbError::Core(botseat_core::CoreError::unavailable(
                "triage_incomplete",
                "Planner did not classify the intake",
            )))
        } else {
            result
        };
        match result {
            Ok(outcome_res) => {
                let mut tx = pool.begin().await?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
                if let Some(tid) = turn_id {
                    let _ = OutcomeRepo::update_turn_in_tx(
                        &mut tx,
                        tid,
                        &outcome_res.status,
                        &outcome_res.payload,
                    )
                    .await?;
                }
                let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx, outcome_id, actor_id,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            }
            Err(err) => {
                let mut tx = pool.begin().await?;
                OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
                if plan_mode == "triage" {
                    botseat_db::repos::outcome::triage::record_failure(&mut tx, outcome_id).await?;
                }
                if let Some(turn) = original {
                    // Keep owner input and the plan mode intact across queue retries.
                    let mut payload = turn.payload;
                    payload["error"] = json!(err.to_string());
                    OutcomeRepo::update_turn_in_tx(&mut tx, turn.id, "failed", &payload).await?;
                }
                OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, outcome_id, actor_id)
                    .await?;
                tx.commit().await?;
                Err(err)
            }
        }
    } else {
        // Honest runtime boundary (`P1-4`): NEVER fabricate a fake "Planning turn completed"
        // when no Spec 007 `OutcomeTurnExecutor` is injected.
        let mut tx = pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
        if plan_mode == "triage" {
            botseat_db::repos::outcome::triage::record_failure(&mut tx, outcome_id).await?;
        }
        if let Some(tid) = turn_id {
            let _ = OutcomeRepo::update_turn_in_tx(
                &mut tx,
                tid,
                "awaiting_runtime",
                &json!({
                    "planMode": plan_mode,
                    "accessMode": "research_readonly",
                    "status": "awaiting_runtime",
                    "reason": "outcome_runtime_unavailable",
                }),
            )
            .await?;
        }
        let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, outcome_id, actor_id)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Dispatch eligible queued Agent work items for an Outcome while enforcing:
/// 1. `awaiting_reschedule` and future `scheduled_at > now` work items stay `queued` without consuming Bot capacity
/// 2. `kind == "action"` work items past `scheduled_at + grace` transition to `waiting_decision`
///    with `status_reason = 'missed_schedule'` and an authoritative Decision card (`run_now` / `wait_for_reschedule`),
///    using `insert_decision_if_absent_in_tx` so duplicates never abort the outer PG transaction (`P1-2`)
/// 3. Dependencies (`depends_on`) must all be `completed`/`accepted`
/// 4. Per-Bot active work-item cap is strictly <= 2 (`MAX_CONCURRENT_WORK_ITEMS_PER_BOT`),
///    serialized cross-Outcome via `OutcomeRepo::lock_bots_for_execution_in_tx` (`P1-3`)
/// 5. Without an injected `OutcomeTurnExecutor`, items stay `queued` with `status_reason = 'awaiting_runtime'`
///    rather than dangling in `running` (`P1-4`); with an executor, outputs are persisted and
///    file outputs atomically enqueue `materialize_outputs` (`P1-5`).
pub async fn dispatch_eligible_work_items(
    pool: &PgPool,
    outcome_id: Uuid,
    actor_id: &str,
    executor: Option<&dyn OutcomeTurnExecutor>,
) -> Result<DispatchPassReport, DbError> {
    let mut report = DispatchPassReport::default();
    let policy = load_task_policy(pool).await;
    let grace = Duration::minutes(policy.missed_schedule_grace_minutes);
    let now = Utc::now();

    let mut claimed_for_execution: Vec<(OutcomeWorkItem, Uuid)> = Vec::new();
    let current_contract_revision;

    {
        let mut tx = pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
        let Some(outcome) = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id).await? else {
            tx.commit().await?;
            return Ok(report);
        };
        current_contract_revision = outcome.current_contract_revision;
        let Some(rev) =
            OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, outcome_id).await?
        else {
            tx.commit().await?;
            return Ok(report);
        };

        let items = OutcomeRepo::list_work_items_for_revision_in_tx(&mut tx, rev.id).await?;

        // Deadlock-free lock order: Level 1 outcome -> Level 2 sorted bot_ids -> Level 3 sorted work_item_ids
        let bot_ids: Vec<Uuid> = items
            .iter()
            .filter(|w| w.executor_type == WorkItemExecutorType::Agent && w.status == "queued")
            .filter_map(|w| w.bot_id)
            .collect();
        OutcomeRepo::lock_bots_for_execution_in_tx(&mut tx, &bot_ids).await?;

        let wi_ids: Vec<Uuid> = items.iter().map(|w| w.id).collect();
        OutcomeRepo::lock_work_items_in_tx(&mut tx, &wi_ids).await?;

        let satisfied_keys: HashSet<&str> = items
            .iter()
            .filter(|w| matches!(w.status.as_str(), "completed" | "accepted"))
            .map(|w| w.plan_key.as_str())
            .collect();

        for wi in &items {
            if wi.executor_type != WorkItemExecutorType::Agent || wi.status != "queued" {
                continue;
            }

            // P1-2: Work items parked by `wait_for_reschedule` stay queued until owner updates schedule.
            if wi.status_reason.as_deref() == Some("awaiting_reschedule") {
                report.skipped_awaiting_reschedule += 1;
                continue;
            }

            // 1. Future-scheduled work items stay queued & NEVER consume bot concurrency
            if let Some(sched) = wi.scheduled_at {
                if sched > now {
                    report.skipped_future_scheduled += 1;
                    continue;
                }
                // 2. Action tasks past grace window MUST trigger `missed_schedule` decision,
                // unless already explicitly approved via `run_now` (`missed_schedule_approved`).
                if wi.kind == "action"
                    && now > sched + grace
                    && wi.status_reason.as_deref() != Some("missed_schedule_approved")
                {
                    let frozen = sanitize_and_freeze_decision_options(
                        "missed_schedule",
                        vec![
                            FrozenDecisionOption {
                                option_id: "run_now".to_owned(),
                                label: "Run now".to_owned(),
                                description: Some(
                                    "Execute the missed action immediately".to_owned(),
                                ),
                                resolution_effect: "plan_only".to_owned(),
                                contract_snapshot: None,
                                manual_action_snapshot: None,
                                credential_grant: None,
                            },
                            FrozenDecisionOption {
                                option_id: "wait_for_reschedule".to_owned(),
                                label: "Wait for reschedule".to_owned(),
                                description: Some(
                                    "Keep paused until owner updates schedule".to_owned(),
                                ),
                                // P1-2: NEVER cancel_branch — keep parked for owner reschedule!
                                resolution_effect: "plan_only".to_owned(),
                                contract_snapshot: None,
                                manual_action_snapshot: None,
                                credential_grant: None,
                            },
                        ],
                        false,
                    )
                    .map_err(DbError::Core)?;

                    let dec_id = new_uuid_v7();
                    let dec = OutcomeDecision {
                        id: dec_id,
                        outcome_id,
                        contract_revision_id: rev.id,
                        run_id: None,
                        work_item_id: Some(wi.id),
                        idempotency_key: Some(format!(
                            "missed-schedule:{}:{}",
                            wi.id,
                            sched.timestamp()
                        )),
                        status: DecisionStatus::Open,
                        reason_code: "missed_schedule".to_owned(),
                        completed_summary: Some(format!(
                            "Scheduled action '{}' passed grace window",
                            wi.title
                        )),
                        problem_summary: Some(
                            "External action missed its scheduled window; confirm before executing"
                                .to_owned(),
                        ),
                        next_step_summary: Some(
                            "Choose run_now or reschedule the work item".to_owned(),
                        ),
                        recommendation: Some("wait_for_reschedule".to_owned()),
                        options: serde_json::to_value(&frozen.options).unwrap_or(json!([])),
                        resolution: None,
                        resolved_by: None,
                        resolved_at: None,
                        expires_at: Some(now + Duration::hours(24)),
                        created_at: now,
                    };
                    // P1-2: Safe non-aborting insert (`ON CONFLICT DO NOTHING` / pre-check).
                    if OutcomeRepo::insert_decision_if_absent_in_tx(&mut tx, &dec).await? {
                        let _ = OutcomeRepo::update_work_item_status_in_tx(
                            &mut tx,
                            wi.id,
                            "waiting_decision",
                            Some("missed_schedule"),
                            false,
                            false,
                        )
                        .await?;
                        OutcomeRepo::emit_outcome_event_in_tx(
                            &mut tx,
                            &OutcomeEventMeta {
                                internal_topic: event_topics::OUTCOME_DECISION_REQUIRED,
                                outcome_id,
                                contract_revision: Some(outcome.current_contract_revision),
                                work_item_id: Some(wi.id),
                                run_id: None,
                                actor_id,
                                correlation_id: None,
                                idempotency_key: None,
                                payload: json!({
                                    "decisionId": dec_id,
                                    "reasonCode": "missed_schedule",
                                    "summary": "Scheduled action missed its window",
                                }),
                            },
                        )
                        .await?;
                        report.missed_schedule_decision_ids.push(dec_id);
                    }
                    continue;
                }
            }

            // 3. Check upstream dependencies
            let deps_met = wi
                .depends_on
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .all(|k| satisfied_keys.contains(k))
                })
                .unwrap_or(true);
            if !deps_met {
                report.skipped_dependency += 1;
                continue;
            }

            // 4. Atomically enforce cross-Outcome per-Bot concurrency cap = 2 (protected by bot advisory lock)
            if let Some(bid) = wi.bot_id {
                let active_for_bot: i64 = sqlx::query_scalar(
                    r#"
                    SELECT COUNT(*)::bigint
                    FROM outcome_work_items
                    WHERE bot_id = $1
                      AND executor_type = 'agent'
                      AND status = 'running'
                    "#,
                )
                .bind(bid)
                .fetch_one(&mut *tx)
                .await?;
                if active_for_bot >= MAX_CONCURRENT_WORK_ITEMS_PER_BOT {
                    report.skipped_bot_capacity += 1;
                    continue;
                }
            }

            // 5. Honest runtime boundary (`P1-4`): without an injected `OutcomeTurnExecutor`,
            // keep work item `queued` with `status_reason = 'awaiting_runtime'` instead of dangling `running`.
            if executor.is_none() {
                if wi.status_reason.as_deref() != Some("awaiting_runtime") {
                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        wi.id,
                        "queued",
                        Some("awaiting_runtime"),
                        false,
                        false,
                    )
                    .await?;
                    OutcomeRepo::emit_outcome_event_in_tx(
                        &mut tx,
                        &OutcomeEventMeta {
                            internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
                            outcome_id,
                            contract_revision: Some(outcome.current_contract_revision),
                            work_item_id: Some(wi.id),
                            run_id: None,
                            actor_id,
                            correlation_id: None,
                            idempotency_key: None,
                            payload: json!({
                                "status": "queued",
                                "statusReason": "awaiting_runtime",
                                "summary": "Work item queued awaiting agent runtime",
                            }),
                        },
                    )
                    .await?;
                }
                report.awaiting_runtime_work_item_ids.push(wi.id);
                continue;
            }

            let claimed = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wi.id,
                "running",
                Some("dispatched"),
                true,
                false,
            )
            .await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
                    outcome_id,
                    contract_revision: Some(outcome.current_contract_revision),
                    work_item_id: Some(wi.id),
                    run_id: None,
                    actor_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "status": "running",
                        "summary": format!("Work item '{}' started", wi.title),
                    }),
                },
            )
            .await?;
            report.dispatched_work_item_ids.push(wi.id);
            claimed_for_execution.push((claimed, rev.id));
        }

        let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, outcome_id, actor_id)
            .await?;
        tx.commit().await?;
    }

    // 6. Execute claimed work items outside DB locks, then settle outputs & enqueue materialization (`P1-4`, `P1-5`).
    if let Some(exec) = executor {
        for (wi, rev_id) in claimed_for_execution {
            let ctx = WorkItemExecutionContext {
                outcome_id,
                contract_revision_id: rev_id,
                work_item: wi.clone(),
                actor_id: actor_id.to_owned(),
            };
            let exec_res = exec.execute_work_item(&ctx).await;

            match exec_res {
                Ok(WorkItemExecutionOutcome::Running) => {}
                Ok(WorkItemExecutionOutcome::Completed { outputs }) => {
                    let mut tx = pool.begin().await?;
                    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
                    OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wi.id]).await?;

                    let now_done = Utc::now();
                    let mut has_file_output = false;
                    for out in &outputs {
                        if out.kind == OutcomeOutputKind::File {
                            has_file_output = true;
                        }
                        OutcomeRepo::insert_output_in_tx(
                            &mut tx,
                            &OutcomeOutput {
                                id: new_uuid_v7(),
                                outcome_id,
                                work_item_id: Some(wi.id),
                                run_id: None,
                                kind: out.kind,
                                title: out.title.clone(),
                                content: out.content.clone(),
                                content_ref: out.content_ref.clone(),
                                asset_sha256: None,
                                file_meta: out.file_meta.clone(),
                                dedupe_key: None,
                                created_at: now_done,
                            },
                        )
                        .await?;
                    }

                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        wi.id,
                        "completed",
                        Some("completed"),
                        false,
                        true,
                    )
                    .await?;
                    let _ = OutcomeRepo::update_work_item_progress_in_tx(&mut tx, wi.id, 100, None)
                        .await?;
                    let updated_outcome = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                        &mut tx, outcome_id, actor_id,
                    )
                    .await?;
                    OutcomeRepo::emit_outcome_event_in_tx(
                        &mut tx,
                        &OutcomeEventMeta {
                            internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
                            outcome_id,
                            contract_revision: Some(current_contract_revision),
                            work_item_id: Some(wi.id),
                            run_id: None,
                            actor_id,
                            correlation_id: None,
                            idempotency_key: None,
                            payload: json!({
                                "status": "completed",
                                "outputCount": outputs.len(),
                                "summary": format!("Work item '{}' completed", wi.title),
                            }),
                        },
                    )
                    .await?;

                    // P1-5: Auto-enqueue `materialize_outputs` atomically whenever file outputs are produced.
                    if has_file_output {
                        let mut mat_job = EnqueueJob::new(
                            JobQueueName::Outcome,
                            json!({
                                "kind": "materialize_outputs",
                                "outcomeId": outcome_id,
                                "workItemId": wi.id,
                                "actorId": actor_id,
                            }),
                        );
                        mat_job.dedupe_key = Some(format!("outcome-materialize:{}", wi.id));
                        JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &mat_job).await?;
                    }

                    // Wake downstream dependent work items if any exist in this revision.
                    let mut next_dispatch = EnqueueJob::new(
                        JobQueueName::Outcome,
                        json!({
                            "kind": "dispatch_work_items",
                            "outcomeId": outcome_id,
                            "actorId": actor_id,
                        }),
                    );
                    next_dispatch.dedupe_key = Some(format!("outcome-next-dispatch:{}", wi.id));
                    JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &next_dispatch).await?;

                    tx.commit().await?;

                    // Spec 004.2 §2.3.4: Deliver `scheduled_once` deliverable reminders once
                    // idempotently to `outcome.channel_id` (or target bot's DM fallback).
                    if updated_outcome.kind == botseat_core::enums::OutcomeKind::ScheduledOnce
                        && (wi.kind == "deliverable" || wi.plan_key.starts_with("deliver"))
                    {
                        let sender_bot_id = wi.bot_id.or(updated_outcome.lead_bot_id);
                        let mut target_channel_id = updated_outcome.channel_id;
                        if target_channel_id.is_none()
                            && let Some(bid) = sender_bot_id
                        {
                            target_channel_id = sqlx::query_scalar::<_, Uuid>(
                                r#"
                                SELECT c.id
                                FROM channels c
                                INNER JOIN channel_members cm ON cm.channel_id = c.id
                                WHERE c.kind = 'bot_dm' AND cm.bot_id = $1
                                ORDER BY c.created_at ASC
                                LIMIT 1
                                "#,
                            )
                            .bind(bid)
                            .fetch_optional(pool)
                            .await
                            .ok()
                            .flatten();
                        }
                        if let Some(cid) = target_channel_id {
                            let body_text = outputs
                                .iter()
                                .find_map(|o| {
                                    o.content
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned)
                                })
                                .or_else(|| {
                                    updated_outcome
                                        .summary
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned)
                                })
                                .unwrap_or_else(|| updated_outcome.title.clone());
                            let idempotent_client_id = format!("scheduled_once:{}", wi.id);
                            let _ = botseat_db::Spec005ChatRepo::new(pool.clone())
                                .append_agent_message(
                                    cid,
                                    sender_bot_id,
                                    None,
                                    &body_text,
                                    Some(&idempotent_client_id),
                                    json!({
                                        "outcomeId": outcome_id,
                                        "workItemId": wi.id,
                                        "kind": "scheduled_once",
                                    }),
                                )
                                .await;
                        }
                    }

                    report.completed_work_item_ids.push(wi.id);
                }
                Ok(WorkItemExecutionOutcome::Failed { reason }) => {
                    let mut tx = pool.begin().await?;
                    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
                    OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wi.id]).await?;
                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        wi.id,
                        "failed",
                        Some(&reason),
                        false,
                        true,
                    )
                    .await?;
                    let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                        &mut tx, outcome_id, actor_id,
                    )
                    .await?;
                    OutcomeRepo::emit_outcome_event_in_tx(
                        &mut tx,
                        &OutcomeEventMeta {
                            internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
                            outcome_id,
                            contract_revision: Some(current_contract_revision),
                            work_item_id: Some(wi.id),
                            run_id: None,
                            actor_id,
                            correlation_id: None,
                            idempotency_key: None,
                            payload: json!({
                                "status": "failed",
                                "summary": format!("Work item '{}' failed", wi.title),
                            }),
                        },
                    )
                    .await?;
                    tx.commit().await?;
                }
                Err(err) => {
                    let mut tx = pool.begin().await?;
                    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
                    OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wi.id]).await?;
                    let reason = err.to_string();
                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        wi.id,
                        "failed",
                        Some(&reason),
                        false,
                        true,
                    )
                    .await?;
                    let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                        &mut tx, outcome_id, actor_id,
                    )
                    .await?;
                    tx.commit().await?;
                }
            }
        }
    }

    Ok(report)
}

/// Expire all overdue open decisions (`expires_at <= now()`), emit `outcome.decision.closed`
/// (plus mapped public `goal.updated`) events, and wake up any `waiting_decision` work item (`P1-5`).
pub async fn expire_overdue_decisions_and_notify(pool: &PgPool) -> Result<usize, DbError> {
    let repo = OutcomeRepo::new(pool.clone());
    let expired = repo.expire_overdue_decisions().await?;
    let count = expired.len();

    for (decision_id, outcome_id, work_item_id, _contract_revision_id, reason_code) in expired {
        let mut tx = pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
        if let Some(wid) = work_item_id {
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;
        }

        let Some(outcome) = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id).await? else {
            tx.commit().await?;
            continue;
        };

        if let Some(wid) = work_item_id
            && let Some(wi) = OutcomeRepo::get_work_item_in_tx(&mut tx, wid).await?
            && wi.status == "waiting_decision"
        {
            // R-3: Expired `missed_schedule` decisions park in `awaiting_reschedule` without
            // re-enqueueing dispatch (preventing spin loops until the owner reschedules).
            let is_missed_schedule = reason_code == "missed_schedule";
            let next_reason = if is_missed_schedule {
                "awaiting_reschedule"
            } else {
                "decision_expired"
            };
            let _ = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                "queued",
                Some(next_reason),
                false,
                false,
            )
            .await?;

            if !is_missed_schedule {
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "dispatch_work_items",
                        "outcomeId": outcome_id,
                        "workItemId": wid,
                        "actorId": "system",
                    }),
                );
                job.dedupe_key = Some(format!("outcome-expired-dec:{decision_id}"));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
            }
        }

        let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, outcome_id, "system")
            .await?;

        OutcomeRepo::emit_outcome_event_in_tx(
            &mut tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_DECISION_CLOSED,
                outcome_id,
                contract_revision: Some(outcome.current_contract_revision),
                work_item_id,
                run_id: None,
                actor_id: "system",
                correlation_id: None,
                idempotency_key: Some(&format!("decision-expired:{decision_id}")),
                payload: json!({
                    "decisionId": decision_id,
                    "status": "expired",
                    "summary": "Decision expired",
                }),
            },
        )
        .await?;

        tx.commit().await?;
    }

    Ok(count)
}

/// Async materializer for unmaterialized `outcome_outputs(kind = 'file', asset_sha256 IS NULL)` (`FP-045`).
/// Enforces canonicalized path containment under `<asset_root>/outputs` to block symlink escapes (`P2-2`).
pub async fn materialize_pending_file_outputs(
    pool: &PgPool,
    asset_root: &Path,
    limit: i64,
) -> Result<usize, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT oo.id, oo.outcome_id, oo.title, oo.content, oo.content_ref, oo.file_meta,
               o.owner_id, o.lead_bot_id,
               EXISTS (SELECT 1 FROM bots b WHERE b.id = o.lead_bot_id) AS lead_bot_exists
        FROM outcome_outputs oo
        INNER JOIN outcomes o ON o.id = oo.outcome_id
        WHERE oo.kind = 'file'
          AND oo.asset_sha256 IS NULL
        ORDER BY oo.created_at ASC
        LIMIT $1
        "#,
    )
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;

    let mut count = 0usize;
    let outputs_root = asset_root.join("outputs");

    for r in rows {
        let output_id: Uuid = r.try_get("id")?;
        let outcome_id: Uuid = r.try_get("outcome_id")?;
        let owner_id: String = r.try_get("owner_id")?;
        let lead_bot_id: Option<Uuid> = r.try_get("lead_bot_id")?;
        let lead_bot_exists: bool = r.try_get("lead_bot_exists")?;
        let title: Option<String> = r.try_get("title")?;
        let content: Option<String> = r.try_get("content")?;
        let content_ref: Option<String> = r.try_get("content_ref")?;
        let file_meta: Option<Value> = r.try_get("file_meta")?;

        let raw_bytes: Option<Vec<u8>> = if let Some(ref cref) = content_ref {
            match resolve_safe_worker_output_path(&outputs_root, cref) {
                Some(safe_path) => tokio::fs::read(safe_path).await.ok(),
                None => None,
            }
        } else {
            content.as_ref().map(|c| c.as_bytes().to_vec())
        };

        let Some(bytes) = raw_bytes else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }

        let sha = sha256_hex(&bytes);
        let blob_dir = asset_root.join(&sha[0..2]);
        let _ = tokio::fs::create_dir_all(&blob_dir).await;
        let blob_path = blob_dir.join(&sha);
        if !blob_path.exists() {
            let _ = tokio::fs::write(&blob_path, &bytes).await;
        }

        let file_name = file_meta
            .as_ref()
            .and_then(|m| m.get("fileName").and_then(Value::as_str))
            .or(title.as_deref())
            .unwrap_or("deliverable.bin")
            .to_owned();
        let mime_type = file_meta
            .as_ref()
            .and_then(|m| m.get("mimeType").and_then(Value::as_str))
            .unwrap_or("application/octet-stream")
            .to_owned();

        let now = Utc::now();
        let repo = OutcomeRepo::new(pool.clone());
        repo.upsert_asset(&Asset {
            sha256: sha.clone(),
            byte_size: bytes.len() as i64,
            mime_type: mime_type.clone(),
            original_name: Some(file_name.clone()),
            storage_path: format!("{}/{sha}", &sha[0..2]),
            ref_count: 1,
            created_at: now,
            last_accessed_at: now,
        })
        .await?;
        let _ = repo.set_output_asset_sha256(output_id, &sha).await?;

        let sys_tags =
            derive_library_system_tags(Some(&mime_type), Some(&file_name), "outcome_output", true);
        let links = serde_json::to_value(vec![LibraryOutcomeLink {
            outcome_id,
            relation: OutcomeLinkRelation::Deliverable,
        }])
        .unwrap_or_else(|_| json!([]));

        let (archived_at, archive_purge_at) = if lead_bot_id.is_some() && !lead_bot_exists {
            let (policy, _) = botseat_db::IdentityRepo::new(pool.clone())
                .load_storage_policy()
                .await
                .unwrap_or_default();
            (
                Some(now),
                policy
                    .archived_bot_files_retention_days
                    .map(|days| now + chrono::Duration::days(i64::from(days))),
            )
        } else {
            (None, None)
        };

        let mut tx = pool.begin().await?;
        let _ = LibraryRepo::upsert_or_merge_in_tx(
            &mut tx,
            &LibraryEntry {
                id: new_uuid_v7(),
                owner_id,
                bot_id: lead_bot_id,
                kind: LibraryEntryKind::File,
                source_kind: "outcome_output".to_owned(),
                origin: LibraryOrigin::Bot,
                dedupe_key: Some(format!("output:{output_id}")),
                title: title.unwrap_or_else(|| file_name.clone()),
                search_snippet: None,
                asset_sha256: Some(sha),
                file_name: Some(file_name),
                mime_type: Some(mime_type),
                pinned: false,
                last_opened_at: None,
                system_tags: sys_tags,
                custom_tags: Vec::new(),
                outcome_links: links,
                trashed_at: None,
                trash_purge_at: None,
                archived_at,
                archive_purge_at,
                created_at: now,
                updated_at: now,
            },
        )
        .await?;
        tx.commit().await?;
        count += 1;
    }

    Ok(count)
}

/// Canonicalized containment check preventing `..`, absolute paths, and symlink escape (`P2-2`).
pub fn resolve_safe_worker_output_path(outputs_root: &Path, content_ref: &str) -> Option<PathBuf> {
    let rel = Path::new(content_ref);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return None;
    }
    let canon_root = std::fs::canonicalize(outputs_root).ok()?;
    let canon_target = std::fs::canonicalize(outputs_root.join(rel)).ok()?;
    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return None;
    }
    Some(canon_target)
}

async fn load_task_policy(pool: &PgPool) -> TaskPolicy {
    let repo = IdentityRepo::new(pool.clone());
    match repo.get_setting(SettingsNamespace::Tasks).await {
        Ok(Some(s)) => TaskPolicy::from_setting_value(Some(&s.value)),
        _ => TaskPolicy::default(),
    }
}
