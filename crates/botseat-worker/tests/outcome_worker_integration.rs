//! PG17 integration tests for `botseat-worker` Spec 006 `OutcomeQueueHandler`,
//! `OutcomeTurnExecutor`, concurrency caps, `missed_schedule`, periodic scheduler, and symlink safety.

use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::enums::{
    BotStatus, ContractRevisionStatus, DecisionStatus, EnterpriseLifecycle, JobQueueName,
    OutcomeKind, OutcomeOutputKind, OutcomeThreadRole, SpaceType, WorkItemExecutorType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    Bot, EnqueueJob, Outcome, OutcomeContractRevision, OutcomeDecision, OutcomeOutput,
    OutcomeWorkItem, User,
};
use botseat_db::{
    BotRepo, DbError, IdentityRepo, JobQueueRepo, LibraryQuery, LibraryRepo, OutcomeRepo,
    PgPoolFactory, run_migrations, validate_test_database_url,
};
use botseat_worker::outcome::dispatcher::{
    dispatch_eligible_work_items, materialize_pending_file_outputs, process_plan_turn_job,
};
use botseat_worker::{
    JobHandler, OutcomeQueueHandler, OutcomeTurnContext, OutcomeTurnExecutor, TurnExecutionOutcome,
    WorkItemExecutionContext, WorkItemExecutionOutcome, WorkItemOutputPayload,
    run_outcome_periodic_tick,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::{PgPool, Row};
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

/// Test executor that transitions work items to `running` (async handoff).
struct RunningStubExecutor;

#[async_trait]
impl OutcomeTurnExecutor for RunningStubExecutor {
    async fn execute_plan_turn(
        &self,
        ctx: &OutcomeTurnContext,
    ) -> Result<TurnExecutionOutcome, DbError> {
        if ctx.plan_mode == "contract_plan" && ctx.actor_id == "unavailable-test" {
            return Err(botseat_core::CoreError::unavailable(
                "model_unavailable",
                "Model unavailable",
            )
            .into());
        }
        Ok(TurnExecutionOutcome {
            status: "completed".to_owned(),
            payload: json!({
                "planMode": ctx.plan_mode,
                "accessMode": ctx.access_mode,
                "executedBy": "RunningStubExecutor",
            }),
        })
    }

    async fn execute_work_item(
        &self,
        _ctx: &WorkItemExecutionContext,
    ) -> Result<WorkItemExecutionOutcome, DbError> {
        Ok(WorkItemExecutionOutcome::Running)
    }
}

/// Test executor that writes a real file output and completes synchronously to test auto-materialization.
struct CompletingFileExecutor {
    outputs_dir: std::path::PathBuf,
}

#[async_trait]
impl OutcomeTurnExecutor for CompletingFileExecutor {
    async fn execute_plan_turn(
        &self,
        ctx: &OutcomeTurnContext,
    ) -> Result<TurnExecutionOutcome, DbError> {
        Ok(TurnExecutionOutcome {
            status: "completed".to_owned(),
            payload: json!({
                "planMode": ctx.plan_mode,
                "executedBy": "CompletingFileExecutor",
            }),
        })
    }

    async fn execute_work_item(
        &self,
        ctx: &WorkItemExecutionContext,
    ) -> Result<WorkItemExecutionOutcome, DbError> {
        tokio::fs::create_dir_all(&self.outputs_dir).await.unwrap();
        let rel_name = format!("auto_{}.md", ctx.work_item.plan_key);
        tokio::fs::write(
            self.outputs_dir.join(&rel_name),
            format!("# Auto Output for {}\nVerified.\n", ctx.work_item.title).as_bytes(),
        )
        .await
        .unwrap();
        Ok(WorkItemExecutionOutcome::Completed {
            outputs: vec![WorkItemOutputPayload {
                kind: OutcomeOutputKind::File,
                title: Some(format!("Auto Report {}", ctx.work_item.plan_key)),
                content: None,
                content_ref: Some(rel_name.clone()),
                file_meta: Some(json!({
                    "fileName": rel_name,
                    "mimeType": "text/markdown",
                })),
            }],
        })
    }
}

async fn setup_worker_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set via scripts/test-db.sh");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_wk06_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str()).await.unwrap();
    let report = run_migrations(&pool).await.unwrap();
    assert_eq!(
        report.table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

async fn seed_owner_and_bot(pool: &PgPool, owner: &str, bot_name: &str) -> Uuid {
    let now = Utc::now();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner.to_owned(),
            username: Some(owner.to_owned()),
            display_name: None,
            email: None,
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner.to_owned(),
            name: bot_name.to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "default_shared".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "every_message".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    bot_id
}

async fn seed_approved_outcome(
    pool: &PgPool,
    owner: &str,
    bot_id: Uuid,
    title: &str,
) -> (Uuid, Uuid) {
    let now = Utc::now();
    let repo = OutcomeRepo::new(pool.clone());
    let oid = new_uuid_v7();
    repo.insert_outcome(&Outcome {
        id: oid,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Standard,
        status: "approved".to_owned(),
        urgency: "normal".to_owned(),
        executor: "bot".to_owned(),
        lead_bot_id: Some(bot_id),
        channel_id: None,
        title: title.to_owned(),
        summary: None,
        revision: 1,
        current_contract_revision: 1,
        due_at: None,
        accepted_at: None,
        brief_cache: None,
        metadata: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    })
    .await
    .unwrap();

    let rev_id = new_uuid_v7();
    repo.insert_contract_revision(&OutcomeContractRevision {
        id: rev_id,
        outcome_id: oid,
        revision: 1,
        status: ContractRevisionStatus::Approved,
        plan_mode: "contract_plan".to_owned(),
        goal_statement: "Ship".to_owned(),
        deliverables: json!({}),
        approved_by: Some(owner.to_owned()),
        approved_at: Some(now),
        created_at: now,
    })
    .await
    .unwrap();
    (oid, rev_id)
}

#[allow(clippy::too_many_arguments)]
fn make_work_item(
    oid: Uuid,
    rev_id: Uuid,
    bot_id: Uuid,
    ord: i32,
    key: &str,
    kind: &str,
    status: &str,
    sched: Option<chrono::DateTime<Utc>>,
) -> OutcomeWorkItem {
    let now = Utc::now();
    OutcomeWorkItem {
        id: new_uuid_v7(),
        outcome_id: oid,
        contract_revision_id: rev_id,
        ordinal: ord,
        plan_key: key.to_owned(),
        bot_id: Some(bot_id),
        executor_type: WorkItemExecutorType::Agent,
        kind: kind.to_owned(),
        title: key.to_owned(),
        instructions: None,
        status: status.to_owned(),
        status_reason: None,
        progress: 0,
        retry_count: 0,
        depends_on: json!([]),
        required_isolation_rank: 0,
        target_computer_id: None,
        desktop_required: false,
        working_directory: None,
        scheduled_at: sched,
        started_at: if status == "running" { Some(now) } else { None },
        completed_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn outcome_worker_triage_concurrency_cap_missed_schedule_and_materialize() {
    let pool = setup_worker_pool().await;
    let tmp = TempDir::new().unwrap();
    let now = Utc::now();
    let owner = "wk-owner-1";
    let bot_id = seed_owner_and_bot(&pool, owner, "WorkerBot").await;

    let repo = OutcomeRepo::new(pool.clone());
    let exec = Arc::new(RunningStubExecutor);
    let handler = Arc::new(
        OutcomeQueueHandler::new(
            pool.clone(),
            "test-worker-1".to_owned(),
            tmp.path().to_path_buf(),
            None,
        )
        .with_executor(Arc::clone(&exec) as Arc<dyn OutcomeTurnExecutor>),
    );

    // 1. Triage job: "todo: renew cert" -> automatically classified to kind=todo, status=open (not suggested)
    let intake_oid = new_uuid_v7();
    repo.insert_outcome(&Outcome {
        id: intake_oid,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Note,
        status: "active".to_owned(),
        urgency: "normal".to_owned(),
        executor: "human".to_owned(),
        lead_bot_id: Some(bot_id),
        channel_id: None,
        title: "todo: renew cert".to_owned(),
        summary: None,
        revision: 1,
        current_contract_revision: 0,
        due_at: None,
        accepted_at: None,
        brief_cache: None,
        metadata: json!({"triageStatus": "pending", "intakeRawText": "todo: renew TLS cert"}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    })
    .await
    .unwrap();

    let job_rec = JobQueueRepo::new(pool.clone())
        .enqueue(&EnqueueJob::new(
            JobQueueName::Outcome,
            json!({ "kind": "triage", "outcomeId": intake_oid, "actorId": owner }),
        ))
        .await
        .unwrap();
    handler.handle(&job_rec).await.unwrap();

    let triaged = repo.get_outcome(intake_oid).await.unwrap().unwrap();
    assert_eq!(triaged.kind, OutcomeKind::Todo);
    assert_eq!(triaged.status, "open");

    // 2. Dispatch pass: 3 immediate deliverables + 1 future scheduled + 1 missed-schedule action
    let (std_oid, rev_id) = seed_approved_outcome(&pool, owner, bot_id, "Multi-Task Outcome").await;

    repo.insert_work_item(&make_work_item(
        std_oid,
        rev_id,
        bot_id,
        1,
        "future_task",
        "deliverable",
        "queued",
        Some(now + Duration::hours(3)),
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        std_oid,
        rev_id,
        bot_id,
        2,
        "missed_action",
        "action",
        "queued",
        Some(now - Duration::hours(2)),
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        std_oid,
        rev_id,
        bot_id,
        3,
        "imm_1",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        std_oid,
        rev_id,
        bot_id,
        4,
        "imm_2",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        std_oid,
        rev_id,
        bot_id,
        5,
        "imm_3",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();

    let report = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert_eq!(report.skipped_future_scheduled, 1);
    assert_eq!(report.missed_schedule_decision_ids.len(), 1);
    // Per-bot concurrency cap = 2 -> exactly 2 dispatched, 3rd skipped by capacity
    assert_eq!(report.dispatched_work_item_ids.len(), 2);
    assert_eq!(report.skipped_bot_capacity, 1);

    // P1-2: Verify `wait_for_reschedule` option does NOT have `cancel_branch`
    let dec = repo
        .get_decision(report.missed_schedule_decision_ids[0])
        .await
        .unwrap()
        .unwrap();
    let opts = dec.options.as_array().unwrap();
    let wait_opt = opts
        .iter()
        .find(|o| o["optionId"] == "wait_for_reschedule")
        .unwrap();
    assert_eq!(wait_opt["resolutionEffect"], "plan_only");

    // Re-running dispatch while missed_schedule decision exists MUST NOT abort transaction
    let repeat_report = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert!(repeat_report.missed_schedule_decision_ids.is_empty());

    // P1-2: Simulate `run_now` resolution (clears scheduled_at, sets missed_schedule_approved)
    // and verify the missed action actually dispatches cleanly without re-creating missed_schedule!
    let missed_wi_id = dec.work_item_id.unwrap();
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'completed' WHERE outcome_id = $1 AND status = 'running'",
    )
    .bind(std_oid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'queued', scheduled_at = NULL, status_reason = 'missed_schedule_approved' WHERE id = $1",
    )
    .bind(missed_wi_id)
    .execute(&pool)
    .await
    .unwrap();
    let run_now_report = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert!(
        run_now_report
            .dispatched_work_item_ids
            .contains(&missed_wi_id),
        "P1-2: run_now must dispatch the missed action without re-triggering missed_schedule"
    );
    assert!(run_now_report.missed_schedule_decision_ids.is_empty());

    // P1-2: Simulate `wait_for_reschedule` -> parked as `awaiting_reschedule` -> skipped -> rescheduled -> dispatches!
    let resched_wi = make_work_item(
        std_oid,
        rev_id,
        bot_id,
        6,
        "missed_then_rescheduled",
        "action",
        "queued",
        Some(now - Duration::hours(3)),
    );
    repo.insert_work_item(&resched_wi).await.unwrap();
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'completed' WHERE outcome_id = $1 AND status = 'running'",
    )
    .bind(std_oid)
    .execute(&pool)
    .await
    .unwrap();
    let miss2 = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert_eq!(miss2.missed_schedule_decision_ids.len(), 1);
    // Simulate `wait_for_reschedule` resolution
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'queued', status_reason = 'awaiting_reschedule' WHERE id = $1",
    )
    .bind(resched_wi.id)
    .execute(&pool)
    .await
    .unwrap();
    let parked = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert_eq!(parked.skipped_awaiting_reschedule, 1);
    assert!(parked.dispatched_work_item_ids.is_empty());
    // Owner reschedules to within grace window -> clears awaiting_reschedule -> dispatches!
    let mut tx_rs = pool.begin().await.unwrap();
    OutcomeRepo::update_work_item_schedule_in_tx(
        &mut tx_rs,
        resched_wi.id,
        Some(Utc::now() - Duration::seconds(5)),
        true,
    )
    .await
    .unwrap();
    tx_rs.commit().await.unwrap();
    let recovered = dispatch_eligible_work_items(&pool, std_oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert!(
        recovered.dispatched_work_item_ids.contains(&resched_wi.id),
        "P1-2: rescheduled action must recover and dispatch"
    );

    // 3. Async file output materialization -> assets + library_entries
    let outputs_dir = tmp.path().join("outputs");
    tokio::fs::create_dir_all(&outputs_dir).await.unwrap();
    tokio::fs::write(outputs_dir.join("summary.md"), b"# Deliverable\nAll done\n")
        .await
        .unwrap();

    let mut tx = pool.begin().await.unwrap();
    OutcomeRepo::insert_output_in_tx(
        &mut tx,
        &OutcomeOutput {
            id: new_uuid_v7(),
            outcome_id: std_oid,
            work_item_id: None,
            run_id: None,
            kind: OutcomeOutputKind::File,
            title: Some("Summary MD".to_owned()),
            content: None,
            content_ref: Some("summary.md".to_owned()),
            asset_sha256: None,
            file_meta: Some(json!({"fileName": "summary.md", "mimeType": "text/markdown"})),
            dedupe_key: None,
            created_at: now,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let materialized = materialize_pending_file_outputs(&pool, tmp.path(), 10)
        .await
        .unwrap();
    assert_eq!(materialized, 1);

    let lib_page = LibraryRepo::new(pool.clone())
        .list_entries(&LibraryQuery {
            owner_id: owner.to_owned(),
            scope: "bot_sent".to_owned(),
            tags: vec!["sys:deliverable".to_owned()],
            q: None,
            bot_id: None,
            outcome_id: Some(std_oid),
            include_child_outcomes: false,
            hidden_bot_ids: vec![],
            sort: "recent".to_owned(),
            cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(lib_page.items.len(), 1);
    assert!(lib_page.items[0].asset_sha256.is_some());
}

#[tokio::test]
async fn outcome_worker_p1_3_thread_cap_5_and_cross_outcome_bot_cap_2() {
    let pool = setup_worker_pool().await;
    let owner = "wk-cap-owner";
    let bot_id = seed_owner_and_bot(&pool, owner, "SharedBot").await;
    let repo = OutcomeRepo::new(pool.clone());
    let exec = RunningStubExecutor;

    // --- Part A: Planner + Reviewer combined concurrency cap = 5 ---
    let (oid_threads, _) = seed_approved_outcome(&pool, owner, bot_id, "Thread Pool Cap").await;
    let mut tx = pool.begin().await.unwrap();
    let planner = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        oid_threads,
        OutcomeThreadRole::Planner,
        Some(bot_id),
    )
    .await
    .unwrap();
    let reviewer = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        oid_threads,
        OutcomeThreadRole::Reviewer,
        Some(bot_id),
    )
    .await
    .unwrap();

    // Seed 3 running planner turns + 2 running reviewer turns = 5 running total
    let mut seeded_turns = Vec::new();
    for i in 0..3 {
        let t = OutcomeRepo::append_turn_in_tx(
            &mut tx,
            planner.id,
            None,
            Some(&format!("seed-p-{i}")),
            "contract_plan",
            "running",
            &json!({}),
        )
        .await
        .unwrap();
        seeded_turns.push(t.id);
    }
    for i in 0..2 {
        let t = OutcomeRepo::append_turn_in_tx(
            &mut tx,
            reviewer.id,
            None,
            Some(&format!("seed-r-{i}")),
            "review",
            "running",
            &json!({}),
        )
        .await
        .unwrap();
        seeded_turns.push(t.id);
    }
    let sixth_turn = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        planner.id,
        None,
        Some("seed-p-6th"),
        "contract_plan",
        "queued",
        &json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // 6th turn MUST be rejected while 5 turns are running across planner+reviewer
    let err = process_plan_turn_job(
        &pool,
        oid_threads,
        Some(sixth_turn.id),
        "contract_plan",
        owner,
        Some(&exec),
    )
    .await
    .expect_err("6th turn must be blocked by planner+reviewer concurrency cap 5");
    assert!(
        err.to_string().contains("concurrency limit"),
        "unexpected error: {err}"
    );
    let sixth_after_reject = repo.get_turn(sixth_turn.id).await.unwrap().unwrap();
    assert_eq!(sixth_after_reject.status, "queued");

    // Free 1 slot -> 6th turn succeeds!
    let mut tx = pool.begin().await.unwrap();
    OutcomeRepo::update_turn_in_tx(&mut tx, seeded_turns[0], "completed", &json!({}))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    process_plan_turn_job(
        &pool,
        oid_threads,
        Some(sixth_turn.id),
        "contract_plan",
        owner,
        Some(&exec),
    )
    .await
    .unwrap();
    let sixth_done = repo.get_turn(sixth_turn.id).await.unwrap().unwrap();
    assert_eq!(sixth_done.status, "completed");

    // --- Part B: Cross-Outcome per-Bot concurrency cap = 2 (serialized via bot advisory lock) ---
    let (oid_a, rev_a) = seed_approved_outcome(&pool, owner, bot_id, "Cross Outcome A").await;
    let (oid_b, rev_b) = seed_approved_outcome(&pool, owner, bot_id, "Cross Outcome B").await;
    let (oid_c, rev_c) = seed_approved_outcome(&pool, owner, bot_id, "Cross Outcome C").await;

    repo.insert_work_item(&make_work_item(
        oid_a,
        rev_a,
        bot_id,
        1,
        "a_1",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        oid_b,
        rev_b,
        bot_id,
        1,
        "b_1",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();
    repo.insert_work_item(&make_work_item(
        oid_c,
        rev_c,
        bot_id,
        1,
        "c_1",
        "deliverable",
        "queued",
        None,
    ))
    .await
    .unwrap();

    // Dispatch all 3 separate Outcomes concurrently for the SAME Bot!
    let (ra, rb, rc) = tokio::join!(
        dispatch_eligible_work_items(&pool, oid_a, owner, Some(&exec)),
        dispatch_eligible_work_items(&pool, oid_b, owner, Some(&exec)),
        dispatch_eligible_work_items(&pool, oid_c, owner, Some(&exec)),
    );
    let ra = ra.unwrap();
    let rb = rb.unwrap();
    let rc = rc.unwrap();

    let total_dispatched = ra.dispatched_work_item_ids.len()
        + rb.dispatched_work_item_ids.len()
        + rc.dispatched_work_item_ids.len();
    let total_skipped = ra.skipped_bot_capacity + rb.skipped_bot_capacity + rc.skipped_bot_capacity;
    assert_eq!(
        total_dispatched, 2,
        "Cross-outcome bot advisory lock must cap running items strictly at 2"
    );
    assert_eq!(total_skipped, 1);

    let running_in_db: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM outcome_work_items WHERE bot_id = $1 AND status = 'running'",
    )
    .bind(bot_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(running_in_db, 2);
}

#[tokio::test]
async fn outcome_worker_p1_4_honest_awaiting_runtime_and_auto_materialize() {
    let pool = setup_worker_pool().await;
    let tmp = TempDir::new().unwrap();
    let owner = "wk-rt-owner";
    let bot_id = seed_owner_and_bot(&pool, owner, "RuntimeBot").await;
    let repo = OutcomeRepo::new(pool.clone());

    let (oid, rev_id) = seed_approved_outcome(&pool, owner, bot_id, "Runtime Boundary").await;
    let wi = make_work_item(
        oid,
        rev_id,
        bot_id,
        1,
        "deliver_1",
        "deliverable",
        "queued",
        None,
    );
    repo.insert_work_item(&wi).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let planner = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        oid,
        OutcomeThreadRole::Planner,
        Some(bot_id),
    )
    .await
    .unwrap();
    let turn = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        planner.id,
        None,
        Some("plan-rt-1"),
        "contract_plan",
        "queued",
        &json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // 1. Without an injected `OutcomeTurnExecutor`, worker MUST NOT fake completion or dangle `running`
    process_plan_turn_job(&pool, oid, Some(turn.id), "contract_plan", owner, None)
        .await
        .unwrap();
    let turn_after = repo.get_turn(turn.id).await.unwrap().unwrap();
    assert_eq!(turn_after.status, "awaiting_runtime");
    assert_eq!(turn_after.payload["reason"], "outcome_runtime_unavailable");

    let no_exec_report = dispatch_eligible_work_items(&pool, oid, owner, None)
        .await
        .unwrap();
    assert!(no_exec_report.dispatched_work_item_ids.is_empty());
    assert_eq!(no_exec_report.awaiting_runtime_work_item_ids, vec![wi.id]);
    let wi_after = repo.get_work_item(wi.id).await.unwrap().unwrap();
    assert_eq!(wi_after.status, "queued");
    assert_eq!(wi_after.status_reason.as_deref(), Some("awaiting_runtime"));

    // 2. With a real `OutcomeTurnExecutor`, plan turn completes, work item settles with file output,
    //    AND `materialize_outputs` job is auto-enqueued and materializes into `assets` & `library_entries`!
    let exec = Arc::new(CompletingFileExecutor {
        outputs_dir: tmp.path().join("outputs"),
    });
    process_plan_turn_job(
        &pool,
        oid,
        Some(turn.id),
        "contract_plan",
        owner,
        Some(exec.as_ref()),
    )
    .await
    .unwrap();
    let turn_done = repo.get_turn(turn.id).await.unwrap().unwrap();
    assert_eq!(turn_done.status, "completed");

    let exec_report = dispatch_eligible_work_items(&pool, oid, owner, Some(exec.as_ref()))
        .await
        .unwrap();
    assert_eq!(exec_report.completed_work_item_ids, vec![wi.id]);

    // Verify `materialize_outputs` job was automatically enqueued in `jobs` and can be claimed + executed!
    let claimed_jobs = JobQueueRepo::new(pool.clone())
        .claim_batch(&[JobQueueName::Outcome], "mat-worker", 10, 60)
        .await
        .unwrap();
    let mat_job = claimed_jobs
        .iter()
        .find(|j| j.payload.get("kind").and_then(|v| v.as_str()) == Some("materialize_outputs"))
        .expect("expected auto-enqueued materialize_outputs job in queue");

    let handler = OutcomeQueueHandler::new(
        pool.clone(),
        "mat-worker".to_owned(),
        tmp.path().to_path_buf(),
        None,
    );
    handler.handle(mat_job).await.unwrap();

    // Verify `outcome_outputs.asset_sha256` & `library_entries` were materialized automatically!
    let outs = repo.list_outputs_for_outcome(oid).await.unwrap();
    assert_eq!(outs.len(), 1);
    assert!(outs[0].asset_sha256.is_some());

    let lib_page = LibraryRepo::new(pool.clone())
        .list_entries(&LibraryQuery {
            owner_id: owner.to_owned(),
            scope: "all".to_owned(),
            tags: vec![],
            q: None,
            bot_id: None,
            outcome_id: Some(oid),
            include_child_outcomes: false,
            hidden_bot_ids: vec![],
            sort: "recent".to_owned(),
            cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(lib_page.items.len(), 1);
}

#[tokio::test]
async fn outcome_worker_p1_5_periodic_tick_and_p2_2_symlink_escape() {
    let pool = setup_worker_pool().await;
    let tmp = TempDir::new().unwrap();
    let now = Utc::now();
    let owner = "wk-sched-owner";
    let bot_id = seed_owner_and_bot(&pool, owner, "SchedBot").await;
    let repo = OutcomeRepo::new(pool.clone());

    let (oid, rev_id) = seed_approved_outcome(&pool, owner, bot_id, "Periodic Tick").await;
    let waiting_wi = make_work_item(
        oid,
        rev_id,
        bot_id,
        1,
        "wait_dec",
        "deliverable",
        "waiting_decision",
        None,
    );
    repo.insert_work_item(&waiting_wi).await.unwrap();

    let due_wi = make_work_item(
        oid,
        rev_id,
        bot_id,
        2,
        "due_task",
        "deliverable",
        "queued",
        Some(now - Duration::seconds(30)),
    );
    repo.insert_work_item(&due_wi).await.unwrap();

    // Seed an already-overdue open decision linked to `waiting_wi`
    let dec_id = new_uuid_v7();
    let mut tx = pool.begin().await.unwrap();
    OutcomeRepo::insert_decision_in_tx(
        &mut tx,
        &OutcomeDecision {
            id: dec_id,
            outcome_id: oid,
            contract_revision_id: rev_id,
            run_id: None,
            work_item_id: Some(waiting_wi.id),
            idempotency_key: Some(format!("overdue:{dec_id}")),
            status: DecisionStatus::Open,
            reason_code: "ambiguous_requirement".to_owned(),
            completed_summary: Some("Pending".to_owned()),
            problem_summary: Some("Overdue".to_owned()),
            next_step_summary: None,
            recommendation: None,
            options: json!([]),
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            expires_at: Some(now - Duration::minutes(5)),
            created_at: now - Duration::hours(1),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Run one periodic scheduler tick
    let tick = run_outcome_periodic_tick(&pool, None).await.unwrap();
    assert_eq!(tick.expired_decisions, 1);
    assert!(tick.enqueued_due_dispatches >= 1);

    // Decision is now `expired`, work item woken back to `queued` (`decision_expired`),
    // and both `outcome.decision.closed` + public `goal.updated` events were emitted!
    let dec_after = repo.get_decision(dec_id).await.unwrap().unwrap();
    assert_eq!(dec_after.status, DecisionStatus::Expired);

    let wi_after = repo.get_work_item(waiting_wi.id).await.unwrap().unwrap();
    assert_eq!(wi_after.status, "queued");
    assert_eq!(wi_after.status_reason.as_deref(), Some("decision_expired"));

    let closed_ev: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM events WHERE topic = 'outcome.decision.closed' AND payload->'payload'->>'decisionId' = $1",
    )
    .bind(dec_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(closed_ev, 1);

    let goal_ev = sqlx::query(
        "SELECT payload FROM events WHERE topic = 'goal.updated' AND payload->>'outcomeId' = $1 ORDER BY sequence DESC LIMIT 1",
    )
    .bind(oid.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    let goal_payload: serde_json::Value = goal_ev.try_get("payload").unwrap();
    assert_eq!(goal_payload["summary"]["status"], "expired");
    assert_eq!(goal_payload["summary"]["decisionId"], dec_id.to_string());
    // P2-7: internal envelope fields (`actorId`, raw non-allowlisted keys) are NOT leaked on public goal.* payload
    assert!(goal_payload.get("actorId").is_none());
    assert!(goal_payload["summary"].get("privateNote").is_none());

    // P2-2: Symlink inside `outputs/` pointing outside `asset_root` MUST be rejected
    #[cfg(unix)]
    {
        let secret_dir = TempDir::new().unwrap();
        let secret_file = secret_dir.path().join("host_secret.txt");
        tokio::fs::write(&secret_file, b"TOP_SECRET_OUTSIDE_ROOT")
            .await
            .unwrap();
        let outputs_dir = tmp.path().join("outputs");
        tokio::fs::create_dir_all(&outputs_dir).await.unwrap();
        std::os::unix::fs::symlink(&secret_file, outputs_dir.join("escape_link.txt")).unwrap();

        let escape_out_id = new_uuid_v7();
        let mut tx = pool.begin().await.unwrap();
        OutcomeRepo::insert_output_in_tx(
            &mut tx,
            &OutcomeOutput {
                id: escape_out_id,
                outcome_id: oid,
                work_item_id: None,
                run_id: None,
                kind: OutcomeOutputKind::File,
                title: Some("Symlink Escape".to_owned()),
                content: None,
                content_ref: Some("escape_link.txt".to_owned()),
                asset_sha256: None,
                file_meta: Some(json!({"fileName": "escape.txt", "mimeType": "text/plain"})),
                dedupe_key: None,
                created_at: now,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mat = materialize_pending_file_outputs(&pool, tmp.path(), 10)
            .await
            .unwrap();
        assert_eq!(
            mat, 0,
            "Symlink pointing outside asset_root MUST be rejected"
        );
        let escaped = repo.get_output(escape_out_id).await.unwrap().unwrap();
        assert!(escaped.asset_sha256.is_none());
    }
}

#[tokio::test]
async fn free_text_intake_requires_real_classification_and_schedules_each_goal_once() {
    use botseat_db::repos::outcome::triage::classify;
    let pool = setup_worker_pool().await;
    let owner = "intake-owner";
    let bot = seed_owner_and_bot(&pool, owner, "Planner").await;
    let repo = OutcomeRepo::new(pool.clone());
    let now = Utc::now();
    let id = new_uuid_v7();
    let text = "Call the supplier and prepare a market report";
    let note = Outcome {
        id,
        owner_id: owner.to_owned(),
        owner_user_id: Some(owner.to_owned()),
        enterprise_id: None,
        kind: OutcomeKind::Note,
        status: "active".into(),
        urgency: "normal".into(),
        executor: "human".into(),
        lead_bot_id: Some(bot),
        channel_id: None,
        title: text.into(),
        summary: None,
        revision: 1,
        current_contract_revision: 0,
        due_at: None,
        accepted_at: None,
        brief_cache: None,
        metadata: json!({"triageStatus":"pending","intakeRawText":text}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    repo.insert_outcome(&note).await.unwrap();
    let handler = OutcomeQueueHandler::new(
        pool.clone(),
        "triage-test".into(),
        TempDir::new().unwrap().path().to_owned(),
        None,
    )
    .with_executor(Arc::new(RunningStubExecutor));
    let job = JobQueueRepo::new(pool.clone())
        .enqueue(&EnqueueJob::new(
            JobQueueName::Outcome,
            json!({"kind":"triage","outcomeId":id,"actorId":owner}),
        ))
        .await
        .unwrap();
    // A model that replies without invoking ClassifyOutcome must leave a retryable note.
    assert!(handler.handle(&job).await.is_err());
    let failed = repo.get_outcome(id).await.unwrap().unwrap();
    assert_eq!(failed.metadata["triageStatus"], "failed");
    let split = || {
        serde_json::from_value(json!({"strategy":"split_from_note","splitItems":[
            {"kind":"todo","title":"Call supplier","dueAt":"2027-01-02T03:00:00Z"},
            {"kind":"standard","title":"Market report","botId":new_uuid_v7()}
        ]}))
        .unwrap()
    };
    assert!(classify(&pool, id, 1, split()).await.is_err());
    let (source, items) = classify(&pool, id, failed.revision, split()).await.unwrap();
    assert_eq!(source.metadata["intakeRawText"], text);
    assert_eq!(source.metadata["triageStatus"], "split");
    assert_eq!(items[0].status, "open");
    assert!(items[0].due_at.is_some());
    assert_eq!(items[1].lead_bot_id, Some(bot));
    assert_eq!(items[1].status, "planning");
    assert_eq!(items[1].metadata["parentOutcomeId"], json!(id));
    let threads = repo.list_threads_for_outcome(items[1].id).await.unwrap();
    assert_eq!(threads.len(), 1);
    let turns = repo.list_turns_for_thread(threads[0].id).await.unwrap();
    assert_eq!(turns[0].payload["planMode"], "contract_plan");
    assert_eq!(turns[0].status, "queued");
    assert!(
        process_plan_turn_job(
            &pool,
            items[1].id,
            Some(turns[0].id),
            "contract_plan",
            "unavailable-test",
            Some(&RunningStubExecutor)
        )
        .await
        .is_err()
    );
    assert_eq!(
        repo.get_outcome(items[1].id).await.unwrap().unwrap().status,
        "draft"
    );
    let failed_plan = repo.get_turn(turns[0].id).await.unwrap().unwrap();
    assert_eq!(failed_plan.status, "failed");
    assert_eq!(failed_plan.payload["trigger"], "triage");
    handler.handle(&job).await.unwrap();
    assert!(classify(&pool, id, source.revision, split()).await.is_err());
    assert_eq!(repo.list_outcomes_by_owner(owner).await.unwrap().len(), 3);
    let second = Outcome {
        id: new_uuid_v7(),
        ..note
    };
    repo.insert_outcome(&second).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    botseat_db::repos::outcome::memory_sync::sync_note_library_in_tx(&mut tx, &second)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (single, _) = classify(
        &pool,
        second.id,
        1,
        serde_json::from_value(json!({
            "strategy":"single_convert","targetKind":"standard","title":"Prepare report"
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(single.id, second.id);
    assert_eq!(single.status, "planning");
    let retired: bool = sqlx::query_scalar(
        "SELECT trashed_at IS NOT NULL FROM library_entries WHERE owner_id=$1 AND dedupe_key=$2",
    )
    .bind(owner)
    .bind(format!("note:{}", second.id))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(retired);
    let foreign_bot = seed_owner_and_bot(&pool, "triage-other", "Other").await;
    let (goal, rev) = seed_approved_outcome(&pool, owner, bot, "owner check").await;
    let mut task = make_work_item(goal, rev, foreign_bot, 1, "one", "action", "queued", None);
    assert!(repo.insert_work_item(&task).await.is_err());
    task.bot_id = Some(bot);
    task.executor_type = WorkItemExecutorType::Human;
    task.kind = "human_action".into();
    repo.insert_work_item(&task).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let card = OutcomeRepo::mark_human_card_started_in_tx(&mut tx, task.id, owner)
        .await
        .unwrap();
    assert_eq!(card.started_by.as_deref(), Some(owner));
    let resumed = OutcomeRepo::mark_human_card_started_in_tx(&mut tx, task.id, owner)
        .await
        .unwrap();
    assert_eq!(resumed.started_at, card.started_at);
    tx.commit().await.unwrap();
}
