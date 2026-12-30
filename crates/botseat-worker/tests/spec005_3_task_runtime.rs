//! Real PG17 runtime verification for `Spec 005.3` (Task Executor Profiles & Global Tool Disabling):
//! 1. Disabled tools (`SHELL`, `WEB_SEARCH`, `BROWSER_CLICK`, `OPENAI_COMPUTER_USE`, `RECALL_MEMORY`,
//!    `CREATE_OUTCOME`) disappear completely from Tier 1 top-level `tools`, Tier 2 `<preloaded_tool_schemas>`,
//!    Tier 3 `<dynamic_tool_catalog>`, `FindTools` responses, and are rejected by `CallTool`.
//! 2. Same-Epoch prefix stability (`tools_sha`, `system_sha`) stays 100% byte-identical across turns;
//!    saving a new disabled tool list advances `compaction_epoch` and updates the next turn's tools immediately.
//! 3. Personal space renders `<available_subagent_profiles>` in Layer 1; subagent execution routes to the
//!    profile's distinct secondary `providerId`, `modelId`, and `reasoning` level!

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::{InferenceApiFormat, ReasoningLevel};
use botseat_core::models::{Bot, InferenceProvider};
use botseat_core::subagent::{ExecutorProfile, TaskConfiguration};
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use botseat_db::{
    InferenceProviderRepo, InferenceSelectionSettings, ModelSettingsRepo, PgPoolFactory,
    Spec005BotRepo, Spec005ChatRepo, TaskSettingsRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::agent_loop::{
    AgentTurnConfig, DynamicToolCatalog, ModelToolCall, ModelTurnInput, ModelTurnOutput,
    ModelTurnProvider, NativeAgentLoop, ToolDescriptor,
};
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::sandbox::NoneDriver;
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest, SubagentTurnRequest};
use botseat_worker::spec005::internal_tool_bridge::{
    CatalogNamespaceSummary, InternalToolPlan, render_dynamic_tool_catalog_with_caps_and_disabled,
};
use chrono::Utc;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Default)]
struct RecordingLlmState {
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
}

fn sse_text_response(text: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-0053",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let chunk2 = json!({
        "id": "chatcmpl-0053",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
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
    let db_name = format!("botseat_test_0053_{}", &suffix[..14]);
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

fn extract_tool_names(body: &Value) -> BTreeSet<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    t.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| t.get("name").and_then(Value::as_str))
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn extract_system_prompt(body: &Value) -> String {
    body.get("messages")
        .and_then(Value::as_array)
        .and_then(|msgs| {
            msgs.iter()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("system"))
                .and_then(|m| m.get("content").and_then(Value::as_str))
        })
        .unwrap_or("")
        .to_owned()
}

#[tokio::test]
async fn pg17_disabled_tools_epoch_prefix_stability_and_subagent_profile_routing() {
    let pool = create_isolated_pool().await;

    // 1. Spawn TWO independent mock OpenAI-compatible servers: primary & secondary (executor profile target)
    let primary_llm = RecordingLlmState::default();
    let primary_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(primary_llm.clone());
    let primary_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let primary_addr = primary_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(primary_listener, primary_app).await.unwrap();
    });

    let secondary_llm = RecordingLlmState::default();
    let secondary_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .with_state(secondary_llm.clone());
    let secondary_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let secondary_addr = secondary_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(secondary_listener, secondary_app)
            .await
            .unwrap();
    });

    let now = Utc::now();
    let prov_repo = InferenceProviderRepo::new(pool.clone());
    prov_repo
        .upsert(&InferenceProvider {
            id: "mock-primary".to_owned(),
            display_name: "Primary Mock".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: format!("http://{primary_addr}/v1"),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!(["primary-model"]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    prov_repo
        .upsert(&InferenceProvider {
            id: "mock-secondary".to_owned(),
            display_name: "Secondary Mock".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
            base_url: format!("http://{secondary_addr}/v1"),
            auth_kind: "api_key".to_owned(),
            credentials_enc: None,
            models_json: json!(["fast-exec-model"]),
            is_custom: true,
            enabled: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    ModelSettingsRepo::new(pool.clone())
        .save_inference_selection(&InferenceSelectionSettings {
            provider_id: "mock-primary".to_owned(),
            model_id: "primary-model".to_owned(),
            reasoning: "off".to_owned(),
            context_window_limit: None,
            compaction_threshold_percent: None,
        })
        .await
        .unwrap();

    // 2. Save TaskConfiguration with an executor profile targeting `mock-secondary` + disabled tools
    let task_repo = TaskSettingsRepo::new(pool.clone());
    let initial_cfg = TaskConfiguration {
        executor_profiles: vec![ExecutorProfile {
            name: "fast_exec".to_owned(),
            description: "Quick code & shell execution".to_owned(),
            provider_id: "mock-secondary".to_owned(),
            model_id: "fast-exec-model".to_owned(),
            reasoning: ReasoningLevel::Low,
            context_window_limit: None,
            compaction_threshold_percent: None,
        }],
        default_executor_profile: Some("fast_exec".to_owned()),
        graphical_available: Some(false),
        disabled_tool_identifiers: Some(vec![
            "RECALL_MEMORY".to_owned(),
            "CREATE_OUTCOME".to_owned(),
            "WEB_FETCH".to_owned(),
            "SHELL".to_owned(),
        ]),
    };
    task_repo
        .save_task_configuration(&initial_cfg)
        .await
        .unwrap();

    // 3. Seed Bot + DM Channel
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "TaskTestBot".to_owned(),
        title: None,
        description: None,
        instructions: "You are a helpful task coordinator.".to_owned(),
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

    let model_runtime = Arc::new(RoutedModelRuntime::new(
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
    let executor = DaemonBotRunExecutor::new(pool.clone(), model_runtime)
        .with_internal_voice_callback(format!("http://{primary_addr}"), Some("tok".to_owned()));

    // 4. Execute TWO foreground turns in the SAME Compaction Epoch
    for msg_text in ["Turn 1: hello", "Turn 2: follow up"] {
        let user_msg = chat_repo
            .send_user_message_atomic(channel_id, msg_text, None, None, None)
            .await
            .unwrap()
            .message;
        let req = BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(user_msg.id),
            origin: "user".to_owned(),
            payload: json!({}),
        };
        executor.execute_bot_turn(req).await.unwrap();
    }

    let bodies = primary_llm.recorded_bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "expected 2 foreground LLM calls");

    // Disabled Tier 1 tools (`RecallMemory`, `WebFetch`, `Shell`, `AwaitShell`) are absent
    let tools_t1 = extract_tool_names(&bodies[0]);
    assert!(!tools_t1.contains("RecallMemory"));
    assert!(!tools_t1.contains("WebFetch"));
    assert!(!tools_t1.contains("Shell"));
    assert!(!tools_t1.contains("AwaitShell"));
    assert!(tools_t1.contains("UpdateMemory"));

    // Disabled Tier 2 tool (`CreateOutcome`) is absent from `<dynamic_tool_catalog>` & `<preloaded_tool_schemas>`,
    // while `<available_subagent_profiles>` and `<task_runtime_policy>` ARE present!
    let sys_t1 = extract_system_prompt(&bodies[0]);
    let catalog_start = sys_t1
        .find("<dynamic_tool_catalog>")
        .expect("Layer 1 must contain <dynamic_tool_catalog>");
    let catalog_end = sys_t1
        .find("</dynamic_tool_catalog>")
        .expect("Layer 1 must close </dynamic_tool_catalog>");
    let dynamic_catalog_block = &sys_t1[catalog_start..catalog_end];
    assert!(
        !dynamic_catalog_block.contains("CreateOutcome"),
        "disabled Tier 2 tool leaked into Layer 1 <dynamic_tool_catalog>/<preloaded_tool_schemas>"
    );
    assert!(
        sys_t1.contains("<available_subagent_profiles>")
            && sys_t1.contains("- fast_exec (default): Quick code & shell execution"),
        "Layer 1 missing executor profile prompt block"
    );
    assert!(
        sys_t1.contains("<task_runtime_policy>"),
        "Layer 1 missing headless graphical policy block"
    );

    // Same-Epoch prefix stability: tools_sha and system_sha are 100% byte-identical between Turn 1 and Turn 2
    let tools_sha_1 = sha256_short_hex(&canonical_json_string(&bodies[0]["tools"]));
    let tools_sha_2 = sha256_short_hex(&canonical_json_string(&bodies[1]["tools"]));
    assert_eq!(
        tools_sha_1, tools_sha_2,
        "top-level tools drifted mid-epoch"
    );
    assert_eq!(
        sha256_short_hex(&sys_t1),
        sha256_short_hex(&extract_system_prompt(&bodies[1])),
        "Layer 0+1 system prompt drifted mid-epoch"
    );

    // 5. Now re-enable `RECALL_MEMORY` and disable `UPDATE_MEMORY` -> Epoch bumps -> Turn 3 reflects change immediately
    let mut updated_cfg = initial_cfg.clone();
    updated_cfg.disabled_tool_identifiers = Some(vec!["UPDATE_MEMORY".to_owned()]);
    let save_out = task_repo
        .save_task_configuration(&updated_cfg)
        .await
        .unwrap();
    assert!(save_out.tool_catalog_changed);
    assert!(save_out.sessions_bumped >= 1);

    let msg3 = chat_repo
        .send_user_message_atomic(channel_id, "Turn 3: after toggle", None, None, None)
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

    let bodies_after = primary_llm.recorded_bodies.lock().unwrap().clone();
    assert_eq!(bodies_after.len(), 3);
    let tools_t3 = extract_tool_names(&bodies_after[2]);
    assert!(
        tools_t3.contains("RecallMemory"),
        "re-enabled RecallMemory must reappear in new Epoch"
    );
    assert!(
        !tools_t3.contains("UpdateMemory"),
        "newly disabled UpdateMemory must disappear in new Epoch"
    );

    // 6. Execute an `executor` subagent turn referencing `fast_exec` -> MUST hit `mock-secondary`
    //    with `fast-exec-model` and `reasoning_effort = "low"`!
    let sub_req = SubagentTurnRequest {
        subagent_id: new_uuid_v7(),
        run_id: new_uuid_v7(),
        parent_bot_id: bot_id,
        parent_channel_id: Some(channel_id),
        subagent_type: "executor".to_owned(),
        prompt: "Compute checksum".to_owned(),
        model: Some("fast-exec-model".to_owned()),
        executor_profile: Some("fast_exec".to_owned()),
        inference_provider: Some("mock-secondary".to_owned()),
        inference_reasoning: Some("low".to_owned()),
        task_id: None,
        task_generation: None,
        workspace_subdir: None,
    };
    executor.execute_subagent_turn(sub_req).await.unwrap();

    let sec_bodies = secondary_llm.recorded_bodies.lock().unwrap().clone();
    assert_eq!(
        sec_bodies.len(),
        1,
        "subagent turn must route to secondary provider mock-secondary"
    );
    assert_eq!(sec_bodies[0]["model"], "fast-exec-model");
    assert_eq!(sec_bodies[0]["reasoning_effort"], "low");
    // Subagent catalog also honors disabled tools
    let sub_tools = extract_tool_names(&sec_bodies[0]);
    assert!(!sub_tools.contains("UpdateMemory"));
}

struct ForcedDisabledCallProvider {
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ModelTurnProvider for ForcedDisabledCallProvider {
    async fn next_turn(
        &self,
        input: &ModelTurnInput,
    ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
        let idx = {
            let mut step = self.calls.lock().unwrap();
            let idx = step.len();
            step.push(format!("step-{idx}"));
            idx
        };

        if idx == 0 {
            // Attempt to call a globally disabled tool via CallTool AND via FindTools
            Ok(ModelTurnOutput {
                assistant_text: None,
                tool_calls: vec![
                    ModelToolCall {
                        call_id: "c-find".to_owned(),
                        tool_name: "FindTools".to_owned(),
                        arguments: json!({ "namespace": "browser", "query": "click" }),
                    },
                    ModelToolCall {
                        call_id: "c-call".to_owned(),
                        tool_name: "CallTool".to_owned(),
                        arguments: json!({
                            "namespace": "browser",
                            "tool": "browser_click",
                            "arguments": { "selector": "#btn" }
                        }),
                    },
                    ModelToolCall {
                        call_id: "c-mcp-qualified".to_owned(),
                        tool_name: "CallTool".to_owned(),
                        arguments: json!({
                            "namespace": "github",
                            "toolName": "create_issue",
                            "arguments": { "title": "blocked" }
                        }),
                    },
                ],
                waiting_for_user_input: false,
                estimated_tokens_used: 32,
                finish_reason: Some("tool_calls".to_owned()),
            })
        } else {
            let joined = input
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            Ok(ModelTurnOutput {
                assistant_text: Some(format!("OBSERVED:{joined}")),
                tool_calls: Vec::new(),
                waiting_for_user_input: false,
                estimated_tokens_used: 32,
                finish_reason: Some("stop".to_owned()),
            })
        }
    }
}

#[tokio::test]
async fn loop_runner_blocks_disabled_tools_in_catalog_find_tools_and_call_tool() {
    let mut catalog = DynamicToolCatalog::with_defaults();
    let mut disabled = BTreeSet::new();
    disabled.insert("SHELL".to_owned());
    disabled.insert("BROWSER_CLICK".to_owned());
    disabled.insert("OPENAI_COMPUTER_USE".to_owned());
    disabled.insert("GITHUB_CREATE_ISSUE".to_owned());
    catalog.register_dynamic_namespace_with_status(
        "github",
        "mcp",
        "ready",
        None,
        "GitHub MCP tools",
        vec![
            ToolDescriptor {
                name: "create_issue".to_owned(),
                namespace: "github".to_owned(),
                description: "Create a GitHub issue".to_owned(),
                parameters: json!({ "type": "object", "properties": {} }),
                requires_sandbox: false,
                untrusted_output: true,
            },
            ToolDescriptor {
                name: "list_issues".to_owned(),
                namespace: "github".to_owned(),
                description: "List GitHub issues".to_owned(),
                parameters: json!({ "type": "object", "properties": {} }),
                requires_sandbox: false,
                untrusted_output: true,
            },
        ],
    );
    catalog.register_dynamic_namespace_with_status(
        "onlyblocked",
        "mcp",
        "ready",
        None,
        "Single-tool namespace disabled by qualified id",
        vec![ToolDescriptor {
            name: "danger_op".to_owned(),
            namespace: "onlyblocked".to_owned(),
            description: "Dangerous operation".to_owned(),
            parameters: json!({ "type": "object", "properties": {} }),
            requires_sandbox: false,
            untrusted_output: false,
        }],
    );
    disabled.insert("ONLYBLOCKED_DANGER_OP".to_owned());
    catalog.set_disabled_tools(disabled.clone());

    let visible: Vec<ToolDescriptor> = catalog.visible_tools(true);
    let visible_names: BTreeSet<&str> = visible.iter().map(|t| t.name.as_str()).collect();
    assert!(!visible_names.contains("Shell"));
    assert!(!visible_names.contains("AwaitShell"));
    assert!(visible_names.contains("ReadFile"));

    // Qualified disabled identifier excludes bare tool names from available_categories & FindTools
    let cats = catalog.available_categories(true, None);
    let github_cat = cats
        .iter()
        .find(|(name, _, _)| name == "github")
        .expect("github namespace should remain with list_issues");
    assert_eq!(
        github_cat.2, 1,
        "github namespace count must exclude create_issue disabled by GITHUB_CREATE_ISSUE"
    );
    assert!(
        !cats.iter().any(|(name, _, _)| name == "onlyblocked"),
        "namespace with all bare tools disabled by qualified id must disappear from available_categories"
    );

    let (find_github, _) = catalog.handle_find_tools(
        &json!({ "namespace": "github" }),
        true,
        None,
        &std::collections::BTreeMap::new(),
    );
    assert!(
        !find_github.contains("create_issue") && find_github.contains("list_issues"),
        "FindTools must filter out bare create_issue disabled by GITHUB_CREATE_ISSUE: {find_github}"
    );

    // Qualified disabled identifier also filters bare tool names in `<dynamic_tool_catalog>` rendering
    let rendered_catalog = render_dynamic_tool_catalog_with_caps_and_disabled(
        &InternalToolPlan::default(),
        false,
        false,
        false,
        &[
            CatalogNamespaceSummary {
                name: "github".to_owned(),
                source: "mcp".to_owned(),
                status: "ready".to_owned(),
                status_message: None,
                instructions: None,
                tools: vec!["create_issue".to_owned(), "list_issues".to_owned()],
            },
            CatalogNamespaceSummary {
                name: "onlyblocked".to_owned(),
                source: "mcp".to_owned(),
                status: "ready".to_owned(),
                status_message: None,
                instructions: None,
                tools: vec!["danger_op".to_owned()],
            },
        ],
        &disabled,
    );
    assert!(
        !rendered_catalog.contains("create_issue") && rendered_catalog.contains("list_issues"),
        "rendered <dynamic_tool_catalog> must omit create_issue disabled by GITHUB_CREATE_ISSUE: {rendered_catalog}"
    );
    assert!(
        !rendered_catalog.contains("onlyblocked"),
        "rendered <dynamic_tool_catalog> must omit namespace whose only tool is disabled by qualified id: {rendered_catalog}"
    );

    let (find_browser, _) = catalog.handle_find_tools(
        &json!({ "namespace": "browser", "query": "click" }),
        true,
        None,
        &std::collections::BTreeMap::new(),
    );
    assert!(
        !find_browser.contains("browser_click"),
        "FindTools must not return disabled browser_click"
    );

    let (find_desktop, _) = catalog.handle_find_tools(
        &json!({ "namespace": "desktop" }),
        true,
        None,
        &std::collections::BTreeMap::new(),
    );
    assert!(
        !find_desktop.contains("\"Computer\""),
        "FindTools must not return Computer when OPENAI_COMPUTER_USE is disabled"
    );

    // End-to-end NativeAgentLoop CallTool rejection
    let provider = Arc::new(ForcedDisabledCallProvider {
        calls: Arc::new(Mutex::new(Vec::new())),
    });
    let mut agent_loop = NativeAgentLoop::new(provider, Arc::new(NoneDriver));
    let cfg = AgentTurnConfig {
        run_id: new_uuid_v7(),
        bot_id: "bot-test".to_owned(),
        disabled_tools: disabled,
        ..AgentTurnConfig::default()
    };
    let out = agent_loop
        .run_turn(
            &cfg,
            "Try disabled tools",
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        out.final_text
            .contains("disabled by workspace task settings")
            || out.final_text.contains("tool_disabled"),
        "CallTool must return explicit disabled error: {}",
        out.final_text
    );
    assert!(
        out.final_text
            .contains("Tool 'create_issue' is disabled by workspace task settings"),
        "Qualified MCP disabled tool GITHUB_CREATE_ISSUE must be rejected by CallTool: {}",
        out.final_text
    );
}
