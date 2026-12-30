//! Real PG17 integration tests for `botseat-worker` Spec 005 modules:
//! - Context compaction with mixed history (`SendToUser` + `directTextReply`) & failure rollback safety (`FP-028`)
//! - Daily memory curation due pass + skip-if-unchanged + lease exclusivity (`FP-027`)
//! - Dreaming: transcript material, cursor advancement, review proposals and skip reasons (`Spec 005.2`)
//! - Routine due dispatch (including hidden sidebar channels) with `dedupe_key`防重 (`FP-036`)
//! - Deterministic skills catalog prompt assembly (`FP-029`)
//! - Relay queue handler + scoped `bot_run_leases` (`FP-033`)

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use botseat_core::chat::CompactionConfig;
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, GroupMode, JobQueueName, RoutineExecutionKind,
    RoutineScheduleKind, SpaceType,
};
use botseat_core::group::{DelegationAssignmentInput, WakePolicy};
use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::{DreamApplyMode, DreamOperation, DreamRecord};
use botseat_core::models::{Bot, EnqueueJob};
use botseat_db::{
    AddMemoryInput, CreateRoutineInput, DbError, DreamReviewDecision, JobQueueRepo, PgPoolFactory,
    Spec005BotRepo, Spec005ChatRepo, Spec005DreamRepo, Spec005GroupRepo, Spec005MemoryRepo,
    Spec005RoutineRepo, Spec005SkillRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::JobHandler;
use botseat_worker::spec005::compaction::maybe_compact_channel_context;
use botseat_worker::spec005::curation::{run_curation_for_bot, run_due_memory_curations};
use botseat_worker::spec005::executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
use botseat_worker::spec005::prompt_context::PromptContextAssembler;
use botseat_worker::spec005::relay::BotWakeQueueHandler;
use botseat_worker::spec005::routines::{AutomationQueueHandler, dispatch_due_routines};
use botseat_worker::spec005::skills_catalog::load_and_format_skills_catalog;
use botseat_worker::spec005::subagents::reconcile_orphan_subagents;
use chrono::{Duration, Utc};
use reqwest::Url;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

struct MockBotRunExecutor {
    bot_turns: AtomicUsize,
    subagent_turns: AtomicUsize,
    routine_turns: AtomicUsize,
    curation_turns: AtomicUsize,
}

impl MockBotRunExecutor {
    fn new() -> Self {
        Self {
            bot_turns: AtomicUsize::new(0),
            subagent_turns: AtomicUsize::new(0),
            routine_turns: AtomicUsize::new(0),
            curation_turns: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl BotRunExecutor for MockBotRunExecutor {
    async fn execute_bot_turn(&self, req: BotTurnRequest) -> Result<BotTurnOutcome, DbError> {
        self.bot_turns.fetch_add(1, Ordering::SeqCst);
        Ok(BotTurnOutcome {
            result_summary: Some(json!({ "executedRunId": req.run_id, "origin": req.origin })),
            partial: false,
        })
    }

    async fn execute_subagent_turn(
        &self,
        req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        self.subagent_turns.fetch_add(1, Ordering::SeqCst);
        Ok(BotTurnOutcome {
            result_summary: Some(
                json!({ "subagentRunId": req.run_id, "ok": true, "text": "subagent result ok" }),
            ),
            partial: false,
        })
    }

    async fn execute_routine_turn(
        &self,
        req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        self.routine_turns.fetch_add(1, Ordering::SeqCst);
        Ok(BotTurnOutcome {
            result_summary: Some(
                json!({ "routineRunId": req.run_id, "routineId": req.routine_id }),
            ),
            partial: false,
        })
    }

    async fn execute_curation_turn(
        &self,
        req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        self.curation_turns.fetch_add(1, Ordering::SeqCst);
        Ok(BotTurnOutcome {
            result_summary: Some(
                json!({ "curationRunId": req.run_id, "facts": req.active_fact_count }),
            ),
            partial: false,
        })
    }
}

async fn create_isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_w5_{}", &suffix[..16]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str()).await.unwrap();
    let rep = run_migrations(&pool).await.unwrap();
    assert_eq!(rep.table_count, botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT);
    pool
}

async fn seed_bot(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let now = Utc::now();
    let bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: "local-owner".to_owned(),
        name: name.to_owned(),
        title: None,
        description: None,
        instructions: "Worker test bot".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Personal,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "box".to_owned(),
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
    };
    let repo = Spec005BotRepo::new(pool.clone());
    let (created, dm_id) = repo.create_bot_with_dm(&bot).await.unwrap();
    (created.id, dm_id)
}

#[tokio::test]
async fn worker_context_compaction_mixed_history_and_failure_safety() {
    let pool = create_isolated_pool().await;
    let (bot_id, dm_id) = seed_bot(&pool, "Compaction Bot").await;
    let chat_repo = Spec005ChatRepo::new(pool.clone());

    // Populate mixed history: user messages, legacy SendToUser tool messages, and directTextReply messages
    for i in 0..10 {
        let _ = chat_repo
            .send_user_message_atomic(
                dm_id,
                &format!("User turn {i}: {}", "alpha beta gamma ".repeat(15)),
                Some(&format!("u-{i}")),
                None,
                None,
            )
            .await
            .unwrap();
        let mode = if i % 2 == 0 {
            "send_to_user"
        } else {
            "direct_text_reply"
        };
        let _ = chat_repo
            .append_agent_message(
                dm_id,
                Some(bot_id),
                None,
                &format!("Bot turn {i}: {}", "delta epsilon zeta ".repeat(15)),
                Some(&format!("a-{i}")),
                json!({ "deliveryMode": mode }),
            )
            .await
            .unwrap();
    }

    let run_id = new_uuid_v7();
    sqlx::query("INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')")
        .bind(run_id)
        .bind(bot_id)
        .bind(dm_id)
        .execute(&pool)
        .await
        .unwrap();

    let cfg = CompactionConfig::new(80, 500).unwrap();

    // 1. Simulated model failure preserves epoch=0 and leaves channel_messages intact
    let failed = maybe_compact_channel_context(&pool, bot_id, dm_id, Some(run_id), cfg, true).await;
    assert!(failed.is_err());
    let session_before = chat_repo
        .get_or_create_context_session(bot_id, "channel", &dm_id.to_string())
        .await
        .unwrap();
    assert_eq!(session_before.compaction_epoch, 0);

    // 2. Real compaction advances epoch to 1, writes run_items(kind='compaction'), and keeps all 20 raw messages untouched
    let ok = maybe_compact_channel_context(&pool, bot_id, dm_id, Some(run_id), cfg, false)
        .await
        .unwrap();
    assert!(ok.compacted);
    assert_eq!(ok.session.compaction_epoch, 1);
    assert!(ok.session.last_archive_id.is_some());
    let summary = ok.session.prompt_snapshot["compactionSummary"]
        .as_str()
        .unwrap();
    assert!(summary.contains("send_to_user"));
    assert!(summary.contains("direct_text_reply"));

    let raw_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1")
            .bind(dm_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(raw_count, 20);

    let comp_items: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM run_items WHERE run_id = $1 AND kind = 'compaction'",
    )
    .bind(run_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(comp_items, 1);
}

#[tokio::test]
async fn worker_due_routines_on_hidden_channel_curation_skip_and_skills_catalog() {
    let pool = create_isolated_pool().await;
    let (bot_id, dm_id) = seed_bot(&pool, "Scheduler Bot").await;

    // Hide channel in sidebar — routine on hidden channel MUST STILL FIRE (`Spec 005` §11.4)!
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let _ = chat_repo.set_channel_hidden(dm_id, true).await.unwrap();

    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let due_ts = Utc::now() - Duration::minutes(1);
    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_id),
            channel_id: Some(dm_id),
            executor_bot_id: Some(bot_id),
            slug: "hidden-channel-check".to_owned(),
            name: "Hidden Channel Check".to_owned(),
            prompt: "Run status check".to_owned(),
            schedule_kind: RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(300),
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(due_ts),
        })
        .await
        .unwrap();

    let triggered_1 = dispatch_due_routines(&pool).await.unwrap();
    assert_eq!(triggered_1, 1);
    // Second immediate pass does not duplicate
    let triggered_2 = dispatch_due_routines(&pool).await.unwrap();
    assert_eq!(triggered_2, 0);
    let execs = r_repo.list_executions(routine.id, 10).await.unwrap();
    assert_eq!(execs.len(), 1);

    // Daily memory curation skips when 0 active facts
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let _ = mem_repo
        .update_curation_config(bot_id, Some(true), Some("03:00"), Some(due_ts))
        .await
        .unwrap();
    let cur = run_due_memory_curations(&pool, "test-worker", None)
        .await
        .unwrap();
    assert_eq!(cur.processed, 1);
    assert_eq!(cur.skipped, 1);

    // Deterministic skills catalog
    let skill_repo = Spec005SkillRepo::new(pool.clone());
    let _ = skill_repo
        .create_skill(
            None,
            "z-shared",
            "Z Shared",
            Some("shared"),
            &json!({}),
            "body",
            None,
        )
        .await
        .unwrap();
    let _ = skill_repo
        .create_skill(
            Some(bot_id),
            "a-private",
            "A Private",
            Some("priv"),
            &json!({}),
            "body",
            None,
        )
        .await
        .unwrap();
    let (_, rendered_1) = load_and_format_skills_catalog(&pool, bot_id).await.unwrap();
    let (_, rendered_2) = load_and_format_skills_catalog(&pool, bot_id).await.unwrap();
    assert_eq!(rendered_1, rendered_2);
    assert!(rendered_1.contains("[shared] z-shared"));
    assert!(rendered_1.contains("[private] a-private"));
}

#[tokio::test]
async fn worker_p0_executor_port_uninjected_vs_injected_orphan_reenqueue_and_prompt_assembler() {
    let pool = create_isolated_pool().await;
    let (chief_id, chief_dm) = seed_bot(&pool, "Chief").await;
    let (worker_id, _) = seed_bot(&pool, "Member").await;

    let group_repo = Spec005GroupRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let queue_repo = JobQueueRepo::new(pool.clone());

    // Seed coordinated group + delegated subtask round
    let (grp, _) = group_repo
        .create_group_channel(
            "local-owner",
            "Exec Group",
            None,
            GroupMode::Coordinated,
            &[chief_id, worker_id],
            Some(chief_id),
            WakePolicy::ChiefFirst,
        )
        .await
        .unwrap();
    let batch = group_repo
        .delegate_group_work(
            grp.id,
            chief_id,
            "Delegate Audit",
            &[DelegationAssignmentInput {
                bot_id: worker_id,
                title: "Check logs".to_owned(),
                description: None,
            }],
        )
        .await
        .unwrap();
    let round_id = batch.rounds[0].id;
    let child_task_id = batch.child_tasks[0].id;

    // Seed subagent, routine execution, and active memory fact for curation
    let parent_run_id = new_uuid_v7();
    sqlx::query("INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')")
        .bind(parent_run_id)
        .bind(chief_id)
        .bind(chief_dm)
        .execute(&pool)
        .await
        .unwrap();
    let sub = group_repo
        .create_subagent(
            chief_id,
            parent_run_id,
            Some(chief_dm),
            "call-exec-1",
            Some("explore"),
            Some("Scan codebase"),
            "Find TODOs",
            None,
        )
        .await
        .unwrap();

    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(chief_id),
            channel_id: Some(chief_dm),
            executor_bot_id: Some(chief_id),
            slug: "exec-routine".to_owned(),
            name: "Exec Routine".to_owned(),
            prompt: "Daily digest".to_owned(),
            schedule_kind: RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(300),
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(Utc::now() + Duration::minutes(5)),
        })
        .await
        .unwrap();
    let exec_row = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Test,
            Some("exec-test-1"),
            Some(Utc::now()),
            None,
        )
        .await
        .unwrap()
        .unwrap();

    let _ = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(chief_id),
            owner_user_id: "local-owner".to_owned(),
            scope: botseat_core::enums::MemoryScope::Agent,
            tier: botseat_core::enums::MemoryTier::Profile,
            visibility_class: botseat_core::enums::MemoryVisibility::PersonalPrivate,
            fact: "Owner prefers concise summaries".to_owned(),
            logical_id: None,
            importance: 0.8,
            origin: "tool".to_owned(),
            source: "tool".to_owned(),
            run_id: None,
            actor_user_id: None,
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();
    let _ = mem_repo
        .update_curation_config(
            chief_id,
            Some(true),
            Some("03:00"),
            Some(Utc::now() - Duration::minutes(1)),
        )
        .await
        .unwrap();

    // ------------------------------------------------------------------------
    // Scenario A: NO BotRunExecutor injected -> MUST NOT fabricate completed/blocked or advance last_run_at
    // ------------------------------------------------------------------------
    let wake_no_exec = BotWakeQueueHandler::new(pool.clone(), "w-uninjected".to_owned(), None);
    let auto_no_exec = AutomationQueueHandler::new(pool.clone(), None);

    let round_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({ "kind": "channel_round", "channelId": grp.id, "roundId": round_id }),
        ))
        .await
        .unwrap();
    assert!(wake_no_exec.handle(&round_job).await.is_err());

    let sub_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({ "kind": "subagent_run", "subagentId": sub.id, "parentBotId": chief_id }),
        ))
        .await
        .unwrap();
    assert!(wake_no_exec.handle(&sub_job).await.is_err());

    let auto_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::Automation,
            json!({ "kind": "routine_execution", "routineId": routine.id, "executionId": exec_row.id }),
        ))
        .await
        .unwrap();
    assert!(auto_no_exec.handle(&auto_job).await.is_err());

    // Delivery MUST remain `pending`, child task MUST NOT be auto-blocked as "未回报"!
    let del_status: String =
        sqlx::query_scalar("SELECT status FROM channel_deliveries WHERE round_id = $1 LIMIT 1")
            .bind(round_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(del_status, "pending");
    let task_status: String = sqlx::query_scalar("SELECT status FROM group_tasks WHERE id = $1")
        .bind(child_task_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(task_status, "in_progress");

    // Subagent and routine execution MUST remain `queued`
    assert_eq!(
        group_repo
            .get_subagent(sub.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "queued"
    );
    let exec_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec_row.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exec_status, "queued");

    // Memory curation without executor MUST defer WITHOUT advancing `last_run_at`!
    let cur_deferred = run_due_memory_curations(&pool, "w-uninjected", None)
        .await
        .unwrap();
    assert_eq!(cur_deferred.deferred, 1);
    assert_eq!(cur_deferred.completed, 0);
    let cur_cfg = mem_repo.get_or_default_curation(chief_id).await.unwrap();
    assert_eq!(cur_cfg.last_status.as_deref(), Some("deferred"));
    assert!(
        cur_cfg.last_run_at.is_none(),
        "Deferred curation must NOT advance last_run_at baseline"
    );

    // ------------------------------------------------------------------------
    // Scenario B: Inject MockBotRunExecutor -> creates real `runs` rows & advances full state chain
    // ------------------------------------------------------------------------
    let mock_exec = Arc::new(MockBotRunExecutor::new());
    let wake_with_exec = BotWakeQueueHandler::new(
        pool.clone(),
        "w-injected".to_owned(),
        Some(Arc::clone(&mock_exec) as Arc<dyn BotRunExecutor>),
    );
    let auto_with_exec = AutomationQueueHandler::new(
        pool.clone(),
        Some(Arc::clone(&mock_exec) as Arc<dyn BotRunExecutor>),
    );

    wake_with_exec.handle(&round_job).await.unwrap();
    wake_with_exec.handle(&sub_job).await.unwrap();
    auto_with_exec.handle(&auto_job).await.unwrap();
    let cur_done = run_due_memory_curations(&pool, "w-injected", Some(mock_exec.as_ref()))
        .await
        .unwrap();
    assert_eq!(cur_done.completed, 1);

    assert_eq!(mock_exec.bot_turns.load(Ordering::SeqCst), 1);
    assert_eq!(mock_exec.subagent_turns.load(Ordering::SeqCst), 1);
    assert_eq!(mock_exec.routine_turns.load(Ordering::SeqCst), 1);
    assert_eq!(mock_exec.curation_turns.load(Ordering::SeqCst), 1);

    // Verify real `runs` rows exist for group, subagent, routine, and curation
    let run_origins: Vec<String> = sqlx::query_scalar(
        "SELECT origin FROM runs WHERE status = 'completed' ORDER BY origin ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(run_origins.contains(&"group".to_owned()));
    assert!(run_origins.contains(&"subagent".to_owned()));
    assert!(run_origins.contains(&"routine".to_owned()));
    assert!(run_origins.contains(&"curation".to_owned()));

    let exec_after = sqlx::query("SELECT status, run_id FROM routine_executions WHERE id = $1")
        .bind(exec_row.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        exec_after.try_get::<String, _>("status").unwrap(),
        "completed"
    );
    assert!(
        exec_after
            .try_get::<Option<Uuid>, _>("run_id")
            .unwrap()
            .is_some()
    );

    let cur_cfg_after = mem_repo.get_or_default_curation(chief_id).await.unwrap();
    assert_eq!(cur_cfg_after.last_status.as_deref(), Some("completed"));
    assert!(cur_cfg_after.last_run_at.is_some());

    // ------------------------------------------------------------------------
    // Scenario C: Orphan subagent recovery re-enqueues real `bot-wake` job (`P1-8`)
    //             + `PromptContextAssembler` unified ambient assembly (`P1-9`)
    // ------------------------------------------------------------------------
    let orphan_sub = group_repo
        .create_subagent(
            chief_id,
            parent_run_id,
            Some(chief_dm),
            "call-orphan-1",
            Some("general"),
            Some("Orphaned task"),
            "Run diagnostics",
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE subagents SET status = 'running', current_run_id = NULL, updated_at = now() - interval '10 minutes' WHERE id = $1",
    )
    .bind(orphan_sub.id)
    .execute(&pool)
    .await
    .unwrap();
    let (retried, failed) = reconcile_orphan_subagents(&pool, 60).await.unwrap();
    assert_eq!(retried, 1);
    assert_eq!(failed, 0);
    let requeued_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND status = 'queued' AND dedupe_key = $1",
    )
    .bind(format!("subagent-run:{}:2", orphan_sub.id))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        requeued_jobs, 1,
        "Recoverable orphan subagent must re-enqueue a durable BotWake job"
    );

    // PromptContextAssembler test: identity update consumed once, skills + memory + group board/goal/memory assembled
    let _ = mem_repo
        .set_identity(
            chief_id,
            "Updated Chief persona",
            "owner",
            None,
            None,
            Some("local-owner"),
            Some(chief_dm),
        )
        .await
        .unwrap();
    let _ = group_repo
        .set_group_goal(
            grp.id,
            "Ship v1",
            Some("All green"),
            &["Build".to_owned()],
            None,
        )
        .await
        .unwrap();
    let _ = group_repo
        .update_group_memory(grp.id, "Use staging cluster B")
        .await
        .unwrap();

    let assembler = PromptContextAssembler::new(pool.clone());
    let ctx1 = assembler.assemble(chief_id, Some(grp.id)).await.unwrap();
    assert!(ctx1.instructions_update.as_deref().is_some_and(
        |s| s.contains("<instructions_update>") && s.contains("Updated Chief persona")
    ));
    assert!(
        ctx1.active_bots_block.contains("<active_bots_data>")
            && ctx1.active_bots_block.contains("Active bot count: 2")
            && ctx1.active_bots_block.contains("Chief")
            && ctx1.active_bots_block.contains("Member")
    );
    assert!(
        ctx1.memory_data_block
            .contains("Owner prefers concise summaries")
    );
    assert!(
        ctx1.group_task_board
            .as_deref()
            .is_some_and(|s| s.contains("untrusted board DATA"))
    );
    assert!(
        ctx1.group_goal_block
            .as_deref()
            .is_some_and(|s| s.contains("Ship v1"))
    );
    assert!(
        ctx1.group_memory_block
            .as_deref()
            .is_some_and(|s| s.contains("staging cluster B"))
    );

    // Second assembly must NOT re-emit `<instructions_update>`, and after archiving Member
    // `<active_bots_data>` must immediately exclude Member and report Active bot count: 1
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let _ = bot_repo.archive_bot(worker_id).await.unwrap();
    let ctx2 = assembler.assemble(chief_id, Some(grp.id)).await.unwrap();
    assert!(ctx2.instructions_update.is_none());
    assert!(
        ctx2.active_bots_block.contains("Active bot count: 1")
            && ctx2.active_bots_block.contains("Chief")
            && !ctx2.active_bots_block.contains("Member")
    );

    // `<user_profile>`: the display name, then the preferred form of address (which wins), reach the
    // bot; edits show up on the next assembly. Never leaks the immutable account name.
    sqlx::query(
        "INSERT INTO users (id, username, display_name, account_source, is_shadow, created_at, updated_at)
         VALUES ('local-owner', 'account-name', 'Display Name One', 'local', false, now(), now())
         ON CONFLICT (id) DO UPDATE SET username = 'account-name', display_name = 'Display Name One', address_name = NULL",
    )
    .execute(&pool)
    .await
    .unwrap();
    let ctx3 = assembler.assemble(chief_id, Some(grp.id)).await.unwrap();
    assert!(
        ctx3.user_profile_block
            .contains("Form of address: Display Name One")
    );
    assert!(!ctx3.user_profile_block.contains("account-name"));
    sqlx::query("UPDATE users SET address_name = 'Sam' WHERE id = 'local-owner'")
        .execute(&pool)
        .await
        .unwrap();
    let ctx4 = assembler.assemble(chief_id, Some(grp.id)).await.unwrap();
    assert!(ctx4.user_profile_block.contains("Form of address: Sam"));
    assert!(
        ctx4.user_profile_block
            .contains("Display name: Display Name One")
    );
    assert!(
        ctx4.render_user_info_sections("")
            .contains("<user_profile>")
    );
    assert!(
        ctx4.dynamic_sections_map("", "")
            .contains_key("user_profile")
    );
}

/// Executor that dreams in review mode and proposes two new memory facts.
struct ProposingDreamExecutor;

#[async_trait]
impl BotRunExecutor for ProposingDreamExecutor {
    async fn execute_bot_turn(&self, _req: BotTurnRequest) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }

    async fn execute_subagent_turn(
        &self,
        _req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }

    async fn execute_routine_turn(
        &self,
        _req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }

    async fn execute_curation_turn(
        &self,
        req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        let mut record = DreamRecord::new(&req.trigger, req.apply_mode, req.active_fact_count);
        record.summary = Some("梦见主人搬去了杭州。".to_owned());
        for (idx, fact) in ["主人 2026-12 搬到了杭州", "主人喜欢喝龙井"]
            .iter()
            .enumerate()
        {
            record.operations.push(DreamOperation {
                id: format!("op-{}", idx + 1),
                action: "add".to_owned(),
                logical_id: None,
                fact: (*fact).to_owned(),
                tier: Some("profile".to_owned()),
                reason: Some("对话".to_owned()),
                status: "proposed".to_owned(),
            });
        }
        Ok(BotTurnOutcome {
            result_summary: Some(json!({ "dream": record })),
            partial: false,
        })
    }
}

#[tokio::test]
async fn worker_dreaming_material_cursor_review_and_skip_reasons() {
    let pool = create_isolated_pool().await;
    let (bot_id, dm_id) = seed_bot(&pool, "Dream Bot").await;
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let dream_repo = Spec005DreamRepo::new(pool.clone());
    let mock = MockBotRunExecutor::new();

    // 1. Nothing to dream about: no owner messages and no memory.
    let st = run_curation_for_bot(&pool, bot_id, "w-dream", Some(&mock))
        .await
        .unwrap();
    assert_eq!(st.as_deref(), Some("skipped"));
    let cfg = mem_repo.get_or_default_curation(bot_id).await.unwrap();
    assert_eq!(cfg.last_skip_reason.as_deref(), Some("no_new_material"));
    assert_eq!(cfg.apply_mode, "auto");

    // 2. Zero memory but a fresh conversation => the bot dreams over the transcript.
    chat_repo
        .send_user_message_atomic(dm_id, "我上周搬到杭州了", Some("d-u1"), None, None)
        .await
        .unwrap();
    chat_repo
        .append_agent_message(
            dm_id,
            Some(bot_id),
            None,
            "好的，记住了！",
            Some("d-a1"),
            json!({}),
        )
        .await
        .unwrap();
    let material = dream_repo.load_dream_material(bot_id, 0).await.unwrap();
    assert_eq!(material.sessions.len(), 1);
    assert_eq!(material.message_count, 2);
    let msgs = &material.sessions[0].messages;
    assert_eq!(msgs[0].sender, "Owner");
    assert_eq!(msgs[0].content, "我上周搬到杭州了");
    assert_eq!(msgs[1].sender, "You");
    assert!(material.max_sequence > 0);

    let st = run_curation_for_bot(&pool, bot_id, "w-dream", Some(&mock))
        .await
        .unwrap();
    assert_eq!(st.as_deref(), Some("completed"));
    assert_eq!(mock.curation_turns.load(Ordering::SeqCst), 1);
    let cfg = mem_repo.get_or_default_curation(bot_id).await.unwrap();
    assert_eq!(cfg.dream_message_cursor, material.max_sequence);
    let dreams = dream_repo.list_dreams(bot_id, 10).await.unwrap();
    assert_eq!(dreams.len(), 1);
    let view = dreams[0].to_view();
    assert_eq!(view["status"], "completed");
    assert_eq!(view["trigger"], "manual");
    assert_eq!(view["applyMode"], "auto");

    // 3. Same material again => skipped, cursor unchanged.
    let st = run_curation_for_bot(&pool, bot_id, "w-dream", Some(&mock))
        .await
        .unwrap();
    assert_eq!(st.as_deref(), Some("skipped"));
    assert_eq!(mock.curation_turns.load(Ordering::SeqCst), 1);

    // 4. Review mode: proposals wait for the owner and block the next dream.
    dream_repo
        .set_apply_mode(bot_id, DreamApplyMode::Review)
        .await
        .unwrap();
    chat_repo
        .send_user_message_atomic(dm_id, "我最喜欢龙井茶", Some("d-u2"), None, None)
        .await
        .unwrap();
    let proposing = ProposingDreamExecutor;
    let st = run_curation_for_bot(&pool, bot_id, "w-dream", Some(&proposing))
        .await
        .unwrap();
    assert_eq!(st.as_deref(), Some("completed"));
    let cfg = mem_repo.get_or_default_curation(bot_id).await.unwrap();
    let pending = cfg
        .pending_review_run_id
        .expect("review dream must be pending");
    let dream = dream_repo
        .get_dream(bot_id, pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dream.to_view()["review"], "pending");
    assert_eq!(dream.to_view()["applyMode"], "review");
    assert!(
        mem_repo
            .list_bot_memories(bot_id, false, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "review proposals must not touch memory"
    );

    chat_repo
        .send_user_message_atomic(dm_id, "还有别的事", Some("d-u3"), None, None)
        .await
        .unwrap();
    let st = run_curation_for_bot(&pool, bot_id, "w-dream", Some(&proposing))
        .await
        .unwrap();
    assert_eq!(st.as_deref(), Some("skipped"));
    let cfg = mem_repo.get_or_default_curation(bot_id).await.unwrap();
    assert_eq!(cfg.last_skip_reason.as_deref(), Some("awaiting_review"));

    // 5. Apply only the first proposal.
    let resolved = dream_repo
        .resolve_dream_review(
            bot_id,
            pending,
            DreamReviewDecision::Apply,
            Some(&["op-1".to_owned()]),
            "local-owner",
        )
        .await
        .unwrap();
    let view = resolved.to_view();
    assert_eq!(view["review"], "applied");
    assert_eq!(view["operations"][0]["status"], "applied");
    assert_eq!(view["operations"][1]["status"], "discarded");
    assert!(
        view["preSnapshotId"].is_string(),
        "applying must snapshot memory first"
    );
    let facts = mem_repo
        .list_bot_memories(bot_id, false, 10, 0)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].fact, "主人 2026-12 搬到了杭州");
    assert_eq!(facts[0].origin, "curation");
    assert!(
        mem_repo
            .get_or_default_curation(bot_id)
            .await
            .unwrap()
            .pending_review_run_id
            .is_none()
    );
    let again = dream_repo
        .resolve_dream_review(
            bot_id,
            pending,
            DreamReviewDecision::Discard,
            None,
            "local-owner",
        )
        .await;
    assert!(again.is_err(), "a reviewed dream cannot be reviewed twice");
}

#[tokio::test]
async fn subagent_completion_and_agent_dm_wake_end_to_end() {
    let pool = create_isolated_pool().await;
    let group_repo = Spec005GroupRepo::new(pool.clone());
    let queue_repo = JobQueueRepo::new(pool.clone());

    let (parent_bot_id, parent_dm) = seed_bot(&pool, "ParentBot").await;
    let (peer_bot_id, _peer_dm) = seed_bot(&pool, "PeerBot").await;

    // 1. Subagent completion enqueues `subagent_completion` wake and revives parent bot
    let parent_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'completed')",
    )
    .bind(parent_run_id)
    .bind(parent_bot_id)
    .bind(parent_dm)
    .execute(&pool)
    .await
    .unwrap();

    let sub = group_repo
        .create_subagent(
            parent_bot_id,
            parent_run_id,
            Some(parent_dm),
            "call-wake-1",
            Some("executor"),
            Some("Collect morning report"),
            "Gather data",
            None,
        )
        .await
        .unwrap();

    let mock_exec = Arc::new(MockBotRunExecutor::new());
    let wake_handler = BotWakeQueueHandler::new(
        pool.clone(),
        "w-wake-test".to_owned(),
        Some(Arc::clone(&mock_exec) as Arc<dyn BotRunExecutor>),
    );

    let sub_run_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({ "kind": "subagent_run", "subagentId": sub.id, "parentBotId": parent_bot_id }),
        ))
        .await
        .unwrap();
    wake_handler.handle(&sub_run_job).await.unwrap();
    assert_eq!(mock_exec.subagent_turns.load(Ordering::SeqCst), 1);

    let completion_row = sqlx::query(
        "SELECT id, payload FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("subagent-completion:{}", sub.id))
    .fetch_one(&pool)
    .await
    .unwrap();
    let completion_payload: serde_json::Value = completion_row.try_get("payload").unwrap();
    assert_eq!(completion_payload["kind"], "subagent_completion");
    assert_eq!(completion_payload["replacePrompt"], true);
    assert!(
        completion_payload["prompt"]
            .as_str()
            .unwrap()
            .contains("subagent result ok")
    );

    let completion_job = queue_repo
        .claim_batch(&[JobQueueName::BotWake], "w-wake-test", 10, 60)
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.dedupe_key.as_deref() == Some(&format!("subagent-completion:{}", sub.id)))
        .expect("subagent_completion job must be claimable");
    wake_handler.handle(&completion_job).await.unwrap();
    assert_eq!(mock_exec.bot_turns.load(Ordering::SeqCst), 1);

    // Cancelled source run must suppress `subagent_completion` revival
    let cancelled_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'cancelled')",
    )
    .bind(cancelled_run_id)
    .bind(parent_bot_id)
    .bind(parent_dm)
    .execute(&pool)
    .await
    .unwrap();
    let suppressed_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "subagent_completion",
                "botId": parent_bot_id,
                "channelId": parent_dm,
                "sourceRunId": cancelled_run_id,
                "subagentId": sub.id,
                "prompt": "should be skipped",
                "replacePrompt": true,
            }),
        ))
        .await
        .unwrap();
    wake_handler.handle(&suppressed_job).await.unwrap();
    assert_eq!(
        mock_exec.bot_turns.load(Ordering::SeqCst),
        1,
        "Cancelled source run must suppress subagent_completion revival"
    );

    // 2. `agent_dm_message` wakes peer bot in agent_dm, and `agent_dm_reply` wakes parent in bot_dm
    let (agent_dm_ch, a2a_msg_id) = group_repo
        .send_agent_dm_message(
            "local-owner",
            parent_bot_id,
            peer_bot_id,
            Some(parent_run_id),
            "Please share latest status",
            &[],
        )
        .await
        .unwrap();
    let dm_incoming_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "agent_dm_message",
                "botId": peer_bot_id,
                "channelId": agent_dm_ch,
                "messageId": a2a_msg_id,
                "fromBotId": parent_bot_id,
                "fromBotName": "ParentBot",
                "originChannelId": parent_dm,
                "content": "Please share latest status",
                "workspaceRefs": [],
            }),
        ))
        .await
        .unwrap();
    wake_handler.handle(&dm_incoming_job).await.unwrap();
    assert_eq!(mock_exec.bot_turns.load(Ordering::SeqCst), 2);

    let dm_reply_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "agent_dm_reply",
                "botId": parent_bot_id,
                "originChannelId": parent_dm,
                "fromBotId": peer_bot_id,
                "fromBotName": "PeerBot",
                "content": "All green, no changes.",
                "workspaceRefs": [],
            }),
        ))
        .await
        .unwrap();
    wake_handler.handle(&dm_reply_job).await.unwrap();
    assert_eq!(mock_exec.bot_turns.load(Ordering::SeqCst), 3);

    let origins: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT bot_id, origin FROM runs WHERE status = 'completed' AND origin IN ('a2a', 'background_revival') ORDER BY created_at ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        origins,
        vec![
            (parent_bot_id, "background_revival".to_owned()),
            (peer_bot_id, "a2a".to_owned()),
            (parent_bot_id, "background_revival".to_owned()),
        ]
    );

    // 3. Frozen enterprise bot must NOT be woken by `agent_dm_message` / `agent_dm_reply` / `subagent_completion`
    sqlx::query("UPDATE bots SET enterprise_lifecycle = 'frozen' WHERE id = $1")
        .bind(peer_bot_id)
        .execute(&pool)
        .await
        .unwrap();
    let frozen_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "agent_dm_message",
                "botId": peer_bot_id,
                "channelId": agent_dm_ch,
                "fromBotId": parent_bot_id,
                "fromBotName": "ParentBot",
                "originChannelId": parent_dm,
                "content": "Should not wake frozen bot",
                "workspaceRefs": [],
            }),
        ))
        .await
        .unwrap();
    wake_handler.handle(&frozen_job).await.unwrap();
    assert_eq!(
        mock_exec.bot_turns.load(Ordering::SeqCst),
        3,
        "Frozen enterprise bot must not execute on agent_dm_message wake"
    );
}
