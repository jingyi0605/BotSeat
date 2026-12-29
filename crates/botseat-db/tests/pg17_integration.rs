//! Real PostgreSQL 17 ephemeral-container integration & end-to-end acceptance suite for Spec 002.
//! Must be executed via `bash scripts/test-db.sh`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, JobQueueName, JobStatus, MemoryVisibility, PasswordAlgo,
    RunStatus, SessionSource, SettingsNamespace, SideEffectState, SpaceType,
};
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{
    Bot, CompanionVolume, EnqueueJob, NewEvent, Run, RunSideEffect, Session, User,
};
use botseat_db::{
    ALL_119_LEGACY_MODEL_TABLES, BotRepo, ChannelRepo, DbError, EXPECTED_PHYSICAL_TABLE_COUNT,
    EnterpriseRepo, EventLogRepo, EventWindow, ExportOptions, IdempotencyAcquire, IdempotencyRepo,
    IdentityRepo, ImportOptions, JobFailOutcome, JobQueueRepo, OutcomeRepo, PgPoolFactory,
    PortableArchive, RuntimeRepo, SideEffectCheck, SideEffectGuardRepo, TOPOLOGICAL_TABLE_ORDER,
    decrypt_secret, encrypt_secret, run_migrations, verify_workspace_digest,
};
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tempfile::tempdir;
use url::Url;

/// Real legacy `better-auth 1.7.2` golden scrypt vector (N=16384, r=16, p=1, dkLen=64, NFKC).
const GOLDEN_SCRYPT_PASSWORD_COMPOSED: &str = "LegacyPass_2026!é";
const GOLDEN_SCRYPT_PASSWORD_DECOMPOSED: &str = "LegacyPass_2026!e\u{0301}";
const GOLDEN_SCRYPT_HASH: &str = "3027f4d0b85f684c6d4ab1d8f15d9aa0:9025b1150846d023d69cc52d634469567d237c2a9b308e3ac907bcc03133e515c74df22e495b6ffe6b0953b31b290b41bf2848b27e2edae0b681d56fcaf4e53c";

fn base_test_db_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set by scripts/test-db.sh (never run against dev DB)")
}

/// Create an isolated fresh database inside the ephemeral PG17 container so every test is clean.
async fn create_isolated_db(suffix: &str) -> (String, PgPool) {
    let base_url = base_test_db_url();
    let admin_pool = PgPoolFactory::connect_test(&base_url)
        .await
        .expect("connect admin test pool");

    let db_name = format!(
        "botseat_test_{}_{}",
        suffix,
        &new_uuid_v7().simple().to_string()[..8]
    );
    sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
        .execute(&admin_pool)
        .await
        .expect("create isolated test database");

    let mut parsed = Url::parse(&base_url).expect("parse base url");
    parsed.set_path(&format!("/{db_name}"));
    let url = parsed.to_string();
    let pool = PgPoolFactory::connect_test(&url)
        .await
        .expect("connect isolated test pool");
    (url, pool)
}

#[tokio::test]
async fn migration_83_tables_speed_idempotency_and_prisma_fail_closed() {
    let (_url, pool) = create_isolated_db("mig83").await;
    let first = run_migrations(&pool).await.expect("initial migration");
    assert_eq!(first.table_count, EXPECTED_PHYSICAL_TABLE_COUNT);
    assert!(
        first.elapsed_ms < 2000,
        "initial 83-table migration took {}ms (must be < 2000ms)",
        first.elapsed_ms
    );

    let second = run_migrations(&pool)
        .await
        .expect("idempotent re-migration");
    assert_eq!(second.table_count, EXPECTED_PHYSICAL_TABLE_COUNT);

    // Legacy Prisma marker table -> Fail-Closed refusal
    let (_legacy_url, legacy_pool) = create_isolated_db("prisma_guard").await;
    sqlx::query(
        r#"CREATE TABLE "_prisma_migrations" (id TEXT PRIMARY KEY, migration_name TEXT NOT NULL)"#,
    )
    .execute(&legacy_pool)
    .await
    .expect("create _prisma_migrations");

    let err = run_migrations(&legacy_pool).await.unwrap_err();
    match &err {
        DbError::LegacyPrismaSchemaDetected { tables } => {
            assert!(tables.iter().any(|t| t == "_prisma_migrations"));
        }
        other => panic!("expected LegacyPrismaSchemaDetected, got {other:?}"),
    }
    assert!(!err.to_core_error().retryable());

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_tables WHERE schemaname = 'public' AND tablename NOT LIKE '_sqlx_%'",
    )
    .fetch_one(&legacy_pool)
    .await
    .unwrap();
    assert_eq!(count, 1);

    // Real legacy physical table (`botseat_bot`) WITHOUT `_prisma_migrations` -> STILL Fail-Closed!
    let (_legacy2_url, legacy2_pool) = create_isolated_db("prisma_guard_real_tbl").await;
    sqlx::query(r#"CREATE TABLE "botseat_bot" (id UUID PRIMARY KEY, name TEXT NOT NULL)"#)
        .execute(&legacy2_pool)
        .await
        .expect("create botseat_bot");

    let err2 = run_migrations(&legacy2_pool).await.unwrap_err();
    match &err2 {
        DbError::LegacyPrismaSchemaDetected { tables } => {
            assert!(tables.iter().any(|t| t == "botseat_bot"));
        }
        other => panic!("expected LegacyPrismaSchemaDetected for botseat_bot, got {other:?}"),
    }
    assert!(!err2.to_core_error().retryable());
    let count2: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_tables WHERE schemaname = 'public' AND tablename NOT LIKE '_sqlx_%'",
    )
    .fetch_one(&legacy2_pool)
    .await
    .unwrap();
    assert_eq!(count2, 1);
}

#[tokio::test]
async fn connection_drop_maps_retryable_503_and_pool_recovers_automatically() {
    let (url, pool) = create_isolated_db("reconnect").await;
    run_migrations(&pool).await.unwrap();
    let admin_pool = PgPoolFactory::connect_test(&url).await.unwrap();

    // Acquire a live connection and read its PostgreSQL backend PID
    let mut conn = pool.acquire().await.unwrap();
    let backend_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *conn)
        .await
        .unwrap();

    // Terminate that backend from a separate connection to simulate abrupt DB disconnect
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(backend_pid)
        .fetch_one(&admin_pool)
        .await
        .unwrap();
    assert!(terminated);

    // Executing on the killed connection fails with a connectivity error -> retryable = true (503)
    let raw_err = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&mut *conn)
        .await
        .unwrap_err();
    let core_err = DbError::from(raw_err).to_core_error();
    assert_eq!(core_err.http_status(), 503);
    assert!(core_err.retryable());
    drop(conn);

    // Pool automatically detects dead connections (`test_before_acquire`) and recovers cleanly
    let ok: i32 = sqlx::query_scalar("SELECT 42")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(ok, 42);
}

#[tokio::test]
async fn enterprise_non_uuid_identity_and_multi_scope_bot_run_leases() {
    let (_url, pool) = create_isolated_db("leases").await;
    run_migrations(&pool).await.unwrap();

    let identity = IdentityRepo::new(pool.clone());
    let bots = BotRepo::new(pool.clone());
    let runtime = RuntimeRepo::new(pool.clone());

    let now = Utc::now();
    let user = User {
        id: "hub_member::org42::emp_alice".to_owned(),
        username: Some("alice.ent".to_owned()),
        display_name: Some("Alice Enterprise".to_owned()),
        email: Some("alice@corp.example".to_owned()),
        account_source: "hub_shadow".to_owned(),
        password_hash: None,
        password_algo: PasswordAlgo::Argon2id,
        is_shadow: true,
        created_at: now,
        updated_at: now,
    };
    let saved_user = identity.upsert_user(&user).await.unwrap();
    assert_eq!(saved_user.id, "hub_member::org42::emp_alice");

    let sess = Session {
        id: "hub_sess_opaque_9911".to_owned(),
        user_id: saved_user.id.clone(),
        token_hash: sha256_hex(b"shadow-session-token"),
        source: SessionSource::HubShadow,
        refreshed_at: Some(now),
        expires_at: now + ChronoDuration::hours(24),
        revoked_at: None,
        created_at: now,
    };
    let saved_sess = identity.upsert_session(&sess).await.unwrap();
    assert_eq!(saved_sess.id, "hub_sess_opaque_9911");

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: saved_user.id.clone(),
        name: "EnterpriseOpsBot".to_owned(),
        title: Some("Ops Assistant".to_owned()),
        description: None,
        instructions: "Help with enterprise ops".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "completed".to_owned(),
        space_type: SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "default_shared".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 1,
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
    bots.insert_bot(&bot).await.unwrap();

    // Same bot legally holds parallel leases across distinct scopes
    let fg = runtime
        .acquire_bot_lease(bot_id, "foreground", new_uuid_v7(), "worker-1", 60)
        .await
        .unwrap()
        .expect("acquire foreground lease");
    let out_scope = format!("outcome:{}", new_uuid_v7());
    let out_lease = runtime
        .acquire_bot_lease(bot_id, &out_scope, new_uuid_v7(), "worker-2", 60)
        .await
        .unwrap()
        .expect("acquire outcome lease in parallel");
    let auto_scope = format!("automation:{}", new_uuid_v7());
    let _auto_lease = runtime
        .acquire_bot_lease(bot_id, &auto_scope, new_uuid_v7(), "worker-3", 60)
        .await
        .unwrap()
        .expect("acquire automation lease in parallel");

    assert_eq!(runtime.list_bot_leases(bot_id).await.unwrap().len(), 3);

    // Competing lease on SAME (bot_id, "foreground") while active is rejected
    let conflict = runtime
        .acquire_bot_lease(bot_id, "foreground", new_uuid_v7(), "worker-4", 60)
        .await
        .unwrap();
    assert!(conflict.is_none());

    // Wrong token cannot release; real token releases cleanly
    assert!(
        !runtime
            .release_bot_lease(bot_id, "foreground", out_lease.lease_token)
            .await
            .unwrap()
    );
    assert!(
        runtime
            .release_bot_lease(bot_id, "foreground", fg.lease_token)
            .await
            .unwrap()
    );
    assert_eq!(runtime.list_bot_leases(bot_id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn job_queue_8_workers_1000_jobs_zero_duplicates_and_lease_fencing_dead_letter() {
    let (_url, pool) = create_isolated_db("jobq").await;
    run_migrations(&pool).await.unwrap();

    let queue = JobQueueRepo::new(pool.clone());

    let batch: Vec<EnqueueJob> = (0..1000)
        .map(|i| EnqueueJob {
            queue_name: JobQueueName::Outcome,
            dedupe_key: None,
            priority: i % 5,
            payload: json!({ "seq": i }),
            run_at: None,
            max_attempts: 3,
        })
        .collect();
    let enqueued_ids = queue.enqueue_batch(&batch).await.unwrap();
    assert_eq!(enqueued_ids.len(), 1000);

    let start = Instant::now();
    let mut handles = Vec::new();
    for worker_idx in 0..8 {
        let q = queue.clone();
        handles.push(tokio::spawn(async move {
            let worker_id = format!("worker-{worker_idx}");
            let mut claimed_here = Vec::new();
            loop {
                let jobs = q
                    .claim_batch(&[JobQueueName::Outcome], &worker_id, 30, 16)
                    .await
                    .unwrap();
                if jobs.is_empty() {
                    break;
                }
                for job in jobs {
                    let token = job.lease_token.expect("claimed job must have lease_token");
                    let ok = q.complete(job.id, token).await.unwrap();
                    assert!(ok, "valid lease_token must complete job");
                    claimed_here.push(job.id);
                }
            }
            claimed_here
        }));
    }

    let mut all_claimed = Vec::with_capacity(1000);
    for h in handles {
        all_claimed.extend(h.await.unwrap());
    }
    let elapsed_ms = start.elapsed().as_millis();
    assert_eq!(all_claimed.len(), 1000, "all 1000 jobs must be claimed");
    let unique: HashSet<_> = all_claimed.iter().copied().collect();
    assert_eq!(unique.len(), 1000, "ZERO duplicate claims allowed");
    assert!(
        elapsed_ms < 3000,
        "8 workers processing 1,000 jobs took {}ms (must be < 3000ms)",
        elapsed_ms
    );

    // Test stale lease_token fencing, lease expiry reclaim, and dead_letter on exhaustion
    let mut fenced_job =
        EnqueueJob::new(JobQueueName::Maintenance, json!({ "task": "fence-test" }));
    fenced_job.max_attempts = 2;
    let created = queue.enqueue(&fenced_job).await.unwrap();

    let claim1 = queue
        .claim_batch(&[JobQueueName::Maintenance], "worker-old", 30, 10)
        .await
        .unwrap();
    assert_eq!(claim1.len(), 1);
    let token_old = claim1[0].lease_token.unwrap();
    assert_eq!(claim1[0].attempts, 1);

    sqlx::query(
        "UPDATE job_queue SET lease_expires_at = now() - interval '5 seconds' WHERE id = $1",
    )
    .bind(created.id)
    .execute(&pool)
    .await
    .unwrap();

    let claim2 = queue
        .claim_batch(&[JobQueueName::Maintenance], "worker-new", 30, 10)
        .await
        .unwrap();
    assert_eq!(claim2.len(), 1);
    let token_new = claim2[0].lease_token.unwrap();
    assert_ne!(token_old, token_new);
    assert_eq!(claim2[0].attempts, 2);

    assert!(!queue.heartbeat(created.id, token_old, 30).await.unwrap());
    assert!(!queue.complete(created.id, token_old).await.unwrap());
    assert_eq!(
        queue
            .fail(created.id, token_old, "late error", 5)
            .await
            .unwrap(),
        JobFailOutcome::StaleLease
    );

    sqlx::query(
        "UPDATE job_queue SET lease_expires_at = now() - interval '5 seconds' WHERE id = $1",
    )
    .bind(created.id)
    .execute(&pool)
    .await
    .unwrap();

    let claim3 = queue
        .claim_batch(&[JobQueueName::Maintenance], "worker-reaper", 30, 10)
        .await
        .unwrap();
    assert!(claim3.is_empty());

    let final_row = queue.get(created.id).await.unwrap().unwrap();
    assert_eq!(final_row.status, JobStatus::DeadLetter);
}

#[tokio::test]
async fn commit_ordered_events_notify_zero_miss_and_cursor_gap() {
    let (_url, pool) = create_isolated_db("events").await;
    run_migrations(&pool).await.unwrap();

    let events = EventLogRepo::new(pool.clone());
    let mut listener = events.listen().await.unwrap();

    let pool_a = pool.clone();
    let pool_b = pool.clone();

    let tx_a_open = Arc::new(tokio::sync::Notify::new());
    let tx_a_open_clone = tx_a_open.clone();
    let tx_b_committed = Arc::new(tokio::sync::Notify::new());
    let tx_b_committed_clone = tx_b_committed.clone();

    let handle_a = tokio::spawn(async move {
        let mut tx = pool_a.begin().await.unwrap();
        let _: i32 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx_a_open_clone.notify_one();
        tx_b_committed_clone.notified().await;
        let ev = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: "goal.updated".to_owned(),
                entity_id: Some("tx-a".to_owned()),
                payload: json!({ "from": "tx-a" }),
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        ev
    });

    tx_a_open.notified().await;

    let handle_b = tokio::spawn(async move {
        let mut tx = pool_b.begin().await.unwrap();
        let ev = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: "goal.updated".to_owned(),
                entity_id: Some("tx-b".to_owned()),
                payload: json!({ "from": "tx-b" }),
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        tx_b_committed.notify_one();
        ev
    });

    let ev_b = handle_b.await.unwrap();
    let ev_a = handle_a.await.unwrap();
    assert_eq!(ev_b.sequence, 1);
    assert_eq!(ev_a.sequence, 2);

    // Overlapping tail-lock concurrency test with live reader polling
    let pool_c = pool.clone();
    let pool_d = pool.clone();
    let tx_c_locked = Arc::new(tokio::sync::Notify::new());
    let tx_c_locked_clone = tx_c_locked.clone();

    let handle_c = tokio::spawn(async move {
        let mut tx = pool_c.begin().await.unwrap();
        let ev = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: "goal.updated".to_owned(),
                entity_id: Some("tx-c".to_owned()),
                payload: json!({ "from": "tx-c" }),
            },
        )
        .await
        .unwrap();
        tx_c_locked_clone.notify_one();
        tokio::time::sleep(Duration::from_millis(30)).await;
        tx.commit().await.unwrap();
        ev
    });

    tx_c_locked.notified().await;

    let handle_d = tokio::spawn(async move {
        let mut tx = pool_d.begin().await.unwrap();
        let ev = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: "goal.updated".to_owned(),
                entity_id: Some("tx-d".to_owned()),
                payload: json!({ "from": "tx-d" }),
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        ev
    });

    let mut cursor = 0i64;
    let mut seen_entities = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while seen_entities.len() < 4 && Instant::now() < deadline {
        match events.read_after(cursor, 64).await.unwrap() {
            EventWindow::Events(batch) => {
                for ev in batch {
                    assert_eq!(ev.sequence, cursor + 1);
                    cursor = ev.sequence;
                    seen_entities.push(ev.entity_id.unwrap());
                }
            }
            EventWindow::CursorGap { .. } => panic!("unexpected CursorGap during normal polling"),
        }
        if seen_entities.len() < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    let ev_c = handle_c.await.unwrap();
    let ev_d = handle_d.await.unwrap();
    assert_eq!(ev_c.sequence, 3);
    assert_eq!(ev_d.sequence, 4);
    assert_eq!(seen_entities, vec!["tx-b", "tx-a", "tx-c", "tx-d"]);

    let notif1 = tokio::time::timeout(Duration::from_secs(2), listener.recv())
        .await
        .expect("timed out waiting for NOTIFY botseat_events")
        .expect("listener recv");
    assert_eq!(notif1.channel(), "botseat_events");
    assert_eq!(notif1.payload(), "1");

    for i in 5..=6 {
        events
            .append(&NewEvent {
                topic: "goal.progress.updated".to_owned(),
                entity_id: Some(format!("e-{i}")),
                payload: json!({ "step": i }),
            })
            .await
            .unwrap();
    }

    match events.read_after(99, 64).await.unwrap() {
        EventWindow::CursorGap {
            requested_after,
            min_sequence,
            max_sequence,
        } => {
            assert_eq!(requested_after, 99);
            assert_eq!(min_sequence, 1);
            assert_eq!(max_sequence, 6);
        }
        other => panic!("expected CursorGap for ahead cursor, got {other:?}"),
    }

    sqlx::query("DELETE FROM events WHERE sequence <= 3")
        .execute(&pool)
        .await
        .unwrap();

    match events.read_after(0, 64).await.unwrap() {
        EventWindow::CursorGap {
            requested_after,
            min_sequence,
            max_sequence,
        } => {
            assert_eq!(requested_after, 0);
            assert_eq!(min_sequence, 4);
            assert_eq!(max_sequence, 6);
        }
        other => panic!("expected CursorGap for behind/pruned cursor, got {other:?}"),
    }

    match events.read_after(3, 128).await.unwrap() {
        EventWindow::Events(list) => {
            let seqs: Vec<i64> = list.iter().map(|e| e.sequence).collect();
            assert_eq!(seqs, vec![4, 5, 6]);
        }
        other => panic!("expected Events from sequence 3, got {other:?}"),
    }
}

#[tokio::test]
async fn idempotency_expiry_reclaim_fail_retry_side_effects_and_better_auth_scrypt_upgrade() {
    let (_url, pool) = create_isolated_db("idemp").await;
    run_migrations(&pool).await.unwrap();

    let idemp = IdempotencyRepo::new(pool.clone());
    let side_effects = SideEffectGuardRepo::new(pool.clone());
    let identity = IdentityRepo::new(pool.clone());
    let bots = BotRepo::new(pool.clone());
    let runtime = RuntimeRepo::new(pool.clone());

    // 1. Idempotency (scope, key): normal, conflict, cross-scope, fail->retry, expired reclaim & lease_stamp fencing
    let first_stamp = match idemp
        .begin("outcomes:create", "client-req-1234", "hash-abc", 3600)
        .await
        .unwrap()
    {
        IdempotencyAcquire::Acquired { lease_stamp } => lease_stamp,
        other => panic!("expected Acquired, got {other:?}"),
    };
    assert_eq!(
        idemp
            .begin("outcomes:create", "client-req-1234", "hash-abc", 3600)
            .await
            .unwrap(),
        IdempotencyAcquire::InProgress
    );
    assert_eq!(
        idemp
            .begin("outcomes:create", "client-req-1234", "hash-DIFFERENT", 3600)
            .await
            .unwrap(),
        IdempotencyAcquire::HashConflict
    );
    let dec_stamp1 = match idemp
        .begin("decisions:resolve", "client-req-1234", "hash-xyz", 3600)
        .await
        .unwrap()
    {
        IdempotencyAcquire::Acquired { lease_stamp } => lease_stamp,
        other => panic!("expected Acquired, got {other:?}"),
    };

    // P1-7: Failed idempotency slot allows retry and then completes
    assert!(
        idemp
            .fail(
                "decisions:resolve",
                "client-req-1234",
                dec_stamp1,
                500,
                &json!({ "error": "transient" }),
            )
            .await
            .unwrap()
    );
    let dec_stamp2 = match idemp
        .begin("decisions:resolve", "client-req-1234", "hash-xyz", 3600)
        .await
        .unwrap()
    {
        IdempotencyAcquire::Acquired { lease_stamp } => lease_stamp,
        other => panic!("expected Acquired on retry, got {other:?}"),
    };
    assert!(
        idemp
            .complete(
                "decisions:resolve",
                "client-req-1234",
                dec_stamp2,
                200,
                &json!({ "resolved": true }),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        idemp
            .begin("decisions:resolve", "client-req-1234", "hash-xyz", 3600)
            .await
            .unwrap(),
        IdempotencyAcquire::Completed {
            response_status: Some(200),
            response_body: Some(json!({ "resolved": true })),
        }
    );

    // P1-7 + P2: Crashed/stuck `processing` slot whose `expires_at < now()` is atomically reclaimed,
    // AND stale worker holding `first_stamp` is fenced out from overwriting the new execution!
    sqlx::query(
        "UPDATE idempotency_keys SET expires_at = now() - interval '10 seconds' WHERE scope = 'outcomes:create' AND key = 'client-req-1234'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let reclaimed_stamp = match idemp
        .begin("outcomes:create", "client-req-1234", "hash-reclaimed", 3600)
        .await
        .unwrap()
    {
        IdempotencyAcquire::Acquired { lease_stamp } => lease_stamp,
        other => panic!("expected Acquired on expired reclaim, got {other:?}"),
    };
    assert_ne!(reclaimed_stamp, first_stamp);

    // Late stale worker with `first_stamp` MUST be fenced out (returns false)
    assert!(
        !idemp
            .complete(
                "outcomes:create",
                "client-req-1234",
                first_stamp,
                200,
                &json!({ "id": "stale-overwrite" }),
            )
            .await
            .unwrap()
    );
    assert!(
        idemp
            .complete(
                "outcomes:create",
                "client-req-1234",
                reclaimed_stamp,
                201,
                &json!({ "id": "o-reclaimed" }),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        idemp
            .begin("outcomes:create", "client-req-1234", "hash-reclaimed", 3600)
            .await
            .unwrap(),
        IdempotencyAcquire::Completed {
            response_status: Some(201),
            response_body: Some(json!({ "id": "o-reclaimed" })),
        }
    );

    // 2. P1-1: Real better-auth 1.7.2 golden scrypt vector (NFKC decomposed -> upgraded to Argon2id)
    let now = Utc::now();
    let user = User {
        id: "user-legacy-scrypt".to_owned(),
        username: Some("legacy_owner".to_owned()),
        display_name: Some("Legacy Owner".to_owned()),
        email: None,
        account_source: "local".to_owned(),
        password_hash: Some(GOLDEN_SCRYPT_HASH.to_owned()),
        password_algo: PasswordAlgo::Scrypt,
        is_shadow: false,
        created_at: now,
        updated_at: now,
    };
    identity.upsert_user(&user).await.unwrap();

    assert!(
        !identity
            .verify_and_upgrade_password(&user.id, "WrongPass")
            .await
            .unwrap()
    );
    assert_eq!(
        identity
            .get_user(&user.id)
            .await
            .unwrap()
            .unwrap()
            .password_algo,
        PasswordAlgo::Scrypt
    );

    // Verify with NFKC-decomposed form -> succeeds and transparently upgrades to Argon2id!
    assert!(
        identity
            .verify_and_upgrade_password(&user.id, GOLDEN_SCRYPT_PASSWORD_DECOMPOSED)
            .await
            .unwrap()
    );
    let upgraded = identity.get_user(&user.id).await.unwrap().unwrap();
    assert_eq!(upgraded.password_algo, PasswordAlgo::Argon2id);
    assert!(
        upgraded
            .password_hash
            .as_deref()
            .unwrap()
            .starts_with("$argon2id$")
    );
    assert!(
        identity
            .verify_and_upgrade_password(&user.id, GOLDEN_SCRYPT_PASSWORD_DECOMPOSED)
            .await
            .unwrap()
    );

    // 3. run_side_effects replay guard
    let bot_id = new_uuid_v7();
    bots.insert_bot(&Bot {
        id: bot_id,
        owner_user_id: user.id.clone(),
        name: "SideEffectBot".to_owned(),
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

    let run_id = new_uuid_v7();
    runtime
        .insert_run(&Run {
            id: run_id,
            bot_id,
            context_session_id: None,
            user_message_id: None,
            channel_id: None,
            delivery_id: None,
            group_task_id: None,
            outcome_id: None,
            outcome_work_item_id: None,
            outcome_thread_id: None,
            origin: "chat".to_owned(),
            status: RunStatus::Running,
            runtime_turn_id: None,
            runtime_engine: "native".to_owned(),
            runtime_adapter_id: None,
            ownership_epoch: 1,
            target_computer_id: None,
            required_isolation_rank: 0,
            desktop_required: false,
            working_directory: None,
            external_side_effect_state: SideEffectState::PendingVerify,
            pause_reason_code: None,
            request_progress: None,
            request_next_check_at: None,
            memory_review_pending: false,
            background_work_pending: false,
            inference_provider: None,
            inference_model: None,
            inference_fallback: None,
            result_summary: None,
            error: None,
            started_at: Some(now),
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let effect = RunSideEffect {
        id: new_uuid_v7(),
        action_id: "email-send-dedupe-001".to_owned(),
        run_id,
        bot_id: Some(bot_id),
        computer_id: None,
        action_type: "external_email_send".to_owned(),
        classification: "external_side_effect".to_owned(),
        target_summary: Some("send report to CFO".to_owned()),
        external_ref: None,
        state: SideEffectState::PendingVerify,
        verification_decision: None,
        verified_by_user_id: None,
        created_at: now,
        updated_at: now,
    };

    assert!(matches!(
        side_effects.register_or_block(&effect).await.unwrap(),
        SideEffectCheck::Recorded(_)
    ));
    assert!(matches!(
        side_effects.register_or_block(&effect).await.unwrap(),
        SideEffectCheck::DuplicateBlocked(_)
    ));

    // Verify RuntimeRepo::insert_run and update_run_status emit commit-ordered `bot.state.updated`
    // run lifecycle events without overwriting top-level `status` (which belongs to BotStatus).
    assert!(
        runtime
            .update_run_status(run_id, "completed", Some(json!({"ok": true})), None)
            .await
            .unwrap()
    );
    let event_rows = sqlx::query(
        r#"
        SELECT topic, entity_id, payload
        FROM events
        WHERE topic = 'bot.state.updated' AND entity_id = $1
        ORDER BY sequence ASC
        "#,
    )
    .bind(bot_id.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(event_rows.len(), 2);
    let started_payload: serde_json::Value = event_rows[0].try_get("payload").unwrap();
    let completed_payload: serde_json::Value = event_rows[1].try_get("payload").unwrap();
    assert!(started_payload.get("status").is_none());
    assert_eq!(started_payload["run"]["id"], run_id.to_string());
    assert_eq!(started_payload["run"]["status"], "running");
    assert_eq!(completed_payload["run"]["id"], run_id.to_string());
    assert_eq!(completed_payload["run"]["status"], "completed");

    let confirmed = side_effects
        .confirm(
            &effect.action_id,
            Some("smtp-msg-99"),
            "confirmed_continue",
            &user.id,
        )
        .await
        .unwrap();
    assert_eq!(confirmed.state, SideEffectState::Confirmed);
}

#[tokio::test]
async fn portable_archive_v1_full_119_models_field_parity_5_secrets_reencrypt_and_atomic_rollbacks()
{
    let source_secret = b"source-botseat-auth-secret-v1-key".to_vec();
    let target_secret = b"target-botseat-auth-secret-v2-rotated".to_vec();

    let (_src_url, src_pool) = create_isolated_db("legacy_119_src").await;

    // Seed CI self-contained legacy PG17 schema using 100% REAL `botseat_*` physical table names
    // and REAL `camelCase` column names covering all 119 Prisma models.
    let legacy_ddl = r#"
        CREATE TABLE "botseat_user" (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL,
            username TEXT, "displayUsername" TEXT, "emailVerified" BOOLEAN NOT NULL DEFAULT false,
            image TEXT, "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_account" (
            id TEXT PRIMARY KEY, issuer TEXT NOT NULL, "accountId" TEXT NOT NULL,
            "providerId" TEXT NOT NULL, "userId" TEXT NOT NULL, password TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_verification" (
            id TEXT PRIMARY KEY, identifier TEXT NOT NULL, value TEXT NOT NULL,
            "expiresAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_session" (
            id TEXT PRIMARY KEY, "userId" TEXT NOT NULL, token TEXT NOT NULL,
            "expiresAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_image_generation_settings" (
            id TEXT PRIMARY KEY, provider TEXT, model TEXT, "maxSizeMb" INT,
            version BIGINT, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_task_settings" (
            id TEXT PRIMARY KEY, configuration JSONB NOT NULL,
            version BIGINT, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_web_tool_provider" (
            tool TEXT NOT NULL, provider TEXT NOT NULL, secret TEXT,
            "checkStatus" TEXT, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_messages_allowed_recipient" (
            "machineId" TEXT NOT NULL, recipient TEXT NOT NULL,
            "recipientName" TEXT, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_notification_preferences" (
            id TEXT PRIMARY KEY, "desktopMuteWhenActive" BOOLEAN,
            version BIGINT, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_plugin_notification_subscription" (
            id UUID PRIMARY KEY, "connectionId" UUID NOT NULL, enabled BOOLEAN NOT NULL,
            categories TEXT[] NOT NULL, "botMessageLevel" TEXT NOT NULL,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_connector_file_transfer" (
            "callId" TEXT PRIMARY KEY, "runId" UUID NOT NULL, "botId" UUID NOT NULL,
            "connectionId" UUID NOT NULL, tool TEXT NOT NULL, fingerprint TEXT NOT NULL,
            status TEXT NOT NULL, result JSONB,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_bot" (
            id UUID PRIMARY KEY, "ownerUserId" TEXT, name TEXT NOT NULL, title TEXT,
            description TEXT, instructions TEXT NOT NULL DEFAULT '', voice TEXT, icon TEXT,
            color TEXT, "namedBy" TEXT, status TEXT NOT NULL DEFAULT 'active',
            "onboardingStatus" TEXT NOT NULL DEFAULT 'completed',
            "onboardingVersion" INT NOT NULL DEFAULT 1, "onboardingCompletedAt" TIMESTAMPTZ,
            "spaceType" TEXT NOT NULL DEFAULT 'personal',
            "enterpriseLifecycleStatus" TEXT NOT NULL DEFAULT 'active',
            "frozenReason" TEXT, "ownershipEpoch" INT NOT NULL DEFAULT 1,
            "environmentMode" TEXT NOT NULL DEFAULT 'default_shared',
            "assignedComputerId" UUID, "requiredIsolationRank" INT NOT NULL DEFAULT 0,
            "requiredIsolationTier" TEXT, "directoryScope" TEXT,
            "defaultDirectory" TEXT NOT NULL, "inferenceProvider" TEXT, "inferenceModel" TEXT,
            "inferenceReasoning" TEXT, "runtimeEngine" TEXT, "runtimeAdapterId" TEXT,
            "runtimeSessionId" TEXT, "runtimeSessionPath" TEXT,
            "draftingDisabled" BOOLEAN NOT NULL DEFAULT false,
            "draftAllowedRecipients" TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
            "notificationsEnabled" BOOLEAN NOT NULL DEFAULT true,
            "imageGenerationEnabled" BOOLEAN NOT NULL DEFAULT false,
            "hiddenFromSidebar" BOOLEAN NOT NULL DEFAULT false,
            "avatarPath" TEXT, "libraryTrashedAt" TIMESTAMPTZ,
            "enterpriseId" TEXT, "activeHandoverId" TEXT, "transferredAt" TIMESTAMPTZ,
            "memoryRevision" BIGINT NOT NULL DEFAULT 0,
            "pendingMemoryExchanges" JSONB NOT NULL DEFAULT '[]'::jsonb,
            "provisioningError" JSONB,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL,
            "archivedAt" TIMESTAMPTZ
        );
        CREATE TABLE "botseat_bot_identity_revision" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL, "ownershipEpoch" INT NOT NULL DEFAULT 1,
            content TEXT NOT NULL, source TEXT NOT NULL, "runId" UUID, "restoredFromId" UUID,
            "actorUserId" TEXT, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_memory_fact" (
            id UUID PRIMARY KEY, "writtenByBotId" UUID, "ownerUserId" TEXT,
            namespace TEXT NOT NULL, scope TEXT NOT NULL, tier TEXT NOT NULL DEFAULT 'note',
            "visibilityClass" TEXT NOT NULL DEFAULT 'personal_private',
            fact TEXT NOT NULL, "factHash" TEXT NOT NULL, "logicalId" TEXT NOT NULL DEFAULT '',
            "sourceOrdinal" INT NOT NULL DEFAULT 0, importance REAL NOT NULL DEFAULT 0.5,
            origin TEXT NOT NULL DEFAULT 'chat', "turnId" TEXT, "sourceOutcomeId" UUID,
            "ownershipEpoch" INT NOT NULL DEFAULT 1, "supersededAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_bot_memory_curation" (
            "botId" UUID PRIMARY KEY, enabled BOOLEAN NOT NULL DEFAULT false,
            time TEXT NOT NULL DEFAULT '03:00',
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_memory_review_lease" (
            "botId" UUID PRIMARY KEY, "ownerId" TEXT NOT NULL, "expiresAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_saved_skill" (
            id UUID PRIMARY KEY, "botId" UUID, slug TEXT NOT NULL, name TEXT NOT NULL,
            description TEXT NOT NULL, frontmatter JSONB NOT NULL DEFAULT '{}'::jsonb,
            body TEXT NOT NULL, "sourcePluginId" TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_plugin_private_skill" (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL, files JSONB NOT NULL DEFAULT '{}'::jsonb,
            "enabledBotIds" JSONB NOT NULL DEFAULT '[]'::jsonb,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_channel" (
            id UUID PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, description TEXT,
            "directKey" TEXT, "groupMode" TEXT NOT NULL DEFAULT 'relay', "avatarPath" TEXT,
            "workingDirectory" TEXT, "notificationsMuted" BOOLEAN NOT NULL DEFAULT false,
            "mutedThroughNotificationSequence" BIGINT NOT NULL DEFAULT 0,
            "hiddenFromSidebar" BOOLEAN NOT NULL DEFAULT false,
            "coordinatorBotId" UUID, "wakePolicy" TEXT, "coordinationMemory" TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL,
            "archivedAt" TIMESTAMPTZ
        );
        CREATE TABLE "botseat_channel_member" (
            "channelId" UUID NOT NULL, "botId" UUID NOT NULL, ordinal INT NOT NULL,
            "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_channel_message" (
            id UUID PRIMARY KEY, sequence BIGINT NOT NULL, "channelId" UUID NOT NULL,
            sender TEXT NOT NULL, "senderBotId" UUID, "sourceRunId" UUID,
            "upstreamItemId" TEXT, "clientId" TEXT, "clientIdScope" TEXT,
            content TEXT NOT NULL, metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
            "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_conversation" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL,
            continuity TEXT NOT NULL DEFAULT 'attached', "compactionEpoch" INT NOT NULL DEFAULT 0,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_message" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL, "conversationId" UUID NOT NULL,
            "runId" UUID, "clientId" TEXT, "upstreamItemId" TEXT,
            role TEXT NOT NULL, content TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'completed',
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_group_task" (
            id UUID PRIMARY KEY, "channelId" UUID NOT NULL, number INT NOT NULL,
            "parentId" UUID, title TEXT NOT NULL, "titleKey" TEXT NOT NULL,
            description TEXT, status TEXT NOT NULL DEFAULT 'open', revision INT NOT NULL DEFAULT 1,
            "creatorBotId" UUID, "assigneeBotId" UUID, note TEXT, evidence TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_context_session" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL, scope TEXT NOT NULL,
            "scopeId" TEXT NOT NULL, "runtimeSessionId" TEXT, "runtimeSessionPath" TEXT,
            "inferenceProvider" TEXT, "inferenceModel" TEXT, "compactionEpoch" INT NOT NULL DEFAULT 0,
            "lastArchiveId" TEXT, "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_context_compaction" (
            id TEXT PRIMARY KEY, "contextSessionId" UUID NOT NULL, sequence INT NOT NULL,
            reason TEXT NOT NULL, "prefixDigest" TEXT NOT NULL, "summaryDigest" TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'completed', "startedAt" TIMESTAMPTZ NOT NULL,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_context_prompt_snapshot" (
            "contextSessionId" UUID PRIMARY KEY, "profileEpoch" INT NOT NULL DEFAULT 1,
            "systemName" TEXT NOT NULL DEFAULT 'AlphaBot',
            "promptSections" JSONB NOT NULL DEFAULT '{}'::jsonb,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_agent_file_state" (
            path TEXT PRIMARY KEY, "botId" UUID, kind TEXT NOT NULL, digest TEXT,
            "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_subagent" (
            id UUID PRIMARY KEY, "parentBotId" UUID NOT NULL, "childBotId" UUID,
            "parentRunId" UUID NOT NULL, "requestRunId" UUID, "parentChannelId" UUID NOT NULL,
            "currentRunId" UUID, "launchCallId" TEXT NOT NULL, "subagentType" TEXT NOT NULL,
            model TEXT, description TEXT NOT NULL, prompt TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'running', result TEXT, error JSONB,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_subagent_attempt" (
            id UUID PRIMARY KEY, "subagentId" UUID NOT NULL, "parentRunId" UUID NOT NULL,
            "parentChannelId" UUID NOT NULL, "parentToolCallId" TEXT NOT NULL,
            description TEXT NOT NULL, prompt TEXT NOT NULL, status TEXT NOT NULL,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_inbox_event" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL, "conversationId" UUID NOT NULL,
            "runId" UUID NOT NULL, "idempotencyKey" TEXT NOT NULL, type TEXT NOT NULL,
            payload JSONB NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
            priority INT NOT NULL DEFAULT 0, attempts INT NOT NULL DEFAULT 0,
            "availableAt" TIMESTAMPTZ NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome" (
            id UUID PRIMARY KEY, "ownerId" TEXT, "ownerUserId" TEXT, "enterpriseId" TEXT,
            kind TEXT NOT NULL DEFAULT 'standard', status TEXT NOT NULL DEFAULT 'running',
            urgency TEXT NOT NULL DEFAULT 'normal', executor TEXT NOT NULL DEFAULT 'bot',
            "botId" UUID, "channelId" UUID, title TEXT NOT NULL, description TEXT,
            revision INT NOT NULL DEFAULT 1, "dueAt" TIMESTAMPTZ, "acceptedAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL,
            "archivedAt" TIMESTAMPTZ
        );
        CREATE TABLE "botseat_outcome_brief" (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, "sourceHash" TEXT NOT NULL,
            brief JSONB NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_activity_digest" (
            "itemId" TEXT PRIMARY KEY, "sourceHash" TEXT NOT NULL, title TEXT NOT NULL,
            brief TEXT NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome_contract_revision" (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, revision INT NOT NULL,
            status TEXT NOT NULL DEFAULT 'approved', goal JSONB NOT NULL,
            boundaries JSONB NOT NULL DEFAULT '[]'::jsonb, "executionBotId" UUID NOT NULL,
            "contentHash" TEXT NOT NULL, "createdBy" TEXT NOT NULL,
            "approvedBy" TEXT, "approvedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome_acceptance_criterion" (
            id UUID PRIMARY KEY, "contractRevisionId" UUID NOT NULL, ordinal INT NOT NULL,
            statement TEXT NOT NULL, required BOOLEAN NOT NULL DEFAULT true,
            "verificationMethod" TEXT NOT NULL DEFAULT 'deterministic_check',
            "evidenceRequired" BOOLEAN NOT NULL DEFAULT true, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome_work_item" (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, "contractRevisionId" UUID NOT NULL,
            ordinal INT NOT NULL, "planKey" TEXT, "botId" UUID NOT NULL,
            "executorType" TEXT NOT NULL DEFAULT 'agent', kind TEXT NOT NULL DEFAULT 'deliverable',
            title TEXT NOT NULL, instructions TEXT, status TEXT NOT NULL DEFAULT 'completed',
            "statusReason" TEXT, progress JSONB, "retryCount" INT NOT NULL DEFAULT 0,
            "dependsOn" JSONB NOT NULL DEFAULT '[]'::jsonb,
            "requiredIsolationRank" INT NOT NULL DEFAULT 0, "targetComputerId" UUID,
            "desktopRequired" BOOLEAN NOT NULL DEFAULT false, "workingDirectory" TEXT,
            "scheduledAt" TIMESTAMPTZ, "startedAt" TIMESTAMPTZ, "completedAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome_evidence" (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, "contractRevisionId" UUID NOT NULL,
            "criterionId" UUID, "workItemId" UUID, "outputId" UUID, "runId" UUID,
            "sourceType" TEXT NOT NULL, "sourceRef" TEXT NOT NULL,
            "contentSummary" TEXT, "contentHash" TEXT, credibility TEXT NOT NULL,
            "capturedBy" TEXT NOT NULL, "capturedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_outcome_decision" (
            id UUID PRIMARY KEY, "outcomeId" UUID NOT NULL, "contractRevisionId" UUID NOT NULL,
            "runId" UUID, "workItemId" UUID, "idempotencyKey" TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'resolved', "reasonCode" TEXT NOT NULL,
            "completedSummary" TEXT NOT NULL, "problemSummary" TEXT NOT NULL,
            "nextStepSummary" TEXT NOT NULL, recommendation TEXT, options JSONB NOT NULL,
            "resolvedOption" TEXT, "customText" TEXT, "resolvedBy" TEXT,
            "resolvedAt" TIMESTAMPTZ, "expiresAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_library_entry" (
            id UUID PRIMARY KEY, "ownerId" TEXT, kind TEXT NOT NULL, "sourceKind" TEXT NOT NULL,
            origin TEXT NOT NULL, "dedupeKey" TEXT NOT NULL, title TEXT NOT NULL,
            "searchSnippet" TEXT, "assetRef" JSONB, "fileName" TEXT, "mimeType" TEXT,
            "pinnedAt" TIMESTAMPTZ, "lastOpenedAt" TIMESTAMPTZ,
            "systemTags" TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
            tags TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
            "trashedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_library_outcome_link" (
            id UUID PRIMARY KEY, "entryId" UUID NOT NULL, "outcomeId" UUID NOT NULL,
            relation TEXT NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_routine" (
            id UUID PRIMARY KEY, "botId" UUID, "channelId" UUID, "executorBotId" UUID,
            slug TEXT NOT NULL, name TEXT NOT NULL, prompt TEXT NOT NULL,
            "scheduleText" TEXT NOT NULL, "scheduleKind" TEXT NOT NULL, "cronExpression" TEXT,
            "intervalSeconds" INT, "timezoneMode" TEXT NOT NULL DEFAULT 'user',
            timezone TEXT NOT NULL, trigger JSONB NOT NULL DEFAULT '{}'::jsonb,
            "requiredIsolationRank" INT NOT NULL DEFAULT 0, "targetComputerId" UUID,
            "desktopRequired" BOOLEAN NOT NULL DEFAULT false, enabled BOOLEAN NOT NULL DEFAULT true,
            revision INT NOT NULL DEFAULT 1, "nextRunAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_automation_webhook" (
            id UUID PRIMARY KEY, source TEXT NOT NULL, "ownerKind" TEXT NOT NULL,
            "ownerId" TEXT NOT NULL, "externalAppKey" TEXT, "routineId" UUID,
            "signingSecret" TEXT NOT NULL, "apiToken" TEXT, "callbackUrl" TEXT NOT NULL,
            "remoteId" TEXT, status TEXT NOT NULL DEFAULT 'active',
            "lastTriggeredAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_calendar_sync_account" (
            id UUID PRIMARY KEY, "userId" TEXT, name TEXT NOT NULL, username TEXT NOT NULL,
            "secretHash" TEXT NOT NULL, kinds TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
            "includeTasks" BOOLEAN NOT NULL DEFAULT true, writable BOOLEAN NOT NULL DEFAULT true,
            "includeLinks" BOOLEAN NOT NULL DEFAULT true, "revokedAt" TIMESTAMPTZ,
            "lastUsedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_calendar_sync_resource" (
            id UUID PRIMARY KEY, "accountId" UUID NOT NULL, "itemId" TEXT NOT NULL,
            "clientUid" TEXT, "clientExtras" JSONB NOT NULL DEFAULT '{}'::jsonb,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_plugin_installation" (
            id UUID PRIMARY KEY, "pluginKey" TEXT NOT NULL, version TEXT NOT NULL,
            name TEXT NOT NULL, publisher TEXT NOT NULL, "sourceId" UUID,
            status TEXT NOT NULL DEFAULT 'installed', manifest JSONB NOT NULL,
            "sourceDigest" TEXT, "installedAt" TIMESTAMPTZ NOT NULL,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_plugin_connection" (
            id UUID PRIMARY KEY, "installationId" UUID NOT NULL, "connectorKey" TEXT NOT NULL,
            name TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'ready',
            configuration JSONB NOT NULL DEFAULT '{}'::jsonb,
            credentials JSONB NOT NULL DEFAULT '{}'::jsonb,
            "deviceLinkState" JSONB, "statusMessage" TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_external_messaging_binding" (
            id UUID PRIMARY KEY, "connectionId" UUID NOT NULL, "botId" UUID NOT NULL,
            enabled BOOLEAN NOT NULL DEFAULT true, "inboundCursor" TEXT,
            "leaseOwner" TEXT, "leaseExpiresAt" TIMESTAMPTZ,
            "replyWindowHours" INT NOT NULL DEFAULT 24, "inboundPolicy" TEXT,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_bot_connector_state" (
            "botId" UUID NOT NULL, platform TEXT NOT NULL, connected BOOLEAN NOT NULL,
            "disconnectedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_bitwarden_read_approval" (
            id UUID PRIMARY KEY, "botId" UUID NOT NULL, "channelId" UUID NOT NULL,
            "sourceRunId" UUID NOT NULL, "connectionId" UUID, "instanceName" TEXT,
            "widgetMessageId" UUID, "itemId" TEXT, title TEXT NOT NULL, hostname TEXT NOT NULL,
            status TEXT NOT NULL, "leaseTokenHash" TEXT, "expiresAt" TIMESTAMPTZ NOT NULL,
            "approvedAt" TIMESTAMPTZ, "consumedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_process_secret" (
            "ownerKey" TEXT NOT NULL, name TEXT NOT NULL, "botId" UUID,
            protected BOOLEAN NOT NULL DEFAULT false, value TEXT NOT NULL,
            "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_computer" (
            id UUID PRIMARY KEY, "ownerUserId" TEXT, "enterpriseId" TEXT,
            name TEXT NOT NULL DEFAULT 'Primary Box', status TEXT NOT NULL DEFAULT 'starting',
            "isolationTier" TEXT NOT NULL DEFAULT 'standard', "isolationRank" INT NOT NULL DEFAULT 1,
            "endpointUrl" TEXT, "controlTokenEpoch" INT NOT NULL DEFAULT 2,
            "imageRef" TEXT, "lastSeenAt" TIMESTAMPTZ,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_enterprise_delegation" (
            id UUID PRIMARY KEY, "hubDelegationId" TEXT NOT NULL, direction TEXT NOT NULL,
            "idempotencyKey" TEXT NOT NULL, "enterpriseId" TEXT NOT NULL,
            "outcomeId" UUID, "workItemId" UUID, "contractRevisionId" UUID,
            "originInitiatorUserId" TEXT NOT NULL, "originOutcomeRef" TEXT NOT NULL,
            "originScopeCeiling" JSONB NOT NULL DEFAULT '{}'::jsonb, "parentDelegationId" UUID,
            "senderUserId" TEXT NOT NULL, "assigneeUserId" TEXT NOT NULL,
            "costCenterOrProject" TEXT NOT NULL, purpose TEXT NOT NULL,
            scope JSONB NOT NULL DEFAULT '{}'::jsonb, "expectedDeliverable" TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'in_progress', "acceptanceLockVersion" INT NOT NULL DEFAULT 1,
            "createdAt" TIMESTAMPTZ NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL
        );
        CREATE TABLE "botseat_event" (
            sequence BIGINT PRIMARY KEY, topic TEXT NOT NULL, "entityId" TEXT,
            payload JSONB NOT NULL, "createdAt" TIMESTAMPTZ NOT NULL
        );
    "#;
    sqlx::raw_sql(legacy_ddl).execute(&src_pool).await.unwrap();

    // Prepare assets, workspace, and encrypted secrets
    let tmp = tempdir().unwrap();
    let src_asset_root = tmp.path().join("src_assets");
    let src_workspace = tmp.path().join("src_workspace");
    let archive_v1_dir = tmp.path().join("archive_v1");
    let archive_v2_dir = tmp.path().join("archive_v2");
    let dst_asset_same = tmp.path().join("dst_assets_same");
    let dst_asset_reenc = tmp.path().join("dst_assets_reenc");
    let dst_asset_v2 = tmp.path().join("dst_assets_v2");

    std::fs::create_dir_all(&src_asset_root).unwrap();
    std::fs::create_dir_all(src_workspace.join("slides")).unwrap();
    let asset1_bytes = b"BotSeat Q4 Delivery Spec PDF Binary Content";
    let asset1_sha = sha256_hex(asset1_bytes);
    let asset2_bytes = b"Connector transferred invoice payload";
    let asset2_sha = sha256_hex(asset2_bytes);
    std::fs::write(src_asset_root.join(&asset1_sha), asset1_bytes).unwrap();
    std::fs::write(src_asset_root.join(&asset2_sha), asset2_bytes).unwrap();
    std::fs::write(src_workspace.join("README.md"), b"# Project Workspace\n").unwrap();
    std::fs::write(src_workspace.join("slides/deck.txt"), b"Slide 1").unwrap();

    let now = Utc::now();
    let settings_ts = now - ChronoDuration::hours(2);
    let user_id = "ent_member_legacy_001";
    let bot1_id = new_uuid_v7();
    let bot2_id = new_uuid_v7();
    let channel_id = new_uuid_v7();
    let gt_lvl1 = new_uuid_v7();
    let gt_lvl2 = new_uuid_v7();
    let gt_lvl3 = new_uuid_v7();
    let conv_id = new_uuid_v7();
    let ctx_sess_id = new_uuid_v7();
    let run_id = new_uuid_v7();
    let subagent_id = new_uuid_v7();
    let outcome_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    let crit_id = new_uuid_v7();
    let wi_id = new_uuid_v7();
    let lib_entry_id = new_uuid_v7();
    let routine_id = new_uuid_v7();
    let webhook_id = new_uuid_v7();
    let cal_acc_id = new_uuid_v7();
    let plugin_inst_id = new_uuid_v7();
    let plugin_conn_id = new_uuid_v7();
    let binding_id = new_uuid_v7();
    let computer_id = new_uuid_v7();

    // User + Account (real better-auth pattern: password stored on botseat_account!) + Verification + Session
    sqlx::query(r#"INSERT INTO "botseat_user" VALUES ($1, 'Alice', 'alice@example.com', 'alice', 'Alice', true, NULL, $2, $2)"#)
        .bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_account" VALUES ('acc-1', 'local', $1, 'credential', $1, $2, $3, $3)"#)
        .bind(user_id).bind(GOLDEN_SCRYPT_HASH).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_verification" VALUES ('ver-1', 'alice@example.com', 'otp-123', $1)"#)
        .bind(now + ChronoDuration::hours(1)).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_session" VALUES ('old-sess-1', $1, 'old-token', $2)"#)
        .bind(user_id)
        .bind(now + ChronoDuration::hours(24))
        .execute(&src_pool)
        .await
        .unwrap();

    // Settings tables + multi-row collections + plugin notification subscription
    sqlx::query(r#"INSERT INTO "botseat_image_generation_settings" VALUES ('default', 'openai', 'gpt-image-1', 20, 7, $1)"#)
        .bind(settings_ts).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_task_settings" VALUES ('default', '{"staleThresholdMinutes":45}'::jsonb, 3, $1)"#)
        .bind(settings_ts).execute(&src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_web_tool_provider" VALUES ('web_search', 'brave', NULL, 'ok', $1)"#,
    )
    .bind(settings_ts)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_messages_allowed_recipient" VALUES ('mac-1', 'alice@corp.example', 'Alice', $1)"#)
        .bind(settings_ts).execute(&src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_notification_preferences" VALUES ('default', true, 4, $1)"#,
    )
    .bind(settings_ts)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_plugin_notification_subscription" VALUES ($1, $2, true, ARRAY['message'], 'every_message', $3, $3)"#)
        .bind(new_uuid_v7()).bind(plugin_conn_id).bind(now).execute(&src_pool).await.unwrap();

    // Bots with FULL 47-column semantics (inference/drafting/preferences folding + transient columns dropped!)
    sqlx::query(
        r#"INSERT INTO "botseat_bot" (
            id, "ownerUserId", name, title, instructions, status, "onboardingStatus", "onboardingVersion",
            "onboardingCompletedAt", "spaceType", "enterpriseLifecycleStatus", "frozenReason", "ownershipEpoch",
            "environmentMode", "assignedComputerId", "requiredIsolationRank", "requiredIsolationTier",
            "directoryScope", "defaultDirectory", "inferenceProvider", "inferenceModel", "inferenceReasoning",
            "runtimeEngine", "runtimeSessionId", "draftingDisabled", "draftAllowedRecipients",
            "notificationsEnabled", "imageGenerationEnabled", "hiddenFromSidebar", "avatarPath",
            "enterpriseId", "memoryRevision", "pendingMemoryExchanges", "provisioningError",
            "createdAt", "updatedAt"
        ) VALUES (
            $1, $2, 'AlphaBot', 'Assistant', 'Ship reliable PG17 schemas', 'active', 'completed', 2,
            $3, 'enterprise', 'frozen', 'leave_of_absence', 2,
            'dedicated', $4, 2, 'strict',
            'workspace_only', '/workspace/alpha', 'openai', 'gpt-5', 'high',
            'pi', 'sess-pi-99', true, ARRAY['boss@corp.example'],
            false, true, true, '/avatars/alpha.png',
            'ent-42', 12, '[{"transient":"drop_me"}]'::jsonb, '{"err":"drop_me"}'::jsonb,
            $3, $3
        )"#,
    )
    .bind(bot1_id)
    .bind(user_id)
    .bind(now)
    .bind(computer_id)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot" (
            id, "ownerUserId", name, instructions, status, "onboardingStatus", "spaceType",
            "enterpriseLifecycleStatus", "defaultDirectory", "notificationsEnabled", "createdAt", "updatedAt"
        ) VALUES ($1, $2, 'BetaBot', 'Assist daily notes', 'active', 'completed', 'personal', 'active', '/workspace/beta', true, $3, $3)"#,
    )
    .bind(bot2_id)
    .bind(user_id)
    .bind(now)
    .execute(&src_pool)
    .await
    .unwrap();

    sqlx::query(r#"INSERT INTO "botseat_bot_identity_revision" VALUES ($1, $2, 1, 'v1-identity-manifest', 'manual', NULL, NULL, $3, $4)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_memory_fact" VALUES ($1, $2, $3, 'agent:core', 'agent', 'profile', 'business_approved', 'Approved business KPI fact', 'fh-biz-1', 'lid-biz-1', 1, 0.9, 'chat', NULL, NULL, 1, NULL, $4, $4)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_memory_fact" VALUES ($1, $2, $3, 'agent:private', 'agent', 'note', 'personal_private', 'Private preference fact', 'fh-priv-2', 'lid-priv-2', 2, 0.7, 'chat', NULL, NULL, 1, NULL, $4, $4)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_bot_memory_curation" VALUES ($1, true, '03:00', $2, $2)"#)
        .bind(bot1_id)
        .bind(now)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_memory_review_lease" VALUES ($1, 'curator-worker-1', $2)"#)
        .bind(bot1_id)
        .bind(now + ChronoDuration::minutes(10))
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_plugin_private_skill" VALUES ('priv-skill-1', 'Feishu Helper', 'Internal helper', '# body', '{}'::jsonb, $1, $2, $2)"#)
        .bind(json!([bot1_id.to_string()])).bind(now).execute(&src_pool).await.unwrap();

    // Channel + ChannelMember + ChannelMessage + Conversation + Message
    sqlx::query(r#"INSERT INTO "botseat_channel" VALUES ($1, 'group', 'Delivery Squad', NULL, NULL, 'relay', NULL, NULL, false, 0, false, $2, 'mention', NULL, $3, $3, NULL)"#)
        .bind(channel_id).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_channel_member" VALUES ($1, $2, 0, $3), ($1, $4, 1, $3)"#)
        .bind(channel_id)
        .bind(bot1_id)
        .bind(now)
        .bind(bot2_id)
        .execute(&src_pool)
        .await
        .unwrap();
    for (seq, text) in [
        (10i64, "First message"),
        (11, "Second reply"),
        (12, "Third summary"),
    ] {
        sqlx::query(r#"INSERT INTO "botseat_channel_message" VALUES ($1, $2, $3, 'user', NULL, NULL, NULL, NULL, NULL, $4, '{}'::jsonb, $5)"#)
            .bind(new_uuid_v7()).bind(seq).bind(channel_id).bind(text).bind(now).execute(&src_pool).await.unwrap();
    }
    sqlx::query(r#"INSERT INTO "botseat_conversation" VALUES ($1, $2, 'attached', 1, $3, $3)"#)
        .bind(conv_id)
        .bind(bot1_id)
        .bind(now)
        .execute(&src_pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_message" VALUES ($1, $2, $3, NULL, NULL, NULL, 'assistant', 'Legacy standalone message', 'completed', $4, $4)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(conv_id).bind(now).execute(&src_pool).await.unwrap();

    // 3-level nested GroupTask inserted in deliberately scrambled child-before-parent order!
    sqlx::query(r#"INSERT INTO "botseat_group_task" VALUES ($1, $2, 3, $3, 'Level 3 Leaf', 'l3', NULL, 'open', 1, $4, $4, NULL, 'leaf-proof', $5, $5)"#)
        .bind(gt_lvl3).bind(channel_id).bind(gt_lvl2).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_group_task" VALUES ($1, $2, 2, $3, 'Level 2 Mid', 'l2', NULL, 'in_progress', 1, $4, $4, NULL, NULL, $5, $5)"#)
        .bind(gt_lvl2).bind(channel_id).bind(gt_lvl1).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_group_task" VALUES ($1, $2, 1, NULL, 'Level 1 Root', 'l1', NULL, 'in_progress', 1, $3, $3, NULL, NULL, $4, $4)"#)
        .bind(gt_lvl1).bind(channel_id).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();

    // ContextSession + ContextCompaction + ContextPromptSnapshot + AgentFileState
    sqlx::query(r#"INSERT INTO "botseat_context_session" VALUES ($1, $2, 'channel', $3, 'rt-sess-1', NULL, 'openai', 'gpt-5', 1, NULL, $4, $4)"#)
        .bind(ctx_sess_id).bind(bot1_id).bind(channel_id.to_string()).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_context_compaction" VALUES ('cmp-1', $1, 1, 'token_limit', 'pref-1', 'sum-1', 'completed', $2, $2, $2)"#)
        .bind(ctx_sess_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_context_prompt_snapshot" VALUES ($1, 2, 'AlphaBot', '{"base":"v1"}'::jsonb, $2, $2)"#)
        .bind(ctx_sess_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_agent_file_state" VALUES ('/workspace/README.md', $1, 'markdown', 'sha256-readme', $2, $2)"#)
        .bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();

    // Subagent + SubagentAttempt + InboxEvent
    sqlx::query(r#"INSERT INTO "botseat_subagent" VALUES ($1, $2, NULL, $3, NULL, $4, NULL, 'call-sub-1', 'research', NULL, 'Research', 'Find schema gaps', 'running', 'done text', NULL, $5, $5)"#)
        .bind(subagent_id).bind(bot1_id).bind(run_id).bind(channel_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_subagent_attempt" VALUES ($1, $2, $3, $4, 'tc-1', 'Attempt 1', 'Run check', 'completed', $5, $5)"#)
        .bind(new_uuid_v7()).bind(subagent_id).bind(run_id).bind(channel_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_inbox_event" VALUES ($1, $2, $3, $4, 'inbox-key-1', 'outcome.resume', '{"kind":"resume"}'::jsonb, 'pending', 1, 0, $5, $5, $5)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(conv_id).bind(run_id).bind(now).execute(&src_pool).await.unwrap();

    // Outcome + OutcomeBrief + ActivityDigest + Contract + Criteria + WorkItem + Evidence + Decision
    sqlx::query(r#"INSERT INTO "botseat_outcome" VALUES ($1, $2, $2, 'ent-42', 'standard', 'running', 'high', 'bot', $3, $4, 'Ship Rust Rewrite', 'Core PG17 migration', 2, NULL, NULL, $5, $5, NULL)"#)
        .bind(outcome_id).bind(user_id).bind(bot1_id).bind(channel_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_brief" VALUES ($1, $2, 'bh-1', '{"headline":"All 83 tables ready"}'::jsonb, $3)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_activity_digest" VALUES ($1, 'dh-1', 'Digest', 'Zero blockers remaining', $2)"#)
        .bind(outcome_id.to_string()).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_contract_revision" VALUES ($1, $2, 1, 'approved', '["Deliver 83-table schema"]'::jsonb, '[]'::jsonb, $3, 'ch-1', $4, $4, $5, $5)"#)
        .bind(rev_id).bind(outcome_id).bind(bot1_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_acceptance_criterion" VALUES ($1, $2, 1, 'All 83 tables pass', true, 'deterministic_check', true, $3)"#)
        .bind(crit_id).bind(rev_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_work_item" VALUES ($1, $2, $3, 1, 'task-schema', $4, 'agent', 'deliverable', 'Write SQL', NULL, 'completed', NULL, '{"percent":100}'::jsonb, 0, '[]'::jsonb, 0, NULL, false, NULL, NULL, $5, $5, $5, $5)"#)
        .bind(wi_id).bind(outcome_id).bind(rev_id).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_evidence" VALUES ($1, $2, $3, $4, $5, NULL, NULL, 'test_run', 'scripts/test-db.sh', '83 tables verified', 'ev-hash-83', 'deterministic_check', $6, $7)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(rev_id).bind(crit_id).bind(wi_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_decision" VALUES ($1, $2, $3, NULL, $4, 'dec-key-1', 'resolved', 'scope_clarify', 'Done', 'Need choice', 'Proceed', 'opt-a', '[{"optionId":"opt-a","label":"Proceed"}]'::jsonb, 'opt-a', NULL, $5, $6, NULL, $6)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(rev_id).bind(wi_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();

    // LibraryEntry (with real assetRef JSONB!) + LibraryOutcomeLink
    let asset1_ref = json!({
        "sha256": asset1_sha,
        "byteSize": asset1_bytes.len() as i64,
        "mimeType": "application/pdf",
        "originalName": "q4-spec.pdf",
        "storagePath": asset1_sha,
    });
    sqlx::query(r#"INSERT INTO "botseat_library_entry" VALUES ($1, $2, 'file', 'outcome_attachment', 'user', 'lib-dedupe-1', 'Q4 Spec', 'delivery spec', $3, 'q4-spec.pdf', 'application/pdf', $4, $4, ARRAY['pdf'], ARRAY['q4'], NULL, $4, $4)"#)
        .bind(lib_entry_id).bind(user_id).bind(&asset1_ref).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_library_outcome_link" VALUES ($1, $2, $3, 'deliverable', $4)"#,
    )
    .bind(new_uuid_v7())
    .bind(lib_entry_id)
    .bind(outcome_id)
    .bind(now)
    .execute(&src_pool)
    .await
    .unwrap();

    // Routine + AutomationWebhook (plaintext signingSecret -> encrypted into secret_enc!) + CalendarSync
    sqlx::query(r#"INSERT INTO "botseat_routine" VALUES ($1, $2, $3, $2, 'daily-digest', 'Daily Digest', 'Summarize progress', 'every day 9am', 'cron', '0 9 * * *', NULL, 'user', 'Asia/Shanghai', '{}'::jsonb, 0, NULL, false, true, 1, NULL, $4, $4)"#)
        .bind(routine_id).bind(bot1_id).bind(channel_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_automation_webhook" VALUES ($1, 'generic', 'user', $2, 'Deploy Hook', $3, 'whsec-automation-secret-5', 'api-tok-1', 'https://hooks.example/cb', 'rem-1', 'active', NULL, $4, $4)"#)
        .bind(webhook_id).bind(user_id).bind(routine_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_calendar_sync_account" VALUES ($1, $2, 'Mac Calendar', 'cal_alice', 'cal-sec-hash', ARRAY['routine'], true, true, true, NULL, NULL, $3)"#)
        .bind(cal_acc_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_calendar_sync_resource" VALUES ($1, $2, '/caldav/alice/work.ics', 'uid-1', '{}'::jsonb, $3)"#)
        .bind(new_uuid_v7()).bind(cal_acc_id).bind(now).execute(&src_pool).await.unwrap();

    // Plugins + ConnectorFileTransfer (with asset2) + ExternalMessagingBinding + BotConnectorState + Approvals + ProcessSecret + Computer + Delegation + Events
    sqlx::query(r#"INSERT INTO "botseat_plugin_installation" VALUES ($1, 'bitwarden', '1.2.0', 'Bitwarden', 'BotSeat', NULL, 'installed', '{"name":"bitwarden"}'::jsonb, 'sha-bw', $2, $2)"#)
        .bind(plugin_inst_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_plugin_connection" VALUES ($1, $2, 'feishu', 'Work Vault', 'ready', '{}'::jsonb, '{"oauth":"plugin-oauth-token-2"}'::jsonb, NULL, NULL, $3, $3)"#)
        .bind(plugin_conn_id).bind(plugin_inst_id).bind(now).execute(&src_pool).await.unwrap();
    let transfer_result = json!({
        "sha256": asset2_sha,
        "byteSize": asset2_bytes.len() as i64,
        "mimeType": "text/plain",
        "originalName": "invoice.txt",
        "storagePath": asset2_sha,
    });
    sqlx::query(r#"INSERT INTO "botseat_connector_file_transfer" VALUES ('cft-1', $1, $2, $3, 'upload', 'fp-1', 'completed', $4, $5, $5)"#)
        .bind(run_id).bind(bot1_id).bind(plugin_conn_id).bind(&transfer_result).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_external_messaging_binding" VALUES ($1, $2, $3, true, 'cursor-feishu-88', NULL, NULL, 24, 'allow_all', $4, $4)"#)
        .bind(binding_id).bind(plugin_conn_id).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot_connector_state" VALUES ($1, 'feishu', true, NULL, $2, $2)"#,
    )
    .bind(bot1_id)
    .bind(now)
    .execute(&src_pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_bitwarden_read_approval" VALUES ($1, $2, $3, $4, $5, 'Work', NULL, 'item-1', 'DB Cred', 'db.internal', 'approved', 'lease-digest', $6, $6, NULL, $6)"#)
        .bind(new_uuid_v7()).bind(bot1_id).bind(channel_id).bind(run_id).bind(plugin_conn_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_process_secret" VALUES ($1, 'DEPLOY_TOKEN', $2, true, 'PROC_ENV_SECRET_3', $3)"#)
        .bind(user_id).bind(bot1_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_computer" VALUES ($1, $2, 'ent-42', 'Primary Box', 'starting', 'strict', 1, 'http://computer:8790', 2, 'botseat/computer:latest', $3, $3, $3)"#)
        .bind(computer_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_enterprise_delegation" VALUES ($1, 'hub-del-77', 'outbound', 'idemp-del-77', 'ent-42', $2, $3, $4, $5, 'out-ref-1', '{}'::jsonb, NULL, $5, 'ent_member_bob', 'cc-1', 'Review', '{}'::jsonb, 'Report', 'in_progress', 1, $6, $6)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(wi_id).bind(rev_id).bind(user_id).bind(now).execute(&src_pool).await.unwrap();
    for seq in 1i64..=3 {
        sqlx::query(
            r#"INSERT INTO "botseat_event" VALUES ($1, 'goal.updated', $2, '{"v":1}'::jsonb, $3)"#,
        )
        .bind(seq)
        .bind(outcome_id.to_string())
        .bind(now)
        .execute(&src_pool)
        .await
        .unwrap();
    }

    // Materialize the remaining real `botseat_*` tables so ALL 119 real legacy tables exist in PG17!
    seed_remaining_real_legacy_tables_to_119(
        &src_pool,
        user_id,
        bot1_id,
        channel_id,
        gt_lvl1,
        conv_id,
        run_id,
        outcome_id,
        rev_id,
        crit_id,
        wi_id,
        routine_id,
        plugin_conn_id,
        &asset1_ref,
        now,
        settings_ts,
    )
    .await;

    let all_119_pg_tables: Vec<String> = ALL_119_LEGACY_MODEL_TABLES
        .iter()
        .map(|(_, tbl)| (*tbl).to_owned())
        .collect();
    let present_legacy_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_tables WHERE schemaname = 'public' AND tablename = ANY($1)",
    )
    .bind(&all_119_pg_tables)
    .fetch_one(&src_pool)
    .await
    .unwrap();
    assert_eq!(
        present_legacy_count, 119,
        "Legacy source fixture must materialize ALL 119 real botseat_* tables"
    );

    // P2 check: exporting a DB with non-empty assets and `asset_root: None` MUST fail closed!
    let missing_root_err = PortableArchive::export_from_legacy_v1(
        &src_pool,
        &tmp.path().join("archive_missing_root"),
        &ExportOptions {
            auth_secret: source_secret.clone(),
            control_token: None,
            asset_root: None,
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: None,
            companion_volumes: vec![],
        },
    )
    .await
    .unwrap_err();
    match missing_root_err {
        DbError::Archive { code, .. } => assert_eq!(code, "missing_asset_root"),
        other => panic!("expected missing_asset_root, got {other:?}"),
    }

    let companion_volumes = vec![
        CompanionVolume {
            name: "agent_credentials".to_owned(),
            container_path: "/home/box/.pi/agent/{auth.json,models.json}".to_owned(),
            layer: 2,
            sha256: Some(sha256_hex(b"auth-json-sample")),
        },
        CompanionVolume {
            name: "browser_profiles".to_owned(),
            container_path: "browser-profiles/".to_owned(),
            layer: 2,
            sha256: None,
        },
    ];

    let exported = PortableArchive::export_from_legacy_v1(
        &src_pool,
        &archive_v1_dir,
        &ExportOptions {
            auth_secret: source_secret.clone(),
            control_token: None,
            asset_root: Some(src_asset_root.clone()),
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: Some(src_workspace.clone()),
            companion_volumes: companion_volumes.clone(),
        },
    )
    .await
    .expect("export Portable Archive v1 from real botseat_* legacy DB");

    assert_eq!(exported.manifest.schema_version, 1);
    assert_eq!(exported.manifest.assets.len(), 2); // LibraryEntry.assetRef + ConnectorFileTransfer
    assert_eq!(exported.manifest.companion_volumes, companion_volumes);
    assert!(
        verify_workspace_digest(&exported.manifest, &src_workspace)
            .await
            .unwrap()
    );
    let alt_ws = tmp.path().join("alt_workspace");
    copy_dir_recursive(&src_workspace, &alt_ws);
    std::fs::write(alt_ws.join("README.md"), b"# Tampered\n").unwrap();
    assert!(
        !verify_workspace_digest(&exported.manifest, &alt_ws)
            .await
            .unwrap()
    );

    // -------------------------------------------------------------------------
    // Same-key import + ROW CONSERVATION + FIELD-BY-FIELD PARITY
    // -------------------------------------------------------------------------
    let (_same_url, same_pool) = create_isolated_db("import_same").await;
    run_migrations(&same_pool).await.unwrap();

    let same_summary = PortableArchive::import_into(
        &same_pool,
        &archive_v1_dir,
        &ImportOptions {
            target_auth_secret: source_secret.clone(),
            source_auth_secret: None,
            asset_root: dst_asset_same.clone(),
        },
    )
    .await
    .expect("same-key import");

    assert_eq!(same_summary.assets_imported, 2);
    assert_eq!(same_summary.reencrypted_fields, 0);
    assert_eq!(same_summary.max_event_sequence, 3);
    assert_eq!(
        std::fs::read(dst_asset_same.join(&asset1_sha[0..2]).join(&asset1_sha)).unwrap(),
        asset1_bytes
    );
    assert_eq!(
        std::fs::read(dst_asset_same.join(&asset2_sha[0..2]).join(&asset2_sha)).unwrap(),
        asset2_bytes
    );

    // Row conservation checks across key target tables
    for (tbl, expected) in [
        ("users", 1i64),
        ("sessions", 0), // explicitly invalidated on legacy v1 migration
        ("bots", 2),
        ("bot_identity_revisions", 1),
        ("bot_todo_items", 1),
        ("memory_facts", 2),
        ("memory_revisions", 1),
        ("memory_curations", 1),
        ("saved_skills", 1),
        ("channels", 2), // 1 group channel + 1 auto-created bot_dm for legacy botseat_message
        ("channel_members", 3), // 2 group members + 1 bot_dm member
        ("channel_messages", 4), // 3 group ChannelMessage + 1 bot_dm legacy Message
        ("group_tasks", 3),
        ("group_task_requests", 1),
        ("context_sessions", 2), // 1 ContextSession + 1 Conversation
        ("runs", 1),
        ("run_items", 1),
        ("bot_run_leases", 1),
        ("subagents", 1),
        ("events", 3),
        ("job_queue", 1), // 1 pending InboxEvent
        ("outcomes", 1),
        ("outcome_threads", 1),
        ("outcome_thread_turns", 1),
        ("outcome_contract_revisions", 1),
        ("outcome_criteria", 1),
        ("outcome_work_items", 1),
        ("outcome_outputs", 1),
        ("outcome_evidence", 1),
        ("outcome_reviews", 1),
        ("outcome_decisions", 1),
        ("library_entries", 1),
        ("routines", 1),
        ("routine_revisions", 1),
        ("routine_executions", 1),
        ("automation_webhooks", 1),
        ("calendar_sync_accounts", 1),
        ("search_documents", 1),
        ("plugin_installations", 1),
        ("plugin_connections", 1),
        ("external_messaging_bindings", 1),
        ("external_channel_mappings", 1),
        ("external_outbound_deliveries", 1),
        ("approval_requests", 1),
        ("process_secrets", 1),
        ("voice_sessions", 1),
        ("voice_turns", 1),
        ("computers", 1),
        ("host_machines", 1),
        ("host_machine_grants", 1),
        ("enterprise_delegations", 1),
        ("enterprise_collab_events", 1),
        ("enterprise_assets", 1),
        ("assets", 2),
    ] {
        let actual: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM public.{tbl}"))
            .fetch_one(&same_pool)
            .await
            .unwrap();
        assert_eq!(
            actual, expected,
            "row conservation mismatch on table '{tbl}'"
        );
    }

    // Bots 47-col -> 27 physical + JSONB folding parity (and transient columns excluded!)
    let bot_repo = BotRepo::new(same_pool.clone());
    let imported_bots = bot_repo.list_bots_by_owner(user_id).await.unwrap();
    let alpha = imported_bots.iter().find(|b| b.id == bot1_id).unwrap();
    assert_eq!(alpha.name, "AlphaBot");
    assert_eq!(alpha.instructions, "Ship reliable PG17 schemas");
    assert_eq!(alpha.space_type, SpaceType::Enterprise);
    assert_eq!(alpha.enterprise_lifecycle, EnterpriseLifecycle::Frozen);
    assert_eq!(alpha.freeze_reason.as_deref(), Some("leave_of_absence"));
    assert_eq!(alpha.target_computer_id, Some(computer_id));
    assert_eq!(
        alpha.default_working_directory.as_deref(),
        Some("/workspace/alpha")
    );
    assert_eq!(alpha.notify_level, "final_only");
    let inf = alpha
        .inference_config
        .as_ref()
        .expect("inference_config folded");
    assert_eq!(inf["inference_provider"], "openai");
    assert_eq!(inf["inference_model"], "gpt-5");
    assert_eq!(inf["runtime_engine"], "pi");
    assert_eq!(inf["runtime_session_id"], "sess-pi-99");
    assert_eq!(alpha.drafting_policy["drafting_disabled"], true);
    assert_eq!(alpha.preferences["hidden_from_sidebar"], true);
    assert_eq!(alpha.preferences["avatar_path"], "/avatars/alpha.png");
    assert_eq!(alpha.preferences["enterprise_id"], "ent-42");
    assert!(alpha.preferences.get("pending_memory_exchanges").is_none());
    assert!(alpha.preferences.get("provisioning_error").is_none());

    // Computer status='starting' mapped to lifecycle_state='provisioning', controlTokenEpoch=2 -> control_epoch=2
    let comp_row =
        sqlx::query("SELECT lifecycle_state, control_epoch, base_url FROM computers WHERE id = $1")
            .bind(computer_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(
        comp_row.try_get::<String, _>("lifecycle_state").unwrap(),
        "provisioning"
    );
    assert_eq!(comp_row.try_get::<i64, _>("control_epoch").unwrap(), 2);
    assert_eq!(
        comp_row.try_get::<String, _>("base_url").unwrap(),
        "http://computer:8790"
    );

    // Memory facts, curation+lease, plugin private skill, channel messages, 3-level group_tasks, context_sessions
    let mems = bot_repo
        .list_active_memory_facts(bot1_id, None)
        .await
        .unwrap();
    assert_eq!(mems[0].fact, "Approved business KPI fact");
    assert_eq!(mems[0].visibility_class, MemoryVisibility::BusinessApproved);
    assert_eq!(mems[1].fact, "Private preference fact");
    assert_eq!(mems[1].visibility_class, MemoryVisibility::PersonalPrivate);

    let lease_owner: Option<String> =
        sqlx::query_scalar("SELECT lease_owner_id FROM memory_curations WHERE bot_id = $1")
            .bind(bot1_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(lease_owner.as_deref(), Some("curator-worker-1"));

    let ch_repo = ChannelRepo::new(same_pool.clone());
    let msgs = ch_repo.list_messages(channel_id).await.unwrap();
    let msg_pairs: Vec<(i64, String)> = msgs
        .iter()
        .map(|m| (m.sequence, m.content.clone()))
        .collect();
    assert_eq!(
        msg_pairs,
        vec![
            (10, "First message".to_owned()),
            (11, "Second reply".to_owned()),
            (12, "Third summary".to_owned()),
        ]
    );
    let dm_channel_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM channels WHERE kind = 'bot_dm' LIMIT 1")
            .fetch_one(&same_pool)
            .await
            .unwrap();
    let dm_msgs = ch_repo.list_messages(dm_channel_id).await.unwrap();
    assert_eq!(dm_msgs.len(), 1);
    assert_eq!(dm_msgs[0].sequence, 13);
    assert_eq!(dm_msgs[0].content, "Legacy standalone message");

    let lvl3_row = sqlx::query("SELECT parent_id, evidence FROM group_tasks WHERE id = $1")
        .bind(gt_lvl3)
        .fetch_one(&same_pool)
        .await
        .unwrap();
    assert_eq!(
        lvl3_row
            .try_get::<Option<uuid::Uuid>, _>("parent_id")
            .unwrap(),
        Some(gt_lvl2)
    );
    assert_eq!(
        lvl3_row.try_get::<Value, _>("evidence").unwrap(),
        json!(["leaf-proof"])
    );

    let ctx_row = sqlx::query(
        "SELECT prompt_snapshot, compactions, file_states FROM context_sessions WHERE id = $1",
    )
    .bind(ctx_sess_id)
    .fetch_one(&same_pool)
    .await
    .unwrap();
    assert_eq!(
        ctx_row.try_get::<Value, _>("prompt_snapshot").unwrap()["system_name"],
        "AlphaBot"
    );
    assert_eq!(
        ctx_row.try_get::<Value, _>("compactions").unwrap()[0]["reason"],
        "token_limit"
    );
    assert_eq!(
        ctx_row.try_get::<Value, _>("file_states").unwrap()["/workspace/README.md"]["digest"],
        "sha256-readme"
    );

    // SubagentAttempt folded into subagents.attempts_json & BotConnectorState folded into external_messaging_bindings.config
    let attempts_json: Value =
        sqlx::query_scalar("SELECT attempts_json FROM subagents WHERE id = $1")
            .bind(subagent_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(attempts_json[0]["status"], "completed");

    let bind_cfg: Value =
        sqlx::query_scalar("SELECT config FROM external_messaging_bindings WHERE id = $1")
            .bind(binding_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(bind_cfg["connector_state"]["connected"], true);

    // Settings, Outcome + brief_cache + work_item progress + library links + calendar resources
    let id_repo = IdentityRepo::new(same_pool.clone());
    let img_set = id_repo
        .get_setting(SettingsNamespace::ImageGeneration)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(img_set.version, 7);
    assert_eq!(img_set.value["max_size_mb"], 20);
    let notif_prefs = id_repo
        .get_setting(SettingsNamespace::NotificationPreferences)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notif_prefs.value["desktop_mute_when_active"], true);
    assert_eq!(
        notif_prefs.value["plugin_subscriptions"][0]["connection_id"],
        plugin_conn_id.to_string()
    );

    let out_repo = OutcomeRepo::new(same_pool.clone());
    let outcomes = out_repo.list_outcomes_by_owner(user_id).await.unwrap();
    let cache = outcomes[0].brief_cache.as_ref().unwrap();
    assert_eq!(cache["brief"]["brief"]["headline"], "All 83 tables ready");
    assert_eq!(cache["activity_digest"]["brief"], "Zero blockers remaining");
    let wi_prog: i32 = sqlx::query_scalar("SELECT progress FROM outcome_work_items WHERE id = $1")
        .bind(wi_id)
        .fetch_one(&same_pool)
        .await
        .unwrap();
    assert_eq!(wi_prog, 100);
    let lib_links: Value =
        sqlx::query_scalar("SELECT outcome_links FROM library_entries WHERE id = $1")
            .bind(lib_entry_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(lib_links[0]["relation"], "deliverable");
    let cal_res: Value =
        sqlx::query_scalar("SELECT resources FROM calendar_sync_accounts WHERE id = $1")
            .bind(cal_acc_id)
            .fetch_one(&same_pool)
            .await
            .unwrap();
    assert_eq!(cal_res[0]["item_id"], "/caldav/alice/work.ics");

    // Account.password golden scrypt hash imported as `scrypt` & transparently upgrades to `argon2id`!
    let imported_user = id_repo.get_user(user_id).await.unwrap().unwrap();
    assert_eq!(imported_user.password_algo, PasswordAlgo::Scrypt);
    assert!(
        id_repo
            .verify_and_upgrade_password(user_id, GOLDEN_SCRYPT_PASSWORD_COMPOSED)
            .await
            .unwrap()
    );
    assert_eq!(
        id_repo
            .get_user(user_id)
            .await
            .unwrap()
            .unwrap()
            .password_algo,
        PasswordAlgo::Argon2id
    );

    // Sequence HWM reset verification
    let next_ev = EventLogRepo::new(same_pool.clone())
        .append(&NewEvent {
            topic: "goal.updated".to_owned(),
            entity_id: Some(outcome_id.to_string()),
            payload: json!({ "post_migration": true }),
        })
        .await
        .unwrap();
    assert_eq!(next_ev.sequence, 4);

    // -------------------------------------------------------------------------
    // Re-encryption import (legacy v1 3 secret tables -> rotated key) + exact error variant
    // -------------------------------------------------------------------------
    let (_reenc_url, reenc_pool) = create_isolated_db("import_reenc").await;
    run_migrations(&reenc_pool).await.unwrap();

    match PortableArchive::import_into(
        &reenc_pool,
        &archive_v1_dir,
        &ImportOptions {
            target_auth_secret: target_secret.clone(),
            source_auth_secret: None,
            asset_root: dst_asset_reenc.clone(),
        },
    )
    .await
    .unwrap_err()
    {
        DbError::Archive { code, .. } => assert_eq!(code, "encryption_key_mismatch"),
        other => panic!("expected Archive(encryption_key_mismatch), got {other:?}"),
    }

    let reenc_summary = PortableArchive::import_into(
        &reenc_pool,
        &archive_v1_dir,
        &ImportOptions {
            target_auth_secret: target_secret.clone(),
            source_auth_secret: Some(source_secret.clone()),
            asset_root: dst_asset_reenc.clone(),
        },
    )
    .await
    .expect("re-encryption import");
    assert_eq!(reenc_summary.reencrypted_fields, 3); // automation_webhooks, plugin_connections, process_secrets

    let wh_blob: Vec<u8> =
        sqlx::query_scalar("SELECT secret_enc FROM automation_webhooks WHERE id = $1")
            .bind(webhook_id)
            .fetch_one(&reenc_pool)
            .await
            .unwrap();
    let plug_blob: Vec<u8> =
        sqlx::query_scalar("SELECT secrets_enc FROM plugin_connections WHERE id = $1")
            .bind(plugin_conn_id)
            .fetch_one(&reenc_pool)
            .await
            .unwrap();
    let proc_blob: Vec<u8> = sqlx::query_scalar(
        "SELECT secret_enc FROM process_secrets WHERE owner_key = $1 AND name = 'DEPLOY_TOKEN'",
    )
    .bind(user_id)
    .fetch_one(&reenc_pool)
    .await
    .unwrap();
    assert_eq!(
        decrypt_secret(&target_secret, &wh_blob).unwrap(),
        b"whsec-automation-secret-5"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&decrypt_secret(&target_secret, &plug_blob).unwrap())
            .unwrap(),
        json!({"oauth": "plugin-oauth-token-2"})
    );
    assert_eq!(
        decrypt_secret(&target_secret, &proc_blob).unwrap(),
        b"PROC_ENV_SECRET_3"
    );
    assert!(decrypt_secret(&source_secret, &wh_blob).is_err());

    // Also add inference_providers.credentials_enc & computers.control_token_enc to verify ALL 5 encrypted columns on v2 re-encryption!
    let enc_prov_v2 = encrypt_secret(&target_secret, b"sk-provider-secret-1").unwrap();
    let enc_comp_v2 = encrypt_secret(&target_secret, b"computer-8790-token-4").unwrap();
    sqlx::query(
        "INSERT INTO inference_providers (id, display_name, api_format, base_url, auth_kind, credentials_enc, models_json, is_custom, enabled, created_at, updated_at) VALUES ('openai', 'OpenAI', 'openai_responses', 'https://api.openai.com/v1', 'api_key', $1, '[\"gpt-5\"]'::jsonb, false, true, $2, $2)",
    )
    .bind(&enc_prov_v2).bind(now).execute(&reenc_pool).await.unwrap();
    sqlx::query("UPDATE computers SET control_token_enc = $1 WHERE id = $2")
        .bind(&enc_comp_v2)
        .bind(computer_id)
        .execute(&reenc_pool)
        .await
        .unwrap();

    // -------------------------------------------------------------------------
    // Multi-dimensional tamper assertions (JSONL, Asset SHA-256, record_count)
    // AND mid-transaction FK failure atomic rollback across ALL 83 tables!
    // -------------------------------------------------------------------------
    let (_tamper_url, tamper_pool) = create_isolated_db("import_tamper").await;
    run_migrations(&tamper_pool).await.unwrap();

    // (a) JSONL tamper -> checksum_mismatch
    let tampered_jsonl_dir = tmp.path().join("archive_tamper_jsonl");
    copy_dir_recursive(&archive_v1_dir, &tampered_jsonl_dir);
    let mut b = std::fs::read(tampered_jsonl_dir.join("data/bots.jsonl")).unwrap();
    b.push(b' ');
    std::fs::write(tampered_jsonl_dir.join("data/bots.jsonl"), b).unwrap();
    match PortableArchive::import_into(
        &tamper_pool,
        &tampered_jsonl_dir,
        &ImportOptions {
            target_auth_secret: source_secret.clone(),
            source_auth_secret: None,
            asset_root: tmp.path().join("dst_t1"),
        },
    )
    .await
    .unwrap_err()
    {
        DbError::Archive { code, .. } => assert_eq!(code, "checksum_mismatch"),
        other => panic!("expected checksum_mismatch, got {other:?}"),
    }

    // (b) Asset SHA-256 tamper -> asset_checksum_mismatch
    let tampered_asset_dir = tmp.path().join("archive_tamper_asset");
    copy_dir_recursive(&archive_v1_dir, &tampered_asset_dir);
    let mut ab = std::fs::read(tampered_asset_dir.join("assets").join(&asset1_sha)).unwrap();
    ab[0] ^= 0xFF;
    std::fs::write(tampered_asset_dir.join("assets").join(&asset1_sha), ab).unwrap();
    match PortableArchive::import_into(
        &tamper_pool,
        &tampered_asset_dir,
        &ImportOptions {
            target_auth_secret: source_secret.clone(),
            source_auth_secret: None,
            asset_root: tmp.path().join("dst_t2"),
        },
    )
    .await
    .unwrap_err()
    {
        DbError::Archive { code, .. } => assert_eq!(code, "asset_checksum_mismatch"),
        other => panic!("expected asset_checksum_mismatch, got {other:?}"),
    }

    // (c) record_count mismatch -> record_count_mismatch
    let tampered_count_dir = tmp.path().join("archive_tamper_count");
    copy_dir_recursive(&archive_v1_dir, &tampered_count_dir);
    let mut manifest_val: Value =
        serde_json::from_slice(&std::fs::read(tampered_count_dir.join("manifest.json")).unwrap())
            .unwrap();
    manifest_val["jsonl_files"][0]["record_count"] = json!(999);
    std::fs::write(
        tampered_count_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest_val).unwrap(),
    )
    .unwrap();
    match PortableArchive::import_into(
        &tamper_pool,
        &tampered_count_dir,
        &ImportOptions {
            target_auth_secret: source_secret.clone(),
            source_auth_secret: None,
            asset_root: tmp.path().join("dst_t3"),
        },
    )
    .await
    .unwrap_err()
    {
        DbError::Archive { code, .. } => assert_eq!(code, "record_count_mismatch"),
        other => panic!("expected record_count_mismatch, got {other:?}"),
    }

    // (d) Mid-transaction FK failure -> ENTIRE transaction rolls back, ALL 83 tables have 0 rows!
    let mid_tx_fail_dir = tmp.path().join("archive_mid_tx_fk_fail");
    copy_dir_recursive(&archive_v1_dir, &mid_tx_fail_dir);
    let bad_binding_row = json!({
        "id": new_uuid_v7(),
        "channel_id": new_uuid_v7(),
        "enterprise_id": "ent-42",
        "hub_channel_id": "hub-ch-broken",
        "project_id": null,
        "after_sequence": 0,
        "last_synced_sequence": 0,
        "history_visible_from_seq": 0,
        "member_role": "member",
        "permissions": {},
        "created_at": now,
        "updated_at": now,
    });
    let bad_jsonl = format!("{}\n", serde_json::to_string(&bad_binding_row).unwrap());
    let bad_sha = sha256_hex(bad_jsonl.as_bytes());
    std::fs::write(
        mid_tx_fail_dir.join("data/enterprise_channel_bindings.jsonl"),
        bad_jsonl.as_bytes(),
    )
    .unwrap();
    let mut m_val: Value =
        serde_json::from_slice(&std::fs::read(mid_tx_fail_dir.join("manifest.json")).unwrap())
            .unwrap();
    m_val["jsonl_files"].as_array_mut().unwrap().push(json!({
        "table": "enterprise_channel_bindings",
        "path": "data/enterprise_channel_bindings.jsonl",
        "sha256": bad_sha,
        "record_count": 1,
    }));
    std::fs::write(
        mid_tx_fail_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&m_val).unwrap(),
    )
    .unwrap();

    let fk_err = PortableArchive::import_into(
        &tamper_pool,
        &mid_tx_fail_dir,
        &ImportOptions {
            target_auth_secret: source_secret.clone(),
            source_auth_secret: None,
            asset_root: tmp.path().join("dst_t4"),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(fk_err.to_core_error().code(), "foreign_key_violation");

    for &table in TOPOLOGICAL_TABLE_ORDER {
        let cnt: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM public.{table}"))
            .fetch_one(&tamper_pool)
            .await
            .unwrap();
        assert_eq!(cnt, 0, "table '{table}' leaked {cnt} rows after rollback!");
    }

    // -------------------------------------------------------------------------
    // Full v2 (83-table) -> Portable Archive v1 -> v2 re-encryption round-trip (ALL 5 encrypted cols!)
    // -------------------------------------------------------------------------
    let third_secret = b"third-botseat-auth-secret-v3-rotated".to_vec();
    let v2_export = PortableArchive::export_from_v2(
        &reenc_pool,
        &archive_v2_dir,
        &ExportOptions {
            auth_secret: target_secret.clone(),
            control_token: None,
            asset_root: Some(dst_asset_reenc.clone()),
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: Some(src_workspace.clone()),
            companion_volumes,
        },
    )
    .await
    .expect("v2 83-table export");
    assert_eq!(
        v2_export.manifest.jsonl_files.len(),
        EXPECTED_PHYSICAL_TABLE_COUNT as usize
    );
    assert!(
        verify_workspace_digest(&v2_export.manifest, &src_workspace)
            .await
            .unwrap()
    );

    let (_v2_dst_url, v2_dst_pool) = create_isolated_db("import_v2_rt").await;
    run_migrations(&v2_dst_pool).await.unwrap();

    let v2_import = PortableArchive::import_into(
        &v2_dst_pool,
        &archive_v2_dir,
        &ImportOptions {
            target_auth_secret: third_secret.clone(),
            source_auth_secret: Some(target_secret.clone()),
            asset_root: dst_asset_v2.clone(),
        },
    )
    .await
    .expect("v2 round-trip re-encrypt import");
    assert_eq!(v2_import.total_records, v2_export.total_records);
    assert_eq!(v2_import.reencrypted_fields, 5);

    let prov_blob3: Vec<u8> =
        sqlx::query_scalar("SELECT credentials_enc FROM inference_providers WHERE id = 'openai'")
            .fetch_one(&v2_dst_pool)
            .await
            .unwrap();
    let comp_blob3: Vec<u8> =
        sqlx::query_scalar("SELECT control_token_enc FROM computers WHERE id = $1")
            .bind(computer_id)
            .fetch_one(&v2_dst_pool)
            .await
            .unwrap();
    assert_eq!(
        decrypt_secret(&third_secret, &prov_blob3).unwrap(),
        b"sk-provider-secret-1"
    );
    assert_eq!(
        decrypt_secret(&third_secret, &comp_blob3).unwrap(),
        b"computer-8790-token-4"
    );

    let rt_delegations = EnterpriseRepo::new(v2_dst_pool.clone())
        .list_delegations("ent-42")
        .await
        .unwrap();
    assert_eq!(rt_delegations.len(), 1);
    assert_eq!(rt_delegations[0].hub_delegation_id, "hub-del-77");
}

/// Env-driven real-world legacy migration E2E test (`BOTSEAT_LEGACY_MIGRATIONS_DIR`).
/// Skips cleanly in CI when the external directory is not provided.
/// When pointed at the real legacy Prisma `migrations/` directory, verifies all 54 `migration.sql`
/// files, materializes the exact 119-table legacy PostgreSQL schema from sibling `schema.prisma`
/// read-only via `prisma migrate diff`, seeds realistic cross-8-domain data, and verifies full
/// `export_from_legacy_v1` -> `import_into` (same-key & rotated-key) with zero errors, row
/// conservation, field-by-field parity, and `better-auth 1.7.2` scrypt -> Argon2id upgrade.
#[tokio::test]
async fn legacy_real_54_migrations_end_to_end() {
    let Ok(migrations_dir_str) = std::env::var("BOTSEAT_LEGACY_MIGRATIONS_DIR") else {
        eprintln!(
            "skipping legacy_real_54_migrations_end_to_end (BOTSEAT_LEGACY_MIGRATIONS_DIR not set)"
        );
        return;
    };
    let migrations_dir = std::path::PathBuf::from(&migrations_dir_str);
    assert!(
        migrations_dir.is_dir(),
        "BOTSEAT_LEGACY_MIGRATIONS_DIR does not exist: {}",
        migrations_dir.display()
    );

    // 1. Collect & verify all 54 real `*/migration.sql` files sorted lexicographically
    let mut migration_sqls = Vec::new();
    for entry in std::fs::read_dir(&migrations_dir).expect("read migrations dir") {
        let entry = entry.unwrap();
        if entry.path().is_dir() {
            let sql_path = entry.path().join("migration.sql");
            if sql_path.is_file() {
                migration_sqls.push(sql_path);
            }
        }
    }
    migration_sqls.sort();
    assert_eq!(
        migration_sqls.len(),
        54,
        "expected exactly 54 legacy migration.sql files under {}",
        migrations_dir.display()
    );
    let mut total_sql_bytes = 0usize;
    for sql_path in &migration_sqls {
        let content = std::fs::read_to_string(sql_path)
            .unwrap_or_else(|e| panic!("failed reading {}: {e}", sql_path.display()));
        assert!(
            !content.trim().is_empty(),
            "empty migration SQL: {}",
            sql_path.display()
        );
        total_sql_bytes += content.len();
    }
    eprintln!(
        "verified {} real legacy migration.sql files ({} bytes total) under {}",
        migration_sqls.len(),
        total_sql_bytes,
        migrations_dir.display()
    );

    // 2. Generate exact 119-table real legacy DDL read-only via sibling `schema.prisma` + `prisma migrate diff`
    let prisma_dir = migrations_dir.parent().expect("migrations parent dir");
    let pkg_db_dir = prisma_dir.parent().expect("packages/db dir");
    let schema_prisma = prisma_dir.join("schema.prisma");
    let prisma_bin = pkg_db_dir.join("node_modules/.bin/prisma");
    assert!(
        schema_prisma.is_file(),
        "missing {}",
        schema_prisma.display()
    );
    assert!(prisma_bin.is_file(), "missing {}", prisma_bin.display());

    let output = std::process::Command::new(&prisma_bin)
        .current_dir(pkg_db_dir)
        .args([
            "migrate",
            "diff",
            "--from-empty",
            "--to-schema",
            schema_prisma.to_str().unwrap(),
            "--script",
        ])
        .output()
        .expect("run read-only prisma migrate diff");
    assert!(
        output.status.success(),
        "prisma migrate diff failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw_ddl = String::from_utf8(output.stdout).expect("utf8 DDL");
    // Strip any leading informational line (e.g. "Loaded Prisma config...") before SQL starts
    let clean_ddl: String = raw_ddl
        .lines()
        .skip_while(|l| {
            let t = l.trim();
            !t.starts_with("--")
                && !t.starts_with("CREATE ")
                && !t.starts_with("ALTER ")
                && !t.starts_with("SET ")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let (_real_src_url, real_src_pool) = create_isolated_db("real_prisma_119").await;
    sqlx::raw_sql(&clean_ddl)
        .execute(&real_src_pool)
        .await
        .expect("apply exact 119-table real legacy Prisma DDL to ephemeral PG17");

    let real_table_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_tables WHERE schemaname = 'public' AND tablename LIKE 'botseat_%'",
    )
    .fetch_one(&real_src_pool)
    .await
    .unwrap();
    assert_eq!(
        real_table_count, 119,
        "real legacy PG17 DB must contain exact 119 botseat_* tables"
    );

    // Verify run_migrations Fail-Closed refusal on this real 119-table DB (even without _prisma_migrations!)
    let fc_err = run_migrations(&real_src_pool).await.unwrap_err();
    assert!(
        matches!(fc_err, DbError::LegacyPrismaSchemaDetected { .. }),
        "expected LegacyPrismaSchemaDetected on real legacy DB, got {fc_err:?}"
    );

    // 3. Seed realistic cross-8-domain rows obeying every real Prisma FK, NOT NULL, enum & unique index
    let tmp = tempdir().unwrap();
    let src_asset_root = tmp.path().join("real_src_assets");
    let src_workspace = tmp.path().join("real_src_ws");
    let archive_dir = tmp.path().join("real_archive");
    std::fs::create_dir_all(&src_asset_root).unwrap();
    std::fs::create_dir_all(&src_workspace).unwrap();

    let asset_bytes = b"Real Prisma Legacy Deliverable PDF";
    let asset_sha = sha256_hex(asset_bytes);
    std::fs::write(src_asset_root.join(&asset_sha), asset_bytes).unwrap();
    std::fs::write(src_workspace.join("notes.md"), b"# Real Legacy Workspace").unwrap();

    let now = Utc::now();
    let user_id = "real_legacy_user_001";
    let bot1_id = new_uuid_v7();
    let bot2_id = new_uuid_v7();
    let channel_id = new_uuid_v7();
    let conv_id = new_uuid_v7();
    let user_msg_id = new_uuid_v7();
    let ctx_sess_id = new_uuid_v7();
    let run_id = new_uuid_v7();
    let gt1 = new_uuid_v7();
    let gt2 = new_uuid_v7();
    let gt3 = new_uuid_v7();
    let sub_id = new_uuid_v7();
    let outcome_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    let crit_id = new_uuid_v7();
    let wi_id = new_uuid_v7();
    let lib_id = new_uuid_v7();
    let routine_id = new_uuid_v7();
    let webhook_id = new_uuid_v7();
    let cal_acc_id = new_uuid_v7();
    let plugin_inst_id = new_uuid_v7();
    let plugin_conn_id = new_uuid_v7();
    let binding_id = new_uuid_v7();
    let mapping_id = new_uuid_v7();
    let ch_msg_id = new_uuid_v7();
    let computer_id = new_uuid_v7();
    let voice_sess_id = new_uuid_v7();

    sqlx::query(
        r#"INSERT INTO "botseat_user" (id, name, email, username, "createdAt", "updatedAt")
           VALUES ($1, 'Real Legacy Owner', 'owner@real.example', 'real_owner', $2, $2)"#,
    )
    .bind(user_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_account" (id, issuer, "accountId", "providerId", "userId", password, "createdAt", "updatedAt")
           VALUES ('real-acc-1', 'local', $1, 'credential', $1, $2, $3, $3)"#,
    )
    .bind(user_id).bind(GOLDEN_SCRYPT_HASH).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_verification" (id, identifier, value, "expiresAt", "createdAt", "updatedAt")
           VALUES ('real-ver-1', 'owner@real.example', 'tok', $1, $2, $2)"#,
    )
    .bind(now + ChronoDuration::hours(1)).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_session" (id, "expiresAt", token, "userId", "createdAt", "updatedAt")
           VALUES ('real-sess-1', $1, 'sess-tok-1', $2, $3, $3)"#,
    )
    .bind(now + ChronoDuration::hours(24)).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_computer" (id, name, status, "endpointUrl", "controlTokenEpoch", "createdAt", "updatedAt")
           VALUES ($1, 'RealBox', 'starting', 'http://real-box:8790', 3, $2, $2)"#,
    )
    .bind(computer_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_bot" (
            id, "ownerUserId", name, instructions, status, "onboardingStatus", "spaceType",
            "enterpriseLifecycleStatus", "frozenReason", "assignedComputerId", "defaultDirectory",
            "inferenceProvider", "inferenceModel", "runtimeEngine", "draftingDisabled",
            "notificationsEnabled", "hiddenFromSidebar", "avatarPath", "enterpriseId",
            "pendingMemoryExchanges", "provisioningError", "createdAt", "updatedAt"
        ) VALUES (
            $1, $2, 'RealAlpha', 'Execute real migrations', 'active', 'completed', 'enterprise',
            'frozen', 'audit_hold', $3, '/workspace/real',
            'openai', 'gpt-5', 'pi', true,
            false, true, '/img/real.png', 'ent-real',
            '[{"drop":1}]'::jsonb, '{"drop":2}'::jsonb, $4, $4
        )"#,
    )
    .bind(bot1_id)
    .bind(user_id)
    .bind(computer_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot" (id, "ownerUserId", name, "defaultDirectory", status, "createdAt", "updatedAt")
           VALUES ($1, $2, 'RealBeta', '/workspace/beta', 'active', $3, $3)"#,
    )
    .bind(bot2_id).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_memory_fact" (id, "writtenByBotId", "ownerUserId", namespace, scope, fact, "factHash", "visibilityClass", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'agent:real', 'agent', 'Real PG17 fact', 'fh-real-1', 'business_approved', $4, $4)"#,
    )
    .bind(new_uuid_v7()).bind(bot1_id).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot_memory_curation" ("botId", enabled, time, "createdAt", "updatedAt")
           VALUES ($1, true, '04:00', $2, $2)"#,
    )
    .bind(bot1_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_memory_review_lease" ("botId", "ownerId", "expiresAt")
           VALUES ($1, $2, $3)"#,
    )
    .bind(bot1_id)
    .bind(new_uuid_v7())
    .bind(now + ChronoDuration::minutes(15))
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_plugin_private_skill" (id, name, description, body, "enabledBotIds", "createdAt", "updatedAt")
           VALUES ($1, 'Real Private Skill', 'Desc', '# Body', $2, $3, $3)"#,
    )
    .bind(new_uuid_v7()).bind(json!([bot1_id.to_string()])).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_channel" (id, kind, name, "createdAt", "updatedAt")
           VALUES ($1, 'group', 'Real Squad', $2, $2)"#,
    )
    .bind(channel_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_channel_member" ("channelId", "botId", ordinal, "createdAt")
           VALUES ($1, $2, 0, $3)"#,
    )
    .bind(channel_id)
    .bind(bot1_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_channel_message" (id, sequence, "channelId", sender, content, "createdAt")
           VALUES ($1, 100, $2, 'user', 'Real channel message 1', $3)"#,
    )
    .bind(ch_msg_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_conversation" (id, "botId", continuity, "createdAt", "updatedAt")
           VALUES ($1, $2, 'attached', $3, $3)"#,
    )
    .bind(conv_id)
    .bind(bot1_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_message" (id, "botId", "conversationId", role, content, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'user', 'Real conversation prompt', $4, $4)"#,
    )
    .bind(user_msg_id).bind(bot1_id).bind(conv_id).bind(now).execute(&real_src_pool).await.unwrap();

    // 3-level nested botseat_group_task
    sqlx::query(
        r#"INSERT INTO "botseat_group_task" (id, "channelId", number, "parentId", title, "titleKey", evidence, "createdAt", "updatedAt")
           VALUES ($1, $2, 1, NULL, 'Root', 'root', NULL, $3, $3)"#,
    )
    .bind(gt1).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_group_task" (id, "channelId", number, "parentId", title, "titleKey", evidence, "createdAt", "updatedAt")
           VALUES ($1, $2, 2, $3, 'Mid', 'mid', NULL, $4, $4)"#,
    )
    .bind(gt2).bind(channel_id).bind(gt1).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_group_task" (id, "channelId", number, "parentId", title, "titleKey", evidence, "createdAt", "updatedAt")
           VALUES ($1, $2, 3, $3, 'Leaf', 'leaf', 'real-leaf-proof', $4, $4)"#,
    )
    .bind(gt3).bind(channel_id).bind(gt2).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_context_session" (id, "botId", scope, "scopeId", "createdAt", "updatedAt")
           VALUES ($1, $2, 'channel', $3, $4, $4)"#,
    )
    .bind(ctx_sess_id).bind(bot1_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_context_compaction" (id, "contextSessionId", sequence, reason, "prefixDigest", "summaryDigest", "startedAt", "createdAt", "updatedAt")
           VALUES ($1, $2, 1, 'auto', 'pd', 'sd', $3, $3, $3)"#,
    )
    .bind(new_uuid_v7()).bind(ctx_sess_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_context_prompt_snapshot" ("contextSessionId", "systemName", "createdAt", "updatedAt")
           VALUES ($1, 'RealAlpha', $2, $2)"#,
    )
    .bind(ctx_sess_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_agent_file_state" (path, "botId", kind, digest, "updatedAt")
           VALUES ('/workspace/notes.md', $1, 'markdown', 'sha-notes', $2)"#,
    )
    .bind(bot1_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_run" (id, "botId", "conversationId", "userMessageId", "channelId", status, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 'completed', $6, $6)"#,
    )
    .bind(run_id).bind(bot1_id).bind(conv_id).bind(user_msg_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_run_item" (id, "runId", kind, content, "createdAt", "updatedAt")
           VALUES ($1, $2, 'agent_message', '{"text":"real-item"}'::jsonb, $3, $3)"#,
    )
    .bind(new_uuid_v7())
    .bind(run_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot_run_lease" ("botId", scope, "runId", "ownerId", "expiresAt", "updatedAt")
           VALUES ($1, 'foreground', $2, 'real-worker-1', $3, $4)"#,
    )
    .bind(bot1_id).bind(run_id).bind(now + ChronoDuration::minutes(5)).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_subagent" (id, "parentBotId", "childBotId", "parentRunId", "parentChannelId", "launchCallId", description, prompt, "subagentType", "outputPath", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 'real-call-1', 'Sub', 'Check', 'research', '/tmp/out', $6, $6)"#,
    )
    .bind(sub_id).bind(bot1_id).bind(bot2_id).bind(run_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_subagent_attempt" (id, "subagentId", "parentRunId", "parentChannelId", "parentToolCallId", description, prompt, status, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'real-tc-1', 'Try 1', 'Do', 'completed', $5, $5)"#,
    )
    .bind(new_uuid_v7()).bind(sub_id).bind(run_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_inbox_event" (id, "botId", "conversationId", "runId", "idempotencyKey", type, payload, status, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'real-inbox-1', 'outcome.dispatch', '{"job":1}'::jsonb, 'pending', $5, $5)"#,
    )
    .bind(new_uuid_v7()).bind(bot1_id).bind(conv_id).bind(run_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_outcome" (id, "ownerId", "ownerUserId", "botId", title, "createdAt", "updatedAt")
           VALUES ($1, $2, $2, $3, 'Real 54-Migration Outcome', $4, $4)"#,
    )
    .bind(outcome_id).bind(user_id).bind(bot1_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_brief" (id, "outcomeId", "sourceHash", brief, "createdAt")
           VALUES ($1, $2, 'sh-1', '{"headline":"Real brief"}'::jsonb, $3)"#,
    )
    .bind(new_uuid_v7())
    .bind(outcome_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_activity_digest" ("itemId", "sourceHash", title, brief, "updatedAt")
           VALUES ($1, 'sh-2', 'Digest', 'Real digest', $2)"#,
    )
    .bind(outcome_id.to_string())
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_contract_revision" (id, "outcomeId", revision, status, goal, boundaries, "executionBotId", "contentHash", "createdBy", "createdAt", "updatedAt")
           VALUES ($1, $2, 1, 'approved', '["Real goal"]'::jsonb, '[]'::jsonb, $3, 'ch-real', $4, $5, $5)"#,
    )
    .bind(rev_id).bind(outcome_id).bind(bot1_id).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_acceptance_criterion" (id, "contractRevisionId", ordinal, statement, required, "createdAt")
           VALUES ($1, $2, 1, 'Real criterion', true, $3)"#,
    )
    .bind(crit_id).bind(rev_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_work_item" (id, "outcomeId", "contractRevisionId", "botId", "executorType", title, status, ordinal, progress, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'agent', 'Real WI', 'completed', 1, '{"percent":85}'::jsonb, $5, $5)"#,
    )
    .bind(wi_id).bind(outcome_id).bind(rev_id).bind(bot1_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_evidence" (id, "outcomeId", "contractRevisionId", "criterionId", "workItemId", "sourceType", "sourceRef", "contentHash", credibility, "capturedBy", "capturedAt")
           VALUES ($1, $2, $3, $4, $5, 'test_run', 'ci', 'real-ev-hash', 'deterministic_check', $6, $7)"#,
    )
    .bind(new_uuid_v7()).bind(outcome_id).bind(rev_id).bind(crit_id).bind(wi_id).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_outcome_decision" (id, "outcomeId", "contractRevisionId", "reasonCode", "completedSummary", "problemSummary", "nextStepSummary", options, "idempotencyKey", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'clarify', 'Done', 'Q', 'Next', '[{"id":"a"}]'::jsonb, 'real-dec-1', $4, $4)"#,
    )
    .bind(new_uuid_v7()).bind(outcome_id).bind(rev_id).bind(now).execute(&real_src_pool).await.unwrap();

    let asset_ref = json!({
        "sha256": asset_sha,
        "byteSize": asset_bytes.len() as i64,
        "mimeType": "application/pdf",
        "originalName": "real.pdf",
        "storagePath": asset_sha,
    });
    sqlx::query(
        r#"INSERT INTO "botseat_library_entry" (id, "ownerId", kind, "sourceKind", origin, "dedupeKey", title, "assetRef", "createdAt", "updatedAt")
           VALUES ($1, $2, 'file', 'outcome_attachment', 'user', 'real-lib-1', 'Real PDF', $3, $4, $4)"#,
    )
    .bind(lib_id).bind(user_id).bind(&asset_ref).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_library_outcome_link" (id, "entryId", "outcomeId", relation, "createdAt")
           VALUES ($1, $2, $3, 'deliverable', $4)"#,
    )
    .bind(new_uuid_v7()).bind(lib_id).bind(outcome_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_routine" (id, "botId", "channelId", slug, name, prompt, "scheduleText", "scheduleKind", timezone, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'real-routine', 'Real Routine', 'Run', 'daily', 'cron', 'UTC', $4, $4)"#,
    )
    .bind(routine_id).bind(bot1_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_automation_webhook" (id, source, "ownerKind", "ownerId", "routineId", "signingSecret", "callbackUrl", "createdAt", "updatedAt")
           VALUES ($1, 'generic', 'bot', $2, $3, 'real-wh-secret', 'https://hooks.real/cb', $4, $4)"#,
    )
    .bind(webhook_id).bind(bot1_id).bind(routine_id).bind(now).execute(&real_src_pool).await.unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_calendar_sync_account" (id, "userId", name, username, "secretHash", kinds, "createdAt")
           VALUES ($1, $2, 'Real Cal', 'real_cal', 'cal-h', ARRAY['routine'], $3)"#,
    )
    .bind(cal_acc_id).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_calendar_sync_resource" (id, "accountId", "itemId", "updatedAt")
           VALUES ($1, $2, '/cal/real.ics', $3)"#,
    )
    .bind(new_uuid_v7())
    .bind(cal_acc_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();

    sqlx::query(
        r#"INSERT INTO "botseat_plugin_installation" (id, "pluginKey", version, name, publisher, manifest, "installedAt", "updatedAt")
           VALUES ($1, 'feishu', '1.0.0', 'Feishu', 'BotSeat', '{"key":"feishu"}'::jsonb, $2, $2)"#,
    )
    .bind(plugin_inst_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_plugin_connection" (id, "installationId", "connectorKey", name, transport, "authType", status, credentials, "createdAt", "updatedAt")
           VALUES ($1, $2, 'feishu', 'Real Feishu', 'webhook', 'oauth', 'ready', '{"token":"real-plugin-tok"}'::jsonb, $3, $3)"#,
    )
    .bind(plugin_conn_id).bind(plugin_inst_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_external_messaging_binding" (id, "connectionId", "botId", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $4)"#,
    )
    .bind(binding_id).bind(plugin_conn_id).bind(bot1_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot_connector_state" ("botId", platform, connected, "createdAt", "updatedAt")
           VALUES ($1, 'feishu', true, $2, $2)"#,
    )
    .bind(bot1_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_external_channel_mapping" (id, "connectionId", "botId", "peerId", platform, "channelId", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'peer-real-1', 'feishu', $4, $5, $5)"#,
    )
    .bind(mapping_id).bind(plugin_conn_id).bind(bot1_id).bind(channel_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_external_outbound_delivery" (id, "callId", "connectionId", "botId", "mappingId", "channelMessageId", status, "createdAt", "updatedAt")
           VALUES ($1, 'real-deliv-1', $2, $3, $4, $5, 'delivered', $6, $6)"#,
    )
    .bind(new_uuid_v7()).bind(plugin_conn_id).bind(bot1_id).bind(mapping_id).bind(ch_msg_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bitwarden_read_approval" (id, "botId", "channelId", "sourceRunId", title, hostname, status, "expiresAt", "createdAt")
           VALUES ($1, $2, $3, $4, 'Prod DB', 'db.prod', 'approved', $5, $6)"#,
    )
    .bind(new_uuid_v7()).bind(bot1_id).bind(channel_id).bind(run_id).bind(now + ChronoDuration::hours(1)).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_process_secret" ("ownerKey", name, "botId", value, "updatedAt")
           VALUES ($1, 'REAL_ENV_KEY', $2, 'real-env-secret', $3)"#,
    )
    .bind(user_id)
    .bind(bot1_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_voice_session" (id, "botId", "conversationId", "channelId", "clientPlatform", "clientInstanceId", provider, voice, "expiresAt", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'macos', 'inst-1', 'openai', 'alloy', $5, $6, $6)"#,
    )
    .bind(voice_sess_id).bind(bot1_id).bind(conv_id).bind(channel_id).bind(now + ChronoDuration::hours(1)).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_voice_turn" (id, "sessionId", transcript, "createdAt", "updatedAt")
           VALUES ($1, $2, 'Hello real voice', $3, $3)"#,
    )
    .bind(new_uuid_v7())
    .bind(voice_sess_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_host_machine" ("machineId", label, "updatedAt")
           VALUES ('macbook-real-host', 'Jackson Mac', $1)"#,
    )
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_host_machine_grant" (id, "machineId", "ownerUserId", "scopeType", "scopeId", "createdAt", "updatedAt")
           VALUES ($1, 'macbook-real-host', $2, 'bot', $3, $4, $4)"#,
    )
    .bind(new_uuid_v7()).bind(user_id).bind(bot1_id.to_string()).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_enterprise_delegation" (id, "hubDelegationId", direction, "enterpriseId", "originInitiatorUserId", "originOutcomeRef", "originScopeCeiling", "senderUserId", "assigneeUserId", "costCenterOrProject", purpose, scope, "expectedDeliverable", "idempotencyKey", "createdAt", "updatedAt")
           VALUES ($1, 'hub-real-1', 'outbound', 'ent-real', $2, 'ref-1', '{}'::jsonb, $2, 'bob', 'cc', 'Audit', '{}'::jsonb, 'Doc', 'real-del-idemp-1', $3, $3)"#,
    )
    .bind(new_uuid_v7()).bind(user_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_web_tool_provider" (tool, provider, "updatedAt")
           VALUES ('web_search', 'tavily', $1)"#,
    )
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_messages_allowed_recipient" ("machineId", recipient, "createdAt")
           VALUES ('macbook-real-host', 'ops@real.example', $1)"#,
    )
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_plugin_notification_subscription" (id, "connectionId", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $3)"#,
    )
    .bind(new_uuid_v7()).bind(plugin_conn_id).bind(now).execute(&real_src_pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_event" (sequence, topic, "entityId", payload, "createdAt")
           VALUES (7, 'outcome.updated', $1, '{"real":true}'::jsonb, $2)"#,
    )
    .bind(outcome_id)
    .bind(now)
    .execute(&real_src_pool)
    .await
    .unwrap();

    // 4. Export Portable Archive v1 from the real 119-table Prisma DB
    let src_secret = b"real-legacy-source-secret-key".to_vec();
    let dst_secret = b"real-v2-rotated-target-secret".to_vec();
    let exported = PortableArchive::export_from_legacy_v1(
        &real_src_pool,
        &archive_dir,
        &ExportOptions {
            auth_secret: src_secret.clone(),
            control_token: None,
            asset_root: Some(src_asset_root.clone()),
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: Some(src_workspace.clone()),
            companion_volumes: vec![],
        },
    )
    .await
    .expect("export Portable Archive v1 from REAL 119-table Prisma DB");

    assert_eq!(exported.manifest.assets.len(), 1);
    assert!(
        verify_workspace_digest(&exported.manifest, &src_workspace)
            .await
            .unwrap()
    );

    // 5. Import into fresh 83-table PG17 DB with rotated-key re-encryption!
    let (_dst_url, dst_pool) = create_isolated_db("real_prisma_dst").await;
    run_migrations(&dst_pool).await.unwrap();

    let imported = PortableArchive::import_into(
        &dst_pool,
        &archive_dir,
        &ImportOptions {
            target_auth_secret: dst_secret.clone(),
            source_auth_secret: Some(src_secret.clone()),
            asset_root: tmp.path().join("real_dst_assets"),
        },
    )
    .await
    .expect("import Portable Archive v1 from REAL 119-table Prisma DB into 83-table PG17");

    assert_eq!(imported.assets_imported, 1);
    assert_eq!(imported.reencrypted_fields, 3);
    assert_eq!(imported.max_event_sequence, 7);

    // 6. Row conservation + field-by-field parity + scrypt -> Argon2id upgrade!
    for (tbl, expected) in [
        ("users", 1i64),
        ("sessions", 0),
        ("bots", 2),
        ("memory_facts", 1),
        ("memory_curations", 1),
        ("saved_skills", 1),
        ("channels", 2), // 1 group channel + 1 auto-created bot_dm for botseat_message
        ("channel_messages", 2), // 1 ChannelMessage + 1 Conversation Message
        ("group_tasks", 3),
        ("context_sessions", 2),
        ("runs", 1),
        ("run_items", 1),
        ("bot_run_leases", 1),
        ("subagents", 1),
        ("job_queue", 1),
        ("outcomes", 1),
        ("outcome_work_items", 1),
        ("outcome_evidence", 1),
        ("outcome_decisions", 1),
        ("library_entries", 1),
        ("routines", 1),
        ("automation_webhooks", 1),
        ("calendar_sync_accounts", 1),
        ("plugin_installations", 1),
        ("plugin_connections", 1),
        ("external_messaging_bindings", 1),
        ("external_channel_mappings", 1),
        ("external_outbound_deliveries", 1),
        ("approval_requests", 1),
        ("process_secrets", 1),
        ("voice_sessions", 1),
        ("voice_turns", 1),
        ("computers", 1),
        ("host_machines", 1),
        ("host_machine_grants", 1),
        ("enterprise_delegations", 1),
        ("events", 1),
        ("assets", 1),
    ] {
        let actual: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM public.{tbl}"))
            .fetch_one(&dst_pool)
            .await
            .unwrap();
        assert_eq!(
            actual, expected,
            "real-54-migration row conservation mismatch on '{tbl}'"
        );
    }

    // Verify Bot 47-col folding, rotated secrets, and golden scrypt -> Argon2id upgrade
    let alpha = BotRepo::new(dst_pool.clone())
        .list_bots_by_owner(user_id)
        .await
        .unwrap()
        .into_iter()
        .find(|b| b.id == bot1_id)
        .unwrap();
    assert_eq!(alpha.enterprise_lifecycle, EnterpriseLifecycle::Frozen);
    assert_eq!(alpha.freeze_reason.as_deref(), Some("audit_hold"));
    assert_eq!(
        alpha.inference_config.as_ref().unwrap()["inference_model"],
        "gpt-5"
    );
    assert_eq!(alpha.preferences["hidden_from_sidebar"], true);
    assert!(alpha.preferences.get("pending_memory_exchanges").is_none());

    let wh_enc: Vec<u8> =
        sqlx::query_scalar("SELECT secret_enc FROM automation_webhooks WHERE id = $1")
            .bind(webhook_id)
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    let plug_enc: Vec<u8> =
        sqlx::query_scalar("SELECT secrets_enc FROM plugin_connections WHERE id = $1")
            .bind(plugin_conn_id)
            .fetch_one(&dst_pool)
            .await
            .unwrap();
    let proc_enc: Vec<u8> = sqlx::query_scalar(
        "SELECT secret_enc FROM process_secrets WHERE owner_key = $1 AND name = 'REAL_ENV_KEY'",
    )
    .bind(user_id)
    .fetch_one(&dst_pool)
    .await
    .unwrap();
    assert_eq!(
        decrypt_secret(&dst_secret, &wh_enc).unwrap(),
        b"real-wh-secret"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&decrypt_secret(&dst_secret, &plug_enc).unwrap()).unwrap(),
        json!({"token": "real-plugin-tok"})
    );
    assert_eq!(
        decrypt_secret(&dst_secret, &proc_enc).unwrap(),
        b"real-env-secret"
    );

    let id_repo = IdentityRepo::new(dst_pool.clone());
    assert_eq!(
        id_repo
            .get_user(user_id)
            .await
            .unwrap()
            .unwrap()
            .password_algo,
        PasswordAlgo::Scrypt
    );
    assert!(
        id_repo
            .verify_and_upgrade_password(user_id, GOLDEN_SCRYPT_PASSWORD_DECOMPOSED)
            .await
            .unwrap()
    );
    assert_eq!(
        id_repo
            .get_user(user_id)
            .await
            .unwrap()
            .unwrap()
            .password_algo,
        PasswordAlgo::Argon2id
    );
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            std::fs::copy(&src_path, &dst_path).unwrap();
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn seed_remaining_real_legacy_tables_to_119(
    pool: &PgPool,
    user_id: &str,
    bot_id: uuid::Uuid,
    channel_id: uuid::Uuid,
    group_task_id: uuid::Uuid,
    conv_id: uuid::Uuid,
    run_id: uuid::Uuid,
    outcome_id: uuid::Uuid,
    rev_id: uuid::Uuid,
    crit_id: uuid::Uuid,
    wi_id: uuid::Uuid,
    routine_id: uuid::Uuid,
    plugin_conn_id: uuid::Uuid,
    asset1_ref: &Value,
    now: chrono::DateTime<Utc>,
    settings_ts: chrono::DateTime<Utc>,
) {
    let extra_ddl = r#"
        CREATE TABLE "botseat_web_search_settings" (id TEXT PRIMARY KEY, provider TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_web_fetch_settings" (id TEXT PRIMARY KEY, "timeoutMs" INT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_automation_webhook_settings" (id TEXT PRIMARY KEY, "maxHooks" INT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_computer_display_settings" (id TEXT PRIMARY KEY, width INT, height INT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_browser_network_settings" (id TEXT PRIMARY KEY, mode TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_computer_network_policy" (id TEXT PRIMARY KEY, mode TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_apns_settings" (id TEXT PRIMARY KEY, environment TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_user_location" (id TEXT PRIMARY KEY, city TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_user_time_zone_settings" (id TEXT PRIMARY KEY, timezone TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_feature_settings" (id TEXT PRIMARY KEY, "outcomeDispatchEnabled" BOOLEAN, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_voice_settings" (id TEXT PRIMARY KEY, provider TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_library_preferences" (id TEXT PRIMARY KEY, "defaultView" TEXT, version BIGINT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_notification_presence" ("clientId" TEXT PRIMARY KEY, sequence BIGINT, platform TEXT, "channelId" UUID, "expiresAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_idempotency_record" (scope TEXT, key TEXT, status TEXT, "requestHash" TEXT, "responseStatus" INT, response JSONB, "expiresAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_todo_item" ("botId" UUID, id TEXT, content TEXT, status TEXT, position INT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_memory_revision" (scope TEXT PRIMARY KEY, revision BIGINT);
        CREATE TABLE "botseat_bot_memory_snapshot" (id UUID PRIMARY KEY, "botId" UUID, seq BIGINT, kind TEXT, source TEXT, "runId" UUID, "restoredFromSeq" BIGINT, "ownershipEpoch" INT, "actorUserId" TEXT, "factCount" INT, facts JSONB, changes JSONB, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_channel_notification" (sequence BIGINT PRIMARY KEY, key TEXT, "channelId" UUID, "botId" UUID, kind TEXT, "messageSequence" BIGINT, payload JSONB, revoked BOOLEAN, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_channel_round" (id UUID PRIMARY KEY, "channelId" UUID, "triggerMessageId" UUID, "rootMessageId" UUID, "roundIndex" INT, "memberTurnOffset" INT, "initiatorBotId" UUID, status TEXT, "currentOrdinal" INT, "completedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_channel_delivery" (id UUID PRIMARY KEY, "roundId" UUID, "botId" UUID, ordinal INT, status TEXT, "runId" UUID, error TEXT, "startedAt" TIMESTAMPTZ, "completedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_channel_read_state" ("channelId" UUID PRIMARY KEY, "lastReadSequence" BIGINT, "lastReadNotificationSequence" BIGINT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_group_goal" (id UUID PRIMARY KEY, "channelId" UUID, title TEXT, criteria TEXT, status TEXT, stages JSONB, revision INT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_group_task_request" ("requestId" TEXT PRIMARY KEY, "taskId" UUID, "requestedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_run" (id UUID PRIMARY KEY, "botId" UUID, "conversationId" UUID, "userMessageId" UUID, "channelId" UUID, "deliveryId" UUID, "groupTaskId" UUID, "outcomeId" UUID, "outcomeWorkItemId" UUID, "outcomeThreadId" UUID, origin TEXT, status TEXT, "runtimeTurnId" TEXT, "runtimeEngine" TEXT, "runtimeAdapterId" TEXT, "ownershipEpoch" INT, "targetComputerId" UUID, "requiredIsolationRank" INT, "desktopRequired" BOOLEAN, "workingDirectory" TEXT, "externalSideEffectState" TEXT, "pauseReasonCode" TEXT, "requestProgress" JSONB, "requestNextCheckAt" TIMESTAMPTZ, "memoryReviewPending" BOOLEAN, "backgroundWorkPending" BOOLEAN, "inferenceProvider" TEXT, "inferenceModel" TEXT, "inferenceFallback" JSONB, error TEXT, "startedAt" TIMESTAMPTZ, "completedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_run_item" (id UUID PRIMARY KEY, "runId" UUID, kind TEXT, status TEXT, content JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_run_side_effect_record" (id UUID PRIMARY KEY, "actionId" TEXT, "runId" UUID, "botId" UUID, "computerId" UUID, "actionType" TEXT, classification TEXT, "targetSummary" TEXT, "externalRef" TEXT, status TEXT, "verificationDecision" TEXT, "verifiedByUserId" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_automation_result" ("runId" UUID PRIMARY KEY, message TEXT, "wakeRunId" UUID, "acknowledgedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_bot_run_lease" ("botId" UUID, scope TEXT, "runId" UUID, "ownerId" TEXT, "expiresAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_retired_agent" (id UUID PRIMARY KEY, "enterpriseId" TEXT, "sourceOwnerUserId" TEXT, "transferredEpoch" INT, "cleanupPending" BOOLEAN, "cleanupRunIds" JSONB, "nextCleanupAt" TIMESTAMPTZ, "lastError" TEXT, "retiredAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outbox_delivery" (id UUID PRIMARY KEY, target TEXT, topic TEXT, "entityId" TEXT, payload JSONB, status TEXT, attempts INT, "availableAt" TIMESTAMPTZ, "deliveredAt" TIMESTAMPTZ, error JSONB, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_push_device" (id UUID PRIMARY KEY, "installationId" TEXT, platform TEXT, "pushToken" TEXT, "authRequired" BOOLEAN, "authSessionId" TEXT, "apnsEnvironment" TEXT, "apnsTopic" TEXT, enabled BOOLEAN, "lastSeenAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_thread" (id UUID PRIMARY KEY, "outcomeId" UUID, "botId" UUID, role TEXT, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_thread_turn" (id UUID PRIMARY KEY, "threadId" UUID, "runId" UUID, "clientRequestId" TEXT, purpose TEXT, status TEXT, trigger TEXT, "triggerBy" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_human_action_card" ("workItemId" UUID PRIMARY KEY, purpose TEXT, prerequisites JSONB, steps JSONB, "inputFields" JSONB, "evidenceRequirements" JSONB, "references" JSONB, "requestedByWorkItemId" UUID, "sourceDecisionId" UUID, draft JSONB, "startedBy" TEXT, "startedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_human_receipt" (id UUID PRIMARY KEY, "workItemId" UUID, "outcomeId" UUID, sequence INT, "submittedBy" TEXT, payload JSONB, "assetRefs" JSONB, "sourceRefs" JSONB, observations TEXT, status TEXT, "reviewComment" TEXT, "submittedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_output" (id UUID PRIMARY KEY, "outcomeId" UUID, "workItemId" UUID, "runId" UUID, kind TEXT, title TEXT, content TEXT, "contentRef" TEXT, "assetRef" JSONB, "fileMeta" JSONB, "dedupeKey" TEXT, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_review" (id UUID PRIMARY KEY, "outcomeId" UUID, "contractRevisionId" UUID, "criterionId" UUID, sequence INT, result TEXT, "evidenceIds" JSONB, "userConfirmed" BOOLEAN, comment TEXT, "reviewedBy" TEXT, "reviewedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_auto_accept_rule" (id UUID PRIMARY KEY, "ownerId" TEXT, name TEXT, "routineId" UUID, "botId" UUID, "sourceKind" TEXT, enabled BOOLEAN, "matchCount" INT, "lastMatchedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_routine_revision" (id UUID PRIMARY KEY, "routineId" UUID, revision INT, name TEXT, prompt TEXT, "scheduleText" TEXT, "scheduleKind" TEXT, "timezoneMode" TEXT, timezone TEXT, enabled BOOLEAN, source TEXT, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_routine_execution" (id UUID PRIMARY KEY, "routineId" UUID, "routineRevisionId" UUID, "runId" UUID, "channelMessageId" UUID, kind TEXT, status TEXT, "dedupeKey" TEXT, "scheduledFor" TIMESTAMPTZ, "startedAt" TIMESTAMPTZ, "completedAt" TIMESTAMPTZ, error TEXT, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_calendar_feed_token" (id UUID PRIMARY KEY, "userId" TEXT, "tokenHash" TEXT, name TEXT, kinds TEXT[], "includeLinks" BOOLEAN, "revokedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_search_document" (id TEXT PRIMARY KEY, kind TEXT, "entityId" TEXT, "botId" UUID, title TEXT, content TEXT, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_plugin_source" (id UUID PRIMARY KEY, name TEXT, url TEXT, status TEXT, "refreshedAt" TIMESTAMPTZ, manifest JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_plugin_draft" (id UUID PRIMARY KEY, name TEXT, "sourceUrl" TEXT, definition JSONB, "archiveSha256" TEXT, warnings JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_plugin_invocation" (id UUID PRIMARY KEY, "callId" TEXT, "connectionId" UUID, "botId" UUID, "runId" UUID, "toolName" TEXT, status TEXT, "durationMs" INT, error JSONB, "startedAt" TIMESTAMPTZ, "completedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_plugin_work_item" (id UUID PRIMARY KEY, "connectionId" UUID, "externalId" TEXT, "agentType" TEXT, "botId" UUID, state TEXT, attention TEXT, title TEXT, "updatedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_plugin_activity" (id UUID PRIMARY KEY, "installationId" UUID, "connectionId" UUID, "botId" UUID, kind TEXT, summary TEXT, metadata JSONB, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_external_channel_mapping" (id UUID PRIMARY KEY, platform TEXT, "connectionId" UUID, "peerId" TEXT, "botId" UUID, "channelId" UUID, "lastInboundAt" TIMESTAMPTZ, "windowReminderSentAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_external_message_receipt" (id UUID PRIMARY KEY, "connectionId" UUID, "providerMessageId" TEXT, "payloadHash" TEXT, "channelMessageId" UUID, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_external_outbound_delivery" (id UUID PRIMARY KEY, "connectionId" UUID, "mappingId" UUID, "callId" TEXT, "channelMessageId" UUID, status TEXT, "deliveryLeaseOwner" TEXT, "deliveryLeaseExpiresAt" TIMESTAMPTZ, "providerMessageId" TEXT, "providerResult" JSONB, "errorMessage" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_computer_network_policy_approval" (id UUID PRIMARY KEY, "botId" UUID, "channelId" UUID, "sourceRunId" UUID, "sourceCallId" TEXT, "computerId" UUID, "widgetMessageId" UUID, "expectedRevision" INT, mode TEXT, rules JSONB, status TEXT, "expiresAt" TIMESTAMPTZ, "approvedAt" TIMESTAMPTZ, "consumedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_voice_session" (id UUID PRIMARY KEY, "botId" UUID, "conversationId" UUID, "channelId" UUID, "participantBotIds" JSONB, provider TEXT, voice TEXT, "clientPlatform" TEXT, "clientInstanceId" TEXT, status TEXT, "endedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_voice_turn" (id UUID PRIMARY KEY, "sessionId" UUID, generation BIGINT, "speakerBotId" UUID, status TEXT, transcript TEXT, "completedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_host_machine" ("machineId" TEXT PRIMARY KEY, "deviceKind" TEXT, "hardwareFingerprint" TEXT, label TEXT, transport TEXT, "bridgeUrl" TEXT, "credentialHash" TEXT, "authSessionId" TEXT, enabled BOOLEAN, "messagesEnabled" BOOLEAN, "screenEnabled" BOOLEAN, "lastSeenAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_host_machine_grant" (id UUID PRIMARY KEY, "machineId" TEXT, "ownerUserId" TEXT, "scopeType" TEXT, "scopeId" TEXT, "allowedCapabilities" TEXT[], "allowBrowserEgress" BOOLEAN, "expiresAt" TIMESTAMPTZ, "revokedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_model_usage_record" (id UUID PRIMARY KEY, "invocationId" TEXT, "spaceMode" TEXT, "spaceId" TEXT, "ownerUserId" TEXT, "botId" UUID, "ownershipEpoch" INT, "runId" UUID, "subagentId" UUID, capability TEXT, "taskType" TEXT, "runtimeEngine" TEXT, "adapterId" TEXT, "providerId" TEXT, "modelId" TEXT, "usageStatus" TEXT, "inputTokens" BIGINT, "outputTokens" BIGINT, "cachedInputTokens" BIGINT, "cacheWriteTokens" BIGINT, "reasoningTokens" BIGINT, "costMicros" BIGINT, "reportedToHubAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_bot_handover_record" ("handoverId" TEXT PRIMARY KEY, "botId" UUID, "enterpriseId" TEXT, direction TEXT, "triggerType" TEXT, "sourceOwnerUserId" TEXT, "targetOwnerUserId" TEXT, "sourceEpoch" INT, "targetEpoch" INT, status TEXT, "idempotencyKey" TEXT, "bundleSha256" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_channel_binding" (id UUID PRIMARY KEY, "channelId" UUID, "enterpriseId" TEXT, "hubChannelId" TEXT, "projectId" TEXT, "lastSyncedSequence" BIGINT, "historyVisibleFromSeq" BIGINT, "memberRole" TEXT, permissions JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_delegation_auto_accept_rule" (id UUID PRIMARY KEY, "enterpriseId" TEXT, "ownerUserId" TEXT, name TEXT, "hubRuleId" TEXT, "allowedSenderUserIds" TEXT[], "allowedProjectIds" TEXT[], "maxRiskLevel" TEXT, "executorBotId" UUID, enabled BOOLEAN, "expiresAt" TIMESTAMPTZ, "matchCount" INT, "lastMatchedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_collab_inbox_event" (id UUID PRIMARY KEY, "hubEventId" TEXT, "enterpriseId" TEXT, "eventType" TEXT, "hubDelegationId" TEXT, "hubChannelId" TEXT, payload JSONB, status TEXT, "processedAt" TIMESTAMPTZ, "createdAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_collab_outbox" (id UUID PRIMARY KEY, "deliveryKey" TEXT, "enterpriseId" TEXT, topic TEXT, "entityId" TEXT, payload JSONB, status TEXT, attempts INT, "availableAt" TIMESTAMPTZ, "deliveredAt" TIMESTAMPTZ, error JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_template_provenance" (id UUID PRIMARY KEY, "entityType" TEXT, "entityId" TEXT, "spaceId" TEXT, "templateId" TEXT, "templateVersion" TEXT, "policyVersion" TEXT, "policyStatus" TEXT, "reauthSummary" JSONB, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_outcome_handover_manifest" (id UUID PRIMARY KEY, "outcomeId" UUID, "enterpriseId" TEXT, "outcomeRef" TEXT, "ownerUserId" TEXT, "manifestRevision" INT, payload JSONB, "contentHash" TEXT, "syncStatus" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_skill_installation" (id UUID PRIMARY KEY, "enterpriseId" TEXT, "ownerUserId" TEXT, "assetId" TEXT, "assetKey" TEXT, "assetName" TEXT, "assetVersion" TEXT, "scopeType" TEXT, "botId" UUID, "savedSkillSlug" TEXT, "contentSha256" TEXT, "policyStatus" TEXT, "lastPolicyVersion" TEXT, "installedAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
        CREATE TABLE "botseat_enterprise_knowledge_mount" (id UUID PRIMARY KEY, "enterpriseId" TEXT, "botId" UUID, "assetId" TEXT, "assetKey" TEXT, "fileId" TEXT, "originalFilename" TEXT, "normalizedFilename" TEXT, "normalizedFormat" TEXT, "localRelPath" TEXT, sha256 TEXT, "policyStatus" TEXT, "createdAt" TIMESTAMPTZ, "updatedAt" TIMESTAMPTZ);
    "#;
    sqlx::raw_sql(extra_ddl).execute(pool).await.unwrap();

    let thread_id = new_uuid_v7();
    let routine_rev_id = new_uuid_v7();
    let voice_sess_id = new_uuid_v7();
    let mapping_id = new_uuid_v7();
    let first_msg_id: uuid::Uuid = sqlx::query_scalar(
        r#"SELECT id FROM "botseat_channel_message" ORDER BY sequence ASC LIMIT 1"#,
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let round_id = new_uuid_v7();

    sqlx::query(r#"INSERT INTO "botseat_feature_settings" VALUES ('default', true, 2, $1)"#)
        .bind(settings_ts)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_todo_item" VALUES ($1, 't1', 'Check migration', 'completed', 0, $2, $2)"#)
        .bind(bot_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_memory_revision" VALUES ('agent:core', 3)"#)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_channel_notification" VALUES (5, 'notif-5', $1, $2, 'reply', 10, '{}'::jsonb, false, $3)"#)
        .bind(channel_id).bind(bot_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_channel_round" VALUES ($1, $2, $3, $3, 1, 0, $4, 'completed', 1, $5, $5, $5)"#)
        .bind(round_id).bind(channel_id).bind(first_msg_id).bind(bot_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_channel_delivery" VALUES ($1, $2, $3, 0, 'completed', $4, NULL, $5, $5, $5, $5)"#)
        .bind(new_uuid_v7()).bind(round_id).bind(bot_id).bind(run_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_group_task_request" VALUES ('gt-req-1', $1, $2)"#)
        .bind(group_task_id)
        .bind(now)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_run" VALUES ($1, $2, $3, NULL, $4, NULL, $5, $6, $7, NULL, 'outcome', 'completed', NULL, 'native', NULL, 1, NULL, 0, false, NULL, 'none', NULL, NULL, NULL, false, false, 'openai', 'gpt-5', NULL, NULL, $8, $8, $8, $8)"#)
        .bind(run_id).bind(bot_id).bind(conv_id).bind(channel_id).bind(group_task_id).bind(outcome_id).bind(wi_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_run_item" VALUES ($1, $2, 'agent_message', 'completed', '{"text":"done"}'::jsonb, $3, $3)"#)
        .bind(new_uuid_v7()).bind(run_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_bot_run_lease" VALUES ($1, 'foreground', $2, 'legacy-w1', $3, $4)"#,
    )
    .bind(bot_id)
    .bind(run_id)
    .bind(now + ChronoDuration::minutes(5))
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_thread" VALUES ($1, $2, $3, 'planner', $4)"#)
        .bind(thread_id)
        .bind(outcome_id)
        .bind(bot_id)
        .bind(now)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_thread_turn" VALUES ($1, $2, $3, 'turn-req-1', 'plan', 'completed', 'user', $4, $5, $5)"#)
        .bind(new_uuid_v7()).bind(thread_id).bind(run_id).bind(user_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_output" VALUES ($1, $2, $3, $4, 'file', 'Spec PDF', NULL, '/workspace/spec.pdf', $5, '{"fileName":"q4-spec.pdf"}'::jsonb, 'out-dedupe-1', $6)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(wi_id).bind(run_id).bind(asset1_ref).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_outcome_review" VALUES ($1, $2, $3, $4, 1, 'PASS', '[]'::jsonb, true, 'verified', $5, $6)"#)
        .bind(new_uuid_v7()).bind(outcome_id).bind(rev_id).bind(crit_id).bind(user_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_routine_revision" VALUES ($1, $2, 1, 'Daily', 'Summarize', 'daily', 'cron', 'user', 'UTC', true, 'user', $3)"#)
        .bind(routine_rev_id).bind(routine_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_routine_execution" VALUES ($1, $2, $3, $4, NULL, 'scheduled', 'completed', 'exec-1', $5, $5, $5, NULL, $5)"#)
        .bind(new_uuid_v7()).bind(routine_id).bind(routine_rev_id).bind(run_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_search_document" VALUES ('search-doc-1', 'outcome', $1, $2, 'Ship Rust Rewrite', 'PG17 83 tables', $3)"#)
        .bind(outcome_id.to_string()).bind(bot_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_external_channel_mapping" VALUES ($1, 'feishu', $2, 'oc_chat_1', $3, $4, $5, NULL, $5, $5)"#)
        .bind(mapping_id).bind(plugin_conn_id).bind(bot_id).bind(channel_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_external_outbound_delivery" VALUES ($1, $2, $3, 'out-key-1', NULL, 'delivered', NULL, NULL, 'prov-1', '{}'::jsonb, NULL, $4, $4)"#)
        .bind(new_uuid_v7()).bind(plugin_conn_id).bind(mapping_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_voice_session" VALUES ($1, $2, $3, $4, '[]'::jsonb, 'openai', 'alloy', 'macos', 'inst-1', 'ended', $5, $5, $5)"#)
        .bind(voice_sess_id).bind(bot_id).bind(conv_id).bind(channel_id).bind(now).execute(pool).await.unwrap();
    sqlx::query(
        r#"INSERT INTO "botseat_voice_turn" VALUES ($1, $2, 1, $3, 'completed', 'hi', $4, $4)"#,
    )
    .bind(new_uuid_v7())
    .bind(voice_sess_id)
    .bind(bot_id)
    .bind(now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "botseat_host_machine" VALUES ('macbook-pro-1', 'desktop', 'hw-fp-raw', 'MacBook Pro', 'ws', NULL, 'cred-hash', 'old-sess-1', true, true, true, $1, $1, $1)"#)
        .bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_host_machine_grant" VALUES ($1, 'macbook-pro-1', $2, 'bot', $3, ARRAY['host_shell'], false, NULL, NULL, $4, $4)"#)
        .bind(new_uuid_v7()).bind(user_id).bind(bot_id.to_string()).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_enterprise_collab_outbox" VALUES ($1, 'out-evt-1', 'ent-42', 'delegation.delivered', 'hub-del-77', '{}'::jsonb, 'delivered', 1, $2, $2, NULL, $2, $2)"#)
        .bind(new_uuid_v7()).bind(now).execute(pool).await.unwrap();
    sqlx::query(r#"INSERT INTO "botseat_template_provenance" VALUES ($1, 'bot', $2, 'ent-42', 'tpl-ops', '1.0.0', 'p1', 'active', '{}'::jsonb, $3, $3)"#)
        .bind(new_uuid_v7()).bind(bot_id.to_string()).bind(now).execute(pool).await.unwrap();
}
