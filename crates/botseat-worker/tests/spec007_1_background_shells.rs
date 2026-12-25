//! Spec 007.1 Real PG17 Integration Tests (`FP-049`):
//! 1. `AwaitShell` end-to-end (Tier 3 `FindTools("sandbox")` + `CallTool("sandbox", "AwaitShell")`,
//!    top-level `tools` SHA byte-stable, suppresses quiet revival, clears `background_work_pending`).
//! 2. Unawaited background shell quiet revival via remote/dedicated computer driver (independent
//!    encrypted `control_token_enc` + `control_epoch`, no push callback URL), permanent PG17
//!    deduplication across push/pull collisions and post-completion retries, and cross-turn
//!    prefix cache stability (`tools_sha`, `system_sha`, `prompt_cache_key`) into `background_revival`.
//! 3. Stop / branch stop / computer restart produce zero duplicate or ghost wakes.
//! 4. Sleep-only `AwaitShell` and input validation boundaries.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::{
    BotStatus, ComputerLifecycleState, ComputerRole, EnterpriseLifecycle, JobQueueName, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::{Bot, Computer, InferenceProvider};
use botseat_core::space_env::SandboxProviderKind;
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use botseat_db::{
    ComputersRepo, InferenceProviderRepo, InferenceSelectionSettings, JobQueueRepo,
    ModelSettingsRepo, PgPoolFactory, Spec005BotRepo, Spec005ChatRepo, encrypt_secret,
    run_migrations, validate_test_database_url,
};
use botseat_worker::agent_loop::{
    AgentTurnConfig, ModelToolCall, ModelTurnInput, ModelTurnOutput, ModelTurnProvider,
    NativeAgentLoop,
};
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::runtime::JobHandler;
use botseat_worker::sandbox::{
    AgentHomeStore, DockerComputerConfig, DockerComputerDriver, SandboxDriverRegistry,
    SandboxExecutionDriver,
};
use botseat_worker::spec005::background_shells::{
    BackgroundShellMonitor, ShellCompletionRecordInput, record_shell_completion_and_enqueue_revival,
};
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest};
use botseat_worker::spec005::relay::BotWakeQueueHandler;
use botseat_worker::turn_worker::{
    AgentTurnJobHandler, BotWakeMultiplexHandler, SandboxBillingWatchdog,
};
use chrono::Utc;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Default)]
struct RecordingLlmState {
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
    responses: Arc<Mutex<Vec<String>>>,
}

fn sse_text_response(text: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let chunk2 = json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

fn sse_tool_call_response(call_id: &str, name: &str, args_json: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": args_json }
                }]
            },
            "finish_reason": Value::Null
        }]
    });
    let chunk2 = json!({
        "id": "chatcmpl-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

async fn mock_chat_completions(
    State(state): State<RecordingLlmState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if !body.get("tools").is_some_and(Value::is_array) {
        return (
            [(CONTENT_TYPE, "text/event-stream")],
            sse_text_response("{\"facts\":[]}"),
        );
    }
    state.recorded_bodies.lock().unwrap().push(body);
    let next = {
        let mut queue = state.responses.lock().unwrap();
        if queue.is_empty() {
            sse_text_response("Default ack.")
        } else {
            queue.remove(0)
        }
    };
    ([(CONTENT_TYPE, "text/event-stream")], next)
}

async fn create_isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("safe local test DB URL");

    let admin_pool = PgPoolFactory::connect(&base_url, 2).await.unwrap();
    let db_name = format!("botseat_t_{}", Uuid::now_v7().simple());
    sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
        .execute(&admin_pool)
        .await
        .unwrap();
    admin_pool.close().await;

    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect(parsed.as_str(), 8).await.unwrap();
    let _ = run_migrations(&pool).await.unwrap();
    pool
}

async fn spawn_computer_server(
    token: &str,
    workspace_dir: std::path::PathBuf,
    state_dir: std::path::PathBuf,
    box_store_dir: std::path::PathBuf,
) -> (String, ComputerAppState, tokio::task::JoinHandle<()>) {
    let comp_state =
        ComputerAppState::initialize(token.to_owned(), workspace_dir, state_dir, box_store_dir)
            .unwrap();
    let app = build_computer_router(comp_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), comp_state, handle)
}

async fn seed_owner_bot_and_provider(
    pool: &PgPool,
    owner_id: &str,
    llm_base_url: &str,
    dedicated_computer: Option<(&Computer, &str)>,
) -> (Bot, Uuid) {
    sqlx::query(
        "INSERT INTO users (id, username, email, display_name) VALUES ($1, $2, $3, 'Owner')",
    )
    .bind(owner_id)
    .bind(format!("owner_{owner_id}"))
    .bind(format!("{owner_id}@local.test"))
    .execute(pool)
    .await
    .unwrap();

    if let Some((comp, _)) = dedicated_computer {
        ComputersRepo::new(pool.clone()).insert(comp).await.unwrap();
    }

    let now = Utc::now();
    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "mock-openai".to_owned(),
            display_name: "Mock OpenAI".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: llm_base_url.to_owned(),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!(["gpt-test"]),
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
            model_id: "gpt-test".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: owner_id.to_owned(),
        name: "ShellTestBot".to_owned(),
        title: Some("Tester".to_owned()),
        description: Some("Background shell test bot".to_owned()),
        instructions: "You run sandbox shell commands accurately.".to_owned(),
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
        environment_mode: dedicated_computer
            .map(|(_, mode)| mode.to_owned())
            .unwrap_or_else(|| "default_shared".to_owned()),
        target_computer_id: dedicated_computer.map(|(c, _)| c.id),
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
    let (_, dm_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    (bot, dm_id)
}

fn build_dedicated_computer(
    owner_id: &str,
    base_url: &str,
    token: &str,
    auth_secret: &[u8],
    epoch: i64,
) -> Computer {
    let now = Utc::now();
    Computer {
        id: new_uuid_v7(),
        owner_user_id: owner_id.to_owned(),
        enterprise_id: None,
        role: ComputerRole::Dedicated,
        name: "Dedicated Remote Box".to_owned(),
        base_url: base_url.to_owned(),
        control_token_enc: Some(encrypt_secret(auth_secret, token.as_bytes()).unwrap()),
        control_epoch: epoch,
        lifecycle_state: ComputerLifecycleState::Ready,
        isolation_rank: 1,
        capabilities: json!({
            "providerKind": "docker",
            "workspaceRevision": 0,
            "idleTimeoutMs": 900000,
            "maxActiveMs": 7200000
        }),
        browser_profile_mode: "isolated".to_owned(),
        image_ref: None,
        last_heartbeat_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn await_shell_end_to_end_and_suppresses_quiet_revival() {
    let pool = create_isolated_pool().await;
    let tmp = TempDir::new().unwrap();
    let auth_secret = b"spec007-1-test-secret-32-bytes!!".to_vec();
    let comp_token = "dedicated-token-await-001";

    let (comp_url, _comp_state, comp_srv) = spawn_computer_server(
        comp_token,
        tmp.path().join("ws"),
        tmp.path().join("state"),
        tmp.path().join("box-store"),
    )
    .await;

    let llm_state = RecordingLlmState::default();
    let llm_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(llm_state.clone());
    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    let llm_srv = tokio::spawn(async move {
        let _ = axum::serve(llm_listener, llm_app).await;
    });

    let owner_id = format!("u_{}", new_uuid_v7().simple());
    let dedicated_comp =
        build_dedicated_computer(&owner_id, &comp_url, comp_token, &auth_secret, 3);
    let (bot, dm_id) = seed_owner_bot_and_provider(
        &pool,
        &owner_id,
        &format!("http://{llm_addr}/v1"),
        Some((&dedicated_comp, "dedicated_isolated")),
    )
    .await;

    // Script dynamic shell_id handoff: use a helper closure via two-turn or scripted mock:
    // Actually we run Turn 1 -> Shell returns running + shell_id, then we inspect the shell_id
    // via a custom dynamic mock LLM endpoint so AwaitShell receives the exact real shell_id!
    drop(llm_srv);

    #[derive(Clone)]
    struct DynamicAwaitMock {
        bodies: Arc<Mutex<Vec<Value>>>,
        step: Arc<Mutex<usize>>,
    }
    async fn dynamic_await_handler(
        State(st): State<DynamicAwaitMock>,
        Json(body): Json<Value>,
    ) -> impl IntoResponse {
        if !body.get("tools").is_some_and(Value::is_array) {
            return (
                [(CONTENT_TYPE, "text/event-stream")],
                sse_text_response("{\"facts\":[]}"),
            );
        }
        st.bodies.lock().unwrap().push(body.clone());
        let step_idx = {
            let mut s = st.step.lock().unwrap();
            let cur = *s;
            *s += 1;
            cur
        };
        let resp = match step_idx {
            0 => sse_tool_call_response(
                "call_shell_1",
                "Shell",
                r#"{"command":"sleep 0.25 && echo AWAIT_DONE_777","timeoutMs":40}"#,
            ),
            1 => sse_tool_call_response(
                "call_find_sandbox",
                "FindTools",
                r#"{"namespace":"sandbox"}"#,
            ),
            2 => {
                // Extract the real `shellId` returned by `Shell` in the tool result message
                let msgs = body["messages"].as_array().unwrap();
                let shell_id = msgs
                    .iter()
                    .filter(|m| m["role"] == "tool")
                    .find_map(|m| {
                        serde_json::from_str::<Value>(m["content"].as_str().unwrap_or(""))
                            .ok()
                            .and_then(|v| v["shellId"].as_str().map(str::to_owned))
                    })
                    .expect("Shell tool result must contain shellId");
                let call_args = json!({
                    "namespace": "sandbox",
                    "toolName": "AwaitShell",
                    "arguments": {
                        "shell_id": shell_id,
                        "block_until_ms": 5000
                    }
                })
                .to_string();
                sse_tool_call_response("call_await_1", "CallTool", &call_args)
            }
            _ => {
                let msgs = body["messages"].as_array().unwrap();
                let last_tool = msgs
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "tool")
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                assert!(
                    last_tool.contains("AWAIT_DONE_777"),
                    "AwaitShell must return real command output, got: {last_tool}"
                );
                sse_text_response("The background command finished with output AWAIT_DONE_777.")
            }
        };
        ([(CONTENT_TYPE, "text/event-stream")], resp)
    }

    let dyn_state = DynamicAwaitMock {
        bodies: Arc::new(Mutex::new(Vec::new())),
        step: Arc::new(Mutex::new(0)),
    };
    let dyn_app = Router::new()
        .route("/v1/chat/completions", post(dynamic_await_handler))
        .with_state(dyn_state.clone());
    let dyn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dyn_addr = dyn_listener.local_addr().unwrap();
    let dyn_srv = tokio::spawn(async move {
        let _ = axum::serve(dyn_listener, dyn_app).await;
    });

    sqlx::query("UPDATE inference_providers SET base_url = $1 WHERE id = 'mock-openai'")
        .bind(format!("http://{dyn_addr}/v1"))
        .execute(&pool)
        .await
        .unwrap();

    let model_runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: auth_secret.clone(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let home_store = Arc::new(AgentHomeStore::local(tmp.path().join("home")).unwrap());
    let registry = Arc::new(SandboxDriverRegistry::new());
    let watchdog = Arc::new(SandboxBillingWatchdog::new());
    let executor = DaemonBotRunExecutor::new(pool.clone(), model_runtime).with_sandbox_runtime(
        SandboxProviderKind::Docker,
        Arc::clone(&registry),
        home_store,
        tmp.path().join("staging"),
        watchdog,
    );

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let send_res = chat_repo
        .send_user_message_atomic(
            dm_id,
            "Run the slow command and wait for it.",
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let user_msg = send_res.message;

    let run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, channel_id, user_message_id) VALUES ($1, $2, 'user', 'running', $3, $4)",
    )
    .bind(run_id)
    .bind(bot.id)
    .bind(dm_id)
    .bind(user_msg.id)
    .execute(&pool)
    .await
    .unwrap();

    let outcome = executor
        .execute_bot_turn(BotTurnRequest {
            run_id,
            bot_id: bot.id,
            channel_id: dm_id,
            origin: "user".to_owned(),
            delivery_id: None,
            user_message_id: Some(user_msg.id),
            payload: json!({}),
        })
        .await
        .unwrap();

    sqlx::query("UPDATE runs SET status = 'completed', completed_at = now() WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();

    assert!(
        outcome
            .result_summary
            .as_ref()
            .unwrap()
            .to_string()
            .contains("AWAIT_DONE_777")
    );

    // Verify top-level `tools` stayed 100% byte-identical across all 4 steps (never mutated mid-turn!)
    let recorded = dyn_state.bodies.lock().unwrap().clone();
    assert_eq!(recorded.len(), 4);
    let tools_sha_0 = sha256_short_hex(&canonical_json_string(&recorded[0]["tools"]));
    for (idx, body) in recorded.iter().enumerate() {
        let sha = sha256_short_hex(&canonical_json_string(&body["tools"]));
        assert_eq!(sha, tools_sha_0, "top-level tools drifted at step {idx}");
        let tool_names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        assert!(
            !tool_names.contains(&"AwaitShell"),
            "AwaitShell MUST stay in Tier 3, not top-level tools"
        );
    }

    // Verify `runs.target_computer_id` was persisted and `background_work_pending` cleared to false
    let (target_cid, bg_pending): (Option<Uuid>, bool) = sqlx::query_as(
        "SELECT target_computer_id, background_work_pending FROM runs WHERE id = $1",
    )
    .bind(run_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(target_cid, Some(dedicated_comp.id));
    assert!(!bg_pending);

    // Verify BackgroundShellMonitor produces ZERO duplicate quiet revival!
    let monitor = BackgroundShellMonitor::new(
        pool.clone(),
        auth_secret,
        SandboxProviderKind::Docker,
        registry,
        None,
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(monitor.poll_once().await.unwrap(), 0);
    let wake_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        wake_count, 0,
        "Awaited shell must produce ZERO quiet revival wakes"
    );

    comp_srv.abort();
    dyn_srv.abort();
}

#[tokio::test]
async fn unawaited_background_shell_wakes_bot_once_via_remote_dedicated_monitor_and_preserves_prefix()
 {
    let pool = create_isolated_pool().await;
    let tmp = TempDir::new().unwrap();
    let auth_secret = b"spec007-1-test-secret-32-bytes!!".to_vec();
    let comp_token = "remote-dedicated-token-002";

    // Real computer server with NO push callback URL (simulates remote/NAT dedicated computer!)
    let (comp_url, _comp_state, comp_srv) = spawn_computer_server(
        comp_token,
        tmp.path().join("ws"),
        tmp.path().join("state"),
        tmp.path().join("box-store"),
    )
    .await;

    let llm_state = RecordingLlmState::default();
    llm_state.responses.lock().unwrap().extend([
        // Turn 1 Step 1: start slow command (times out at 40ms -> background)
        sse_tool_call_response(
            "call_shell_bg",
            "Shell",
            r#"{"command":"sleep 0.2 && echo REVIVAL_MARKER_999","timeoutMs":40,"description":"Slow build"}"#,
        ),
        // Turn 1 Step 2: end turn WITHOUT calling AwaitShell
        sse_text_response("Started the slow command in the background; I will report back when it finishes."),
        // Turn 2 (background_revival): bot wakes once and replies with result
        sse_text_response("Your background command finished with REVIVAL_MARKER_999."),
    ]);
    let llm_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(llm_state.clone());
    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    let llm_srv = tokio::spawn(async move {
        let _ = axum::serve(llm_listener, llm_app).await;
    });

    let owner_id = format!("u_{}", new_uuid_v7().simple());
    let dedicated_comp =
        build_dedicated_computer(&owner_id, &comp_url, comp_token, &auth_secret, 5);
    let (bot, dm_id) = seed_owner_bot_and_provider(
        &pool,
        &owner_id,
        &format!("http://{llm_addr}/v1"),
        Some((&dedicated_comp, "dedicated_isolated")),
    )
    .await;

    let model_runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: auth_secret.clone(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let home_store = Arc::new(AgentHomeStore::local(tmp.path().join("home")).unwrap());
    let registry = Arc::new(SandboxDriverRegistry::new());
    let watchdog = Arc::new(SandboxBillingWatchdog::new());
    let executor: Arc<dyn BotRunExecutor> = Arc::new(
        DaemonBotRunExecutor::new(pool.clone(), Arc::clone(&model_runtime)).with_sandbox_runtime(
            SandboxProviderKind::Docker,
            Arc::clone(&registry),
            Arc::clone(&home_store),
            tmp.path().join("staging"),
            Arc::clone(&watchdog),
        ),
    );

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let send_res = chat_repo
        .send_user_message_atomic(
            dm_id,
            "Kick off the slow build and tell me when it completes.",
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let user_msg = send_res.message;

    let run1_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, channel_id, user_message_id) VALUES ($1, $2, 'user', 'running', $3, $4)",
    )
    .bind(run1_id)
    .bind(bot.id)
    .bind(dm_id)
    .bind(user_msg.id)
    .execute(&pool)
    .await
    .unwrap();

    let _ = executor
        .execute_bot_turn(BotTurnRequest {
            run_id: run1_id,
            bot_id: bot.id,
            channel_id: dm_id,
            origin: "user".to_owned(),
            delivery_id: None,
            user_message_id: Some(user_msg.id),
            payload: json!({}),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET status = 'completed', completed_at = now() WHERE id = $1")
        .bind(run1_id)
        .execute(&pool)
        .await
        .unwrap();

    let (bg_pending_before, shell_id): (bool, String) = sqlx::query_as(
        r#"
        SELECT r.background_work_pending, ri.payload->>'shellId'
        FROM runs r
        INNER JOIN run_items ri ON ri.run_id = r.id
        WHERE r.id = $1 AND ri.kind = 'command' AND ri.status = 'running'
        LIMIT 1
        "#,
    )
    .bind(run1_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(bg_pending_before);
    assert!(shell_id.starts_with("sh-"));

    // Wait for background command to finish on the remote dedicated computer
    tokio::time::sleep(Duration::from_millis(350)).await;

    let monitor = BackgroundShellMonitor::new(
        pool.clone(),
        auth_secret.clone(),
        SandboxProviderKind::Docker,
        Arc::clone(&registry),
        None,
    );
    assert_eq!(monitor.poll_once().await.unwrap(), 1);
    // Second poll must be a no-op (zero duplicate wake)
    assert_eq!(monitor.poll_once().await.unwrap(), 0);

    // Concurrent/late push retry for the same (bot_id, shell_id) must be permanently deduplicated!
    let dup = record_shell_completion_and_enqueue_revival(
        &pool,
        None,
        ShellCompletionRecordInput {
            bot_id: bot.id,
            run_id: Some(run1_id),
            channel_id: Some(dm_id),
            shell_id: shell_id.clone(),
            command: Some("Slow build".to_owned()),
            status: "completed".to_owned(),
            exit_code: Some(0),
            output_tail: "REVIVAL_MARKER_999".to_owned(),
            elapsed_ms: 210,
            wake_bot: true,
        },
    )
    .await
    .unwrap();
    assert!(!dup.enqueued);
    assert!(dup.duplicate);

    // Claim and dispatch the enqueued `shell_completion` job via BotWakeMultiplexHandler -> BotWakeQueueHandler
    let q_repo = JobQueueRepo::new(pool.clone());
    let claimed = q_repo
        .claim_batch(&[JobQueueName::BotWake], "test-worker", 10, 60)
        .await
        .unwrap();
    let wake_job = claimed
        .into_iter()
        .find(|j| j.payload.get("kind").and_then(Value::as_str) == Some("shell_completion"))
        .expect("shell_completion wake job must be queued");

    let spec005_wake = Arc::new(BotWakeQueueHandler::new(
        pool.clone(),
        "test-worker".to_owned(),
        Some(Arc::clone(&executor)),
    ));
    let spec007_turn = Arc::new(AgentTurnJobHandler::new(
        pool.clone(),
        auth_secret,
        SandboxProviderKind::Docker,
        registry,
        home_store,
        tmp.path().join("staging"),
        watchdog,
    ));
    let mux = BotWakeMultiplexHandler::new(spec005_wake, spec007_turn);
    mux.handle(&wake_job).await.unwrap();
    q_repo
        .complete(wake_job.id, wake_job.lease_token.unwrap())
        .await
        .unwrap();

    // Even AFTER the wake job completed, another duplicate delivery MUST still be deduplicated!
    let late_dup = record_shell_completion_and_enqueue_revival(
        &pool,
        None,
        ShellCompletionRecordInput {
            bot_id: bot.id,
            run_id: Some(run1_id),
            channel_id: Some(dm_id),
            shell_id: shell_id.clone(),
            command: Some("Slow build".to_owned()),
            status: "completed".to_owned(),
            exit_code: Some(0),
            output_tail: "REVIVAL_MARKER_999".to_owned(),
            elapsed_ms: 210,
            wake_bot: true,
        },
    )
    .await
    .unwrap();
    assert!(!late_dup.enqueued);
    assert!(late_dup.duplicate);

    // Verify the bot posted the revival message into the DM channel
    let agent_msgs: Vec<String> = sqlx::query_scalar(
        "SELECT content FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' ORDER BY sequence ASC",
    )
    .bind(dm_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(agent_msgs.len(), 2);
    assert!(agent_msgs[1].contains("REVIVAL_MARKER_999"));

    // Verify prefix stability across Turn 1 and Turn 2 (`background_revival`)!
    let bodies = llm_state.recorded_bodies.lock().unwrap().clone();
    assert_eq!(
        bodies.len(),
        3,
        "Turn 1 (2 steps) + Turn 2 revival (1 step)"
    );
    let sha_tools_0 = sha256_short_hex(&canonical_json_string(&bodies[0]["tools"]));
    let sha_sys_0 = sha256_short_hex(bodies[0]["messages"][0]["content"].as_str().unwrap_or(""));
    let cache_key_0 = bodies[0]["prompt_cache_key"].as_str().unwrap().to_owned();

    let sha_tools_revival = sha256_short_hex(&canonical_json_string(&bodies[2]["tools"]));
    let sha_sys_revival =
        sha256_short_hex(bodies[2]["messages"][0]["content"].as_str().unwrap_or(""));
    let cache_key_revival = bodies[2]["prompt_cache_key"].as_str().unwrap().to_owned();

    assert_eq!(
        sha_tools_revival, sha_tools_0,
        "tools_sha must not drift on background_revival"
    );
    assert_eq!(
        sha_sys_revival, sha_sys_0,
        "system_sha must not drift on background_revival"
    );
    assert_eq!(
        cache_key_revival, cache_key_0,
        "prompt_cache_key must stay identical"
    );

    // Verify revival user message contains completion marker and does NOT repeat Turn 1's user prompt
    let last_msg = bodies[2]["messages"].as_array().unwrap().last().unwrap();
    let revival_text = last_msg["content"].as_str().unwrap();
    assert!(revival_text.contains("REVIVAL_MARKER_999"));
    assert!(!revival_text.contains("Kick off the slow build and tell me when it completes."));

    comp_srv.abort();
    llm_srv.abort();
}

#[tokio::test]
async fn stop_branch_stop_and_computer_restart_produce_zero_duplicate_wake() {
    let pool = create_isolated_pool().await;
    let tmp = TempDir::new().unwrap();
    let auth_secret = b"spec007-1-test-secret-32-bytes!!".to_vec();
    let comp_token = "restart-stop-token-003";
    let ws_dir = tmp.path().join("ws");
    let state_dir = tmp.path().join("state");
    let box_dir = tmp.path().join("box-store");

    let (comp_url, comp_state, comp_srv) = spawn_computer_server(
        comp_token,
        ws_dir.clone(),
        state_dir.clone(),
        box_dir.clone(),
    )
    .await;

    let owner_id = format!("u_{}", new_uuid_v7().simple());
    let dedicated_comp =
        build_dedicated_computer(&owner_id, &comp_url, comp_token, &auth_secret, 1);
    let (bot, dm_id) = seed_owner_bot_and_provider(
        &pool,
        &owner_id,
        "http://127.0.0.1:9/v1",
        Some((&dedicated_comp, "dedicated_isolated")),
    )
    .await;

    let driver = DockerComputerDriver::new(DockerComputerConfig {
        base_url: comp_url.clone(),
        control_token: comp_token.to_owned(),
        control_epoch: Some(1),
    });
    let handle = driver.provision(&bot.id.to_string(), 0).await.unwrap();

    // --- Part A: Stopped / cancelled run produces ZERO wake ---
    let stopped_run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, channel_id, target_computer_id, background_work_pending) VALUES ($1, $2, 'user', 'cancelled', $3, $4, true)",
    )
    .bind(stopped_run_id)
    .bind(bot.id)
    .bind(dm_id)
    .bind(dedicated_comp.id)
    .execute(&pool)
    .await
    .unwrap();

    let bg_stopped = comp_state
        .shells
        .run_command_with_context(
            bot.id.to_string(),
            Some(stopped_run_id.to_string()),
            Some(dm_id.to_string()),
            "sleep 30".to_owned(),
            None,
            Some(ws_dir.clone()),
            Duration::from_millis(30),
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, 1, 'command', 'running', $3)",
    )
    .bind(new_uuid_v7())
    .bind(stopped_run_id)
    .bind(json!({
        "background": true,
        "shellId": bg_stopped.shell_id,
        "computerId": dedicated_comp.id,
        "channelId": dm_id,
        "revivalSuppressed": true
    }))
    .execute(&pool)
    .await
    .unwrap();

    let stopped_cnt = driver
        .stop_background_shells(&handle, &[stopped_run_id.to_string()])
        .await
        .unwrap();
    assert_eq!(stopped_cnt, 1);

    let suppressed_res = record_shell_completion_and_enqueue_revival(
        &pool,
        None,
        ShellCompletionRecordInput {
            bot_id: bot.id,
            run_id: Some(stopped_run_id),
            channel_id: Some(dm_id),
            shell_id: bg_stopped.shell_id.clone(),
            command: Some("sleep 30".to_owned()),
            status: "completed".to_owned(),
            exit_code: Some(0),
            output_tail: "should_be_ignored".to_owned(),
            elapsed_ms: 50,
            wake_bot: true,
        },
    )
    .await
    .unwrap();
    assert!(suppressed_res.ignored);
    assert!(!suppressed_res.enqueued);

    // --- Part B: Computer restart produces ZERO duplicate wake for notified OR orphaned shells ---
    let run_done_before_restart = new_uuid_v7();
    let run_orphan_on_restart = new_uuid_v7();
    for rid in [run_done_before_restart, run_orphan_on_restart] {
        sqlx::query(
            "INSERT INTO runs (id, bot_id, origin, status, channel_id, target_computer_id, background_work_pending) VALUES ($1, $2, 'user', 'completed', $3, $4, true)",
        )
        .bind(rid)
        .bind(bot.id)
        .bind(dm_id)
        .bind(dedicated_comp.id)
        .execute(&pool)
        .await
        .unwrap();
    }

    let bg_done = comp_state
        .shells
        .run_command_with_context(
            bot.id.to_string(),
            Some(run_done_before_restart.to_string()),
            Some(dm_id.to_string()),
            "sleep 0.12 && echo DONE_BEFORE_RESTART".to_owned(),
            None,
            Some(ws_dir.clone()),
            Duration::from_millis(30),
        )
        .await
        .unwrap();
    let bg_orphan = comp_state
        .shells
        .run_command_with_context(
            bot.id.to_string(),
            Some(run_orphan_on_restart.to_string()),
            Some(dm_id.to_string()),
            "sleep 30".to_owned(),
            None,
            Some(ws_dir.clone()),
            Duration::from_millis(30),
        )
        .await
        .unwrap();
    for (rid, sid) in [
        (run_done_before_restart, &bg_done.shell_id),
        (run_orphan_on_restart, &bg_orphan.shell_id),
    ] {
        sqlx::query(
            "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, 1, 'command', 'running', $3)",
        )
        .bind(new_uuid_v7())
        .bind(rid)
        .bind(json!({
            "background": true,
            "shellId": sid,
            "computerId": dedicated_comp.id,
            "channelId": dm_id
        }))
        .execute(&pool)
        .await
        .unwrap();
    }

    tokio::time::sleep(Duration::from_millis(250)).await;
    let registry = Arc::new(SandboxDriverRegistry::new());
    let monitor = BackgroundShellMonitor::new(
        pool.clone(),
        auth_secret.clone(),
        SandboxProviderKind::Docker,
        Arc::clone(&registry),
        None,
    );
    // Before restart: exactly 1 wake for `bg_done`, 0 for still-running `bg_orphan`
    assert_eq!(monitor.poll_once().await.unwrap(), 1);

    // Simulate computer restart: drop old server & boot fresh ComputerAppState on same state_dir
    comp_srv.abort();
    let (new_comp_url, _restarted_state, restarted_srv) =
        spawn_computer_server(comp_token, ws_dir, state_dir, box_dir).await;
    sqlx::query("UPDATE computers SET base_url = $2 WHERE id = $1")
        .bind(dedicated_comp.id)
        .bind(&new_comp_url)
        .execute(&pool)
        .await
        .unwrap();

    // After restart: ZERO duplicate wakes, and orphaned shell's run_item is settled as cancelled!
    assert_eq!(monitor.poll_once().await.unwrap(), 0);
    let orphan_row = sqlx::query(
        "SELECT ri.status, r.background_work_pending FROM run_items ri INNER JOIN runs r ON r.id = ri.run_id WHERE ri.run_id = $1",
    )
    .bind(run_orphan_on_restart)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        orphan_row.try_get::<String, _>("status").unwrap(),
        "cancelled"
    );
    assert!(
        !orphan_row
            .try_get::<bool, _>("background_work_pending")
            .unwrap()
    );

    let total_wakes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        total_wakes, 1,
        "Only the single completed pre-restart shell may have a wake job"
    );

    restarted_srv.abort();
}

#[tokio::test]
async fn sleep_only_await_shell_and_validation_boundaries() {
    struct ScriptedModel(Mutex<Vec<ModelTurnOutput>>);
    #[async_trait::async_trait]
    impl ModelTurnProvider for ScriptedModel {
        async fn next_turn(
            &self,
            _input: &ModelTurnInput,
        ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
            let mut q = self.0.lock().unwrap();
            Ok(if q.is_empty() {
                ModelTurnOutput {
                    assistant_text: Some("done".into()),
                    ..Default::default()
                }
            } else {
                q.remove(0)
            })
        }
    }

    let tmp = TempDir::new().unwrap();
    let (comp_url, _state, srv) = spawn_computer_server(
        "tok-sleep",
        tmp.path().join("ws"),
        tmp.path().join("st"),
        tmp.path().join("bx"),
    )
    .await;
    let driver = Arc::new(DockerComputerDriver::new(DockerComputerConfig {
        base_url: comp_url,
        control_token: "tok-sleep".into(),
        control_epoch: None,
    }));
    let handle = driver.provision("bot-sleep", 0).await.unwrap();

    let model = Arc::new(ScriptedModel(Mutex::new(vec![
        ModelTurnOutput {
            tool_calls: vec![
                // Valid sleep-only AwaitShell (50ms)
                ModelToolCall {
                    call_id: "c1".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({
                        "namespace": "sandbox",
                        "toolName": "AwaitShell",
                        "arguments": { "block_until_ms": 50 }
                    }),
                },
                // Invalid: block_until_ms=0 without shell_id
                ModelToolCall {
                    call_id: "c2".into(),
                    tool_name: "CallTool".into(),
                    arguments: json!({
                        "namespace": "sandbox",
                        "toolName": "AwaitShell",
                        "arguments": { "block_until_ms": 0 }
                    }),
                },
            ],
            ..Default::default()
        },
        ModelTurnOutput {
            assistant_text: Some("Finished checks".into()),
            ..Default::default()
        },
    ])));

    let mut agent = NativeAgentLoop::new(model, driver);
    let outcome = agent
        .run_turn(
            &AgentTurnConfig {
                bot_id: "bot-sleep".into(),
                ..AgentTurnConfig::default()
            },
            "test sleep",
            Some(&handle),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let tool_msgs: Vec<&str> = outcome
        .messages
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.content.as_str())
        .collect();
    assert!(tool_msgs[0].contains("\"status\":\"slept\""));
    assert!(tool_msgs[1].contains("shell_id is required when block_until_ms is 0"));

    srv.abort();
}
