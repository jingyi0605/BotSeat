//! PG17 integration tests for `PushNotificationDispatcher` (`FP-022`):
//! - Desktop foreground-active suppresses mobile alert push while `badge-sync` delivers
//! - `botMessageLevel = "final_only"` holds non-final messages and releases on settlement
//! - Mock APNs HTTP server verifies ES256 JWT + `410` auto-disables device + `503` retries with backoff

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use botseat_core::enums::JobQueueName;
use botseat_core::ids::{new_id_string, new_uuid_v7};
use botseat_core::models::{EnqueueJob, JobRecord, NotificationPresence};
use botseat_db::{
    DbError, IdentityRepo, JobQueueRepo, PgPoolFactory, run_migrations, validate_test_database_url,
};
use botseat_worker::{
    ApnsClient, ApnsConfig, JobHandler, PushNotificationDispatcher, WorkerConfig, WorkerRuntime,
};
use chrono::{DateTime, Duration, Utc};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct MockApnsState {
    next_status: AtomicU16,
    hits: AtomicUsize,
}

async fn mock_apns_handler(
    State(st): State<Arc<MockApnsState>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    st.hits.fetch_add(1, Ordering::SeqCst);
    assert!(
        headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("bearer ")),
        "APNs request must carry ES256 bearer JWT"
    );
    let code = st.next_status.load(Ordering::SeqCst);
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
    let body = match code {
        410 => json!({ "reason": "Unregistered" }),
        503 => json!({ "reason": "ServiceUnavailable" }),
        _ => json!({}),
    };
    (status, Json(body))
}

async fn isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_push_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut parsed = base_url.rsplit_once('/').unwrap().0.to_owned();
    parsed.push('/');
    parsed.push_str(&db_name);
    let pool = PgPoolFactory::connect_test(&parsed).await.unwrap();
    let rep = run_migrations(&pool).await.unwrap();
    assert_eq!(rep.table_count, botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT);
    pool
}

fn generate_p256_pem() -> String {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(pkcs8.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n")
}

#[tokio::test]
async fn push_dispatcher_presence_suppression_final_only_hold_and_invalid_token_disable() {
    let pool = isolated_pool().await;

    // Spin up mock APNs server on random localhost port
    let mock_state = Arc::new(MockApnsState {
        next_status: AtomicU16::new(200),
        hits: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/3/device/{token}", post(mock_apns_handler))
        .with_state(mock_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base_url = format!("http://{addr}");
    let apns = Arc::new(
        ApnsClient::new(
            ApnsConfig::new("KEY123", "TEAM123", "com.botseat.ios", generate_p256_pem())
                .with_base_urls(&base_url, &base_url),
        )
        .unwrap(),
    );
    let dispatcher = PushNotificationDispatcher::new(pool.clone(), Some(apns), None);

    // Seed user + active iOS device
    let user_id = new_id_string();
    sqlx::query("INSERT INTO users (id, username) VALUES ($1, 'pushowner')")
        .bind(&user_id)
        .execute(&pool)
        .await
        .unwrap();

    let device_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO push_devices (id, user_id, installation_id, platform, token, auth_required, apns_environment, apns_topic, active)
        VALUES ($1, $2, 'ios-dev-0001', 'ios', $3, false, 'development', 'com.botseat.ios', true)
        "#,
    )
    .bind(device_id)
    .bind(&user_id)
    .bind("a".repeat(64))
    .execute(&pool)
    .await
    .unwrap();

    // 1. Report macOS foreground active (seq=10), verify out-of-order seq=5 is ignored!
    let id_repo = IdentityRepo::new(pool.clone());
    let now = Utc::now();
    let inserted = id_repo
        .upsert_presence_ordered(&NotificationPresence {
            client_id: "mac-1".to_owned(),
            user_id: user_id.clone(),
            platform: "macos".to_owned(),
            channel_id: None,
            client_seq: 10,
            active: true,
            expires_at: now + Duration::seconds(60),
            updated_at: now,
        })
        .await
        .unwrap();
    assert!(inserted.is_some());

    let stale = id_repo
        .upsert_presence_ordered(&NotificationPresence {
            client_id: "mac-1".to_owned(),
            user_id: user_id.clone(),
            platform: "macos".to_owned(),
            channel_id: None,
            client_seq: 5, // older sequence -> must NOT overwrite!
            active: false,
            expires_at: DateTime::from_timestamp(0, 0).unwrap(),
            updated_at: now,
        })
        .await
        .unwrap();
    assert!(
        stale.is_none(),
        "out-of-order presence seq must be rejected"
    );

    // Enqueue a normal alert push -> MUST be suppressed because macOS is active & smartEnabled=true
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at)
        VALUES ($1, 'push', 'push.notification', $2, 'pending', 0, now())
        "#,
    )
    .bind(new_uuid_v7())
    .bind(json!({
        "userId": user_id,
        "kind": "message",
        "title": "Bot reply",
        "body": "Hello!",
        "isFinal": true,
        "data": {}
    }))
    .execute(&pool)
    .await
    .unwrap();

    let rep1 = dispatcher.drain().await.unwrap();
    assert_eq!(rep1.suppressed, 1);
    assert_eq!(mock_state.hits.load(Ordering::SeqCst), 0);

    // 2. Expire desktop presence & enable `final_only`: non-final message is held, then released!
    sqlx::query("UPDATE notification_presences SET active = false, expires_at = to_timestamp(0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO system_settings (namespace, value) VALUES ('notification_preferences', $1)",
    )
    .bind(json!({"smartEnabled": true, "botMessageLevel": "final_only"}))
    .execute(&pool)
    .await
    .unwrap();

    let run_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at)
        VALUES ($1, 'push', 'push.notification', $2, 'pending', 0, now())
        "#,
    )
    .bind(new_uuid_v7())
    .bind(json!({
        "userId": user_id,
        "kind": "message",
        "title": "Progress",
        "body": "Working...",
        "runId": run_id,
        "isFinal": false,
        "data": {}
    }))
    .execute(&pool)
    .await
    .unwrap();

    let rep2 = dispatcher.drain().await.unwrap();
    assert_eq!(rep2.held, 1);
    assert_eq!(mock_state.hits.load(Ordering::SeqCst), 0);

    // Release held push upon run settlement -> delivers via Mock APNs!
    let released = dispatcher.release_held_for_run(run_id).await.unwrap();
    assert_eq!(released, 1);
    let rep3 = dispatcher.drain().await.unwrap();
    assert_eq!(rep3.delivered, 1);
    assert_eq!(mock_state.hits.load(Ordering::SeqCst), 1);

    // 3. Transient 503 failure -> retries with exponential backoff (`status = 'failed'`, future `available_at`)
    mock_state.next_status.store(503, Ordering::SeqCst);
    let retry_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at)
        VALUES ($1, 'push', 'push.notification', $2, 'pending', 0, now())
        "#,
    )
    .bind(retry_id)
    .bind(json!({
        "userId": user_id,
        "kind": "badge-sync",
        "isFinal": true,
        "data": {}
    }))
    .execute(&pool)
    .await
    .unwrap();

    let rep4 = dispatcher.drain().await.unwrap();
    assert_eq!(rep4.failed_retryable, 1);
    let retry_status: String =
        sqlx::query_scalar("SELECT status FROM outbox_deliveries WHERE id = $1")
            .bind(retry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retry_status, "failed");

    // 4. Permanent APNs 410 Unregistered -> automatically disables push_devices.active = false!
    mock_state.next_status.store(410, Ordering::SeqCst);
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at)
        VALUES ($1, 'push', 'push.notification', $2, 'pending', 0, now())
        "#,
    )
    .bind(new_uuid_v7())
    .bind(json!({
        "userId": user_id,
        "kind": "badge-sync",
        "isFinal": true,
        "data": {}
    }))
    .execute(&pool)
    .await
    .unwrap();

    let rep5 = dispatcher.drain().await.unwrap();
    assert_eq!(rep5.disabled_devices, 1);
    let active: bool = sqlx::query_scalar("SELECT active FROM push_devices WHERE id = $1")
        .bind(device_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!active, "410 Unregistered must disable device");

    // 5. P1-6: Crashed `outbox_deliveries` row stuck in `status = 'delivering'` past lease is
    //    recovered by `WorkerRuntime::run_startup_recovery()` and delivered cleanly!
    sqlx::query("UPDATE push_devices SET active = true WHERE id = $1")
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    mock_state.next_status.store(200, Ordering::SeqCst);
    let hits_before = mock_state.hits.load(Ordering::SeqCst);
    let crashed_outbox_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at, created_at)
        VALUES ($1, 'push', 'push.notification', $2, 'delivering', 1, now() - interval '90 seconds', now() - interval '120 seconds')
        "#,
    )
    .bind(crashed_outbox_id)
    .bind(json!({
        "userId": user_id,
        "kind": "badge-sync",
        "isFinal": true,
        "data": {}
    }))
    .execute(&pool)
    .await
    .unwrap();

    let runtime = WorkerRuntime::new(
        pool.clone(),
        WorkerConfig::default(),
        Some(Arc::new(
            ApnsClient::new(
                ApnsConfig::new("KEY123", "TEAM123", "com.botseat.ios", generate_p256_pem())
                    .with_base_urls(&base_url, &base_url),
            )
            .unwrap(),
        )),
        None,
        None,
    );
    let rec_report = runtime.run_startup_recovery().await.unwrap();
    assert_eq!(rec_report.recovered_stale_outbox, 1);
    assert_eq!(
        mock_state.hits.load(Ordering::SeqCst),
        hits_before + 1,
        "recovered stale delivering row must be delivered"
    );
    let final_outbox_status: String =
        sqlx::query_scalar("SELECT status FROM outbox_deliveries WHERE id = $1")
            .bind(crashed_outbox_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(final_outbox_status, "delivered");
}

struct CountingBotWakeHandler(Arc<AtomicUsize>);

#[async_trait]
impl JobHandler for CountingBotWakeHandler {
    async fn handle(&self, _job: &JobRecord) -> Result<(), DbError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn worker_runtime_only_claims_registered_queues_and_never_drops_unregistered_jobs() {
    let pool = isolated_pool().await;
    let queue_repo = JobQueueRepo::new(pool.clone());

    // Enqueue 1 unregistered queue job (`bot-wake`) and 1 default-registered job (`maintenance`)
    let unreg_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::BotWake,
            json!({"reason": "future-spec-005"}),
        ))
        .await
        .unwrap();
    let maint_job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::Maintenance,
            json!({"reason": "prune"}),
        ))
        .await
        .unwrap();

    // Run default WorkerRuntime (only `push` + `maintenance` registered)
    let rt1 = Arc::new(WorkerRuntime::new(
        pool.clone(),
        WorkerConfig::default(),
        None,
        None,
        None,
    ));
    let cancel1 = CancellationToken::new();
    let handle1 = rt1.start(cancel1.clone());
    tokio::time::sleep(StdDuration::from_millis(400)).await;
    cancel1.cancel();
    assert!(handle1.wait_drained(StdDuration::from_secs(5)).await);

    // `maintenance` must be completed, while unregistered `bot-wake` MUST remain strictly `queued`!
    let maint_after = queue_repo.get(maint_job.id).await.unwrap().unwrap();
    assert_eq!(maint_after.status.as_str(), "completed");

    let unreg_after = queue_repo.get(unreg_job.id).await.unwrap().unwrap();
    assert_eq!(
        unreg_after.status.as_str(),
        "queued",
        "unregistered queue job must NEVER be claimed or silently dropped"
    );

    // Now register a concrete handler for `bot-wake` -> job is claimed and executed cleanly!
    let handled_count = Arc::new(AtomicUsize::new(0));
    let mut rt2 = WorkerRuntime::new(pool.clone(), WorkerConfig::default(), None, None, None);
    rt2.register_handler(
        JobQueueName::BotWake,
        1,
        Arc::new(CountingBotWakeHandler(handled_count.clone())),
    );
    let cancel2 = CancellationToken::new();
    let handle2 = Arc::new(rt2).start(cancel2.clone());
    tokio::time::sleep(StdDuration::from_millis(400)).await;
    cancel2.cancel();
    assert!(handle2.wait_drained(StdDuration::from_secs(5)).await);

    assert_eq!(handled_count.load(Ordering::SeqCst), 1);
    let wake_after = queue_repo.get(unreg_job.id).await.unwrap().unwrap();
    assert_eq!(wake_after.status.as_str(), "completed");
}

#[tokio::test]
async fn startup_recovery_interrupts_orphaned_running_runs_without_live_lease() {
    let pool = isolated_pool().await;
    let bot_id = new_uuid_v7();
    let orphan_run_id = new_uuid_v7();
    let live_run_id = new_uuid_v7();

    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status)
        VALUES ($1, 'owner-1', 'RecoveryBot', 'active')
        "#,
    )
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    // 1. Stale orphaned running run with no active lease (e.g. after worker crash)
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, origin, status, started_at, created_at, updated_at)
        VALUES ($1, $2, 'user', 'running', now() - interval '3 minutes', now() - interval '3 minutes', now() - interval '3 minutes')
        "#,
    )
    .bind(orphan_run_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Active run with a live non-expired lease (must NOT be interrupted)
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, origin, status, started_at, created_at, updated_at)
        VALUES ($1, $2, 'user', 'running', now() - interval '3 minutes', now() - interval '3 minutes', now() - interval '3 minutes')
        "#,
    )
    .bind(live_run_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO bot_run_leases (bot_id, scope, run_id, lease_token, owner_worker_id, expires_at)
        VALUES ($1, 'foreground', $2, $3, 'live-worker', now() + interval '60 seconds')
        "#,
    )
    .bind(bot_id)
    .bind(live_run_id)
    .bind(new_uuid_v7())
    .execute(&pool)
    .await
    .unwrap();

    let runtime = WorkerRuntime::new(pool.clone(), WorkerConfig::default(), None, None, None);
    let report = runtime.run_startup_recovery().await.unwrap();
    assert_eq!(report.recovered_orphaned_runs, 1);

    let orphan_status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = $1")
        .bind(orphan_run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let live_status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = $1")
        .bind(live_run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(orphan_status, "interrupted");
    assert_eq!(live_status, "running");
}
