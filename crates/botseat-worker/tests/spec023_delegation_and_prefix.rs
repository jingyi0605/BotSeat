//! Real PG17 integration tests for Spec 023 Worker runtime:
//! 1. Orthogonal lease scopes (`foreground`, `side-chat:<id>`, `subagent:<id>`), 90s busy
//!    non-failing deferral (zero dead-letter, refunded attempts), and stale lease-token fencing.
//! 2. Cross-turn Layer 0–2 prefix stability (`tools_sha`, `system_sha`, `prompt_cache_key`),
//!    exact `user_message_id` sequence anchoring (zero message swallowing), temporary session
//!    isolation with shared memory, and `forget_memory_fact` invalidation across all scopes.
//! 3. Concurrent PG advisory resource mutexes (same-resource serialization vs distinct-resource
//!    parallelism, zero duplicate `bot_run_leases.run_id` rows).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{
    BotStatus, BotTaskDeliveryMode, EnterpriseLifecycle, JobQueueName, MemoryScope, MemoryTier,
    MemoryVisibility, SpaceType,
};
use botseat_core::group::routing::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::{Bot, EnqueueJob, InferenceProvider};
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use botseat_db::{
    AddMemoryInput, CreateSideChatInput, InferenceProviderRepo, InferenceSelectionSettings,
    JobQueueRepo, ModelSettingsRepo, PgPoolFactory, RuntimeRepo, Spec005BotRepo, Spec005ChatRepo,
    Spec005MemoryRepo, Spec023Repo, run_migrations, validate_test_database_url,
};
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::sandbox::concurrency::{
    GUI_RESOURCE_LOCK_NS, PgAdvisoryResourceGuard, SHARED_FILE_WRITE_LOCK_NS,
};
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn setup_ephemeral_pg() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL").expect(
        "Run via `bash scripts/test-db.sh -p botseat-worker --test spec023_delegation_and_prefix`",
    );
    validate_test_database_url(&base_url).expect("Refusing non-local test DB");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_{}", &suffix[..14]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut parsed = reqwest::Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

async fn seed_bot(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "owner-1".to_owned(),
        name: name.to_owned(),
        title: Some("助理".to_owned()),
        description: Some("Spec 023 test bot".to_owned()),
        instructions: "Be concise and helpful.".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: true,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Personal,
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
    let (_, dm_id) = bot_repo.create_bot_with_dm(&bot).await.unwrap();
    (bot_id, dm_id)
}

#[tokio::test]
async fn orthogonal_leases_90s_busy_deferral_zero_dead_letter_and_fencing() {
    let pool = setup_ephemeral_pg().await;
    let (bot_id, dm_id) = seed_bot(&pool, "并行测试").await;
    let runtime_repo = RuntimeRepo::new(pool.clone());
    let queue_repo = JobQueueRepo::new(pool.clone());

    let side_chat_id = new_uuid_v7();
    let sub1_id = new_uuid_v7();
    let sub2_id = new_uuid_v7();

    // 1. Acquire primary DM foreground + temporary session + 2 parallel subagents simultaneously!
    let r_fg = new_uuid_v7();
    let r_sc = new_uuid_v7();
    let r_s1 = new_uuid_v7();
    let r_s2 = new_uuid_v7();

    assert!(
        runtime_repo
            .acquire_bot_lease(
                bot_id,
                &BotLeaseScope::Foreground.as_scope_key(),
                r_fg,
                "worker-1",
                90,
            )
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        runtime_repo
            .acquire_bot_lease(
                bot_id,
                &BotLeaseScope::SideChat(side_chat_id).as_scope_key(),
                r_sc,
                "worker-1",
                90,
            )
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        runtime_repo
            .acquire_bot_lease(
                bot_id,
                &BotLeaseScope::Subagent(sub1_id).as_scope_key(),
                r_s1,
                "worker-1",
                90,
            )
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        runtime_repo
            .acquire_bot_lease(
                bot_id,
                &BotLeaseScope::Subagent(sub2_id).as_scope_key(),
                r_s2,
                "worker-1",
                90,
            )
            .await
            .unwrap()
            .is_some()
    );

    // Competing foreground run on the same primary DM MUST be rejected while foreground is held
    assert!(
        runtime_repo
            .acquire_bot_lease(
                bot_id,
                &BotLeaseScope::Foreground.as_scope_key(),
                new_uuid_v7(),
                "worker-2",
                90,
            )
            .await
            .unwrap()
            .is_none()
    );

    // 2. Simulate 90s busy deferral (10 consecutive claim + defer_without_attempt cycles):
    //    attempts must stay 0 (refunded every time), job NEVER enters dead_letter, and stale token fails!
    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "user_turn",
            "botId": bot_id,
            "channelId": dm_id,
            "userMessageId": new_uuid_v7(),
        }),
    );
    job.max_attempts = 3;
    let enqueued = queue_repo.enqueue(&job).await.unwrap();

    for _ in 0..10 {
        sqlx::query("UPDATE job_queue SET run_at = now() - interval '1 second' WHERE id = $1")
            .bind(enqueued.id)
            .execute(&pool)
            .await
            .unwrap();
        let claimed = queue_repo
            .claim_batch(&[JobQueueName::BotWake], "worker-1", 1, 30)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        let c = &claimed[0];
        let token = c.lease_token.unwrap();

        // Stale token MUST be fenced and return false
        let stale_ok = queue_repo
            .defer_without_attempt(c.id, new_uuid_v7(), 1, Some("bot_foreground_busy"))
            .await
            .unwrap();
        assert!(!stale_ok, "stale lease token must not defer job");

        // Real token refunds attempt and keeps job pending (zero dead_letter)
        let deferred = queue_repo
            .defer_without_attempt(c.id, token, 1, Some("bot_foreground_busy"))
            .await
            .unwrap();
        assert!(deferred);
    }

    let (status, attempts): (String, i32) =
        sqlx::query_as("SELECT status, attempts FROM job_queue WHERE id = $1")
            .bind(enqueued.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        status, "queued",
        "busy deferral must NEVER enter dead_letter"
    );
    assert_eq!(
        attempts, 0,
        "busy deferral must refund claim-time attempt increment"
    );
}

#[derive(Clone)]
struct RecordingLlmState {
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn recording_chat_completions(
    State(state): State<RecordingLlmState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    state.requests.lock().unwrap().push(body);
    let sse = concat!(
        "data: {\"id\":\"chatcmpl-spec023\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"收到，正在处理。\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-spec023\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":12,\"total_tokens\":132}}\n\n",
        "data: [DONE]\n\n"
    );
    ([(CONTENT_TYPE, "text/event-stream")], sse)
}

#[tokio::test]
async fn cross_turn_prefix_stability_message_anchoring_side_chat_isolation_and_forget_invalidation()
{
    let pool = setup_ephemeral_pg().await;
    let (bot_id, dm_id) = seed_bot(&pool, "前缀校验机器人").await;

    let rec_state = RecordingLlmState {
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(recording_chat_completions))
        .with_state(rec_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let prov_repo = InferenceProviderRepo::new(pool.clone());
    let now = Utc::now();
    prov_repo
        .upsert(&InferenceProvider {
            id: "mock-openai".to_owned(),
            display_name: "Mock OpenAI".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: format!("http://{addr}/v1"),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!(["mock-model"]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    ModelSettingsRepo::new(pool.clone())
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "mock-openai".to_owned(),
            model_id: "mock-model".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    // Seed shared long-term memory
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let (mem, _, _) = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "owner-1".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::BusinessApproved,
            fact: "共享长期偏好：先给结论再给细节".to_owned(),
            logical_id: Some("pref-concise".to_owned()),
            importance: 90.0,
            origin: "user".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            actor_user_id: Some("owner-1".to_owned()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let m1 = chat_repo
        .send_user_message_atomic(dm_id, "第一条消息：帮我总结方案A", Some("m1"), None, None)
        .await
        .unwrap()
        .message;
    // Second message already in DB BEFORE Turn 1 executes!
    let m2 = chat_repo
        .send_user_message_atomic(
            dm_id,
            "第二条消息：千万不能被第一轮吞掉",
            Some("m2"),
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    assert!(m2.sequence > m1.sequence);

    let llm = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: b"test-auth-secret-32-bytes-minimum!!".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), llm)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    // Execute Turn 1 targeting ONLY `m1.id`!
    let r1 = executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: dm_id,
            delivery_id: None,
            user_message_id: Some(m1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();
    assert!(!r1.partial);

    // Turn 1 must anchor `through_channel_seq` at m1.sequence (never swallowing m2)
    let ctx_after_t1 = chat_repo
        .get_or_create_context_session(bot_id, "channel", &dm_id.to_string())
        .await
        .unwrap();
    let replay_entries = ctx_after_t1
        .prompt_snapshot
        .get("modelReplayLog")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let through_after_t1 = replay_entries
        .iter()
        .filter_map(|e| e.get("throughChannelSeq").and_then(Value::as_i64))
        .max()
        .unwrap_or(0);
    assert_eq!(
        through_after_t1, m1.sequence,
        "Turn 1 through_channel_seq must anchor strictly at m1.sequence, never swallowing m2"
    );

    // Execute Turn 2 targeting `m2.id`
    let _r2 = executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: dm_id,
            delivery_id: None,
            user_message_id: Some(m2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Create a temporary session for the SAME bot and run Turn 1 there
    let spec23 = Spec023Repo::new(pool.clone());
    let sc = spec23
        .create_side_chat(&CreateSideChatInput {
            bot_id,
            owner_user_id: "owner-1".to_owned(),
            ownership_epoch: 1,
            client_id: "sc-prefix-1".to_owned(),
            name: Some("价格讨论".to_owned()),
            initial_message: Some("临时会话里单独讨论价格".to_owned()),
            delivery_mode: BotTaskDeliveryMode::Panel,
        })
        .await
        .unwrap();
    let sc_msg = sc.initial_message.unwrap();
    let _r_sc = executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: sc.channel.id,
            delivery_id: None,
            user_message_id: Some(sc_msg.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Inspect recorded outbound main chat LLM payloads (excluding tool-less background memory extraction)
    let reqs: Vec<Value> = rec_state
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            r.get("tools")
                .and_then(Value::as_array)
                .is_some_and(|t| !t.is_empty())
        })
        .cloned()
        .collect();
    assert_eq!(reqs.len(), 3);

    let tools_sha_1 = sha256_short_hex(&canonical_json_string(&reqs[0]["tools"]));
    let tools_sha_2 = sha256_short_hex(&canonical_json_string(&reqs[1]["tools"]));
    assert_eq!(
        tools_sha_1, tools_sha_2,
        "DM tools_sha must stay byte-identical across turns"
    );

    let sys_1 = reqs[0]["messages"][0]["content"].as_str().unwrap();
    let sys_2 = reqs[1]["messages"][0]["content"].as_str().unwrap();
    assert_eq!(
        sha256_short_hex(sys_1),
        sha256_short_hex(sys_2),
        "DM Layer 0/1 system_sha must stay byte-identical across turns"
    );
    assert_eq!(
        reqs[0]["prompt_cache_key"], reqs[1]["prompt_cache_key"],
        "DM prompt_cache_key must stay identical within the same compaction epoch"
    );

    // Turn 1 must NOT contain m2's text anywhere in messages
    assert!(
        !reqs[0]["messages"]
            .to_string()
            .contains("千万不能被第一轮吞掉"),
        "Turn 1 prompt must NEVER swallow queued m2"
    );
    // Zero mid-loop `role = "system"` messages after index 0
    for (idx, req) in reqs.iter().enumerate() {
        let msgs = req["messages"].as_array().unwrap();
        for (i, m) in msgs.iter().enumerate() {
            if i > 0 {
                assert_ne!(
                    m["role"].as_str(),
                    Some("system"),
                    "req #{idx} msg #{i} must not inject role=system mid-conversation"
                );
            }
        }
    }

    // Temporary session uses distinct cache key, keeps its own channel_messages separate from DM,
    // shares bot's long-term memory, and auto-recalls the bot's main DM snapshot strictly in Layer 3!
    assert_ne!(
        reqs[2]["prompt_cache_key"], reqs[0]["prompt_cache_key"],
        "temporary session must have its own prompt_cache_key"
    );
    assert!(
        !reqs[2]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("方案A"),
        "main DM snapshot must stay out of Layer 0/1 system prompt"
    );
    let side_chat_user_msg = reqs[2]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        side_chat_user_msg.contains("<referenced-sessions>")
            && side_chat_user_msg.contains("方案A"),
        "temporary session must automatically recall main DM via untrusted <referenced-sessions> snapshot"
    );
    let side_chat_history = chat_repo
        .list_history(sc.channel.id, None, 20)
        .await
        .unwrap();
    assert!(
        !side_chat_history
            .iter()
            .any(|m| m.content.contains("方案A")),
        "temporary session channel_messages must remain separate from main DM history"
    );
    assert!(
        reqs[2]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("共享长期偏好：先给结论再给细节")
    );

    // Forgetting a memory fact must increment compaction_epoch across BOTH DM & side chat sessions!
    let epochs_before: Vec<(String, i32)> = sqlx::query_as(
        "SELECT scope_id, compaction_epoch FROM context_sessions WHERE bot_id = $1 ORDER BY scope_id",
    )
    .bind(bot_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(epochs_before.len(), 2);

    mem_repo
        .forget_memory_fact(bot_id, &mem.logical_id, "chat", None, Some("owner-1"))
        .await
        .unwrap();

    let epochs_after: Vec<(String, i32)> = sqlx::query_as(
        "SELECT scope_id, compaction_epoch FROM context_sessions WHERE bot_id = $1 ORDER BY scope_id",
    )
    .bind(bot_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    for ((id_b, ep_b), (id_a, ep_a)) in epochs_before.iter().zip(epochs_after.iter()) {
        assert_eq!(id_b, id_a);
        assert_eq!(
            *ep_a,
            ep_b + 1,
            "forget_memory_fact must invalidate compaction_epoch for {id_a}"
        );
    }

    server_handle.abort();
}

#[tokio::test]
async fn concurrent_pg_advisory_resource_locks_serialize_conflicts_and_allow_distinct_parallelism()
{
    let pool = setup_ephemeral_pg().await;
    let bot_id = new_uuid_v7();
    let cancel = CancellationToken::new();

    // 1. Two tasks contending on the SAME GUI resource must serialize strictly (zero overlap)
    let events = Arc::new(Mutex::new(Vec::<(&'static str, Instant)>::new()));
    let gui_key = format!("gui:{bot_id}:default");

    let p1 = pool.clone();
    let e1 = Arc::clone(&events);
    let k1 = gui_key.clone();
    let c1 = cancel.clone();
    let t1 = tokio::spawn(async move {
        let guard = PgAdvisoryResourceGuard::acquire_with_wait(
            &p1,
            GUI_RESOURCE_LOCK_NS,
            &k1,
            Duration::from_secs(5),
            &c1,
            "gui_worker_busy",
            "busy",
        )
        .await
        .unwrap();
        e1.lock().unwrap().push(("t1_enter", Instant::now()));
        tokio::time::sleep(Duration::from_millis(120)).await;
        e1.lock().unwrap().push(("t1_exit", Instant::now()));
        guard.release().await;
    });

    tokio::time::sleep(Duration::from_millis(25)).await;
    let p2 = pool.clone();
    let e2 = Arc::clone(&events);
    let k2 = gui_key.clone();
    let c2 = cancel.clone();
    let t2 = tokio::spawn(async move {
        let guard = PgAdvisoryResourceGuard::acquire_with_wait(
            &p2,
            GUI_RESOURCE_LOCK_NS,
            &k2,
            Duration::from_secs(5),
            &c2,
            "gui_worker_busy",
            "busy",
        )
        .await
        .unwrap();
        e2.lock().unwrap().push(("t2_enter", Instant::now()));
        tokio::time::sleep(Duration::from_millis(40)).await;
        e2.lock().unwrap().push(("t2_exit", Instant::now()));
        guard.release().await;
    });

    t1.await.unwrap();
    t2.await.unwrap();
    let log = events.lock().unwrap().clone();
    assert_eq!(log.len(), 4);
    assert_eq!(log[0].0, "t1_enter");
    assert_eq!(log[1].0, "t1_exit");
    assert_eq!(log[2].0, "t2_enter");
    assert_eq!(log[3].0, "t2_exit");

    // 2. Distinct shared files can be locked simultaneously without blocking each other!
    let g_a = PgAdvisoryResourceGuard::acquire_with_wait(
        &pool,
        SHARED_FILE_WRITE_LOCK_NS,
        &format!("file:{bot_id}:/workspace/report-a.md"),
        Duration::from_secs(2),
        &cancel,
        "shared_file_write_busy",
        "busy",
    )
    .await
    .unwrap();
    let g_b = PgAdvisoryResourceGuard::acquire_with_wait(
        &pool,
        SHARED_FILE_WRITE_LOCK_NS,
        &format!("file:{bot_id}:/workspace/report-b.md"),
        Duration::from_secs(2),
        &cancel,
        "shared_file_write_busy",
        "busy",
    )
    .await
    .unwrap();
    g_a.release().await;
    g_b.release().await;

    // 3. Verify zero rows were inserted into `bot_run_leases` (preserving UNIQUE(run_id))
    let lease_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(lease_rows, 0);
}
