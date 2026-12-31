//! Spec 004.2 Phase 3 Verification:
//! 1. Static Contract Parity across DM / Coordinated Group / Enterprise / Subagent contexts,
//!    including Spec 016 (`SendToUser` `presentation`/`question`/`secret`),
//!    Spec 018 (`file`/`desktop_job`, `ReadChannelAttachment`), and Spec 011 enterprise boundaries.
//! 2. Real PG17 3-turn end-to-end prefix-stability & permanent-forget invalidation regression test
//!    via `DaemonBotRunExecutor` + an in-process recording OpenAI-compatible HTTP server.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{
    BotStatus, ChannelKind, EnterpriseLifecycle, GroupMode, MemoryScope, MemoryTier,
    MemoryVisibility, RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::{Bot, InferenceProvider};
use botseat_core::tool_contracts::{
    IMPLEMENTED_BUILTIN_TOOLS, ToolContractRegistry, canonical_json_string, sha256_short_hex,
};
use botseat_db::{
    AddMemoryInput, CreateRoutineInput, InferenceProviderRepo, InferenceSelectionSettings,
    ModelSettingsRepo, PgPoolFactory, Spec005BotRepo, Spec005ChatRepo, Spec005MemoryRepo,
    Spec005RoutineRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest};
use botseat_worker::spec005::internal_tool_bridge::{
    InternalToolTurnContext, build_internal_tool_plan, render_dynamic_tool_catalog,
};
use chrono::Utc;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[test]
fn static_contract_parity_and_spec016_018_011_guards() {
    let reg = ToolContractRegistry::global();
    let implemented: BTreeSet<&str> = IMPLEMENTED_BUILTIN_TOOLS.iter().copied().collect();

    // 1. No legacy tool names anywhere in embedded assets
    for c in reg.all_contracts().values() {
        let blob = format!("{}\n{}", c.name, c.description);
        assert!(
            !blob.contains("DiscoverTools")
                && !blob.contains("GetDynamicTools")
                && !blob.contains("CallDynamicTool"),
            "legacy tool name leaked in contract {}",
            c.name
        );
    }
    let prompt_text = reg.render_platform_system_prompt(true, true);
    assert!(
        !prompt_text.contains("DiscoverTools")
            && !prompt_text.contains("GetDynamicTools")
            && !prompt_text.contains("CallDynamicTool"),
        "legacy tool name leaked in platform prompt"
    );

    // 2. Spec 016 & Spec 018 parameter replay protection on SendToUser & ReadChannelAttachment
    let send_to_user = reg
        .contract("SendToUser")
        .expect("SendToUser contract must exist");
    let send_props = send_to_user
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .expect("SendToUser must have properties");
    for key in [
        "text",
        "type",
        "presentation",
        "prompt",
        "options",
        "name",
        "fileName",
        "content",
        "engine",
        "script",
    ] {
        assert!(
            send_props.contains_key(key),
            "SendToUser missing required Spec 016/018 property '{key}'"
        );
    }
    let send_types: BTreeSet<&str> = send_props["type"]["enum"]
        .as_array()
        .expect("SendToUser.type must have enum")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for expected_type in [
        "text",
        "file",
        "desktop_job",
        "presentation",
        "question",
        "secret",
    ] {
        assert!(
            send_types.contains(expected_type),
            "SendToUser.type enum missing '{expected_type}'"
        );
    }
    assert!(
        reg.contract("ReadChannelAttachment").is_some(),
        "ReadChannelAttachment contract must exist"
    );

    // 3. Personal non-primary DM context: Tier 1 direct, Tier 2 preloaded, Tier 3 catalog;
    //    NO enterprise namespace and NO GetTokenUsage
    let personal_ctx = InternalToolTurnContext {
        bot_id: new_uuid_v7(),
        is_primary_bot: false,
        is_enterprise: false,
        run_id: Some(new_uuid_v7()),
        channel_id: Some(new_uuid_v7()),
        channel_kind: Some(ChannelKind::BotDm),
        group_mode: None,
        is_group_coordinator: false,
        run_origin: "user".to_owned(),
        is_subagent: false,
        subagent_type: None,
        is_silent_digest: false,
        user_message_id: None,
        project_id: None,
    };
    let personal_plan = build_internal_tool_plan(&personal_ctx);
    let direct_names: BTreeSet<&str> = personal_plan
        .direct_tools
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    for expected in [
        "RecallMemory",
        "UpdateMemory",
        "UpdateRoutine",
        "UpdateSkill",
        "ReadChannelAttachment",
        "ReactToMessage",
    ] {
        assert!(
            direct_names.contains(expected),
            "Tier 1 missing '{expected}'"
        );
    }
    let personal_all_tools = personal_plan.all_tools();
    let all_personal: BTreeSet<&str> = personal_all_tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!all_personal.contains("GetTokenUsage"));
    assert!(
        !personal_plan
            .lazy_categories
            .iter()
            .any(|c| c.id == "enterprise")
    );
    for t in &all_personal {
        assert!(
            reg.contract(t).is_some(),
            "tool '{t}' missing from ToolContractRegistry"
        );
        assert!(
            implemented.contains(t),
            "tool '{t}' declared in worker plan but missing from IMPLEMENTED_BUILTIN_TOOLS"
        );
    }

    // 4. Enterprise primary coordinator in Coordinated Group: exposes GetTokenUsage + group_ops + enterprise
    let ent_ctx = InternalToolTurnContext {
        bot_id: new_uuid_v7(),
        is_primary_bot: true,
        is_enterprise: true,
        run_id: Some(new_uuid_v7()),
        channel_id: Some(new_uuid_v7()),
        channel_kind: Some(ChannelKind::Group),
        group_mode: Some(GroupMode::Coordinated),
        is_group_coordinator: true,
        run_origin: "group".to_owned(),
        is_subagent: false,
        subagent_type: None,
        is_silent_digest: false,
        user_message_id: None,
        project_id: None,
    };
    let ent_plan = build_internal_tool_plan(&ent_ctx);
    let ent_all_tools = ent_plan.all_tools();
    let all_ent: BTreeSet<&str> = ent_all_tools.iter().map(|t| t.name.as_str()).collect();
    assert!(all_ent.contains("GetTokenUsage"));
    assert!(all_ent.contains("SearchEnterpriseTemplates"));
    assert!(all_ent.contains("ProjectSpaceListKnowledge"));
    assert!(all_ent.contains("ProjectSpaceReadKnowledge"));
    assert!(all_ent.contains("DelegateGroupWork"));
    assert!(!all_personal.contains("ProjectSpaceListKnowledge"));
    assert!(!all_personal.contains("ProjectSpaceReadKnowledge"));
    let read_kb_desc = ent_all_tools
        .iter()
        .find(|t| t.name == "ProjectSpaceReadKnowledge")
        .expect("ProjectSpaceReadKnowledge descriptor");
    assert!(
        read_kb_desc.untrusted_output,
        "ProjectSpaceReadKnowledge must be marked untrusted_output=true"
    );
    for t in &all_ent {
        assert!(
            implemented.contains(t),
            "enterprise/group tool '{t}' missing from IMPLEMENTED_BUILTIN_TOOLS"
        );
    }

    // 5. Catalog rendering includes Tier 2 preloaded schemas and Tier 3 compact index
    let catalog = render_dynamic_tool_catalog(&ent_plan, true, &[]);
    assert!(catalog.contains("<dynamic_tool_catalog>"));
    assert!(catalog.contains("<preloaded_tool_schemas>"));
    assert!(catalog.contains("CreateOutcome"));
    assert!(catalog.contains("ReadSkill"));
    assert!(catalog.contains("browser_navigate"));
    assert!(catalog.contains("name=\"sandbox\""));
    assert!(catalog.contains("AwaitShell"));

    // Without sandbox, `sandbox` / `AwaitShell` must NOT appear in catalog
    let no_sandbox_catalog = render_dynamic_tool_catalog(&ent_plan, false, &[]);
    assert!(!no_sandbox_catalog.contains("name=\"sandbox\""));
    assert!(!no_sandbox_catalog.contains("AwaitShell"));
}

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
        }],
        "usage": {
            "prompt_tokens": 1200,
            "completion_tokens": 24,
            "prompt_tokens_details": { "cached_tokens": 1000 }
        }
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
    // Background `run_turn_memory_extraction` calls the same provider without `tools`;
    // reply immediately with empty facts so it never interferes with foreground turn recording.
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
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_0042_{}", &suffix[..14]);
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

#[tokio::test]
async fn three_turn_pg17_prefix_stability_replay_and_forget_invalidation() {
    let pool = create_isolated_pool().await;

    // 1. Spawn in-process recording OpenAI-compatible mock server
    let llm_state = RecordingLlmState::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(llm_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 2. Configure local inference provider + default chat model pointing to mock server
    let now = Utc::now();
    let provider = InferenceProvider {
        id: "mock-openai".to_owned(),
        display_name: "Mock OpenAI".to_owned(),
        api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
        base_url: format!("http://{addr}/v1"),
        auth_kind: "api_key".to_owned(),
        credentials_enc: None,
        models_json: json!(["mock-gpt"]),
        is_custom: true,
        enabled: true,
        created_at: now,
        updated_at: now,
    };
    InferenceProviderRepo::new(pool.clone())
        .upsert(&provider)
        .await
        .unwrap();
    ModelSettingsRepo::new(pool.clone())
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "mock-openai".to_owned(),
            model_id: "mock-gpt".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    // 3. Seed Bot + DM Channel + Secret Memory Fact
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "SnowRabbit".to_owned(),
        title: None,
        description: None,
        instructions: "You are SnowRabbit, a helpful research assistant.".to_owned(),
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    let chat_repo = Spec005ChatRepo::new(pool.clone());

    let secret_token = "TOP_SECRET_FORGET_TOKEN_9876";
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let (fact, _, _) = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "local-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: format!("Owner secret code is {secret_token}"),
            logical_id: None,
            importance: 90.0,
            origin: "user".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            ownership_epoch: 1,
            actor_user_id: Some("local-owner".to_owned()),
            reason: None,
        })
        .await
        .unwrap();

    // 4. Construct DaemonBotRunExecutor wired to mock internal server URL (so Tier 1/2/3 catalog is active)
    let runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: b"test-secret".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), runtime)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    // Queue Turn 1 responses: Step 1 calls FindTools(namespace="builtin"), Step 2 replies.
    {
        let mut q = llm_state.responses.lock().unwrap();
        q.push(sse_tool_call_response(
            "call_ft_1",
            "FindTools",
            r#"{"namespace":"builtin"}"#,
        ));
        q.push(sse_text_response(
            "Turn 1 complete after inspecting builtin tools.",
        ));
        // Turn 2: calls FindTools(namespace="builtin") again -> should be deduplicated because Turn 1 is replayed!
        q.push(sse_tool_call_response(
            "call_ft_2",
            "FindTools",
            r#"{"namespace":"builtin"}"#,
        ));
        q.push(sse_text_response("Turn 2 complete reusing cached schemas."));
        // Turn 3 (after permanent forget): plain text reply
        q.push(sse_text_response("Turn 3 complete after memory erasure."));
    }

    // --- TURN 1 ---
    let msg1 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Inspect builtin tools please.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(msg1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // --- TURN 2 (no state change) ---
    let msg2 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Follow up without changing anything.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(msg2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Verify Turn 1 & Turn 2 request-level prefix invariants!
    {
        let bodies = llm_state.recorded_bodies.lock().unwrap();
        assert_eq!(
            bodies.len(),
            4,
            "expected 2 steps in Turn 1 + 2 steps in Turn 2"
        );

        // Top-level `tools` MUST be byte-for-byte identical across all 4 LLM calls!
        let tools_0_json = canonical_json_string(&bodies[0]["tools"]);
        let tools_0 = sha256_short_hex(&tools_0_json);
        for (idx, body) in bodies.iter().enumerate() {
            let tools_i_json = canonical_json_string(&body["tools"]);
            let tools_i = sha256_short_hex(&tools_i_json);
            if tools_i != tools_0 {
                let names_0: Vec<&str> = bodies[0]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|t| t["function"]["name"].as_str())
                    .collect();
                let names_i: Vec<&str> = body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|t| t["function"]["name"].as_str())
                    .collect();
                panic!(
                    "outbound top-level tools drifted at LLM step #{idx}:\nstep0 names={names_0:?}\nstep{idx} names={names_i:?}"
                );
            }
        }

        // System message (messages[0]) MUST be byte-for-byte identical across Turn 1 & Turn 2!
        let sys_0 = bodies[0]["messages"][0]["content"].as_str().unwrap();
        assert!(
            sys_0.contains(secret_token),
            "Turn 1 frozen system prompt should include active memory fact"
        );
        for (idx, body) in bodies.iter().enumerate() {
            let sys_i = body["messages"][0]["content"].as_str().unwrap();
            assert_eq!(
                sys_i, sys_0,
                "outbound system prompt drifted at LLM step #{idx}"
            );
        }

        // Turn 2 Step 1 (bodies[2]) MUST replay Turn 1's exact prefix byte-for-byte (system + user + FindTools call + FindTools tool_result)!
        let turn1_step2_msgs = bodies[1]["messages"].as_array().unwrap();
        let turn2_msgs = bodies[2]["messages"].as_array().unwrap();
        assert!(
            turn2_msgs.len() > turn1_step2_msgs.len(),
            "Turn 2 must extend Turn 1 Step 2 messages monotonically"
        );
        for i in 0..turn1_step2_msgs.len() {
            assert_eq!(
                canonical_json_string(&turn2_msgs[i]),
                canonical_json_string(&turn1_step2_msgs[i]),
                "Turn 2 replayed message prefix diverged from Turn 1 Step 2 at index {i}!"
            );
        }
        let has_replayed_find_tools_result = turn2_msgs.iter().any(|m| {
            m["role"] == "tool"
                && m["content"].as_str().is_some_and(|c| {
                    c.contains("\"namespace\":\"builtin\"") && c.contains("CreateOutcome")
                })
        });
        assert!(
            has_replayed_find_tools_result,
            "Turn 2 outbound messages did not replay Turn 1's FindTools tool_result!"
        );

        // Turn 2 Step 2 (bodies[3]) MUST see `deduplicated: true` for the repeated FindTools call!
        let turn2_step2_msgs = bodies[3]["messages"].as_array().unwrap();
        let last_tool_msg = turn2_step2_msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .expect("Turn 2 Step 2 must have tool message");
        assert!(
            last_tool_msg["content"]
                .as_str()
                .unwrap()
                .contains("\"deduplicated\":true"),
            "repeated FindTools while visible in replay history should deduplicate, got: {}",
            last_tool_msg["content"]
        );
    }

    let epoch_before_forget = chat_repo
        .get_or_create_context_session(bot_id, "channel", &channel_id.to_string())
        .await
        .unwrap()
        .compaction_epoch;

    // --- PERMANENT FORGET INVALIDATION & TURN 3 ---
    let erased = mem_repo
        .forget_memory_fact(bot_id, &fact.logical_id, "chat", None, Some("local-owner"))
        .await
        .unwrap();
    assert_eq!(erased.as_deref(), Some(fact.logical_id.as_str()));

    let session_after_forget = chat_repo
        .get_or_create_context_session(bot_id, "channel", &channel_id.to_string())
        .await
        .unwrap();
    assert_eq!(
        session_after_forget.compaction_epoch,
        epoch_before_forget + 1,
        "forget_memory_fact must advance compaction_epoch by 1"
    );
    assert!(
        !session_after_forget
            .prompt_snapshot
            .to_string()
            .contains(secret_token),
        "prompt_snapshot must not retain forgotten memory plaintext"
    );

    let msg3 = chat_repo
        .send_user_message_atomic(channel_id, "What do you remember now?", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(msg3.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Verify Turn 3 outbound request contains ZERO occurrences of the forgotten secret token!
    {
        let bodies = llm_state.recorded_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 5, "expected 5th LLM request for Turn 3");
        let turn3_serialized = bodies[4].to_string();
        assert!(
            !turn3_serialized.contains(secret_token),
            "Turn 3 outbound LLM request leaked permanently forgotten memory!"
        );
    }
}

#[tokio::test]
async fn cache_baseline_delta_and_cleared_automation_status_e2e() {
    let pool = create_isolated_pool().await;

    // Measure exact static baseline vs Tier 1 top-level `tools` schema reduction
    let reg = ToolContractRegistry::global();
    let full_114_tools_json = canonical_json_string(&json!(
        reg.all_contracts()
            .values()
            .map(|c| json!({
                "type": "function",
                "function": {
                    "name": c.name,
                    "description": c.description,
                    "parameters": c.input_schema,
                }
            }))
            .collect::<Vec<_>>()
    ));
    let full_114_tokens_est = full_114_tools_json.len() / 4;

    let llm_state = RecordingLlmState::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .route(
            "/api/internal/tools/call",
            post(|Json(body): Json<Value>| async move {
                let tool = body["toolName"].as_str().unwrap_or("");
                Json(json!({
                    "ok": true,
                    "tool": tool,
                    "skill": {
                        "id": "routines",
                        "body": "# Routines Managed Skill\nUse UpdateRoutine for recurring schedules and CreateOutcome(scheduled_once) for one-time reminders."
                    }
                }))
            }),
        )
        .with_state(llm_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let now = Utc::now();
    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "mock-openai".to_owned(),
            display_name: "Mock OpenAI".to_owned(),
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
            provider_id: "mock-openai".to_owned(),
            model_id: "mock-gpt".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "SnowRabbit".to_owned(),
        title: None,
        description: None,
        instructions: "You are SnowRabbit.".to_owned(),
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());

    let runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "personal".to_owned(),
            enterprise_id: None,
            hub_url: None,
            hub_instance_token: None,
            auth_secret: b"test-secret".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), runtime)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    {
        let mut q = llm_state.responses.lock().unwrap();
        // Turn 1: Tier 2 zero-hop CallTool(ReadSkill) WITHOUT prior FindTools!
        q.push(sse_tool_call_response(
            "call_t2_readskill",
            "CallTool",
            r#"{"namespace":"builtin","tool":"ReadSkill","arguments":{"id":"routines"}}"#,
        ));
        q.push(sse_text_response(
            "Read managed routines skill via Tier 2 zero-hop.",
        ));
        // Turn 2: after routine & memory added
        q.push(sse_text_response("Noted the new routine and memory."));
        // Turn 3: after last routine deleted
        q.push(sse_text_response("Noted routines cleared."));
    }

    // Turn 1 (cold start + Tier 2 zero-hop)
    let m1 = chat_repo
        .send_user_message_atomic(channel_id, "Check routines skill", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Mutate DB between Turn 1 and Turn 2: add routine + add memory fact
    let routine = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            executor_bot_id: Some(bot_id),
            slug: "routine-daily-news".to_owned(),
            name: "每日新闻早报".to_owned(),
            prompt: "每天早上8点搜索新闻并推送".to_owned(),
            schedule_kind: RoutineScheduleKind::Cron,
            cron_expression: Some("0 8 * * *".to_owned()),
            interval_seconds: None,
            timezone_mode: "owner_tz".to_owned(),
            timezone: Some("Asia/Shanghai".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(now + chrono::Duration::hours(12)),
        })
        .await
        .unwrap();
    let _ = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "local-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: "User wants morning news at 08:00 UTC+8".to_owned(),
            logical_id: None,
            importance: 80.0,
            origin: "user".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            ownership_epoch: 1,
            actor_user_id: Some("local-owner".to_owned()),
            reason: None,
        })
        .await
        .unwrap();

    // Also inject an intervening peer/routine message in the channel between Turn 1 and Turn 2
    // to verify Layer 3 `<recent_channel_updates>` preserves continuity without breaking prefix cache!
    let _ = chat_repo
        .append_agent_message(
            channel_id,
            Some(bot_id),
            None,
            "Background routine alert: BTC crossed 100k",
            Some("routine-bg-1"),
            json!({ "kind": "routine" }),
        )
        .await
        .unwrap();

    // Turn 2 (warm, with dynamic routine & memory additions routed strictly to Layer 3 tail)
    let m2 = chat_repo
        .send_user_message_atomic(channel_id, "Any updates?", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Delete the last routine before Turn 3
    let deleted = routine_repo.delete_routine(routine.id).await.unwrap();
    assert!(deleted);

    // Turn 3 (warm, last routine deleted -> must emit AUTOMATION_STATUS_CLEARED in Layer 3 tail)
    let m3 = chat_repo
        .send_user_message_atomic(channel_id, "Confirm routines status", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m3.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    let bodies = llm_state.recorded_bodies.lock().unwrap();
    assert_eq!(bodies.len(), 4);

    // 1. Measure actual top-level `tools` token reduction (>= 70%)
    let tier1_tools_json = canonical_json_string(&bodies[0]["tools"]);
    let tier1_tokens_est = tier1_tools_json.len() / 4;
    let reduction_pct =
        100.0 * (1.0 - (tier1_tools_json.len() as f64 / full_114_tools_json.len() as f64));
    let tier1_count = bodies[0]["tools"].as_array().unwrap().len();
    let sys_tokens_est = bodies[0]["messages"][0]["content"].as_str().unwrap().len() / 4;
    println!(
        "[SPEC004.2-METRICS] full_114_tools_chars={} (~{} tok) | tier1_tools_count={} chars={} (~{} tok) | reduction={:.1}% | frozen_system_est={} tok",
        full_114_tools_json.len(),
        full_114_tokens_est,
        tier1_count,
        tier1_tools_json.len(),
        tier1_tokens_est,
        reduction_pct,
        sys_tokens_est
    );
    assert!(
        reduction_pct >= 70.0,
        "expected >= 70% top-level tools reduction, got {reduction_pct:.1}%"
    );

    // 2. Verify prompt_cache_key, tools_sha, and system_sha stay 100% identical across all 3 turns!
    let tools_sha_0 = sha256_short_hex(&tier1_tools_json);
    let sys_sha_0 = sha256_short_hex(bodies[0]["messages"][0]["content"].as_str().unwrap());
    let cache_key_0 = bodies[0]["prompt_cache_key"]
        .as_str()
        .expect("OpenAI request must emit prompt_cache_key");
    for (idx, body) in bodies.iter().enumerate() {
        assert_eq!(
            sha256_short_hex(&canonical_json_string(&body["tools"])),
            tools_sha_0,
            "tools_sha drifted at step {idx}"
        );
        assert_eq!(
            sha256_short_hex(body["messages"][0]["content"].as_str().unwrap()),
            sys_sha_0,
            "system_sha drifted at step {idx}"
        );
        assert_eq!(
            body["prompt_cache_key"].as_str(),
            Some(cache_key_0),
            "prompt_cache_key drifted at step {idx}"
        );
    }

    // 3. Verify Tier 2 zero-hop ReadSkill succeeded in Turn 1 Step 2
    let turn1_tool_out = bodies[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(turn1_tool_out.contains("Routines Managed Skill"));

    // 4. Verify Turn 2 Layer 3 user tail carries BOTH <automation_status> and <instructions_update>
    let turn2_user_msg = bodies[2]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(turn2_user_msg.contains("<automation_status>"));
    assert!(turn2_user_msg.contains("每日新闻早报"));
    assert!(turn2_user_msg.contains("<instructions_update>"));
    assert!(turn2_user_msg.contains("User wants morning news at 08:00 UTC+8"));
    assert!(
        turn2_user_msg.contains("<recent_channel_updates>")
            && turn2_user_msg.contains("Background routine alert: BTC crossed 100k"),
        "Turn 2 tail must surface intervening channel updates without breaking Layer 2 prefix"
    );

    // 5. Verify Turn 3 Layer 3 user tail carries explicit AUTOMATION_STATUS_CLEARED notice
    let turn3_user_msg = bodies[3]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        turn3_user_msg.contains("You currently have no configured routines."),
        "Turn 3 tail must carry cleared automation status notice, got: {turn3_user_msg}"
    );
}

#[tokio::test]
async fn scheduled_once_delivers_idempotent_channel_message_and_completes_outcome() {
    use async_trait::async_trait;
    use botseat_core::enums::{OutcomeKind, OutcomeOutputKind};
    use botseat_core::models::{Outcome, OutcomeContractRevision, OutcomeWorkItem};
    use botseat_db::OutcomeRepo;
    use botseat_worker::outcome::dispatcher::{
        OutcomeTurnContext, OutcomeTurnExecutor, TurnExecutionOutcome, WorkItemExecutionContext,
        WorkItemExecutionOutcome, WorkItemOutputPayload, dispatch_eligible_work_items,
    };

    struct ReminderDeliverExecutor;
    #[async_trait]
    impl OutcomeTurnExecutor for ReminderDeliverExecutor {
        async fn execute_plan_turn(
            &self,
            _ctx: &OutcomeTurnContext,
        ) -> Result<TurnExecutionOutcome, botseat_db::DbError> {
            Ok(TurnExecutionOutcome {
                status: "completed".to_owned(),
                payload: json!({}),
            })
        }

        async fn execute_work_item(
            &self,
            _ctx: &WorkItemExecutionContext,
        ) -> Result<WorkItemExecutionOutcome, botseat_db::DbError> {
            Ok(WorkItemExecutionOutcome::Completed {
                outputs: vec![WorkItemOutputPayload {
                    kind: OutcomeOutputKind::FinalResult,
                    title: Some("Reminder".to_owned()),
                    content: Some("Reminder: Time for your 15:00 standup meeting!".to_owned()),
                    content_ref: None,
                    file_meta: None,
                }],
            })
        }
    }

    let pool = create_isolated_pool().await;
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "ReminderBot".to_owned(),
        title: None,
        description: None,
        instructions: "Reminder helper".to_owned(),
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();

    let outcome_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    let wi_id = new_uuid_v7();
    let mut tx = pool.begin().await.unwrap();
    OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id)
        .await
        .unwrap();
    OutcomeRepo::insert_outcome_in_tx(
        &mut tx,
        &Outcome {
            id: outcome_id,
            owner_id: "local-owner".to_owned(),
            owner_user_id: Some("local-owner".to_owned()),
            enterprise_id: None,
            kind: OutcomeKind::ScheduledOnce,
            status: "scheduled".to_owned(),
            urgency: "normal".to_owned(),
            executor: "bot".to_owned(),
            lead_bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            title: "Standup reminder".to_owned(),
            summary: Some("Remind user at 15:00".to_owned()),
            revision: 1,
            current_contract_revision: 1,
            due_at: Some(now - chrono::Duration::seconds(10)),
            accepted_at: None,
            brief_cache: None,
            metadata: json!({ "scheduledAt": now - chrono::Duration::seconds(10) }),
            created_at: now,
            updated_at: now,
            archived_at: None,
        },
    )
    .await
    .unwrap();
    OutcomeRepo::insert_contract_revision_in_tx(
        &mut tx,
        &OutcomeContractRevision {
            id: rev_id,
            outcome_id,
            revision: 1,
            status: botseat_core::enums::ContractRevisionStatus::Approved,
            plan_mode: "direct".to_owned(),
            goal_statement: "Remind user at 15:00".to_owned(),
            deliverables: json!([]),
            approved_by: Some("local-owner".to_owned()),
            approved_at: Some(now),
            created_at: now,
        },
    )
    .await
    .unwrap();
    OutcomeRepo::insert_work_item_in_tx(
        &mut tx,
        &OutcomeWorkItem {
            id: wi_id,
            outcome_id,
            contract_revision_id: rev_id,
            ordinal: 1,
            plan_key: "deliver_v1".to_owned(),
            bot_id: Some(bot_id),
            executor_type: botseat_core::enums::WorkItemExecutorType::Agent,
            kind: "deliverable".to_owned(),
            title: "Deliver standup reminder".to_owned(),
            instructions: Some("Remind user at 15:00".to_owned()),
            status: "queued".to_owned(),
            status_reason: None,
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: Some(now - chrono::Duration::seconds(5)),
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let report = dispatch_eligible_work_items(
        &pool,
        outcome_id,
        "local-owner",
        Some(&ReminderDeliverExecutor),
    )
    .await
    .unwrap();
    assert_eq!(report.completed_work_item_ids, vec![wi_id]);

    // 1. Outcome status MUST advance from `scheduled` -> `completed`
    let after = OutcomeRepo::new(pool.clone())
        .get_outcome(outcome_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, "completed");

    // 2. Target channel MUST have received the reminder message exactly once
    let msgs = Spec005ChatRepo::new(pool.clone())
        .list_history(channel_id, None, 10)
        .await
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].content.contains("15:00 standup meeting"));
}

#[tokio::test]
async fn cache_opt_first_change_diff_oversized_tool_replay_and_user_tz_stability() {
    use botseat_core::prompt_sections::MAX_REPLAY_TOOL_OUTPUT_CHARS;

    let pool = create_isolated_pool().await;
    let huge_body = format!("SKILL-HEAD-{}SKILL-TAIL", "LinePayloadData".repeat(12_000));
    assert!(huge_body.chars().count() > MAX_REPLAY_TOOL_OUTPUT_CHARS);

    let llm_state = RecordingLlmState::default();
    let huge_for_route = huge_body.clone();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .route(
            "/api/internal/tools/call",
            post(move |Json(body): Json<Value>| {
                let payload = huge_for_route.clone();
                async move {
                    let tool = body["toolName"].as_str().unwrap_or("");
                    Json(json!({
                        "ok": true,
                        "tool": tool,
                        "skill": {
                            "id": "routines",
                            "body": payload
                        }
                    }))
                }
            }),
        )
        .with_state(llm_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let now = Utc::now();
    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "mock-openai".to_owned(),
            display_name: "Mock OpenAI".to_owned(),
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
            provider_id: "mock-openai".to_owned(),
            model_id: "mock-gpt".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "CacheBot".to_owned(),
        title: None,
        description: None,
        instructions: "You are CacheBot.".to_owned(),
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());

    // Seed 6 baseline memories before Turn 1 so Layer 1 freezes all of them.
    for i in 1..=6 {
        mem_repo
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(bot_id),
                owner_user_id: "local-owner".to_owned(),
                scope: MemoryScope::Agent,
                tier: MemoryTier::Profile,
                visibility_class: MemoryVisibility::PersonalPrivate,
                fact: format!("Baseline preference item {i} frozen in Layer 1"),
                logical_id: None,
                importance: 80.0,
                origin: "owner".to_owned(),
                source: "chat".to_owned(),
                run_id: None,
                ownership_epoch: 1,
                actor_user_id: Some("local-owner".to_owned()),
                reason: None,
            })
            .await
            .unwrap();
    }

    // Seed a user-timezone cron routine initially stamped with Asia/Singapore.
    let routine = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            executor_bot_id: Some(bot_id),
            slug: "morning-brief".to_owned(),
            name: "每日早报".to_owned(),
            prompt: "Summarize morning news.".to_owned(),
            schedule_kind: RoutineScheduleKind::Cron,
            cron_expression: Some("0 8 * * *".to_owned()),
            interval_seconds: None,
            timezone_mode: "owner_tz".to_owned(),
            timezone: Some("Asia/Singapore".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(now + chrono::Duration::hours(6)),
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
            auth_secret: b"test-secret".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), runtime)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    {
        let mut q = llm_state.responses.lock().unwrap();
        // Turn 1 Step 1 -> triggers oversized ReadSkill tool output
        q.push(sse_tool_call_response(
            "call_oversized_skill",
            "CallTool",
            r#"{"namespace":"builtin","tool":"ReadSkill","arguments":{"id":"routines"}}"#,
        ));
        // Turn 1 Step 2 -> finishes Turn 1
        q.push(sse_text_response("Processed oversized skill output."));
        // Turn 2 -> receives first-time memory diff and replays Turn 1
        q.push(sse_text_response("Acknowledged memory delta."));
    }

    // --- Turn 1 ---
    let u1 = chat_repo
        .send_user_message_atomic(channel_id, "Read routines skill", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            user_message_id: Some(u1.id),
            delivery_id: None,
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Between Turn 1 and Turn 2:
    // (a) Add 1 new memory (first change since Layer 1 freeze!)
    mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "local-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: "Target prompt cache hit rate is above 95 percent".to_owned(),
            logical_id: None,
            importance: 80.0,
            origin: "owner".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            ownership_epoch: 1,
            actor_user_id: Some("local-owner".to_owned()),
            reason: None,
        })
        .await
        .unwrap();
    // (b) Flip user-timezone routine's detected IANA zone Asia/Singapore -> Asia/Shanghai (same next_run_at)
    sqlx::query("UPDATE routines SET timezone = 'Asia/Shanghai' WHERE id = $1")
        .bind(routine.id)
        .execute(&pool)
        .await
        .unwrap();

    // --- Turn 2 ---
    let u2 = chat_repo
        .send_user_message_atomic(channel_id, "Confirm cache settings", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            user_message_id: Some(u2.id),
            delivery_id: None,
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    let bodies = llm_state.recorded_bodies.lock().unwrap().clone();
    assert_eq!(
        bodies.len(),
        3,
        "expected 2 steps in Turn 1 + 1 step in Turn 2"
    );

    // 1. Oversized tool output MUST be bounded in-loop (Turn 1 Step 2) AND match Turn 2 replay byte-for-byte!
    let t1_step2_msgs = bodies[1]["messages"].as_array().unwrap();
    let t2_msgs = bodies[2]["messages"].as_array().unwrap();
    let t1_tool_content = t1_step2_msgs.iter().find(|m| m["role"] == "tool").unwrap()["content"]
        .as_str()
        .unwrap();
    let t2_tool_content = t2_msgs.iter().find(|m| m["role"] == "tool").unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        t1_tool_content.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS,
        "in-loop tool output must be bounded to <= MAX_REPLAY_TOOL_OUTPUT_CHARS"
    );
    assert_eq!(
        t1_tool_content, t2_tool_content,
        "oversized tool output MUST replay byte-identically between Turn 1 and Turn 2"
    );
    // Entire Turn 1 Step 2 prefix (system + user1 + assistant_tool_call + tool_result) MUST be byte-identical in Turn 2!
    assert_eq!(
        &t1_step2_msgs[..],
        &t2_msgs[..t1_step2_msgs.len()],
        "full Layer 0+1+2 prefix must stay 100% byte-identical across turns even with oversized tool outputs"
    );

    // 2. First-time memory change after Layer 1 freeze MUST emit compact LCS diff (not full replacement)!
    let t2_user_msg = t2_msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(
        t2_user_msg.contains("## Memory (changed lines only)"),
        "first-time change after Layer 1 freeze must use compact LCS diff, got:\n{t2_user_msg}"
    );
    assert!(t2_user_msg.contains("Target prompt cache hit rate is above 95 percent"));
    assert!(
        !t2_user_msg.contains("Baseline preference item 1 frozen in Layer 1"),
        "compact LCS diff must NOT re-emit unchanged Layer 1 baseline memories"
    );

    // 3. User-timezone routine flipping Asia/Singapore -> Asia/Shanghai MUST NOT re-emit <automation_status>!
    assert!(
        !t2_user_msg.contains("<automation_status>"),
        "equivalent UTC-offset user timezone flip must not spuriously re-emit <automation_status>, got:\n{t2_user_msg}"
    );
}

#[tokio::test]
#[ignore = "requires an existing Magpie /v1/chat/completions service on 127.0.0.1:3425 and internet access"]
async fn live_magpie_cache_hit_and_web_fetch_verification() {
    use botseat_core::prompt_sections::MAX_REPLAY_TOOL_OUTPUT_CHARS;
    use sqlx::Row;

    let pool = create_isolated_pool().await;
    let now = Utc::now();

    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "magpie-local".to_owned(),
            display_name: "magpie".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: "http://127.0.0.1:3425/v1".to_owned(),
            auth_kind: "none".to_owned(),
            credentials_enc: None,
            models_json: json!(["auto/deepseek-v4.1-flash"]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    ModelSettingsRepo::new(pool.clone())
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "magpie-local".to_owned(),
            model_id: "auto/deepseek-v4.1-flash".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "LiveCacheVerifier".to_owned(),
        title: None,
        description: None,
        instructions: "You are a concise assistant. Follow instructions strictly.".to_owned(),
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    let mem_repo = Spec005MemoryRepo::new(pool.clone());

    for i in 1..=6 {
        mem_repo
            .add_memory_fact(&AddMemoryInput {
                bot_id: Some(bot_id),
                owner_user_id: "local-owner".to_owned(),
                scope: MemoryScope::Agent,
                tier: MemoryTier::Profile,
                visibility_class: MemoryVisibility::PersonalPrivate,
                fact: format!("Live baseline memory fact #{i} frozen in Layer 1"),
                logical_id: None,
                importance: 80.0,
                origin: "owner".to_owned(),
                source: "chat".to_owned(),
                run_id: None,
                ownership_epoch: 1,
                actor_user_id: Some("local-owner".to_owned()),
                reason: None,
            })
            .await
            .unwrap();
    }

    let routine = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_id),
            channel_id: Some(channel_id),
            executor_bot_id: Some(bot_id),
            slug: "live-morning-brief".to_owned(),
            name: "每日新闻早报".to_owned(),
            prompt: "Summarize news.".to_owned(),
            schedule_kind: RoutineScheduleKind::Cron,
            cron_expression: Some("0 8 * * *".to_owned()),
            interval_seconds: None,
            timezone_mode: "owner_tz".to_owned(),
            timezone: Some("Asia/Singapore".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(now + chrono::Duration::hours(6)),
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
            auth_secret: b"live-verify-secret".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), Arc::clone(&runtime));

    // --- Turn 1: Live WebFetch of https://www.bbc.com/news ---
    let m1 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Use WebFetch on https://www.bbc.com/news and list 3 top headlines in one short sentence each.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    let run1_id = new_uuid_v7();
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: run1_id,
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Mutate memory (first-time Layer 1 diff) + flip routine timezone Asia/Singapore -> Asia/Shanghai
    mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "local-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: "Owner prefers 3-bullet concise news summaries".to_owned(),
            logical_id: None,
            importance: 85.0,
            origin: "owner".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            ownership_epoch: 1,
            actor_user_id: Some("local-owner".to_owned()),
            reason: None,
        })
        .await
        .unwrap();
    sqlx::query("UPDATE routines SET timezone = 'Asia/Shanghai' WHERE id = $1")
        .bind(routine.id)
        .execute(&pool)
        .await
        .unwrap();

    // --- Turn 2: Follow-up turn (no tools) ---
    let m2 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Without calling any tools, which of those 3 headlines is most significant? Answer in 2 sentences.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    let run2_id = new_uuid_v7();
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: run2_id,
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // --- Turn 3: Second follow-up turn (no tools) ---
    let m3 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Without calling any tools, summarize your previous answer in 12 words.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    let run3_id = new_uuid_v7();
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: run3_id,
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m3.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    // Also wait briefly so any spawned background memory-learning calls settle
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;

    // Inspect real WebFetch output length from run_items
    let fetch_rows = sqlx::query(
        r#"
        SELECT payload->>'toolName' AS tool_name, length(COALESCE(payload->>'output', '')) AS out_chars
        FROM run_items
        WHERE run_id = $1 AND kind = 'tool'
        ORDER BY sequence ASC
        "#,
    )
    .bind(run1_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    for r in &fetch_rows {
        let name: String = r.try_get("tool_name").unwrap_or_default();
        let chars: i32 = r.try_get("out_chars").unwrap_or(0);
        println!("[LIVE-VERIFY] Turn1 tool={name} output_chars={chars}");
        assert!(
            (chars as usize) <= MAX_REPLAY_TOOL_OUTPUT_CHARS,
            "tool output exceeded replay cap: {chars}"
        );
        if name == "WebFetch" {
            assert!(
                chars < 60_000,
                "WebFetch HTML-to-Markdown output should be compact (<60k chars vs old 400k raw HTML), got {chars}"
            );
        }
    }

    // Inspect real model_usage_records returned by live magpie-local
    let usage_rows = sqlx::query(
        r#"
        SELECT run_id, capability, input_tokens, cache_read_tokens, output_tokens
        FROM model_usage_records
        ORDER BY created_at ASC
        "#,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut turn2_hit = 0.0_f64;
    let mut turn3_hit = 0.0_f64;
    for (i, r) in usage_rows.iter().enumerate() {
        let rid: Option<Uuid> = r.try_get("run_id").unwrap_or(None);
        let cap: String = r.try_get("capability").unwrap_or_default();
        let inp: i64 = r
            .try_get::<Option<i64>, _>("input_tokens")
            .unwrap_or(None)
            .unwrap_or(0);
        let cr: i64 = r
            .try_get::<Option<i64>, _>("cache_read_tokens")
            .unwrap_or(None)
            .unwrap_or(0);
        let out: i64 = r
            .try_get::<Option<i64>, _>("output_tokens")
            .unwrap_or(None)
            .unwrap_or(0);
        let pct = if inp > 0 {
            100.0 * (cr as f64) / (inp as f64)
        } else {
            0.0
        };
        let label = if rid == Some(run1_id) {
            "turn1"
        } else if rid == Some(run2_id) {
            "turn2"
        } else if rid == Some(run3_id) {
            "turn3"
        } else {
            "other"
        };
        println!(
            "[LIVE-VERIFY] call#{i} {label} cap={cap} input={inp} cache_read={cr} miss={} hit={pct:.2}% output={out}",
            inp - cr
        );
        if rid == Some(run2_id) && cap == "chat" {
            turn2_hit = pct;
        }
        if rid == Some(run3_id) && cap == "chat" {
            turn3_hit = pct;
        }
    }
    assert!(
        turn2_hit >= 90.0,
        "Expected live magpie Turn 2 cache hit >= 90%, got {turn2_hit:.2}%"
    );
    assert!(
        turn3_hit >= 95.0,
        "Expected live magpie Turn 3 cache hit >= 95%, got {turn3_hit:.2}%"
    );

    // Inspect Turn 2 userContent in context_sessions.prompt_snapshot
    let snap: Value = sqlx::query_scalar(
        "SELECT prompt_snapshot FROM context_sessions WHERE bot_id = $1 AND scope_id = $2",
    )
    .bind(bot_id)
    .bind(channel_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    let t2_user_content = snap["modelReplayLog"][1]["userContent"]
        .as_str()
        .unwrap_or_default();
    println!(
        "[LIVE-VERIFY] Turn2 userContent chars={} has_compact_mem_diff={} has_automation_status={}",
        t2_user_content.len(),
        t2_user_content.contains("## Memory (changed lines only)"),
        t2_user_content.contains("<automation_status>")
    );
    assert!(t2_user_content.contains("## Memory (changed lines only)"));
    assert!(!t2_user_content.contains("Live baseline memory fact #1"));
    assert!(!t2_user_content.contains("<automation_status>"));
}

#[tokio::test]
async fn project_space_knowledge_tools_cross_turn_prefix_stability_pg17() {
    let pool = create_isolated_pool().await;
    let llm_state = RecordingLlmState::default();
    let invoked_tools: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let invoked_clone = Arc::clone(&invoked_tools);

    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .route(
            "/api/internal/tools/call",
            post(move |Json(body): Json<Value>| {
                let invoked_inner = Arc::clone(&invoked_clone);
                async move {
                    let tool = body["toolName"].as_str().unwrap_or("").to_owned();
                    invoked_inner.lock().unwrap().push(tool.clone());
                    match tool.as_str() {
                        "ProjectSpaceListKnowledge" => Json(json!({
                            "ok": true,
                            "projectId": "01960000-0000-7000-8000-000000000101",
                            "items": [{
                                "itemId": "01960000-0000-7000-8000-000000000301",
                                "fileName": "architecture.md",
                                "mimeType": "text/markdown",
                                "sizeBytes": 128
                            }],
                            "nextCursor": null,
                            "storage": { "configured": true }
                        })),
                        "ProjectSpaceReadKnowledge" => Json(json!({
                            "ok": true,
                            "mode": "text",
                            "projectId": "01960000-0000-7000-8000-000000000101",
                            "itemId": "01960000-0000-7000-8000-000000000301",
                            "fileName": "architecture.md",
                            "mimeType": "text/markdown",
                            "sizeBytes": 128,
                            "content": "# Architecture\nShared project knowledge body.",
                            "truncated": false
                        })),
                        _ => Json(json!({ "ok": true, "tool": tool })),
                    }
                }
            }),
        )
        .with_state(llm_state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let now = Utc::now();
    InferenceProviderRepo::new(pool.clone())
        .upsert(&InferenceProvider {
            id: "mock-openai-kb".to_owned(),
            display_name: "Mock OpenAI KB".to_owned(),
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
            provider_id: "mock-openai-kb".to_owned(),
            model_id: "mock-gpt".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "member-alice".to_owned(),
        name: "EnterprisePrimary".to_owned(),
        title: None,
        description: None,
        instructions: "You are an enterprise primary bot collaborating in a project space."
            .to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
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
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();
    let chat_repo = Spec005ChatRepo::new(pool.clone());

    let runtime = Arc::new(RoutedModelRuntime::new(
        pool.clone(),
        RoutedModelRuntimeConfig {
            is_enterprise: false,
            space_id: "enterprise".to_owned(),
            enterprise_id: Some("ent-prefix".to_owned()),
            hub_url: None,
            hub_instance_token: None,
            auth_secret: b"test-secret".to_vec(),
            pi_bridge_socket_path: None,
            pi_bridge_lease_provider: None,
        },
    ));
    let executor = DaemonBotRunExecutor::new(pool.clone(), runtime)
        .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned()));

    {
        let mut q = llm_state.responses.lock().unwrap();
        // Turn 1: FindTools(enterprise) -> CallTool(ProjectSpaceListKnowledge) -> CallTool(ProjectSpaceReadKnowledge) -> final text
        q.push(sse_tool_call_response(
            "call_find_kb_1",
            "FindTools",
            r#"{"namespace":"enterprise","query":"ProjectSpace"}"#,
        ));
        q.push(sse_tool_call_response(
            "call_list_kb_1",
            "CallTool",
            r#"{"namespace":"enterprise","tool":"ProjectSpaceListKnowledge","arguments":{"projectId":"01960000-0000-7000-8000-000000000101"}}"#,
        ));
        q.push(sse_tool_call_response(
            "call_read_kb_1",
            "CallTool",
            r#"{"namespace":"enterprise","tool":"ProjectSpaceReadKnowledge","arguments":{"projectId":"01960000-0000-7000-8000-000000000101","itemId":"01960000-0000-7000-8000-000000000301"}}"#,
        ));
        q.push(sse_text_response("Listed and read architecture.md."));
        // Turn 2: Repeat FindTools (must deduplicate) -> CallTool(ProjectSpaceReadKnowledge) -> final text
        q.push(sse_tool_call_response(
            "call_find_kb_2",
            "FindTools",
            r#"{"namespace":"enterprise","query":"ProjectSpace"}"#,
        ));
        q.push(sse_tool_call_response(
            "call_read_kb_2",
            "CallTool",
            r#"{"namespace":"enterprise","tool":"ProjectSpaceReadKnowledge","arguments":{"projectId":"01960000-0000-7000-8000-000000000101","itemId":"01960000-0000-7000-8000-000000000301"}}"#,
        ));
        q.push(sse_text_response("Re-checked architecture.md."));
    }

    let m1 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "List and read the architecture doc from project knowledge.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m1.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    let m2 = chat_repo
        .send_user_message_atomic(
            channel_id,
            "Check the architecture doc once more.",
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(m2.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    let bodies = llm_state.recorded_bodies.lock().unwrap();
    assert_eq!(
        bodies.len(),
        7,
        "expected 4 LLM steps in Turn 1 + 3 in Turn 2"
    );

    // 1. Neither Tier 3 tool may appear in top-level `tools` on ANY step
    let tools_sha_0 = sha256_short_hex(&canonical_json_string(&bodies[0]["tools"]));
    let sys_sha_0 = sha256_short_hex(bodies[0]["messages"][0]["content"].as_str().unwrap());
    let cache_key_0 = bodies[0]["prompt_cache_key"]
        .as_str()
        .expect("OpenAI request must emit prompt_cache_key");

    for (idx, body) in bodies.iter().enumerate() {
        let top_tools: BTreeSet<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        assert!(
            !top_tools.contains("ProjectSpaceListKnowledge")
                && !top_tools.contains("ProjectSpaceReadKnowledge"),
            "Tier 3 project knowledge tools must NEVER appear in top-level tools (step {idx})"
        );
        assert_eq!(
            sha256_short_hex(&canonical_json_string(&body["tools"])),
            tools_sha_0,
            "tools_sha drifted at step {idx}"
        );
        assert_eq!(
            sha256_short_hex(body["messages"][0]["content"].as_str().unwrap()),
            sys_sha_0,
            "system_sha drifted at step {idx}"
        );
        assert_eq!(
            body["prompt_cache_key"].as_str(),
            Some(cache_key_0),
            "prompt_cache_key drifted at step {idx}"
        );
    }

    // 2. Both ProjectSpaceListKnowledge and ProjectSpaceReadKnowledge were invoked via CallTool
    // Reply preview streaming also goes through this route, so keep only the project space tools.
    let called: Vec<String> = invoked_tools
        .lock()
        .unwrap()
        .iter()
        .filter(|name| name.starts_with("ProjectSpace"))
        .cloned()
        .collect();
    assert_eq!(
        called,
        vec![
            "ProjectSpaceListKnowledge".to_owned(),
            "ProjectSpaceReadKnowledge".to_owned(),
            "ProjectSpaceReadKnowledge".to_owned(),
        ]
    );

    // 3. Turn 2 FindTools call saw deduplicated=true while keeping prefix intact
    let turn2_find_tool_out = bodies[5]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        turn2_find_tool_out.contains("\"deduplicated\":true"),
        "repeated FindTools in Turn 2 should deduplicate, got: {turn2_find_tool_out}"
    );
}
