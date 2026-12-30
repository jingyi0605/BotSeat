//! Real PG17 prefix-stability & conditional-exposure regression tests for Spec 004.3:
//! 1. Verifies `SetMcpInstructions` does NOT mutate Layer 0/1 `tools_sha` or `system_sha`
//!    within the same Compaction Epoch, and takes effect cleanly in `<dynamic_tool_catalog>`
//!    (`namespaceUseInstructions="..."`) at the next Compaction Epoch.
//! 2. Verifies `UploadFile` / `DownloadFile` are omitted when the bot has no authorized storage
//!    connection, stay frozen mid-epoch if a grant is added, and appear in Tier 3 `builtin`
//!    (never Tier 1 top-level `tools`) at the next Compaction Epoch.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, PluginConnectionStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::{Bot, InferenceProvider, PluginConnection};
use botseat_core::storage::{StorageBotGrant, StoragePermission};
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use botseat_db::{
    InferenceProviderRepo, InferenceSelectionSettings, ModelSettingsRepo, PgPoolFactory,
    Spec005BotRepo, Spec005ChatRepo, Spec010PluginRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest, SubagentTurnRequest};
use chrono::Utc;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Default)]
struct RecordingLlmState {
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
}

fn sse_text_response(text: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-0043",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let chunk2 = json!({
        "id": "chatcmpl-0043",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 1100,
            "completion_tokens": 18,
            "prompt_tokens_details": { "cached_tokens": 900 }
        }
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
    (
        [(CONTENT_TYPE, "text/event-stream")],
        sse_text_response("Acknowledged."),
    )
}

async fn create_isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_0043_{}", &suffix[..14]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

fn extract_system_text(req_body: &Value) -> String {
    req_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "system")
        .filter_map(|m| m["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn set_mcp_instructions_and_file_transfer_respect_epoch_prefix_freeze() {
    let pool = create_isolated_pool().await;
    let llm_state = RecordingLlmState::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(llm_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Configure local recording OpenAI provider
    let now = Utc::now();
    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "mock-openai-0043".to_owned(),
            display_name: "Mock OpenAI 0043".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: format!("http://{addr}/v1"),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!(["mock-gpt"]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    ModelSettingsRepo::new(pool.clone())
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "mock-openai-0043".to_owned(),
            model_id: "mock-gpt".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    // Create bot + DM channel
    let bot_id = new_uuid_v7();
    let owner = "local-owner".to_owned();
    let (_, dm_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&Bot {
            id: bot_id,
            owner_user_id: owner.clone(),
            name: "Prefix0043Bot".to_owned(),
            title: None,
            description: None,
            instructions: "You are a helpful assistant.".to_owned(),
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
        })
        .await
        .unwrap();

    // Seed a custom MCP connection (initially without custom instructions)
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let mcp_conn_id = new_uuid_v7();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: mcp_conn_id,
            plugin_key: "mcp:slack".to_owned(),
            account_label: "default".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({ "ownerUserId": owner }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: b"test-secret-0043-32-bytes-key!!!".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), runtime)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    let chat_repo = Spec005ChatRepo::new(pool.clone());

    // Turn 1 (Epoch 0): No storage grant, no MCP instructions
    let msg1 = chat_repo
        .send_user_message_atomic(dm_id, "Turn 1 hello", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: dm_id,
            delivery_id: None,
            user_message_id: Some(msg1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Mutate BOTH MCP instructions AND add a ready, granted WebDAV storage connection mid-epoch!
    plugin_repo
        .update_connection_state(
            mcp_conn_id,
            PluginConnectionStatus::Ready,
            &json!({
                "ownerUserId": owner,
                "instructions": "Reply in threads on Slack."
            }),
            None,
            None,
        )
        .await
        .unwrap();
    let webdav_conn_id = new_uuid_v7();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: webdav_conn_id,
            plugin_key: "webdav-nas".to_owned(),
            account_label: "nas".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner,
                "values": { "WEBDAV_BASE_URL": "http://127.0.0.1:9999" }
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    plugin_repo
        .upsert_storage_bot_grant(&StorageBotGrant {
            connection_id: webdav_conn_id,
            bot_id,
            owner_user_id: owner.clone(),
            permissions: vec![StoragePermission::Read, StoragePermission::Write],
            allowed_scopes: Vec::new(),
            require_write_approval: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Turn 2 (STILL Epoch 0): Layer 0 tools and Layer 1 system prompt MUST remain 100% byte-identical!
    let msg2 = chat_repo
        .send_user_message_atomic(dm_id, "Turn 2 follow-up", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: dm_id,
            delivery_id: None,
            user_message_id: Some(msg2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Bump compaction_epoch to simulate entering Epoch 1 (next epoch)
    sqlx::query(
        r#"
        UPDATE context_sessions
        SET compaction_epoch = compaction_epoch + 1,
            prompt_snapshot = '{}'::jsonb,
            updated_at = now()
        WHERE bot_id = $1 AND scope_id = $2
        "#,
    )
    .bind(bot_id)
    .bind(dm_id.to_string())
    .execute(&pool)
    .await
    .unwrap();

    // Turn 3 (NEW Epoch 1): New instructions + UploadFile/DownloadFile take effect in Tier 3 catalog!
    let msg3 = chat_repo
        .send_user_message_atomic(dm_id, "Turn 3 new epoch", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id: dm_id,
            delivery_id: None,
            user_message_id: Some(msg3.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    {
        let bodies = llm_state.recorded_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3, "Expected 3 recorded foreground LLM turns");

        let t1_tools_sha = sha256_short_hex(&canonical_json_string(&bodies[0]["tools"]));
        let t2_tools_sha = sha256_short_hex(&canonical_json_string(&bodies[1]["tools"]));
        let t3_tools_sha = sha256_short_hex(&canonical_json_string(&bodies[2]["tools"]));
        assert_eq!(
            t1_tools_sha, t2_tools_sha,
            "Same-epoch top-level tools_sha MUST NOT drift"
        );
        assert_eq!(
            t1_tools_sha, t3_tools_sha,
            "Even across epochs, adding Tier 3 UploadFile/DownloadFile/MCP instructions MUST NOT mutate Tier 1 top-level tools"
        );

        let t1_sys = extract_system_text(&bodies[0]);
        let t2_sys = extract_system_text(&bodies[1]);
        let t3_sys = extract_system_text(&bodies[2]);
        assert_eq!(
            sha256_short_hex(&t1_sys),
            sha256_short_hex(&t2_sys),
            "Same-epoch Layer 0+1 system_sha MUST stay 100% byte-identical after SetMcpInstructions & storage grant"
        );

        // Turn 1 (Epoch 0): has the 5 always-available tools, does NOT have UploadFile/DownloadFile or custom instructions
        for tool in [
            "UninstallMcpServer",
            "RenameMcpAccount",
            "RemoveMcpAccount",
            "SetMcpInstructions",
            "RemapUserFormTargets",
        ] {
            assert!(t1_sys.contains(tool), "Turn 1 catalog missing '{tool}'");
        }
        assert!(!t1_sys.contains("UploadFile"));
        assert!(!t1_sys.contains("DownloadFile"));
        assert!(!t1_sys.contains("Reply in threads on Slack."));

        // Turn 3 (Epoch 1): NOW has custom instructions AND UploadFile/DownloadFile in Tier 3 catalog!
        assert!(
            t3_sys.contains("namespaceUseInstructions=\"Reply in threads on Slack.\""),
            "Next epoch catalog must inject SetMcpInstructions into namespaceUseInstructions"
        );
        assert!(
            t3_sys.contains("UploadFile") && t3_sys.contains("DownloadFile"),
            "Next epoch catalog must expose UploadFile & DownloadFile once storage grant is active"
        );
    }

    // 4. Subagent turns with active Read+Write storage grant:
    //    - `executor` & `knowledgeWork` receive `UploadFile` + `DownloadFile` in Tier 3 `<dynamic_tool_catalog>`
    //      (NEVER in Tier 1 top-level `tools`)
    //    - `research_readonly` receives ONLY `DownloadFile` (upload forced false)
    //    - `computerUse` receives NEITHER `UploadFile` nor `DownloadFile`
    llm_state.recorded_bodies.lock().unwrap().clear();

    for (stype_str, expect_up, expect_down) in [
        ("executor", true, true),
        ("knowledgeWork", true, true),
        ("research_readonly", false, true),
        ("computerUse", false, false),
    ] {
        executor
            .execute_subagent_turn(SubagentTurnRequest {
                run_id: new_uuid_v7(),
                subagent_id: new_uuid_v7(),
                parent_bot_id: bot_id,
                parent_channel_id: Some(dm_id),
                subagent_type: stype_str.to_owned(),
                prompt: format!("Subagent file transfer check for {stype_str}"),
                model: None,
                executor_profile: None,
                inference_provider: None,
                inference_reasoning: None,
                task_id: None,
                task_generation: None,
                workspace_subdir: None,
            })
            .await
            .unwrap();

        let sub_bodies = llm_state.recorded_bodies.lock().unwrap();
        let last = sub_bodies.last().expect("recorded subagent LLM request");
        let sub_sys = extract_system_text(last);
        let top_tool_names: Vec<&str> = last["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        assert!(
            !top_tool_names.contains(&"UploadFile") && !top_tool_names.contains(&"DownloadFile"),
            "subagent '{stype_str}' must never put UploadFile/DownloadFile in Tier 1 top-level tools"
        );
        assert_eq!(
            sub_sys.contains("UploadFile"),
            expect_up,
            "subagent '{stype_str}' UploadFile catalog exposure mismatch: {sub_sys}"
        );
        assert_eq!(
            sub_sys.contains("DownloadFile"),
            expect_down,
            "subagent '{stype_str}' DownloadFile catalog exposure mismatch: {sub_sys}"
        );
        if expect_up || expect_down {
            assert!(
                top_tool_names.contains(&"FindTools") && top_tool_names.contains(&"CallTool"),
                "subagent '{stype_str}' must expose FindTools + CallTool to reach Tier 3 transfer tools"
            );
        }
    }
}
