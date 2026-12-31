//! Worker PG17 integration tests for Spec 024.1 Task 2.2:
//! - Project routine execution gate (`allowed`, `skipped_unauthorized`, `skipped_paused`)
//! - Primary bot output posted into the local project channel by a routine run is relayed to Hub
//!   project chat via `ProjectReplyRelay` even though it was NOT `@`-triggered
//! - Run outcomes (`succeeded`, `failed`, `skipped_unauthorized`, `skipped_paused`) + `next_run_at`
//!   are reported to `ProjectScheduleBridge`
//! - Paused enterprise runtime policy blocks execution (Fail-Closed, never falls back to personal)

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, JobQueueName, RoutineExecutionKind, RoutineScheduleKind,
    SpacePolicyState, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::Bot;
use botseat_db::{
    CreateRoutineInput, DbError, JobQueueRepo, PgPoolFactory, Spec005BotRepo, Spec005ChatRepo,
    Spec005RoutineRepo, Spec011CollabRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::runtime::{JobHandler, WorkerConfig, WorkerRuntime};
use botseat_worker::spec005::executor::{
    BotRunExecutor, BotTurnOutcome, BotTurnRequest, CurationTurnRequest, RoutineTurnRequest,
    SubagentTurnRequest,
};
use botseat_worker::spec005::relay::ProjectReplyRelay;
use botseat_worker::spec005::routines::{
    AutomationQueueHandler, ProjectScheduleBridge, ProjectScheduleGateDecision,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// Each test gets its own database: the paused routine pass sweeps every queued project
/// execution, so tests sharing one database would skip or claim each other's jobs.
async fn test_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("refusing to run tests on non-test database");
    let admin = PgPoolFactory::connect_test(&base_url)
        .await
        .expect("connect admin PG17");
    let db_name = format!("botseat_test_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .expect("create isolated test database");
    admin.close().await;

    let mut parsed = url::Url::parse(&base_url).expect("parse TEST_DATABASE_URL");
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str())
        .await
        .expect("connect isolated PG17");
    run_migrations(&pool).await.expect("run migrations");
    pool
}

struct RecordingProjectRoutineExecutor {
    pool: PgPool,
    calls: Mutex<Vec<Uuid>>,
    fail_with: Mutex<Option<String>>,
    reply_text: String,
}

#[async_trait]
impl BotRunExecutor for RecordingProjectRoutineExecutor {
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
        req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        self.calls.lock().unwrap().push(req.routine_id);
        if let Some(msg) = self.fail_with.lock().unwrap().clone() {
            return Err(DbError::Core(CoreError::unavailable("llm_failed", msg)));
        }
        if let Some(cid) = req.channel_id {
            let chat_repo = Spec005ChatRepo::new(self.pool.clone());
            let _ = chat_repo
                .append_agent_message(
                    cid,
                    req.bot_id,
                    Some(req.run_id),
                    &self.reply_text,
                    Some(&format!("routine:{}", req.execution_id)),
                    json!({ "routineId": req.routine_id }),
                )
                .await?;
        }
        Ok(BotTurnOutcome {
            result_summary: Some(json!({ "text": self.reply_text })),
            partial: false,
        })
    }

    async fn execute_curation_turn(
        &self,
        _req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError> {
        Ok(BotTurnOutcome::default())
    }
}

#[derive(Debug, Clone)]
struct RecordedRunReport {
    project_id: String,
    routine_id: Uuid,
    seat_id: String,
    status: String,
    next_run_at: Option<DateTime<Utc>>,
}

struct MockProjectScheduleBridge {
    decision: Mutex<ProjectScheduleGateDecision>,
    reports: Mutex<Vec<RecordedRunReport>>,
    fail_reports: Mutex<bool>,
}

#[async_trait]
impl ProjectScheduleBridge for MockProjectScheduleBridge {
    async fn check_execution_gate(
        &self,
        _project_id: &str,
        _routine_id: Uuid,
        _bot_id: Uuid,
        _seat_id: Option<&str>,
    ) -> Result<ProjectScheduleGateDecision, String> {
        Ok(self.decision.lock().unwrap().clone())
    }

    async fn report_run(
        &self,
        project_id: &str,
        routine_id: Uuid,
        _bot_id: Uuid,
        seat_id: &str,
        status: &str,
        _ran_at: DateTime<Utc>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<(), String> {
        if *self.fail_reports.lock().unwrap() {
            return Err("simulated_hub_unreachable".to_owned());
        }
        self.reports.lock().unwrap().push(RecordedRunReport {
            project_id: project_id.to_owned(),
            routine_id,
            seat_id: seat_id.to_owned(),
            status: status.to_owned(),
            next_run_at,
        });
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct RecordedRelayCall {
    project_id: String,
    bot_id: Uuid,
    channel_id: Uuid,
    local_message_id: Option<Uuid>,
    content: String,
}

#[derive(Default)]
struct MockProjectReplyRelay {
    calls: Mutex<Vec<RecordedRelayCall>>,
}

#[async_trait]
impl ProjectReplyRelay for MockProjectReplyRelay {
    async fn relay_primary_bot_reply(
        &self,
        project_id: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        local_message_id: Option<Uuid>,
        _run_id: Uuid,
        content: &str,
    ) -> Result<(), String> {
        self.calls.lock().unwrap().push(RecordedRelayCall {
            project_id: project_id.to_owned(),
            bot_id,
            channel_id,
            local_message_id,
            content: content.to_owned(),
        });
        Ok(())
    }
}

#[tokio::test]
async fn project_routine_gate_skip_reply_relay_and_run_reporting_pg17() {
    let pool = test_pool().await;
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let collab_repo = Spec011CollabRepo::new(pool.clone());
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let job_repo = JobQueueRepo::new(pool.clone());

    let owner = format!("member-alice-{}", new_uuid_v7().simple());
    let now = Utc::now();
    let bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: owner.clone(),
        name: "Jarvis".to_owned(),
        title: None,
        description: None,
        instructions: "Project primary bot".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: Some("owner".to_owned()),
        is_primary: true,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "none".to_owned(),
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
    let (primary, _) = bot_repo.create_bot_with_dm(&bot).await.unwrap();

    let project_id = format!("proj-sched-{}", new_uuid_v7().simple());
    let binding = collab_repo
        .ensure_project_channel_binding(
            "ent-worker-test",
            &format!("hub-ch-{project_id}"),
            &project_id,
            "Alpha",
            "member",
            &json!({ "channelKind": "project" }),
            Some(primary.id),
            None,
        )
        .await
        .unwrap();

    let next_run = Utc::now() + Duration::hours(1);
    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(primary.id),
            channel_id: Some(binding.channel_id),
            executor_bot_id: Some(primary.id),
            slug: "daily-project-report".to_owned(),
            name: "Daily Project Report".to_owned(),
            prompt: "Summarize daily project updates".to_owned(),
            schedule_kind: RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(3600),
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "projectId": project_id,
                "seatId": "seat-alice",
                "hubSynced": true
            }),
            enabled: true,
            next_run_at: Some(next_run),
        })
        .await
        .unwrap();

    let executor = Arc::new(RecordingProjectRoutineExecutor {
        pool: pool.clone(),
        calls: Mutex::new(Vec::new()),
        fail_with: Mutex::new(None),
        reply_text: "Daily standup summary posted by scheduled routine.".to_owned(),
    });
    let bridge = Arc::new(MockProjectScheduleBridge {
        decision: Mutex::new(ProjectScheduleGateDecision::Allowed {
            seat_id: "seat-alice".to_owned(),
        }),
        reports: Mutex::new(Vec::new()),
        fail_reports: Mutex::new(false),
    });
    let relay = Arc::new(MockProjectReplyRelay::default());
    let policy = Arc::new(EnterpriseRuntimePolicy::new(
        SpacePolicyState::Active,
        Vec::new(),
        true,
    ));

    let handler = AutomationQueueHandler::new(pool.clone(), Some(Arc::clone(&executor) as _))
        .with_enterprise_policy(Arc::clone(&policy))
        .with_project_schedule_bridge(Arc::clone(&bridge) as _)
        .with_project_reply_relay(Arc::clone(&relay) as _);

    // 1. Authorized execution -> runs executor, relays output to Hub project chat, reports `succeeded` + `next_run_at`
    let exec1 = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Scheduled,
            Some(&format!("sched-ok-{}", new_uuid_v7())),
            Some(Utc::now()),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let job1 = job_repo
        .claim_batch(&[JobQueueName::Automation], "w-1", 60, 1)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("claim automation job 1");
    handler.handle(&job1).await.expect("handle authorized job");
    job_repo
        .complete(job1.id, job1.lease_token.unwrap())
        .await
        .unwrap();

    assert_eq!(executor.calls.lock().unwrap().len(), 1);
    {
        let relayed = relay.calls.lock().unwrap();
        assert_eq!(relayed.len(), 1);
        assert_eq!(relayed[0].project_id, project_id);
        assert_eq!(relayed[0].bot_id, primary.id);
        assert_eq!(relayed[0].channel_id, binding.channel_id);
        assert!(relayed[0].local_message_id.is_some());
        assert_eq!(
            relayed[0].content,
            "Daily standup summary posted by scheduled routine."
        );
    }
    {
        let reports = bridge.reports.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].project_id, project_id);
        assert_eq!(reports[0].routine_id, routine.id);
        assert_eq!(reports[0].seat_id, "seat-alice");
        assert_eq!(reports[0].status, "succeeded");
        assert!(reports[0].next_run_at.is_some());
    }
    let exec1_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec1.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exec1_status, "completed");

    // 2. Unauthorized seat -> skips execution, reports `skipped_unauthorized`, zero executor calls
    *bridge.decision.lock().unwrap() = ProjectScheduleGateDecision::Skip {
        status: "skipped_unauthorized".to_owned(),
        seat_id: Some("seat-alice".to_owned()),
        reason: "seat_status_revoked".to_owned(),
    };
    let exec2 = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Scheduled,
            Some(&format!("sched-unauth-{}", new_uuid_v7())),
            Some(Utc::now()),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let job2 = job_repo
        .claim_batch(&[JobQueueName::Automation], "w-1", 60, 1)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("claim automation job 2");
    handler.handle(&job2).await.expect("handle skipped job");
    job_repo
        .complete(job2.id, job2.lease_token.unwrap())
        .await
        .unwrap();

    assert_eq!(
        executor.calls.lock().unwrap().len(),
        1,
        "unauthorized seat must NOT invoke BotRunExecutor"
    );
    let exec2_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec2.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exec2_status, "skipped");
    assert_eq!(
        bridge.reports.lock().unwrap().last().unwrap().status,
        "skipped_unauthorized"
    );

    // 3. Paused enterprise policy -> skips execution, reports `skipped_paused`, never falls back
    *bridge.decision.lock().unwrap() = ProjectScheduleGateDecision::Allowed {
        seat_id: "seat-alice".to_owned(),
    };
    policy.set_policy_state(SpacePolicyState::PausedUnverified);
    let exec3 = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Scheduled,
            Some(&format!("sched-paused-{}", new_uuid_v7())),
            Some(Utc::now()),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let job3 = job_repo
        .claim_batch(&[JobQueueName::Automation], "w-1", 60, 1)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("claim automation job 3");
    handler.handle(&job3).await.expect("handle paused job");
    job_repo
        .complete(job3.id, job3.lease_token.unwrap())
        .await
        .unwrap();

    assert_eq!(
        executor.calls.lock().unwrap().len(),
        1,
        "paused enterprise policy must NOT invoke BotRunExecutor"
    );
    let exec3_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec3.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exec3_status, "skipped");
    assert_eq!(
        bridge.reports.lock().unwrap().last().unwrap().status,
        "skipped_paused"
    );

    // 4. Execution failure -> marks execution failed and reports `failed` + error summary
    policy.set_policy_state(SpacePolicyState::Active);
    *executor.fail_with.lock().unwrap() = Some("upstream model timeout".to_owned());
    let exec4 = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Test,
            Some(&format!("sched-fail-{}", new_uuid_v7())),
            Some(Utc::now()),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let job4 = job_repo
        .claim_batch(&[JobQueueName::Automation], "w-1", 60, 1)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("claim automation job 4");
    let err = handler.handle(&job4).await.unwrap_err();
    assert!(err.to_string().contains("upstream model timeout"));
    let exec4_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec4.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(exec4_status, "failed");
    let last_report = bridge.reports.lock().unwrap().last().unwrap().clone();
    assert_eq!(last_report.status, "failed");

    // 5. The job queue retries a failed execution with the same job -> it must run again
    *executor.fail_with.lock().unwrap() = None;
    let calls_before_retry = executor.calls.lock().unwrap().len();
    handler.handle(&job4).await.expect("handle retried job");
    assert_eq!(executor.calls.lock().unwrap().len(), calls_before_retry + 1);
    let retried_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(exec4.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retried_status, "completed");
}

#[tokio::test]
async fn paused_enterprise_runtime_records_and_reports_skipped_paused_without_executing_stale_runs_pg17()
 {
    let pool = test_pool().await;
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let collab_repo = Spec011CollabRepo::new(pool.clone());
    let r_repo = Spec005RoutineRepo::new(pool.clone());

    let owner = format!("member-paused-{}", new_uuid_v7().simple());
    let now = Utc::now();
    let bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: owner,
        name: "JarvisPaused".to_owned(),
        title: None,
        description: None,
        instructions: "Project primary bot".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: Some("owner".to_owned()),
        is_primary: true,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "none".to_owned(),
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
    let (primary, _) = bot_repo.create_bot_with_dm(&bot).await.unwrap();

    let project_id = format!("proj-paused-{}", new_uuid_v7().simple());
    let binding = collab_repo
        .ensure_project_channel_binding(
            "ent-worker-paused",
            &format!("hub-ch-{project_id}"),
            &project_id,
            "PausedProj",
            "member",
            &json!({ "channelKind": "project" }),
            Some(primary.id),
            None,
        )
        .await
        .unwrap();

    // Due project routine (next_run_at in the past)
    let past_due = Utc::now() - Duration::minutes(5);
    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(primary.id),
            channel_id: Some(binding.channel_id),
            executor_bot_id: Some(primary.id),
            slug: "paused-project-report".to_owned(),
            name: "Paused Project Report".to_owned(),
            prompt: "Should be skipped while paused".to_owned(),
            schedule_kind: RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(3600),
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "projectId": project_id,
                "seatId": "seat-paused",
                "hubSynced": true
            }),
            enabled: true,
            next_run_at: Some(past_due),
        })
        .await
        .unwrap();

    // Also enqueue a stale queued execution right before pause
    let stale_exec = r_repo
        .trigger_routine_execution(
            routine.id,
            RoutineExecutionKind::Scheduled,
            Some(&format!("stale-before-pause-{}", new_uuid_v7())),
            Some(past_due),
            None,
        )
        .await
        .unwrap()
        .unwrap();

    let bridge = Arc::new(MockProjectScheduleBridge {
        decision: Mutex::new(ProjectScheduleGateDecision::Allowed {
            seat_id: "seat-paused".to_owned(),
        }),
        reports: Mutex::new(Vec::new()),
        fail_reports: Mutex::new(true), // Simulate Hub unreachable during pause!
    });
    let policy = Arc::new(EnterpriseRuntimePolicy::new(
        SpacePolicyState::PausedUnverified,
        Vec::new(),
        true,
    ));

    // The pause gate only applies to enterprise instances, which the daemon marks with these.
    let config = WorkerConfig {
        enterprise_id: Some("ent-worker-paused".to_owned()),
        ..WorkerConfig::default()
    };
    let mut runtime = WorkerRuntime::new(pool.clone(), config, None, None, None);
    runtime.set_enterprise_policy(Arc::clone(&policy));
    runtime.set_project_schedule_bridge(Arc::clone(&bridge) as _);

    // 1. Run routine pass while enterprise is paused -> records skipped executions, advances next_run_at,
    //    marks stale queued execution skipped, and queues pendingSkippedReport because Hub is unreachable
    runtime
        .run_routine_pass_once()
        .await
        .expect("paused routine pass");

    let stale_status: String =
        sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
            .bind(stale_exec.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stale_status, "skipped");

    let queued_jobs_for_routine: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'automation' AND payload->>'routineId' = $1",
    )
    .bind(routine.id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        queued_jobs_for_routine, 0,
        "stale queued automation jobs must be removed while paused"
    );

    let updated_routine = r_repo.get_routine(routine.id).await.unwrap().unwrap();
    assert!(
        updated_routine.next_run_at.is_some_and(|t| t > Utc::now()),
        "next_run_at must be advanced into the future so stale due run does not fire on resume"
    );

    // 2. Resume enterprise with Hub reachable -> flushes deferred skipped_paused report and
    //    does NOT enqueue any stale execution!
    *bridge.fail_reports.lock().unwrap() = false;
    policy.set_policy_state(SpacePolicyState::Active);
    runtime
        .run_routine_pass_once()
        .await
        .expect("resumed routine pass");

    {
        let reports = bridge.reports.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].project_id, project_id);
        assert_eq!(reports[0].routine_id, routine.id);
        assert_eq!(reports[0].status, "skipped_paused");
    }
    let queued_jobs_after_resume: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'automation' AND payload->>'routineId' = $1",
    )
    .bind(routine.id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        queued_jobs_after_resume, 0,
        "resuming enterprise must NOT execute stale runs that were due during pause"
    );
}
