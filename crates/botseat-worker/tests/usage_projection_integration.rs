//! Ephemeral PostgreSQL 17 integration test proving P1-2 end-to-end:
//! `usage.reported` job enqueued in `job_queue` -> `WorkerRuntime` claims and projects it into
//! `model_usage_records` -> periodic `enterprise-usage-flush` uploads to local Mock Hub ->
//! `reported_to_hub_at` is set and subsequent ticks are strictly idempotent (zero duplicates).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{AccountingStatus, JobQueueName, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::EnqueueJob;
use botseat_db::{
    JobQueueRepo, ModelUsageRepo, PgPoolFactory, run_migrations, validate_test_database_url,
};
use botseat_worker::{UsageReportedEvent, WorkerConfig, WorkerRuntime};
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_wk8_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    let report = run_migrations(&pool).await.unwrap();
    assert_eq!(
        report.table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

#[tokio::test]
async fn worker_consumes_usage_reported_queue_and_periodically_flushes_to_hub_idempotently() {
    let pool = isolated_pool().await;
    let queue_repo = JobQueueRepo::new(pool.clone());
    let usage_repo = ModelUsageRepo::new(pool.clone());

    let uploaded: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let uploaded_ref = Arc::clone(&uploaded);

    let mock_hub = Router::new().route(
        "/api/v1/models/usage-reports",
        post(move |Json(body): Json<Value>| {
            let store = Arc::clone(&uploaded_ref);
            async move {
                if let Some(arr) = body.get("reports").and_then(Value::as_array) {
                    store.lock().unwrap().extend(arr.iter().cloned());
                }
                Json(json!({ "accepted": true }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_hub).await;
    });

    let inv_id = format!("wk-usage-{}", new_uuid_v7());
    let ev = UsageReportedEvent {
        invocation_id: inv_id.clone(),
        space_mode: SpaceType::Enterprise,
        space_id: "ent-worker-test".to_owned(),
        owner_user_id: "emp-42".to_owned(),
        bot_id: None,
        run_id: None,
        subagent_id: None,
        capability: "chat".to_owned(),
        run_origin: Some("dm".to_owned()),
        has_routine_origin: false,
        used_cloud_computer_tool: false,
        runtime_engine: "native".to_owned(),
        adapter_id: Some("pure-rust".to_owned()),
        provider_id: "openai".to_owned(),
        model_id: "gpt-5".to_owned(),
        accounting_status: AccountingStatus::Known,
        input_tokens: Some(321),
        output_tokens: Some(99),
        cache_read_tokens: Some(12),
        cache_write_tokens: None,
        reasoning_tokens: Some(45),
        cost_micros: None,
        created_at: None,
    };

    let job = queue_repo
        .enqueue(&EnqueueJob::new(
            JobQueueName::TranscriptProject,
            json!({ "event": "usage.reported", "payload": ev }),
        ))
        .await
        .unwrap();

    let cfg = WorkerConfig {
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-tok-worker".to_owned()),
        enterprise_usage_flush_interval: Duration::from_millis(120),
        ..WorkerConfig::default()
    };
    let runtime = Arc::new(WorkerRuntime::new(pool.clone(), cfg, None, None, None));
    let cancel = CancellationToken::new();
    let handle = runtime.start(cancel.clone());

    // Wait until the queue job is completed AND periodic flush marks reported_to_hub_at
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(rec)) = usage_repo.get_by_invocation_id(&inv_id).await
            && rec.reported_to_hub_at.is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for WorkerRuntime to project and flush usage.reported job"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    // Let 2 more flush intervals elapse to prove idempotency (zero duplicate Hub reports)
    tokio::time::sleep(Duration::from_millis(320)).await;

    cancel.cancel();
    assert!(handle.wait_drained(Duration::from_secs(5)).await);

    let done_job = queue_repo.get(job.id).await.unwrap().unwrap();
    assert_eq!(done_job.status.as_str(), "completed");

    let stored = usage_repo
        .get_by_invocation_id(&inv_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.provider_id, "hub-managed");
    assert_eq!(stored.model_id, "");
    assert_eq!(stored.input_tokens, Some(321));
    assert_eq!(stored.output_tokens, Some(99));
    assert!(stored.reported_to_hub_at.is_some());

    let reports = uploaded.lock().unwrap().clone();
    assert_eq!(
        reports.len(),
        1,
        "idempotent periodic flush must upload each invocation exactly once"
    );
    assert_eq!(reports[0]["invocationId"], inv_id);
    assert_eq!(reports[0]["runtimeEngine"], "native");
    assert_eq!(reports[0]["inputTokens"], 321);
    assert_eq!(reports[0]["outputTokens"], 99);
}
