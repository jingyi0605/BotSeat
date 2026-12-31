//! Spec 013.2 Worker PG17 regression tests:
//! - B2: Settled `imessage-send` card wakes bot via `BotWakeMultiplexHandler` (`kind = "imessage_send_settled"`),
//!   injects `<imessage_send_outcomes>` with `outcomeText` into Layer 3 tail, flips `outcomeEchoed = true`,
//!   and never repeats on subsequent turns.
//! - M6: `FrozenToolPlan.has_messages` gates all 8 Messages/Contacts tools in Tier 3 `builtin`
//!   (off when `has_messages = false` or `is_enterprise = true`, on when `has_messages = true` in personal space),
//!   with optional `machineId` on all 8 schemas and updated descriptions (`ReadFile`, no `helper_…_failed`).
//! - M9: `FetchIMessageAttachment` without sandbox strips `bytesBase64` for non-inline files
//!   (`application/pdf`, `image/svg+xml`) and returns actionable `sandbox_required_for_attachment`,
//!   while returning inline multimodal image for `image/png`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::enums::{
    BotStatus, ChannelKind, EnterpriseLifecycle, JobQueueName, MessageSenderKind, MessageStatus,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::{Bot, EnqueueJob, InferenceProvider};
use botseat_core::space_env::SandboxProviderKind;
use botseat_core::tool_contracts::ToolContractRegistry;
use botseat_db::{
    InferenceProviderRepo, InferenceSelectionSettings, JobQueueRepo, ModelSettingsRepo,
    PgPoolFactory, Spec005BotRepo, Spec005ChatRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::JobHandler;
use botseat_worker::model_provider::{RoutedModelRuntime, RoutedModelRuntimeConfig};
use botseat_worker::sandbox::{AgentHomeStore, SandboxDriverRegistry};
use botseat_worker::spec005::daemon_executor::DaemonBotRunExecutor;
use botseat_worker::spec005::executor::{BotRunExecutor, BotTurnRequest};
use botseat_worker::spec005::internal_tool_bridge::{
    InternalToolTurnContext, build_internal_tool_plan_with_frozen,
};
use botseat_worker::spec005::relay::BotWakeQueueHandler;
use botseat_worker::turn_worker::{
    AgentTurnJobHandler, BotWakeMultiplexHandler, SandboxBillingWatchdog,
};
use chrono::Utc;
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Default)]
struct RecordingLlmState {
    recorded_bodies: Arc<Mutex<Vec<Value>>>,
    responses: Arc<Mutex<Vec<String>>>,
}

fn sse_text_response(text: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-0132",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let chunk2 = json!({
        "id": "chatcmpl-0132",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 100, "completion_tokens": 10 }
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

fn sse_tool_call_response(call_id: &str, name: &str, args_json: &str) -> String {
    let chunk1 = json!({
        "id": "chatcmpl-tool-0132",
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
        "id": "chatcmpl-tool-0132",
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
        let mut q = state.responses.lock().unwrap();
        if q.is_empty() {
            sse_text_response("Got it, noted.")
        } else {
            q.remove(0)
        }
    };
    ([(CONTENT_TYPE, "text/event-stream")], next)
}

async fn mock_internal_tool_call(Json(req): Json<Value>) -> Json<Value> {
    let att_guid = req["arguments"]["attachmentGuid"].as_str().unwrap_or("");
    match att_guid {
        "att-pdf" => Json(json!({
            "ok": true,
            "result": {
                "filename": "report.pdf",
                "mime": "application/pdf",
                "bytesBase64": B64.encode(b"%PDF-1.7-secret-payload"),
            }
        })),
        "att-svg" => Json(json!({
            "ok": true,
            "result": {
                "filename": "icon.svg",
                "mime": "image/svg+xml",
                "bytesBase64": B64.encode(b"<svg></svg>"),
            }
        })),
        _ => Json(json!({
            "ok": true,
            "result": {
                "filename": "photo.png",
                "mime": "image/png",
                "bytesBase64": B64.encode(b"\x89PNG\r\n\x1a\n"),
            }
        })),
    }
}

async fn create_isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_0132_{}", &suffix[..14]);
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

fn make_test_bot(bot_id: Uuid) -> Bot {
    let now = Utc::now();
    Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "WakeBot".to_owned(),
        title: None,
        description: None,
        instructions: "Be concise.".to_owned(),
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
    }
}

#[test]
fn frozen_tool_plan_has_messages_and_enterprise_gating_and_schema_parity() {
    let reg = ToolContractRegistry::global();
    let msg_tools = [
        "FindIMessageChats",
        "ChatItems",
        "SearchIMessages",
        "IMessageActivity",
        "FetchIMessageAttachment",
        "CheckIMessagePermissions",
        "FindContacts",
        "SendIMessage",
    ];

    for name in msg_tools {
        let c = reg.contract(name).expect("contract must exist");
        let props = c
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties must be object");
        assert!(
            props.contains_key("machineId"),
            "tool '{name}' must include optional machineId property"
        );
    }
    let fetch_desc = &reg.contract("FetchIMessageAttachment").unwrap().description;
    assert!(
        fetch_desc.contains("ReadFile"),
        "FetchIMessageAttachment must mention ReadFile: {fetch_desc}"
    );
    let check_desc = &reg
        .contract("CheckIMessagePermissions")
        .unwrap()
        .description;
    assert!(
        !check_desc.contains("helper_"),
        "CheckIMessagePermissions must not mention legacy helper_*_failed: {check_desc}"
    );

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

    // 1. has_messages = false -> ZERO Messages/Contacts tools listed
    let frozen_off =
        personal_ctx.to_frozen_tool_plan_with_all_caps(false, false, false, false, false);
    let plan_off = build_internal_tool_plan_with_frozen(&personal_ctx, Some(&frozen_off));
    let names_off: BTreeSet<String> = plan_off.all_tools().into_iter().map(|t| t.name).collect();
    for name in msg_tools {
        assert!(
            !names_off.contains(name),
            "tool '{name}' must NOT be exposed when has_messages=false"
        );
    }

    // 2. has_messages = true in personal space -> ALL 8 listed in Tier 3 builtin
    let frozen_on =
        personal_ctx.to_frozen_tool_plan_with_all_caps(false, false, false, false, true);
    let plan_on = build_internal_tool_plan_with_frozen(&personal_ctx, Some(&frozen_on));
    let names_on: BTreeSet<String> = plan_on.all_tools().into_iter().map(|t| t.name).collect();
    for name in msg_tools {
        assert!(
            names_on.contains(name),
            "tool '{name}' must be exposed when has_messages=true in personal space"
        );
    }

    // 3. Enterprise space with has_messages = true -> ZERO Messages/Contacts tools listed
    let mut ent_ctx = personal_ctx;
    ent_ctx.is_enterprise = true;
    let frozen_ent = ent_ctx.to_frozen_tool_plan_with_all_caps(false, false, false, false, true);
    assert!(!frozen_ent.has_messages);
    let plan_ent = build_internal_tool_plan_with_frozen(&ent_ctx, Some(&frozen_ent));
    let names_ent: BTreeSet<String> = plan_ent.all_tools().into_iter().map(|t| t.name).collect();
    for name in msg_tools {
        assert!(
            !names_ent.contains(name),
            "tool '{name}' must NOT be exposed in enterprise space"
        );
    }
}

#[tokio::test]
async fn settled_imessage_card_wakes_bot_once_and_attachment_strips_base64_without_sandbox() {
    let pool = create_isolated_pool().await;
    let llm_state = RecordingLlmState::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .route("/api/internal/tools/call", post(mock_internal_tool_call))
        .with_state(llm_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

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

    // Seed an enabled macOS host machine so epoch freeze sets `has_messages = true`
    sqlx::query(
        r#"
        INSERT INTO host_machines (
            id, machine_id, owner_user_id, display_name, device_kind, hardware_fingerprint_hash,
            credential_hash, transport, enabled, capabilities, created_at, updated_at
        )
        VALUES ($1, $2, 'local-owner', 'Studio Mac', 'desktop', 'fp-hash-studio-mac-001', 'cred-hash-studio-001', 'relay', true, $3, $4, $4)
        "#,
    )
    .bind(new_uuid_v7())
    .bind(new_uuid_v7())
    .bind(json!({
        "extensions": {
            "messages": {
                "supported": true,
                "enabled": true,
                "permissions": { "fullDiskAccess": true, "automation": "granted", "contacts": "granted" }
            }
        }
    }))
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    let bot_id = new_uuid_v7();
    let (_, channel_id) = Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&make_test_bot(bot_id))
        .await
        .unwrap();

    // Insert a settled `imessage-send` card with `outcomeEchoed = false`
    let card_msg_id = new_uuid_v7();
    let unique_outcome = "Approved and dispatched by the owner. Observed in the local Messages log. [TOKEN-0132-WAKE]";
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'channel', 'Send this message?', $5, $6, $7, $7)
        "#,
    )
    .bind(card_msg_id)
    .bind(channel_id)
    .bind(MessageSenderKind::Agent.as_str())
    .bind(bot_id)
    .bind(MessageStatus::Completed.as_str())
    .bind(json!({
        "type": "imessage-send",
        "cardType": "imessage-send",
        "cardState": "sent",
        "outcomeId": "out-1",
        "outcomeText": unique_outcome,
        "outcomeEchoed": false,
    }))
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    // Enqueue the Spec 005 `imessage_send_settled` BotWake job
    let q_repo = JobQueueRepo::new(pool.clone());
    let mut enq = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "imessage_send_settled",
            "botId": bot_id,
            "channelId": channel_id,
            "messageId": card_msg_id,
            "cardState": "sent",
        }),
    );
    enq.dedupe_key = Some(format!("imessage-send:{card_msg_id}:outcome"));
    q_repo.enqueue_deduped(&enq).await.unwrap();

    let claimed = q_repo
        .claim_batch(&[JobQueueName::BotWake], "test-worker", 10, 60)
        .await
        .unwrap();
    let leased = claimed
        .into_iter()
        .find(|j| j.payload.get("kind").and_then(Value::as_str) == Some("imessage_send_settled"))
        .expect("imessage_send_settled wake job must be claimed");

    let auth_secret = b"spec013-2-worker-test-secret-32b".to_vec();
    let runtime = Arc::new(RoutedModelRuntime::new(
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
    let executor = Arc::new(
        DaemonBotRunExecutor::new(pool.clone(), runtime)
            .with_internal_voice_callback(format!("http://{addr}"), Some("tok".to_owned())),
    );
    let spec005_wake = Arc::new(BotWakeQueueHandler::new(
        pool.clone(),
        "test-worker".to_owned(),
        Some(Arc::clone(&executor) as Arc<dyn BotRunExecutor>),
    ));
    let tmp = tempfile::tempdir().unwrap();
    let spec007_turn = Arc::new(AgentTurnJobHandler::new(
        pool.clone(),
        auth_secret,
        SandboxProviderKind::None,
        Arc::new(SandboxDriverRegistry::new()),
        Arc::new(AgentHomeStore::local(tmp.path().join("homes")).unwrap()),
        tmp.path().join("staging"),
        Arc::new(SandboxBillingWatchdog::new()),
    ));
    let mux = BotWakeMultiplexHandler::new(spec005_wake, spec007_turn);

    // --- B2: Dispatch wake job -> bot wakes once with `<imessage_send_outcomes>` ---
    mux.handle(&leased).await.unwrap();

    let bodies_after_wake = llm_state.recorded_bodies.lock().unwrap().clone();
    assert_eq!(bodies_after_wake.len(), 1, "bot must be woken exactly once");
    let serialized_first = bodies_after_wake[0].to_string();
    assert!(
        serialized_first.contains("<imessage_send_outcomes>")
            && serialized_first.contains(unique_outcome),
        "wake turn must inject <imessage_send_outcomes> with outcomeText"
    );

    let echoed: bool = sqlx::query_scalar(
        "SELECT COALESCE((metadata->>'outcomeEchoed')::boolean, false) FROM channel_messages WHERE id = $1",
    )
    .bind(card_msg_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(echoed, "outcomeEchoed must flip to true after injection");

    // --- M9: Next turn exercises CallTool(FetchIMessageAttachment) without sandbox for PDF, SVG, and PNG ---
    {
        let mut q = llm_state.responses.lock().unwrap();
        q.push(sse_tool_call_response(
            "call_att_pdf",
            "CallTool",
            r#"{"namespace":"builtin","toolName":"FetchIMessageAttachment","arguments":{"messageGuid":"m-1","attachmentGuid":"att-pdf"}}"#,
        ));
        q.push(sse_tool_call_response(
            "call_att_svg",
            "CallTool",
            r#"{"namespace":"builtin","toolName":"FetchIMessageAttachment","arguments":{"messageGuid":"m-1","attachmentGuid":"att-svg"}}"#,
        ));
        q.push(sse_tool_call_response(
            "call_att_png",
            "CallTool",
            r#"{"namespace":"builtin","toolName":"FetchIMessageAttachment","arguments":{"messageGuid":"m-1","attachmentGuid":"att-png"}}"#,
        ));
        q.push(sse_text_response("Inspected attachments."));
    }

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let umsg = chat_repo
        .send_user_message_atomic(channel_id, "Check the attachments", None, None, None)
        .await
        .unwrap()
        .message;
    executor
        .execute_bot_turn(BotTurnRequest {
            run_id: new_uuid_v7(),
            bot_id,
            channel_id,
            delivery_id: None,
            user_message_id: Some(umsg.id),
            origin: "user".to_owned(),
            payload: json!({}),
        })
        .await
        .unwrap();

    let all_bodies = llm_state.recorded_bodies.lock().unwrap().clone();
    assert_eq!(all_bodies.len(), 5, "1 wake + 4 steps in attachment turn");

    // Verify outcomeText was NOT injected again in Turn 2's user message tail
    let turn2_first_user = all_bodies[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(
        !turn2_first_user.contains(unique_outcome),
        "already-echoed outcomeText must not be injected a second time"
    );

    // Step after PDF call (body[2]): tool result must strip bytesBase64 and include sandbox_required_for_attachment
    let pdf_tool_msg = all_bodies[2]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(pdf_tool_msg.contains("sandbox_required_for_attachment"));
    assert!(!pdf_tool_msg.contains("bytesBase64"));
    assert!(!pdf_tool_msg.contains("%PDF"));

    // Step after SVG call (body[3]): image/svg+xml is NOT an inline image MIME -> stripped + sandbox_required_for_attachment
    let svg_tool_msg = all_bodies[3]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(svg_tool_msg.contains("sandbox_required_for_attachment"));
    assert!(!svg_tool_msg.contains("bytesBase64"));

    // Step after PNG call (body[4]): image/png delivered inline as multimodal image_url, bytesBase64 stripped from JSON metadata
    let png_turn_str = all_bodies[4]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .take(2)
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(png_turn_str.contains("data:image/png;base64,"));
    assert!(!png_turn_str.contains("\"bytesBase64\""));

    srv_handle.abort();
}
