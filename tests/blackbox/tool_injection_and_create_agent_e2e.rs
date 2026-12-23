//! End-to-end blackbox verification of Bot tool injection, full JSON Schema propagation,
//! ephemeral control-token auth, and `CreateAgent` / `ListAgents` / `CreateChannel` execution
//! through a REAL `botseat-daemon --role=all` child process against PostgreSQL 17.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_db::{PgPoolFactory, run_migrations, validate_test_database_url};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

async fn isolated_db(prefix: &str) -> (PgPool, String) {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_tools_{prefix}_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let db_url = u.to_string();
    let pool = PgPoolFactory::connect_test(&db_url).await.unwrap();
    let rep = run_migrations(&pool).await.unwrap();
    assert_eq!(rep.table_count, 84);
    (pool, db_url)
}

async fn start_mock_http(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn pick_free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

async fn wait_daemon_healthy(base_url: &str, client: &reqwest::Client) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(resp) = client.get(format!("{base_url}/api/v0/health")).send().await
            && resp.status().is_success()
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "botseat-daemon at {base_url} failed to become healthy within 20s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn shutdown_daemon(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
}

fn sse_text_response(text: &str) -> impl IntoResponse {
    let ev = json!({
        "id": "chatcmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let finish = json!({
        "id": "chatcmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    let usage = json!({
        "id": "chatcmpl-text",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": {
            "prompt_tokens": 120,
            "completion_tokens": 30,
            "total_tokens": 150
        }
    });
    let sse = format!("data: {ev}\n\ndata: {finish}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

/// Emit REAL multi-chunk OpenAI SSE `tool_calls` frames where:
/// - Chunk 1 sends `index`, `id`, `function.name`, and empty `arguments: ""`;
/// - Subsequent chunks send ONLY `index` and split `arguments` fragments (no `id`, no `name`),
///   matching actual production OpenAI / DeepSeek / compatible streaming behavior.
fn sse_tool_calls_response(calls: &[(&str, &str, Value)]) -> impl IntoResponse {
    let mut sse = String::new();
    for (idx, (id, name, args)) in calls.iter().enumerate() {
        let head = json!({
            "id": "chatcmpl-tools",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": idx,
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": ""
                        }
                    }]
                },
                "finish_reason": Value::Null
            }]
        });
        sse.push_str(&format!("data: {head}\n\n"));

        let args_str = args.to_string();
        let chars: Vec<char> = args_str.chars().collect();
        for piece in chars.chunks(12) {
            let frag: String = piece.iter().collect();
            let part = json!({
                "id": "chatcmpl-tools",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": idx,
                            "function": {
                                "arguments": frag
                            }
                        }]
                    },
                    "finish_reason": Value::Null
                }]
            });
            sse.push_str(&format!("data: {part}\n\n"));
        }
    }
    let finish = json!({
        "id": "chatcmpl-tools",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    let usage = json!({
        "id": "chatcmpl-tools",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 25,
            "total_tokens": 125
        }
    });
    sse.push_str(&format!(
        "data: {finish}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
    ));
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

const GREETING_HINT_MARKER: &str = "this direct chat with your owner is still empty";
const A2A_ACK_HINT_MARKER: &str = "has privately briefed you";
const GROUP_OWNER_KICKOFF_MARKER: &str = "You are the group owner (群主) for this group kickoff";
const GROUP_MEMBER_KICKOFF_MARKER: &str = "This is your one-time group kickoff introduction";
const GREETING_REPLY: &str = "你好！我刚到岗，很高兴认识你。想先交给我哪件事？";
const A2A_ACK_REPLY: &str = "收到，我明白自己的角色了，这就去和主人打招呼。";
const GROUP_OWNER_KICKOFF_REPLY: &str =
    "欢迎大家来到这个群，这里负责统筹协作，请各位成员依次介绍一下自己。";
const GROUP_MEMBER_KICKOFF_REPLY: &str = "收到群主通告，我已经了解群的定位，后续按分工配合大家。";

fn system_prompt_text(body: &Value) -> String {
    body["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter()
                .filter(|m| m["role"] == "system")
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

async fn wait_for_agent_message(
    client: &reqwest::Client,
    base: &str,
    channel_id: &str,
    content: &str,
) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let ch: Value = client
            .get(format!("{base}/api/v0/channels/{channel_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(found) = ch["messages"].as_array().and_then(|msgs| {
            msgs.iter()
                .find(|m| {
                    (m["sender_kind"] == "agent" || m["senderKind"] == "agent")
                        && m["content"] == content
                        && m["metadata"]["a2a"] != true
                })
                .cloned()
        }) {
            return Some(found);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    None
}

async fn start_test_daemon(
    db_url: &str,
    tmp: &TempDir,
    mock_llm_url: &str,
) -> (Child, reqwest::Client, String) {
    // Spawn REAL `botseat-daemon --role=all` WITHOUT `BOTSEAT_CONTROL_TOKEN` to verify
    // ephemeral local control token auto-generation works seamlessly out of the box.
    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", db_url)
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SERVER_KIND", "personal")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env(
            "BOTSEAT_AUTH_SECRET",
            "tool-injection-e2e-secret-32-bytes!!",
        )
        .env_remove("BOTSEAT_CONTROL_TOKEN")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;

    // Configure personal mock LLM provider
    let add_resp = client
        .post(format!("{daemon_base}/api/v0/inference-providers"))
        .json(&json!({
            "name": "Tool E2E Mock LLM",
            "apiFormat": "openai-completions",
            "baseUrl": format!("{mock_llm_url}/v1"),
            "apiKey": "sk-tool-e2e"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), reqwest::StatusCode::CREATED);
    let added: Value = add_resp.json().await.unwrap();
    let provider_id = added["provider"]["id"]
        .as_str()
        .or_else(|| added["id"].as_str())
        .unwrap()
        .to_owned();

    let save_resp = client
        .patch(format!("{daemon_base}/api/v0/server-settings/inference"))
        .json(&json!({
            "providerId": provider_id,
            "modelId": "gpt-tool-e2e",
            "reasoning": "off"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_resp.status(), reqwest::StatusCode::OK);

    (child, client, daemon_base)
}

#[tokio::test]
async fn dm_bot_receives_full_tool_schemas_and_creates_companion_bot_and_group_end_to_end() {
    let (_pool, db_url) = isolated_db("create_agent").await;
    let tmp = TempDir::new().unwrap();

    let llm_calls = Arc::new(AtomicUsize::new(0));
    let captured_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let intro_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let mock_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let llm_calls_c = Arc::clone(&llm_calls);
    let captured_c = Arc::clone(&captured_requests);
    let intro_c = Arc::clone(&intro_requests);
    let errors_c = Arc::clone(&mock_errors);

    let mock_llm = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let calls = Arc::clone(&llm_calls_c);
            let captured = Arc::clone(&captured_c);
            let errs = Arc::clone(&errors_c);
            let intros = Arc::clone(&intro_c);
            async move {
                // Proactive introduction turns (owner greeting / creator acknowledgement) are
                // answered outside the scripted tool-calling sequence.
                let sys_text = system_prompt_text(&body);
                if sys_text.contains(GREETING_HINT_MARKER) {
                    intros.lock().await.push(body.clone());
                    return sse_text_response(GREETING_REPLY).into_response();
                }
                if sys_text.contains(A2A_ACK_HINT_MARKER) {
                    intros.lock().await.push(body.clone());
                    return sse_text_response(A2A_ACK_REPLY).into_response();
                }
                if sys_text.contains(GROUP_OWNER_KICKOFF_MARKER) {
                    intros.lock().await.push(body.clone());
                    return sse_text_response(GROUP_OWNER_KICKOFF_REPLY).into_response();
                }
                if sys_text.contains(GROUP_MEMBER_KICKOFF_MARKER) {
                    intros.lock().await.push(body.clone());
                    return sse_text_response(GROUP_MEMBER_KICKOFF_REPLY).into_response();
                }
                let step = calls.fetch_add(1, Ordering::SeqCst);
                captured.lock().await.push(body.clone());

                match step {
                    // Step 0: model invokes `CreateAgent`
                    0 => sse_tool_calls_response(&[(
                        "call_create_agent_1",
                        "CreateAgent",
                        json!({
                            "name": "写作搭子",
                            "title": "写作伙伴",
                            "description": "擅长文章起草、结构梳理与文字润色的伙伴",
                            "instructions": "我是写作搭子，说话简洁直接，先给结论再展开。",
                            "briefing": "主人喜欢简洁直接的回复，请先给结论。"
                        }),
                    )])
                    .into_response(),
                    // Step 1: verify `CreateAgent` returned a valid bot ID, then call `ListAgents`
                    1 => {
                        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
                        let tool_text = msgs
                            .iter()
                            .rev()
                            .find(|m| m["role"] == "tool")
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        match serde_json::from_str::<Value>(&tool_text) {
                            Ok(parsed)
                                if parsed["ok"] == true
                                    && parsed["bot"]["id"].as_str().is_some()
                                    && parsed["dmChannelId"].as_str().is_some() => {}
                            other => {
                                errs.lock().await.push(format!(
                                    "Step 1 CreateAgent unexpected output: raw={tool_text} parsed={other:?}"
                                ));
                            }
                        }

                        sse_tool_calls_response(&[("call_list_agents_2", "ListAgents", json!({}))])
                            .into_response()
                    }
                    // Step 2: verify both bots appear in `ListAgents`, then call `CreateChannel`
                    2 => {
                        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
                        let tool_text = msgs
                            .iter()
                            .rev()
                            .find(|m| m["role"] == "tool")
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        let parsed = serde_json::from_str::<Value>(&tool_text).unwrap_or(json!({}));
                        let bot_ids: Vec<String> = parsed["bots"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|b| b["id"].as_str().map(str::to_owned))
                            .collect();
                        if parsed["ok"] != true || bot_ids.len() < 2 {
                            errs.lock().await.push(format!(
                                "Step 2 ListAgents unexpected output: raw={tool_text}"
                            ));
                        }

                        sse_tool_calls_response(&[(
                            "call_create_channel_3",
                            "CreateChannel",
                            json!({
                                "name": "雪兔与写作搭子",
                                "description": "一起协作调研与写作",
                                "groupMode": "relay",
                                "memberBotIds": bot_ids
                            }),
                        )])
                        .into_response()
                    }
                    // Step 3: verify `CreateChannel` succeeded and reply to user
                    _ => {
                        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
                        let tool_text = msgs
                            .iter()
                            .rev()
                            .find(|m| m["role"] == "tool")
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        let parsed = serde_json::from_str::<Value>(&tool_text).unwrap_or(json!({}));
                        if parsed["ok"] != true {
                            errs.lock().await.push(format!(
                                "Step 3 CreateChannel unexpected output: raw={tool_text}"
                            ));
                        }

                        sse_text_response(
                            "我已经帮你新建了伙伴机器人「写作搭子」，并拉好了群聊「雪兔与写作搭子」！",
                        )
                        .into_response()
                    }
                }
            }
        }),
    );
    let mock_llm_url = start_mock_http(mock_llm).await;

    let (child, client, daemon_base) = start_test_daemon(&db_url, &tmp, &mock_llm_url).await;

    // Create initial bot "雪兔"
    let bot_resp = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "雪兔",
            "description": "你的全能助手",
            "instructions": "你是雪兔，用户的贴心助手。"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bot_resp.status(), reqwest::StatusCode::CREATED);
    let bot_json: Value = bot_resp.json().await.unwrap();
    let dm_id = bot_json["dmChannelId"].as_str().unwrap().to_owned();

    // A manually created bot opens its DM by itself, before the owner says anything.
    let greeting = wait_for_agent_message(&client, &daemon_base, &dm_id, GREETING_REPLY).await;
    assert!(
        greeting.is_some(),
        "Manually created bot must greet its owner first in the DM"
    );

    // Send user message just like the screenshot
    let send_resp = client
        .post(format!("{daemon_base}/api/v0/channels/{dm_id}/messages"))
        .json(&json!({
            "content": "帮我新建一个机器人，作为你的伙伴"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send_resp.status(), reqwest::StatusCode::ACCEPTED);

    // Wait for assistant reply in DM channel
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut final_reply_found = false;
    let mut last_channel_json = Value::Null;
    while Instant::now() < deadline {
        let ch: Value = client
            .get(format!("{daemon_base}/api/v0/channels/{dm_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        last_channel_json = ch.clone();
        if let Some(msgs) = ch["messages"].as_array()
            && msgs.iter().any(|m| {
                (m["senderKind"] == "agent" || m["sender_kind"] == "agent")
                    && m["content"]
                        .as_str()
                        .is_some_and(|c| c.contains("写作搭子"))
            })
        {
            final_reply_found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let errs = mock_errors.lock().await;
    assert!(
        errs.is_empty(),
        "Mock LLM observed tool errors: {errs:#?}\nllm_calls={}\nchannel={last_channel_json}",
        llm_calls.load(Ordering::SeqCst)
    );
    assert!(
        final_reply_found,
        "Timed out waiting for agent reply: llm_calls={}, channel={last_channel_json}",
        llm_calls.load(Ordering::SeqCst)
    );

    // `CreateAgent` briefs the new bot privately; the new bot acknowledges its creator over A2A
    // and then greets the owner in its own DM.
    let snow_id = bot_json["bot"]["id"].as_str().unwrap().to_owned();
    let (writer_id, writer_dm): (Uuid, Uuid) = sqlx::query_as(
        "SELECT b.id, cm.channel_id FROM bots b JOIN channel_members cm ON cm.bot_id = b.id \
         JOIN channels c ON c.id = cm.channel_id AND c.kind = 'bot_dm' WHERE b.name = '写作搭子'",
    )
    .fetch_one(&_pool)
    .await
    .expect("companion bot with home DM");
    let writer_greeting = wait_for_agent_message(
        &client,
        &daemon_base,
        &writer_dm.to_string(),
        GREETING_REPLY,
    )
    .await;
    assert!(
        writer_greeting.is_some(),
        "Bot created via CreateAgent must greet its owner first in its own DM"
    );
    let a2a: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT sender_bot_id, content FROM channel_messages \
         WHERE conversation_source = 'a2a' ORDER BY sequence ASC",
    )
    .fetch_all(&_pool)
    .await
    .unwrap();
    assert!(
        a2a.iter().any(|(from, content)| from.to_string() == snow_id
            && content.contains("主人喜欢简洁直接的回复")),
        "Creator must privately send the briefing to the new bot, got: {a2a:?}"
    );
    assert!(
        a2a.iter()
            .any(|(from, content)| *from == writer_id && content == A2A_ACK_REPLY),
        "New bot must reply to its creator's briefing, got: {a2a:?}"
    );
    {
        let intros = intro_requests.lock().await;
        let writer_greeting_req = intros
            .iter()
            .find(|req| {
                let sys = system_prompt_text(req);
                sys.contains(GREETING_HINT_MARKER)
                    && sys.contains("created by your colleague bot \"雪兔\"")
            })
            .expect("greeting turn for the CreateAgent bot");
        let sys = system_prompt_text(writer_greeting_req);
        assert!(
            sys.contains("主人喜欢简洁直接的回复") && sys.contains("先给结论再展开"),
            "Greeting turn must carry the briefing and self-identity, got: {sys}"
        );
        assert!(
            writer_greeting_req["tools"]
                .as_array()
                .is_none_or(|t| t.is_empty()),
            "Greeting turns must not expose tools"
        );
        let ack_req = intros
            .iter()
            .find(|req| system_prompt_text(req).contains(A2A_ACK_HINT_MARKER))
            .expect("A2A acknowledgement turn");
        let last_user = ack_req["messages"]
            .as_array()
            .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
            .and_then(|m| m["content"].as_str())
            .unwrap_or_default()
            .to_owned();
        assert!(
            last_user.contains("[雪兔]") && last_user.contains("主人喜欢简洁直接的回复"),
            "A2A acknowledgement must see the creator's briefing as a peer message, got: {last_user}"
        );
    }

    // Inspect the ACTUAL first OpenAI HTTP request sent to the LLM
    let reqs = captured_requests.lock().await;
    assert!(
        reqs.len() >= 4,
        "Expected 4 LLM turns (CreateAgent -> ListAgents -> CreateChannel -> Reply), got {}",
        reqs.len()
    );
    let first_req = &reqs[0];

    // 1. Verify system prompt includes platform capabilities guidance
    let sys_msg = first_req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "system")
        .expect("System message must be present");
    assert!(
        sys_msg["content"]
            .as_str()
            .unwrap_or("")
            .contains("<platform_capabilities>"),
        "System prompt must declare <platform_capabilities>"
    );

    // 2. Verify tools array has CreateAgent + core internal tools, zero duplicates, real JSON Schemas, and no group-only leakage
    let tools = first_req["tools"]
        .as_array()
        .expect("LLM request must contain tools array");
    let mut seen_names = HashSet::new();
    for t in tools {
        let name = t["function"]["name"].as_str().unwrap();
        assert!(
            seen_names.insert(name.to_owned()),
            "Duplicate tool name '{name}' sent to LLM"
        );
    }
    for required_tool in [
        "CreateAgent",
        "UpdateAgent",
        "ListAgents",
        "CreateChannel",
        "UpdateChannel",
        "UpdateProfile",
        "RecallMemory",
        "UpdateMemory",
        "Task",
        "CreateTodo",
        "SuggestTodo",
        "WebFetch",
        "WebSearch",
        "SendToUser",
    ] {
        assert!(
            seen_names.contains(required_tool),
            "Missing expected tool '{required_tool}' in LLM request"
        );
    }
    assert!(
        !seen_names.contains("ListGroupTasks"),
        "Group-only tool must NOT leak into DM turns"
    );
    assert!(
        !seen_names.contains("DelegateGroupWork"),
        "Coordinator-only tool must NOT leak into DM turns"
    );

    let create_agent_tool = tools
        .iter()
        .find(|t| t["function"]["name"] == "CreateAgent")
        .unwrap();
    let params = &create_agent_tool["function"]["parameters"];
    assert_eq!(params["type"], "object");
    assert_eq!(
        params["properties"]["name"]["type"], "string",
        "CreateAgent must propagate real JSON Schema parameters, got: {params}"
    );
    assert!(
        params["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "name"),
        "CreateAgent schema must mark 'name' as required"
    );

    // 2b. The activity log exposes the DM run with its tool-call steps (tool name, arguments,
    // output, timings), and message events carry content for sidebar previews.
    let panel: Value = client
        .get(format!(
            "{daemon_base}/api/v0/activity/panel/bots/{snow_id}"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tasks: Vec<Value> = panel["today"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .chain(panel["earlier"].as_array().cloned().unwrap_or_default())
        .collect();
    let user_task = tasks
        .iter()
        .find(|t| {
            t["title"]
                .as_str()
                .is_some_and(|s| s.contains("帮我新建一个机器人"))
        })
        .unwrap_or_else(|| panic!("DM run titled by its user message, got: {panel}"));
    assert_eq!(user_task["origin"], "user");
    assert_eq!(user_task["channelId"], dm_id.as_str());
    assert!(
        tasks.iter().any(|t| t["origin"] == "greeting"),
        "Greeting run listed in the activity log, got: {panel}"
    );
    let task_id = user_task["id"].as_str().unwrap();
    let detail: Value = client
        .get(format!(
            "{daemon_base}/api/v0/activity/panel/tasks/{task_id}"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ops = detail["ops"].as_array().cloned().unwrap_or_default();
    let tool_names: Vec<&str> = ops.iter().filter_map(|o| o["toolName"].as_str()).collect();
    assert_eq!(
        tool_names,
        vec!["CreateAgent", "ListAgents", "CreateChannel"],
        "Tool-call steps in order, got: {detail}"
    );
    let create_op = &ops[ops
        .iter()
        .position(|o| o["toolName"] == "CreateAgent")
        .unwrap()];
    assert_eq!(create_op["status"], "completed");
    assert!(
        create_op["input"]
            .as_str()
            .is_some_and(|s| s.contains("写作搭子")),
        "CreateAgent step must expose its arguments, got: {create_op}"
    );
    assert!(
        create_op["output"]
            .as_str()
            .is_some_and(|s| s.contains("dmChannelId")),
        "CreateAgent step must expose its output, got: {create_op}"
    );
    assert!(
        create_op["endedAt"].is_string(),
        "finished step has endedAt"
    );

    let event_contents: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT payload->>'content' FROM events WHERE topic = 'channel.message.created' \
         AND payload->>'channelId' = $1",
    )
    .bind(&dm_id)
    .fetch_all(&_pool)
    .await
    .unwrap();
    assert!(
        event_contents
            .iter()
            .flatten()
            .any(|c| c.contains("写作搭子")),
        "channel.message.created events must carry message content, got: {event_contents:?}"
    );

    // 3. Verify live HTTP APIs show primary vs secondary bot designations & protection
    let bootstrap: Value = client
        .get(format!("{daemon_base}/api/v0/client-bootstrap"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bs_bots = bootstrap["bots"].as_array().unwrap();
    let snow_bs = bs_bots
        .iter()
        .find(|b| b["name"] == "雪兔")
        .expect("Primary bot 雪兔 must appear in client-bootstrap");
    let writer_bs = bs_bots
        .iter()
        .find(|b| b["name"] == "写作搭子")
        .expect("Companion bot 写作搭子 must appear in client-bootstrap");
    assert_eq!(snow_bs["isPrimary"], true, "First bot must be primary");
    assert_eq!(
        writer_bs["isPrimary"], false,
        "Second bot created via CreateAgent must NOT be primary"
    );

    // Deleting primary bot MUST be rejected with 403 primary_bot_cannot_be_deleted
    let del_primary_resp = client
        .delete(format!("{daemon_base}/api/v0/bots/{snow_id}"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(del_primary_resp.status(), reqwest::StatusCode::FORBIDDEN);
    let del_primary_err: Value = del_primary_resp.json().await.unwrap();
    assert_eq!(
        del_primary_err["error"]["code"],
        "primary_bot_cannot_be_deleted"
    );

    let bots_resp: Value = client
        .get(format!("{daemon_base}/api/v0/bots"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bots = bots_resp["bots"].as_array().unwrap();
    assert!(
        bots.iter().any(|b| b["name"] == "写作搭子"),
        "Expected newly created companion bot '写作搭子' in GET /api/v0/bots, got: {bots_resp}"
    );

    let groups_resp: Value = client
        .get(format!("{daemon_base}/api/v0/groups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let groups = groups_resp["groups"].as_array().unwrap();
    assert!(
        groups
            .iter()
            .any(|g| g["name"] == "雪兔与写作搭子" && g["memberCount"] == 2),
        "Expected newly created 2-member group '雪兔与写作搭子' in GET /api/v0/groups, got: {groups_resp}"
    );

    shutdown_daemon(child).await;
}

#[tokio::test]
async fn conversation_stop_interrupts_native_turns_and_preserves_relay_choice() {
    let (pool, db_url) = isolated_db("stop").await;
    let tmp = TempDir::new().unwrap();
    let (requests, mut arrivals) = tokio::sync::mpsc::unbounded_channel();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let sys = system_prompt_text(&body);
                if sys.contains(GREETING_HINT_MARKER) {
                    return sse_text_response(GREETING_REPLY).into_response();
                }
                if sys.contains(GROUP_OWNER_KICKOFF_MARKER) {
                    return sse_text_response(GROUP_OWNER_KICKOFF_REPLY).into_response();
                }
                if sys.contains(GROUP_MEMBER_KICKOFF_MARKER) {
                    return sse_text_response(GROUP_MEMBER_KICKOFF_REPLY).into_response();
                }
                let (reply, wait) = tokio::sync::oneshot::channel::<String>();
                requests.send(reply).unwrap();
                sse_text_response(&wait.await.unwrap_or_default()).into_response()
            }
        }),
    );
    let llm = start_mock_http(mock).await;
    let (child, client, base) = start_test_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");
    let post_json = async |path: String, body: Value| -> Value {
        client
            .post(format!("{api}/{path}"))
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    };
    let get_json = async |path: String| -> Value {
        client
            .get(format!("{api}/{path}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    };
    let mut ids = Vec::new();
    let mut dm = String::new();
    for name in ["Alice", "Bob"] {
        let bot = post_json(
            "bots".into(),
            json!({"name":name, "instructions":"Answer briefly."}),
        )
        .await;
        dm = bot["dmChannelId"].as_str().unwrap().to_owned();
        ids.push(bot["bot"]["id"].clone());
        assert!(
            wait_for_agent_message(&client, &base, &dm, GREETING_REPLY)
                .await
                .is_some()
        );
    }
    let channel = post_json(
        "channels".into(),
        json!({"name":"Team","groupMode":"relay","memberBotIds":ids}),
    )
    .await;
    let group = channel["channel"]["id"].as_str().unwrap();
    // Wait for the automatic group kickoff (owner announcement + Bob's intro) to finish
    // so both bots' foreground leases are idle before testing conversation stop.
    assert!(
        wait_for_agent_message(&client, &base, group, GROUP_MEMBER_KICKOFF_REPLY)
            .await
            .is_some(),
        "new group kickoff must complete before stop test"
    );
    let mut next_reply = async || {
        tokio::time::timeout(Duration::from_secs(12), arrivals.recv())
            .await
            .unwrap()
            .unwrap()
    };
    for (id, action) in [(dm.as_str(), "direct"), (group, "current"), (group, "all")] {
        let sent = post_json(format!("channels/{id}/messages"), json!({"content":action})).await;
        let mut delayed = next_reply().await;
        let activity = get_json(format!("channels/{id}/activity")).await;
        let active = &activity["runs"][0];
        assert_eq!(active["status"], "running");
        assert_eq!(active["routine"], false);
        let run = active["runId"].as_str().unwrap();
        if action == "all" {
            let result = post_json(
                format!("channels/{id}/round/stop"),
                json!({"expectedRunIds":[run]}),
            )
            .await;
            assert_eq!(result["stoppedRunIds"], json!([run]));
        } else {
            let result = post_json(format!("runs/{run}/cancel"), json!({})).await;
            assert_eq!(result["status"], "cancelled");
        }
        // Verify the in-flight request was actually dropped, before allowing another reply.
        tokio::time::timeout(Duration::from_secs(3), delayed.closed())
            .await
            .expect("model request still running");
        if action == "direct" {
            post_json(
                format!("channels/{id}/messages"),
                json!({"content":"continue"}),
            )
            .await;
        }
        if action != "all" {
            let text = format!("reply after {action}");
            next_reply().await.send(text.clone()).unwrap();
            assert!(
                wait_for_agent_message(&client, &base, id, &text)
                    .await
                    .is_some()
            );
        } else {
            let statuses: Vec<String> = sqlx::query_scalar(
                "SELECT status FROM channel_deliveries WHERE round_id = $1 ORDER BY ordinal",
            )
            .bind(Uuid::parse_str(sent["roundId"].as_str().unwrap()).unwrap())
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(statuses, ["skipped", "skipped"]);
            assert!(
                tokio::time::timeout(Duration::from_millis(600), next_reply())
                    .await
                    .is_err()
            );
        }
        let history = get_json(format!("channels/{id}/history")).await;
        assert!(!history["stoppedAt"].as_array().unwrap().is_empty());
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = $1")
            .bind(Uuid::parse_str(run).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "cancelled");
    }
    shutdown_daemon(child).await;
}

#[tokio::test]
async fn spec016_streaming_preview_normal_stop_error_and_silent() {
    use tokio::io::AsyncWriteExt;

    let (_pool, db_url) = isolated_db("stream16").await;
    let tmp = TempDir::new().unwrap();

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_rx = Arc::new(Mutex::new(Some(stop_rx)));

    let mock = Router::new().route(
        "/v1/chat/completions",
        post({
            let stop_rx = Arc::clone(&stop_rx);
            move |Json(body): Json<Value>| {
                let stop_rx = Arc::clone(&stop_rx);
                async move {
                    if system_prompt_text(&body).contains(GREETING_HINT_MARKER) {
                        return sse_text_response(GREETING_REPLY).into_response();
                    }
                    let last_user = body["messages"]
                        .as_array()
                        .and_then(|arr| arr.iter().rev().find(|m| m["role"] == "user"))
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default()
                        .to_owned();

                    if last_user.contains("CASE_ERROR") {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": { "message": "synthetic provider failure" } })),
                        )
                            .into_response();
                    }

                    if last_user.contains("CASE_SILENT") {
                        return sse_text_response("(pass)").into_response();
                    }

                    let (mut writer, reader) = tokio::io::duplex(4096);
                    let body_stream = Body::from_stream(tokio_util::io::ReaderStream::new(reader));

                    if last_user.contains("CASE_NORMAL") {
                        tokio::spawn(async move {
                            let c1 = json!({
                                "id": "s1",
                                "object": "chat.completion.chunk",
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Streaming part 1 " }, "finish_reason": Value::Null }]
                            });
                            let _ = writer.write_all(format!("data: {c1}\n\n").as_bytes()).await;
                            let _ = writer.flush().await;
                            tokio::time::sleep(Duration::from_millis(450)).await;
                            let c2 = json!({
                                "id": "s1",
                                "object": "chat.completion.chunk",
                                "choices": [{ "index": 0, "delta": { "content": "and part 2 complete." }, "finish_reason": Value::Null }]
                            });
                            let done = json!({
                                "id": "s1",
                                "object": "chat.completion.chunk",
                                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                            });
                            let _ = writer
                                .write_all(format!("data: {c2}\n\ndata: {done}\n\ndata: [DONE]\n\n").as_bytes())
                                .await;
                            let _ = writer.shutdown().await;
                        });
                    } else if last_user.contains("CASE_STOP") {
                        let rx_opt = stop_rx.lock().await.take();
                        tokio::spawn(async move {
                            let c1 = json!({
                                "id": "s2",
                                "object": "chat.completion.chunk",
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Working before stop..." }, "finish_reason": Value::Null }]
                            });
                            let _ = writer.write_all(format!("data: {c1}\n\n").as_bytes()).await;
                            let _ = writer.flush().await;
                            if let Some(rx) = rx_opt {
                                let _ = rx.await;
                            }
                            tokio::time::sleep(Duration::from_secs(10)).await;
                        });
                    }

                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        body_stream,
                    )
                        .into_response()
                }
            }
        }),
    );

    let llm = start_mock_http(mock).await;
    let (child, client, base) = start_test_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");

    let bot: Value = client
        .post(format!("{api}/bots"))
        .json(&json!({ "name": "StreamBot", "instructions": "Be concise." }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dm = bot["dmChannelId"].as_str().unwrap().to_owned();
    assert!(
        wait_for_agent_message(&client, &base, &dm, GREETING_REPLY)
            .await
            .is_some()
    );

    // 1. Normal streaming: live preview arrives, then retracts with reason="delivered" and matches sourceRunId
    let _ = client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({ "content": "CASE_NORMAL" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut rev: u64 = 0;
    let mut observed_live_run_id: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == true
            && snap["text"]
                .as_str()
                .is_some_and(|t| t.contains("Streaming part 1"))
        {
            observed_live_run_id = snap["runId"].as_str().map(str::to_owned);
            break;
        }
    }
    let normal_run_id = observed_live_run_id.expect("expected live streaming preview delta");

    // Wait for delivered retraction
    let mut retracted_delivered = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == false && snap["retracted"] == true && snap["reason"] == "delivered" {
            assert_eq!(snap["runId"].as_str(), Some(normal_run_id.as_str()));
            retracted_delivered = true;
            break;
        }
    }
    assert!(retracted_delivered, "expected delivered retraction");

    let hist: Value = client
        .get(format!("{api}/channels/{dm}/history"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let final_msg = hist["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.contains("part 2 complete"))
        })
        .expect("persisted final message");
    let persisted_run_id = final_msg["source_run_id"]
        .as_str()
        .or_else(|| final_msg["sourceRunId"].as_str());
    assert_eq!(
        persisted_run_id,
        Some(normal_run_id.as_str()),
        "persisted source_run_id must match streaming preview runId"
    );

    // 2. User stop: live preview appears, cancel run retracts preview with reason="stopped"
    let _ = client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({ "content": "CASE_STOP" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut stop_run_id: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == true
            && snap["text"]
                .as_str()
                .is_some_and(|t| t.contains("Working before stop"))
        {
            stop_run_id = snap["runId"].as_str().map(str::to_owned);
            break;
        }
    }
    let stop_run_id = stop_run_id.expect("expected live preview before stop");
    let _ = client
        .post(format!("{api}/runs/{stop_run_id}/cancel"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let _ = stop_tx.send(());

    let mut retracted_stopped = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == false && snap["retracted"] == true && snap["reason"] == "stopped" {
            retracted_stopped = true;
            break;
        }
    }
    assert!(
        retracted_stopped,
        "expected stopped retraction after cancel"
    );

    // 3. Error case: preview retracts with reason="error"
    let _ = client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({ "content": "CASE_ERROR" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut retracted_error = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == false && snap["retracted"] == true && snap["reason"] == "error" {
            retracted_error = true;
            break;
        }
    }
    assert!(
        retracted_error,
        "expected error retraction on model failure"
    );

    // 4. Silent reply: ends retracted with reason="silent" and leaves no persisted "(pass)" message
    let _ = client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({ "content": "CASE_SILENT" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut retracted_silent = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{dm}/reply-preview?after={rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        rev = snap["revision"].as_u64().unwrap_or(rev);
        if snap["active"] == false && snap["retracted"] == true && snap["reason"] == "silent" {
            retracted_silent = true;
            break;
        }
    }
    assert!(retracted_silent, "expected silent retraction on (pass)");

    // 5. Group chat stop (P0 regression): stopping a `group` origin turn retracts cleanly
    //    without HTTP 403 `run_context_mismatch`.
    let bot_id = bot["bot"]["id"].as_str().unwrap().to_owned();
    let grp: Value = client
        .post(format!("{api}/channels"))
        .json(&json!({
            "name": "Stream Stop Group",
            "memberBotIds": [bot_id],
            "wakePolicy": "all_turns"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_id = grp["channel"]["id"].as_str().unwrap().to_owned();
    let _ = client
        .post(format!("{api}/channels/{grp_id}/messages"))
        .json(&json!({ "content": "CASE_STOP" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut grp_rev: u64 = 0;
    let mut grp_run_id: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{grp_id}/reply-preview?after={grp_rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        grp_rev = snap["revision"].as_u64().unwrap_or(grp_rev);
        if snap["active"] == true && snap["runId"].is_string() {
            grp_run_id = snap["runId"].as_str().map(str::to_owned);
            break;
        }
    }
    let grp_run_id = grp_run_id.expect("expected live group preview before stop");
    let _ = client
        .post(format!("{api}/runs/{grp_run_id}/cancel"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let mut grp_retracted_stopped = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let snap: Value = client
            .get(format!(
                "{api}/channels/{grp_id}/reply-preview?after={grp_rev}&timeout_ms=2000"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        grp_rev = snap["revision"].as_u64().unwrap_or(grp_rev);
        if snap["active"] == false && snap["retracted"] == true && snap["reason"] == "stopped" {
            grp_retracted_stopped = true;
            break;
        }
    }
    assert!(
        grp_retracted_stopped,
        "expected group chat stopped retraction without 403 run_context_mismatch"
    );

    shutdown_daemon(child).await;
}

#[tokio::test]
async fn spec016_send_to_user_structured_presentation_question_secret_single_delivery() {
    let (_pool, db_url) = isolated_db("pres16").await;
    let tmp = TempDir::new().unwrap();
    let step_counter = Arc::new(AtomicUsize::new(0));

    let mock = Router::new().route(
        "/v1/chat/completions",
        post({
            let step_counter = Arc::clone(&step_counter);
            move |Json(body): Json<Value>| {
                let step_counter = Arc::clone(&step_counter);
                async move {
                    if system_prompt_text(&body).contains(GREETING_HINT_MARKER) {
                        return sse_text_response(GREETING_REPLY).into_response();
                    }
                    let last_user = body["messages"]
                        .as_array()
                        .and_then(|arr| arr.iter().rev().find(|m| m["role"] == "user"))
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default()
                        .to_owned();
                    let has_tool_result = body["messages"]
                        .as_array()
                        .is_some_and(|arr| arr.iter().any(|m| m["role"] == "tool"));

                    if last_user.contains("SEND_PRESENTATION") && !has_tool_result {
                        let _ = step_counter.fetch_add(1, Ordering::SeqCst);
                        return sse_tool_calls_response(&[(
                            "call_pres_1",
                            "SendToUser",
                            json!({
                                "type": "presentation",
                                "presentation": {
                                    "version": 1,
                                    "title": "Memory Report",
                                    "blocks": [
                                        {
                                            "type": "chart",
                                            "spec": {
                                                "type": "hbar",
                                                "unit": "GB",
                                                "data": [
                                                    { "label": "Mac Studio", "value": 192, "highlight": true },
                                                    { "label": "Mac mini", "value": 64 }
                                                ]
                                            }
                                        },
                                        {
                                            "type": "stat_tiles",
                                            "items": [{ "label": "Total", "value": 256, "unit": "GB" }]
                                        }
                                    ]
                                }
                            }),
                        )])
                        .into_response();
                    }

                    if last_user.contains("SEND_QUESTION") && !has_tool_result {
                        return sse_tool_calls_response(&[(
                            "call_q_1",
                            "SendToUser",
                            json!({
                                "type": "question",
                                "prompt": "Select deployment target",
                                "options": ["Desktop", "Hosted Web"],
                                "multiSelect": true
                            }),
                        )])
                        .into_response();
                    }

                    if last_user.contains("SEND_SECRET") && !has_tool_result {
                        return sse_tool_calls_response(&[(
                            "call_sec_1",
                            "SendToUser",
                            json!({
                                "type": "secret",
                                "name": "API_TOKEN",
                                "prompt": "Please enter API_TOKEN"
                            }),
                        )])
                        .into_response();
                    }

                    // Model produces a closing text after SendToUser; because SendToUser already
                    // delivered a structured message (`sent_flag = true`), this MUST NOT create a
                    // duplicate message in channel history!
                    sse_text_response("DUPLICATE_FINAL_SHOULD_NOT_BE_PERSISTED").into_response()
                }
            }
        }),
    );

    let llm = start_mock_http(mock).await;
    let (child, client, base) = start_test_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");

    let bot: Value = client
        .post(format!("{api}/bots"))
        .json(&json!({ "name": "StructuredBot", "instructions": "Use structured cards." }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dm = bot["dmChannelId"].as_str().unwrap().to_owned();
    assert!(
        wait_for_agent_message(&client, &base, &dm, GREETING_REPLY)
            .await
            .is_some()
    );

    for (prompt, expected_type, expected_marker) in [
        ("SEND_PRESENTATION", "presentation", "Mac Studio"),
        ("SEND_QUESTION", "question", "Select deployment target"),
        ("SEND_SECRET", "secret", "Please enter API_TOKEN"),
    ] {
        let _ = client
            .post(format!("{api}/channels/{dm}/messages"))
            .json(&json!({ "content": prompt }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut found = false;
        while Instant::now() < deadline {
            let hist: Value = client
                .get(format!("{api}/channels/{dm}/history"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let msgs = hist["messages"].as_array().unwrap();
            if msgs.iter().any(|m| {
                m["metadata"]["type"].as_str() == Some(expected_type)
                    && m["content"]
                        .as_str()
                        .is_some_and(|c| c.contains(expected_marker))
            }) {
                found = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        assert!(
            found,
            "expected structured {expected_type} message containing '{expected_marker}'"
        );
    }

    // Give worker a moment to finish closing step, then verify ZERO duplicate final messages persisted
    tokio::time::sleep(Duration::from_millis(400)).await;
    let final_hist: Value = client
        .get(format!("{api}/channels/{dm}/history"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let msgs = final_hist["messages"].as_array().unwrap();
    assert!(
        !msgs.iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.contains("DUPLICATE_FINAL_SHOULD_NOT_BE_PERSISTED"))
        }),
        "structured SendToUser delivery must suppress duplicate final text persistence"
    );

    shutdown_daemon(child).await;
}

#[tokio::test]
async fn group_creation_runs_owner_announcement_then_each_member_intro_with_context() {
    let (_pool, db_url) = isolated_db("group_kickoff").await;
    let tmp = TempDir::new().unwrap();

    let kickoff_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let kickoff_c = Arc::clone(&kickoff_requests);

    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let kickoff_reqs = Arc::clone(&kickoff_c);
            async move {
                let sys = system_prompt_text(&body);
                if sys.contains(GREETING_HINT_MARKER) {
                    return sse_text_response(GREETING_REPLY).into_response();
                }
                if sys.contains(GROUP_OWNER_KICKOFF_MARKER) {
                    kickoff_reqs.lock().await.push(body.clone());
                    return sse_text_response(
                        "欢迎来到「生活馆」！这里是大家的兴趣生活群，主要交流摄影和美食，请各位依次认识一下。",
                    )
                    .into_response();
                }
                if sys.contains(GROUP_MEMBER_KICKOFF_MARKER) {
                    kickoff_reqs.lock().await.push(body.clone());
                    let reply = if sys.contains("光影 (you)") {
                        "收到雪兔的群主通告！我是光影，负责摄影构图和后期修图建议。"
                    } else if sys.contains("小灶 (you)") {
                        "大家好！看到雪兔的通告和光影的介绍了，我是小灶，负责家常菜和美食灵感。"
                    } else {
                        GROUP_MEMBER_KICKOFF_REPLY
                    };
                    return sse_text_response(reply).into_response();
                }
                sse_text_response("ok").into_response()
            }
        }),
    );

    let llm = start_mock_http(mock).await;
    let (child, client, base) = start_test_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");

    // First bot is primary ("雪兔"); next two are secondary hobby bots ("光影", "小灶").
    let mut bot_ids = Vec::new();
    for (name, title, desc) in [
        ("雪兔", "通用助理", "主机器人管家"),
        ("光影", "摄影兴趣伙伴", "摄影与修图"),
        ("小灶", "美食烹饪伙伴", "烹饪与食谱"),
    ] {
        let resp: Value = client
            .post(format!("{api}/bots"))
            .json(&json!({
                "name": name,
                "title": title,
                "description": desc,
                "instructions": format!("你是{name}，{title}。"),
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let dm = resp["dmChannelId"].as_str().unwrap().to_owned();
        let id = resp["bot"]["id"].as_str().unwrap().to_owned();
        bot_ids.push(id);
        assert!(
            wait_for_agent_message(&client, &base, &dm, GREETING_REPLY)
                .await
                .is_some(),
            "bot {name} must finish DM greeting"
        );
    }

    let snow_id = bot_ids[0].clone();
    let photo_id = bot_ids[1].clone();
    let cook_id = bot_ids[2].clone();

    // Put 光影 first in memberBotIds to prove 雪兔 (primary bot) is still elected group owner first.
    let group_resp: Value = client
        .post(format!("{api}/channels"))
        .json(&json!({
            "name": "生活馆",
            "description": "兴趣生活群：摄影与美食交流",
            "groupMode": "relay",
            "memberBotIds": [&photo_id, &snow_id, &cook_id],
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let group_id = group_resp["channel"]["id"].as_str().unwrap();

    // Wait for all 3 sequential kickoff messages (owner announcement + 2 member intros).
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let hist: Value = client
            .get(format!("{api}/channels/{group_id}/history"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let msgs = hist["messages"].as_array().cloned().unwrap_or_default();
        if msgs.len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // Give a brief settle window and confirm no extra duplicate kickoff messages appear.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let final_hist: Value = client
        .get(format!("{api}/channels/{group_id}/history"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let group_messages = final_hist["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        group_messages.len(),
        3,
        "Expected exactly 3 kickoff messages (1 owner announcement + 2 member intros), got: {group_messages:?}"
    );

    let speakers: Vec<Option<&str>> = group_messages
        .iter()
        .map(|m| {
            m["senderBotId"]
                .as_str()
                .or_else(|| m["sender_bot_id"].as_str())
        })
        .collect();
    assert_eq!(
        speakers,
        vec![
            Some(snow_id.as_str()),
            Some(photo_id.as_str()),
            Some(cook_id.as_str()),
        ],
        "Group owner (雪兔) must announce first, then remaining members (光影, 小灶) speak once in order"
    );

    // Verify each LLM turn actually received the full context from previous speakers.
    let reqs = kickoff_requests.lock().await;
    assert_eq!(reqs.len(), 3, "Expected 3 kickoff LLM calls");

    let owner_sys = system_prompt_text(&reqs[0]);
    assert!(owner_sys.contains("生活馆"));
    assert!(owner_sys.contains("兴趣生活群：摄影与美食交流"));
    assert!(owner_sys.contains("光影") && owner_sys.contains("小灶"));

    let user_text_of = |req: &Value| -> String {
        req["messages"]
            .as_array()
            .map(|msgs| {
                msgs.iter()
                    .filter(|m| m["role"] == "user")
                    .filter_map(|m| m["content"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };

    let photo_user_ctx = user_text_of(&reqs[1]);
    assert!(
        photo_user_ctx.contains("[雪兔]: 欢迎来到「生活馆」"),
        "Member 1 (光影) must receive owner announcement with speaker name, got: {photo_user_ctx}"
    );

    let cook_user_ctx = user_text_of(&reqs[2]);
    assert!(
        cook_user_ctx.contains("[雪兔]: 欢迎来到「生活馆」")
            && cook_user_ctx.contains("[光影]: 收到雪兔的群主通告"),
        "Member 2 (小灶) must receive both owner announcement and prior member intro, got: {cook_user_ctx}"
    );

    shutdown_daemon(child).await;
}

#[tokio::test]
async fn spec018_headless_chat_delivers_markdown_once() {
    const FOLLOW_UP: &str = "报告已更新，新增了前后对比。";
    let (_pool, db_url) = isolated_db("files18").await;
    let tmp = TempDir::new().unwrap();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            if system_prompt_text(&body).contains(GREETING_HINT_MARKER) {
                return sse_text_response(GREETING_REPLY).into_response();
            }
            if body["messages"]
                .as_array()
                .is_some_and(|msgs| msgs.iter().any(|m| m["role"] == "tool"))
            {
                return sse_text_response(FOLLOW_UP).into_response();
            }
            let tools = body["tools"].as_array().unwrap();
            let send = tools
                .iter()
                .find(|t| t["function"]["name"] == "SendToUser")
                .unwrap();
            let schema = &send["function"]["parameters"]["properties"];
            assert!(
                schema["type"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("file"))
            );
            assert!(
                schema["type"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("desktop_job"))
            );
            assert!(!tools.iter().any(|t| t["function"]["name"] == "WriteFile"));
            sse_tool_calls_response(&[(
                "call_md_1",
                "SendToUser",
                json!({"type":"file","fileName":"对话总结.md","content":"# 对话总结\n测试成功"}),
            )])
            .into_response()
        }),
    );
    let llm = start_mock_http(mock).await;
    let (child, client, base) = start_test_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");
    let bot: Value = client
        .post(format!("{api}/bots"))
        .json(&json!({"name":"FileBot"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let dm = bot["dmChannelId"].as_str().unwrap();
    assert!(
        wait_for_agent_message(&client, &base, dm, GREETING_REPLY)
            .await
            .is_some()
    );
    client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({"content":"总结我们的对话内容，以md文件的形式发给我"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let msg = wait_for_agent_message(&client, &base, dm, "对话总结.md")
        .await
        .expect("missing file message");
    let file = &msg["metadata"]["attachments"][0];
    assert_eq!(file["fileName"], "对话总结.md");
    let sha = file["sha256"].as_str().unwrap();
    let text = client
        .get(format!("{api}/assets/{sha}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(text, "# 对话总结\n测试成功");
    let follow_up = wait_for_agent_message(&client, &base, dm, FOLLOW_UP).await;
    let history: Value = client
        .get(format!("{api}/channels/{dm}/history"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    shutdown_daemon(child).await;
    let follow_up = follow_up.expect("model's post-file reply was dropped");
    assert!(follow_up["sequence"].as_i64().unwrap() > msg["sequence"].as_i64().unwrap());
    let run = msg["source_run_id"]
        .as_str()
        .or_else(|| msg["sourceRunId"].as_str())
        .unwrap();
    assert_eq!(
        follow_up["source_run_id"]
            .as_str()
            .or_else(|| follow_up["sourceRunId"].as_str()),
        Some(run)
    );
    let msgs = history["messages"].as_array().unwrap();
    assert_eq!(
        msgs.iter()
            .filter(|m| m["metadata"]["attachments"].is_array())
            .count(),
        1
    );
    assert_eq!(msgs.iter().filter(|m| m["content"] == FOLLOW_UP).count(), 1);
    assert_eq!(
        msgs.iter()
            .filter(|m| m["content"] == "对话总结.md")
            .count(),
        1
    );
}
