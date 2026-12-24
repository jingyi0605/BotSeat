//! Wave I1 Cross-Spec Backbone E2E Acceptance Suite (`Spec 005` <-> `006` <-> `007` <-> `008` <-> `009` <-> `010` <-> `011`).
//!
//! Spawns REAL `botseat-daemon --role=all` child processes (ZERO test-stub executors!) against
//! isolated ephemeral PostgreSQL 17 databases (`TEST_DATABASE_URL`), local HTTP Mock OpenAI-compatible
//! LLM endpoints, local HTTP Mock MCP plugin servers, and local HTTP Mock Hub servers.
//!
//! Verifies 4 complete end-to-end production business flows:
//! 1. DM & Group chat + Plugin tool execution (read-only runs directly, write creates pending approval card)
//!    + SSE `channel.message.created` delivery + exact `model_usage_records` token accounting;
//! 2. Outcome creation -> automatic `DaemonOutcomeTurnExecutor` contract planning & work-item execution
//!    with real deliverable outputs -> owner acceptance closure;
//! 3. Single-chat & Group voice callbacks (`reply-ready`, `group-speech-chunk`, `group-delivery-settled`)
//!    + `voice_digest_silent` strict zero-reply & zero-callback isolation;
//! 4. Enterprise plugin dynamic Hub allow & revoke (`HTTP /invoke` + `DbPluginToolBridge` immediately
//!    consistent, returning `403 enterprise_plugin_not_authorized` after revocation) + automatic
//!    `enterprise-usage-flush` reporting to Mock Hub.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enums::{JobQueueName, MemoryScope, MemoryTier, MemoryVisibility, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::EnqueueJob;
use botseat_db::{
    AddMemoryInput, JobQueueRepo, OutcomeRepo, PgPoolFactory, Spec005ChatRepo, Spec005GroupRepo,
    Spec005MemoryRepo, run_migrations, validate_test_database_url,
};
use botseat_worker::{AcpEventProjector, AcpProjectionContext, ProjectedAcpEvent};
use chrono::Utc;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

const ENT_CAPS: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";
const DAEMON_CONTROL_TOKEN: &str = "i1-backbone-control-token";

async fn isolated_db(prefix: &str) -> (PgPool, String) {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_i1_{prefix}_{}", &suffix[..10]);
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
    assert_eq!(rep.table_count, 83);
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

fn gen_ed25519() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        STANDARD.encode(&spki)
    );
    (kp, pem)
}

fn signed_hub_headers(
    kp: &Ed25519KeyPair,
    enterprise_id: &str,
    member_id: &str,
) -> reqwest::header::HeaderMap {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": member_id,
        "sessionId": format!("hub-sess-{member_id}"),
        "authVersion": 1,
        "issuedAt": Utc::now().to_rfc3339(),
        "username": member_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());
    let mut h = reqwest::header::HeaderMap::new();
    h.insert(
        "x-botseat-client-capabilities",
        reqwest::header::HeaderValue::from_static(ENT_CAPS),
    );
    h.insert(
        "x-botseat-hub-context",
        reqwest::header::HeaderValue::from_str(&ctx_b64).unwrap(),
    );
    h.insert(
        "x-botseat-hub-signature",
        reqwest::header::HeaderValue::from_str(&sig_b64).unwrap(),
    );
    h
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

fn sse_text_response(
    chunks: &[&str],
    prompt_tokens: i64,
    completion_tokens: i64,
) -> impl IntoResponse {
    let mut sse = String::new();
    for chunk in chunks {
        let ev = json!({
            "id": "chatcmpl-text",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant", "content": chunk },
                "finish_reason": Value::Null
            }]
        });
        sse.push_str(&format!("data: {ev}\n\n"));
    }
    let finish = json!({
        "id": "chatcmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    sse.push_str(&format!("data: {finish}\n\n"));
    let usage = json!({
        "id": "chatcmpl-text",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens
        }
    });
    sse.push_str(&format!("data: {usage}\n\ndata: [DONE]\n\n"));
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

fn sse_tool_calls_response(
    calls: &[(&str, &str, Value)],
    prompt_tokens: i64,
    completion_tokens: i64,
) -> impl IntoResponse {
    let mut sse = String::new();
    let tc_arr: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "index": idx,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args.to_string()
                }
            })
        })
        .collect();
    let ev = json!({
        "id": "chatcmpl-tools",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "tool_calls": tc_arr },
            "finish_reason": Value::Null
        }]
    });
    sse.push_str(&format!("data: {ev}\n\n"));
    let finish = json!({
        "id": "chatcmpl-tools",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    sse.push_str(&format!("data: {finish}\n\n"));
    let usage = json!({
        "id": "chatcmpl-tools",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens
        }
    });
    sse.push_str(&format!("data: {usage}\n\ndata: [DONE]\n\n"));
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

async fn configure_personal_mock_llm(
    client: &reqwest::Client,
    daemon_base: &str,
    mock_llm_base: &str,
) {
    let add_resp = client
        .post(format!("{daemon_base}/api/v0/inference-providers"))
        .json(&json!({
            "name": "I1 Mock LLM",
            "apiFormat": "openai-completions",
            "baseUrl": format!("{mock_llm_base}/v1"),
            "apiKey": "sk-i1-mock"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), reqwest::StatusCode::CREATED);
    let added: Value = add_resp.json().await.unwrap();
    let provider_id = added["provider"]["id"]
        .as_str()
        .or_else(|| added["id"].as_str())
        .unwrap_or("custom-i1-mock-llm")
        .to_owned();

    let save_resp = client
        .patch(format!("{daemon_base}/api/v0/server-settings/inference"))
        .json(&json!({
            "providerId": provider_id,
            "modelId": "gpt-i1-mock",
            "reasoning": "off"
        }))
        .send()
        .await
        .unwrap();
    let status = save_resp.status();
    if status != reqwest::StatusCode::OK {
        let body = save_resp.text().await.unwrap_or_default();
        panic!("PATCH /server-settings/inference failed ({status}): {body}");
    }
}

// ============================================================================
// E2E 1: DM & Group Chat + Plugin Tools (Read Allow / Write Ask) + SSE + Usage
// ============================================================================

#[tokio::test]
async fn e2e_1_chat_plugin_tools_sse_and_usage_accounting() {
    let (pool, db_url) = isolated_db("chat_tools").await;
    let tmp = TempDir::new().unwrap();

    // 1. Mock HTTP MCP plugin server (`mock-erp`: read-only `get_order` + write `delete_order`)
    let read_hits = Arc::new(AtomicUsize::new(0));
    let write_hits = Arc::new(AtomicUsize::new(0));
    let read_hits_c = Arc::clone(&read_hits);
    let write_hits_c = Arc::clone(&write_hits);
    let mock_mcp = Router::new().route(
        "/mcp",
        post(move |Json(body): Json<Value>| {
            let rh = Arc::clone(&read_hits_c);
            let wh = Arc::clone(&write_hits_c);
            async move {
                let id = body.get("id").cloned().unwrap_or(json!(1));
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                if method == "tools/call" {
                    let tname = body
                        .get("params")
                        .and_then(|p| p.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if tname == "get_order" {
                        rh.fetch_add(1, Ordering::SeqCst);
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "ORD-42-PAID" }],
                                "isError": false
                            }
                        }));
                    }
                    if tname == "delete_order" {
                        wh.fetch_add(1, Ordering::SeqCst);
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "DELETED" }],
                                "isError": false
                            }
                        }));
                    }
                }
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": [] }
                }))
            }
        }),
    );
    let mcp_base = start_mock_http(mock_mcp).await;

    // 2. Mock OpenAI-compatible LLM
    let llm_calls = Arc::new(AtomicUsize::new(0));
    let llm_calls_c = Arc::clone(&llm_calls);
    let mock_llm = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "gpt-i1-mock" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let calls = Arc::clone(&llm_calls_c);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let msgs = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let has_tool_msg = msgs
                        .iter()
                        .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));
                    let last_user = msgs
                        .iter()
                        .rev()
                        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                        .and_then(|m| m.get("content").and_then(Value::as_str))
                        .unwrap_or("");

                    if last_user.contains("group sync") {
                        return sse_text_response(
                            &["Group sync acknowledged by BotAlpha."],
                            80,
                            20,
                        )
                        .into_response();
                    }

                    if !has_tool_msg {
                        // Step 1: invoke both read-only tool and write tool in one turn
                        sse_tool_calls_response(
                            &[
                                (
                                    "call_read_1",
                                    "mock-erp:get_order",
                                    json!({ "orderId": "ORD-42" }),
                                ),
                                (
                                    "call_write_1",
                                    "mock-erp:delete_order",
                                    json!({ "orderId": "ORD-42" }),
                                ),
                            ],
                            120,
                            45,
                        )
                        .into_response()
                    } else {
                        // Verify the read-only result and write approval block were returned to LLM
                        let tool_blob: String = msgs
                            .iter()
                            .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                            .filter_map(|m| m.get("content").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let reply = if tool_blob.contains("ORD-42-PAID")
                            && tool_blob.contains("plugin_tool_approval_required")
                        {
                            "Order ORD-42 is PAID; deletion awaits owner approval."
                        } else {
                            "Unexpected tool output."
                        };
                        sse_text_response(&[reply], 200, 30).into_response()
                    }
                }
            }),
        );
    let llm_base = start_mock_http(mock_llm).await;

    // 3. Seed Ready HTTP MCP plugin connection (`mock-erp`) for local-owner
    let conn_id = new_uuid_v7();
    let conn_cfg = json!({
        "ownerUserId": "local-owner",
        "url": format!("{mcp_base}/mcp"),
        "tool_snapshot": [
            {
                "name": "get_order",
                "description": "Read order status",
                "inputSchema": { "type": "object" },
                "annotations": { "readOnlyHint": true }
            },
            {
                "name": "delete_order",
                "description": "Delete an order",
                "inputSchema": { "type": "object" },
                "annotations": { "readOnlyHint": false, "destructiveHint": true }
            }
        ]
    });
    sqlx::query(
        r#"
        INSERT INTO plugin_connections (id, plugin_key, account_label, status, config, created_at, updated_at)
        VALUES ($1, 'mock-erp', 'ERP Prod', 'ready', $2, now(), now())
        "#,
    )
    .bind(conn_id)
    .bind(&conn_cfg)
    .execute(&pool)
    .await
    .unwrap();

    // 4. Spawn REAL `botseat-daemon --role=all`
    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_CONTROL_TOKEN", DAEMON_CONTROL_TOKEN)
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;
    configure_personal_mock_llm(&client, &daemon_base, &llm_base).await;

    // 5. Create Bot via HTTP
    let bot_resp: Value = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "BotAlpha",
            "title": "ERP Assistant",
            "instructions": "Use mock-erp tools when asked about orders."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_resp["dmChannelId"].as_str().unwrap()).unwrap();

    // 6. Open real SSE stream BEFORE sending DM message
    let sse_client = reqwest::Client::new();
    let sse_url = format!("{daemon_base}/api/v0/events");
    let sse_saw_agent_msg = Arc::new(AtomicBool::new(false));
    let sse_flag = Arc::clone(&sse_saw_agent_msg);
    let sse_task = tokio::spawn(async move {
        if let Ok(mut resp) = sse_client.get(&sse_url).send().await {
            let mut buf = String::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                if buf.contains("channel.message.created") && buf.contains(&dm_id.to_string()) {
                    sse_flag.store(true, Ordering::SeqCst);
                    if buf.matches("channel.message.created").count() >= 2 {
                        break;
                    }
                }
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;

    // 7. Send DM message -> triggers real `DaemonBotRunExecutor`
    let send_resp = client
        .post(format!("{daemon_base}/api/v0/channels/{dm_id}/messages"))
        .json(&json!({
            "content": "Check ORD-42 and delete it if possible.",
            "clientId": "i1-dm-msg-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send_resp.status(), reqwest::StatusCode::ACCEPTED);

    // 8. Poll for assistant reply persisted in `channel_messages`
    let deadline = Instant::now() + Duration::from_secs(15);
    let agent_reply: String;
    loop {
        if let Ok(Some(content)) = sqlx::query_scalar::<_, String>(
            "SELECT content FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' AND content LIKE 'Order ORD-42%' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(dm_id)
        .fetch_optional(&pool)
        .await
        {
            agent_reply = content;
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for DaemonBotRunExecutor DM reply"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(
        agent_reply,
        "Order ORD-42 is PAID; deletion awaits owner approval."
    );

    // Verify read-only MCP tool executed once, write MCP tool NEVER executed, and approval card was created!
    assert_eq!(read_hits.load(Ordering::SeqCst), 1);
    assert_eq!(write_hits.load(Ordering::SeqCst), 0);

    let approval_status: String = sqlx::query_scalar(
        "SELECT status FROM approval_requests WHERE source_call_id = 'call_write_1' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(approval_status, "approval_pending");

    // Verify SSE delivered `channel.message.created`
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        sse_saw_agent_msg.load(Ordering::SeqCst),
        "Expected live SSE stream to receive channel.message.created"
    );
    sse_task.abort();

    // 9. Group chat turn via real HTTP `POST /api/v0/channels` + `POST /api/v0/channels/{id}/messages`
    let grp_resp: Value = client
        .post(format!("{daemon_base}/api/v0/channels"))
        .json(&json!({
            "name": "I1 Group Room",
            "groupMode": "relay",
            "memberBotIds": [bot_id]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_id = Uuid::parse_str(grp_resp["channel"]["id"].as_str().unwrap()).unwrap();

    let grp_msg_resp = client
        .post(format!("{daemon_base}/api/v0/channels/{grp_id}/messages"))
        .json(&json!({
            "content": "@BotAlpha please confirm group sync",
            "clientId": "i1-grp-msg-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(grp_msg_resp.status(), reqwest::StatusCode::ACCEPTED);

    let grp_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(c)) = sqlx::query_scalar::<_, String>(
            "SELECT content FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(grp_id)
        .fetch_optional(&pool)
        .await
        {
            assert_eq!(c, "Group sync acknowledged by BotAlpha.");
            break;
        }
        assert!(
            Instant::now() < grp_deadline,
            "Timed out waiting for group turn reply"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // 10. Verify `model_usage_records` recorded exact input/output tokens across all 3 LLM turns (120+200+80=400, 45+30+20=95)
    let usage_row = sqlx::query(
        r#"
        SELECT COUNT(*)::bigint AS cnt,
               COALESCE(SUM(input_tokens), 0)::bigint AS sum_in,
               COALESCE(SUM(output_tokens), 0)::bigint AS sum_out
        FROM model_usage_records
        WHERE accounting_status = 'known'
          AND runtime_engine = 'native'
          AND bot_id = $1
        "#,
    )
    .bind(bot_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let cnt: i64 = usage_row.try_get("cnt").unwrap();
    let sum_in: i64 = usage_row.try_get("sum_in").unwrap();
    let sum_out: i64 = usage_row.try_get("sum_out").unwrap();
    assert_eq!(cnt, 3);
    assert_eq!(sum_in, 400);
    assert_eq!(sum_out, 95);

    shutdown_daemon(child).await;
    pool.close().await;
}

// ============================================================================
// E2E 2: Outcome Auto-Planning + Work-Item Execution + Owner Acceptance Closure
// ============================================================================

#[tokio::test]
async fn e2e_2_outcome_auto_plan_work_item_execution_and_owner_acceptance() {
    let (pool, db_url) = isolated_db("outcome_flow").await;
    let tmp = TempDir::new().unwrap();

    // Mock OpenAI-compatible LLM driving real `DaemonOutcomeTurnExecutor`
    let mock_llm = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "gpt-i1-mock" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                let msgs = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let sys = msgs
                    .first()
                    .and_then(|m| m.get("content").and_then(Value::as_str))
                    .unwrap_or("");
                let has_tool_msg = msgs
                    .iter()
                    .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));

                if sys.contains("contract_plan") {
                    if !has_tool_msg {
                        // Planner drafts contract + 1 deliverable agent task via `SaveOutcomeContract`
                        sse_tool_calls_response(
                            &[(
                                "plan_call_1",
                                "SaveOutcomeContract",
                                json!({
                                    "goalStatement": "Deliver verified Q4 executive summary",
                                    "deliverables": [{ "title": "Q4 Executive Summary" }],
                                    "criteria": [{
                                        "statement": "Q4 Executive Summary includes YoY growth metric",
                                        "required": true,
                                        "verificationMethod": "human_review",
                                        "evidenceRequired": false
                                    }],
                                    "tasks": [{
                                        "key": "draft-q4-summary",
                                        "title": "Draft Q4 Summary",
                                        "instructions": "Compile Q4 KPIs into markdown",
                                        "executorType": "agent",
                                        "nature": "deliverable",
                                        "criterionOrdinals": [1],
                                        "dependsOn": []
                                    }]
                                }),
                            )],
                            110,
                            50,
                        )
                        .into_response()
                    } else {
                        sse_text_response(
                            &["Draft contract revision 1 created with 1 deliverable work item."],
                            140,
                            20,
                        )
                        .into_response()
                    }
                } else if !has_tool_msg {
                    // Work-item execution calls ReportOutcomeProgress + ProduceOutput
                    sse_tool_calls_response(
                        &[
                            (
                                "wi_prog_1",
                                "ReportOutcomeProgress",
                                json!({ "progress": 60, "stage": "drafting" }),
                            ),
                            (
                                "wi_out_1",
                                "ProduceOutput",
                                json!({
                                    "kind": "markdown",
                                    "title": "Q4 Executive Summary",
                                    "content": "# Q4 Executive Summary\nRevenue grew 28% YoY."
                                }),
                            ),
                        ],
                        130,
                        55,
                    )
                    .into_response()
                } else {
                    sse_text_response(&["Q4 Executive Summary delivered."], 160, 15).into_response()
                }
            }),
        );
    let llm_base = start_mock_http(mock_llm).await;

    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_CONTROL_TOKEN", DAEMON_CONTROL_TOKEN)
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;
    configure_personal_mock_llm(&client, &daemon_base, &llm_base).await;

    // 1. Create Lead Bot
    let bot_resp: Value = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "OutcomeLead",
            "title": "Delivery Lead",
            "instructions": "Deliver accurate outcome artifacts."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();

    // 2. Create Standard Outcome with `autoPlan: true` -> triggers real `DaemonOutcomeTurnExecutor::execute_plan_turn`
    let create_resp = client
        .post(format!("{daemon_base}/api/v0/outcomes"))
        .json(&json!({
            "kind": "standard",
            "title": "Q4 Board Report",
            "botId": bot_id,
            "autoPlan": true,
            "clientRequestId": "i1-create-outcome-1"
        }))
        .send()
        .await
        .unwrap();
    assert!(
        matches!(
            create_resp.status(),
            reqwest::StatusCode::CREATED | reqwest::StatusCode::ACCEPTED
        ),
        "unexpected create outcome status: {}",
        create_resp.status()
    );
    let created_json: Value = create_resp.json().await.unwrap();
    let outcome_id = Uuid::parse_str(created_json["id"].as_str().unwrap()).unwrap();

    // 3. Wait for `DaemonOutcomeTurnExecutor` to finish plan turn and draft Contract Revision 1 + work item
    let plan_deadline = Instant::now() + Duration::from_secs(15);
    let expected_rev: i32;
    let criterion_id: Uuid;
    loop {
        let completed_turns: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_thread_turns tt
            INNER JOIN outcome_threads t ON t.id = tt.thread_id
            WHERE t.outcome_id = $1 AND tt.status = 'completed'
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let detail: Value = client
            .get(format!("{daemon_base}/api/v0/outcomes/{outcome_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let rev_count = detail["revisionsCount"].as_u64().unwrap_or(0);
        let items = detail["workItems"].as_array().cloned().unwrap_or_default();
        let criteria = detail["criteria"].as_array().cloned().unwrap_or_default();
        if completed_turns >= 1 && rev_count >= 1 && !items.is_empty() && !criteria.is_empty() {
            expected_rev = detail["revision"].as_i64().unwrap() as i32;
            criterion_id = Uuid::parse_str(criteria[0]["id"].as_str().unwrap()).unwrap();
            assert_eq!(items[0]["planKey"], "draft-q4-summary");
            break;
        }
        assert!(
            Instant::now() < plan_deadline,
            "Timed out waiting for DaemonOutcomeTurnExecutor plan turn; detail={detail}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // 4. Owner approves Contract Revision 1 -> triggers real `DaemonOutcomeTurnExecutor::execute_work_item`
    let approve_resp = client
        .post(format!(
            "{daemon_base}/api/v0/outcomes/{outcome_id}/revisions/1/approve"
        ))
        .json(&json!({
            "expectedRevision": expected_rev,
            "confirmationText": "Approve Q4 contract",
            "clientRequestId": "i1-approve-rev-1"
        }))
        .send()
        .await
        .unwrap();
    let app_status = approve_resp.status();
    if app_status != reqwest::StatusCode::OK {
        let txt = approve_resp.text().await.unwrap_or_default();
        panic!("approve contract revision failed ({app_status}): {txt}");
    }

    // 5. Wait for work item to finish and persist deliverable output into `outcome_outputs`
    let exec_deadline = Instant::now() + Duration::from_secs(15);
    let rev_for_review: i32;
    loop {
        let detail: Value = client
            .get(format!("{daemon_base}/api/v0/outcomes/{outcome_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let status = detail["status"].as_str().unwrap_or("");
        let outputs = detail["outputs"].as_array().cloned().unwrap_or_default();
        if status == "review_pending" && !outputs.is_empty() {
            rev_for_review = detail["revision"].as_i64().unwrap() as i32;
            assert_eq!(outputs[0]["title"], "Q4 Executive Summary");
            assert!(
                outputs[0]["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Revenue grew 28% YoY")
            );
            break;
        }
        assert!(
            Instant::now() < exec_deadline,
            "Timed out waiting for DaemonOutcomeTurnExecutor work item settlement; detail={detail}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // 6. Owner reviews required criterion and submits final acceptance -> Outcome status becomes `accepted`
    let review_resp = client
        .post(format!(
            "{daemon_base}/api/v0/outcomes/{outcome_id}/reviews"
        ))
        .json(&json!({
            "expectedRevision": rev_for_review,
            "results": [{
                "criterionId": criterion_id,
                "result": "PASS",
                "userConfirmed": true,
                "comment": "Verified Q4 YoY growth"
            }],
            "clientRequestId": "i1-review-outcome-1"
        }))
        .send()
        .await
        .unwrap();
    let rev_status = review_resp.status();
    if rev_status != reqwest::StatusCode::OK {
        let txt = review_resp.text().await.unwrap_or_default();
        panic!("submit criterion review failed ({rev_status}): {txt}");
    }
    let reviewed_json: Value = review_resp.json().await.unwrap();
    let rev_for_accept = reviewed_json["revision"]
        .as_i64()
        .unwrap_or(rev_for_review as i64) as i32;

    let accept_resp = client
        .post(format!(
            "{daemon_base}/api/v0/outcomes/{outcome_id}/acceptance"
        ))
        .json(&json!({
            "decision": "approve",
            "expectedRevision": rev_for_accept,
            "clientRequestId": "i1-accept-outcome-1"
        }))
        .send()
        .await
        .unwrap();
    let acc_status = accept_resp.status();
    if acc_status != reqwest::StatusCode::OK {
        let txt = accept_resp.text().await.unwrap_or_default();
        panic!("accept outcome failed ({acc_status}): {txt}");
    }
    let accepted_json: Value = accept_resp.json().await.unwrap();
    assert_eq!(accepted_json["status"], "accepted");

    // 7. Verify token usage was recorded for planning + work-item execution
    let usage_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM model_usage_records WHERE accounting_status = 'known' AND runtime_engine = 'native'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        usage_cnt >= 4,
        "Expected >= 4 known usage records across plan & work-item steps, got {usage_cnt}"
    );

    shutdown_daemon(child).await;
    pool.close().await;
}

// ============================================================================
// E2E 3: Single & Group Voice Callbacks + `voice_digest_silent` Strict Isolation
// ============================================================================

#[tokio::test]
async fn e2e_3_single_and_group_voice_callbacks_and_silent_digest_isolation() {
    let (pool, db_url) = isolated_db("voice_flow").await;
    let tmp = TempDir::new().unwrap();

    // 1. Voice Callback Collector mocking internal voice endpoints
    let reply_ready_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let speech_chunk_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let settled_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let rr_c = Arc::clone(&reply_ready_events);
    let sc_c = Arc::clone(&speech_chunk_events);
    let se_c = Arc::clone(&settled_events);

    let voice_collector = Router::new()
        .route(
            "/api/internal/voice/reply-ready",
            post(move |Json(body): Json<Value>| {
                let rr = Arc::clone(&rr_c);
                async move {
                    rr.lock().await.push(body);
                    Json(json!({ "ok": true, "spoken": true }))
                }
            }),
        )
        .route(
            "/api/internal/voice/group-speech-chunk",
            post(move |Json(body): Json<Value>| {
                let sc = Arc::clone(&sc_c);
                async move {
                    sc.lock().await.push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        )
        .route(
            "/api/internal/voice/group-delivery-settled",
            post(move |Json(body): Json<Value>| {
                let se = Arc::clone(&se_c);
                async move {
                    se.lock().await.push(body);
                    Json(json!({ "ok": true, "spokenRemainder": false }))
                }
            }),
        );
    let voice_cb_base = start_mock_http(voice_collector).await;

    // 2. Mock OpenAI-compatible LLM
    let mock_llm = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "gpt-i1-mock" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                let msgs = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let sys = msgs
                    .first()
                    .and_then(|m| m.get("content").and_then(Value::as_str))
                    .unwrap_or("");
                let has_tool_msg = msgs
                    .iter()
                    .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));

                // On silent digest: verify SendToUser is NOT in available tools, and even if LLM
                // tries to call SendToUser or reply text, DaemonBotRunExecutor MUST stay silent!
                if sys.contains("silent background voice memory digest") {
                    let tool_names: Vec<String> = body
                        .get("tools")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| {
                                    t.get("function")
                                        .and_then(|f| f.get("name"))
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    assert!(
                        !tool_names.iter().any(|n| n == "SendToUser"),
                        "SendToUser MUST be stripped under apply_voice_digest_isolation"
                    );
                    if !has_tool_msg {
                        return sse_tool_calls_response(
                            &[(
                                "forbidden_send_1",
                                "SendToUser",
                                json!({ "text": "Should never reach user" }),
                            )],
                            50,
                            10,
                        )
                        .into_response();
                    }
                    return sse_text_response(&["Digest stored silently."], 60, 10).into_response();
                }

                if sys.contains("natural spoken language") {
                    // Group voice stream with multiple sentences so chunker emits real chunks!
                    return sse_text_response(
                        &[
                            "Hello team, here is the status update. ",
                            "All build checks are green today!",
                        ],
                        70,
                        25,
                    )
                    .into_response();
                }

                // Single-chat voice turn
                sse_text_response(&["Good morning! Your schedule is clear today."], 65, 18)
                    .into_response()
            }),
        );
    let llm_base = start_mock_http(mock_llm).await;

    // 3. Spawn REAL `botseat-daemon --role=all` pointing internal voice callbacks at our collector
    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_CONTROL_TOKEN", DAEMON_CONTROL_TOKEN)
        .env("BOTSEAT_INTERNAL_SERVER_URL", &voice_cb_base)
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;
    configure_personal_mock_llm(&client, &daemon_base, &llm_base).await;

    // 4. Create Bot + DM channel + Group channel
    let bot_resp: Value = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "VoiceBot",
            "title": "Voice Companion",
            "instructions": "Respond concisely."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_resp["dmChannelId"].as_str().unwrap()).unwrap();

    let grp_resp: Value = client
        .post(format!("{daemon_base}/api/v0/channels"))
        .json(&json!({
            "name": "Voice Room",
            "groupMode": "relay",
            "memberBotIds": [bot_id]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_id = Uuid::parse_str(grp_resp["channel"]["id"].as_str().unwrap()).unwrap();

    // 5. Flow A: Single-chat voice turn -> automatic `reply-ready`
    let dm_voice_sid = new_uuid_v7();
    let queue = JobQueueRepo::new(pool.clone());
    let mut dm_voice_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "user_turn",
            "botId": bot_id,
            "channelId": dm_id,
            "prompt": "How does my schedule look?",
            "voiceSessionId": dm_voice_sid,
            "voiceTurnId": "vt-dm-1",
        }),
    );
    dm_voice_job.dedupe_key = Some("i1-voice-dm-1".to_owned());
    queue.enqueue(&dm_voice_job).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !reply_ready_events.lock().await.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for /api/internal/voice/reply-ready callback"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    {
        let evs = reply_ready_events.lock().await;
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["sessionId"], dm_voice_sid.to_string());
        assert_eq!(evs[0]["turnId"], "vt-dm-1");
        assert_eq!(
            evs[0]["text"],
            "Good morning! Your schedule is clear today."
        );
    }

    // 6. Flow B: Group voice round -> real-time `group-speech-chunk` + `group-delivery-settled`
    let grp_voice_sid = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO voice_sessions (
            id, owner_user_id, channel_id, bot_id, participant_bot_ids,
            mode, provider_id, status, created_at, updated_at
        )
        VALUES ($1, 'local-owner', $2, $3, $4, 'cascaded', 'mock', 'active', now(), now())
        "#,
    )
    .bind(grp_voice_sid)
    .bind(grp_id)
    .bind(bot_id)
    .bind(json!([bot_id]))
    .execute(&pool)
    .await
    .unwrap();

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let sent_grp = chat_repo
        .send_user_message_atomic(
            grp_id,
            "@VoiceBot give us the build status",
            Some("i1-grp-voice-root"),
            None,
            Some(json!({
                "voice": {
                    "sessionId": grp_voice_sid,
                    "turnId": "vt-grp-1"
                }
            })),
        )
        .await
        .unwrap();

    let group_repo = Spec005GroupRepo::new(pool.clone());
    let (_round, _) = group_repo
        .create_round_with_deliveries(
            grp_id,
            sent_grp.message.id,
            Some(sent_grp.message.id),
            None,
            &[bot_id],
        )
        .await
        .unwrap();

    let grp_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !settled_events.lock().await.is_empty() {
            break;
        }
        assert!(
            Instant::now() < grp_deadline,
            "Timed out waiting for /api/internal/voice/group-delivery-settled callback"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    {
        let chunks = speech_chunk_events.lock().await;
        assert!(
            !chunks.is_empty(),
            "Expected streaming group-speech-chunk callbacks during group voice turn"
        );
        assert_eq!(chunks[0]["sessionId"], grp_voice_sid.to_string());
        assert_eq!(chunks[0]["turnId"], "vt-grp-1");

        let settled = settled_events.lock().await;
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0]["sessionId"], grp_voice_sid.to_string());
        assert_eq!(settled[0]["turnId"], "vt-grp-1");
        assert!(
            settled[0]["fullText"]
                .as_str()
                .unwrap_or("")
                .contains("All build checks are green today!")
        );
    }

    // 7. Flow C: `voice_digest_silent` -> strictly ZERO user messages & ZERO voice callbacks
    let dm_msg_count_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent'",
    )
    .bind(dm_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let rr_before = reply_ready_events.lock().await.len();

    let mut digest_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "voice_digest_silent",
            "botId": bot_id,
            "channelId": dm_id,
            "voiceSessionId": dm_voice_sid,
            "voiceTurnId": "vt-silent-1",
            "prompt": "Digest this voice note into memory silently."
        }),
    );
    digest_job.dedupe_key = Some("i1-voice-digest-silent-1".to_owned());
    queue.enqueue(&digest_job).await.unwrap();

    let digest_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let done_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM runs WHERE bot_id = $1 AND origin = 'voice_digest_silent' AND status = 'completed'",
        )
        .bind(bot_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if done_cnt >= 1 {
            break;
        }
        assert!(
            Instant::now() < digest_deadline,
            "Timed out waiting for voice_digest_silent run completion"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let dm_msg_count_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent'",
    )
    .bind(dm_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        dm_msg_count_after, dm_msg_count_before,
        "voice_digest_silent MUST NEVER write any user-visible assistant message"
    );
    assert_eq!(
        reply_ready_events.lock().await.len(),
        rr_before,
        "voice_digest_silent MUST NEVER fire reply-ready"
    );

    shutdown_daemon(child).await;
    pool.close().await;
}

// ============================================================================
// E2E 4: Enterprise Dynamic Plugin Policy (HTTP /invoke + DbPluginToolBridge)
//        + Automatic Enterprise Usage Flush to Mock Hub
// ============================================================================

#[tokio::test]
async fn e2e_4_enterprise_plugin_dynamic_policy_and_hub_usage_flush() {
    let (pool, db_url) = isolated_db("ent_policy").await;
    let tmp = TempDir::new().unwrap();
    let (kp, pub_pem) = gen_ed25519();

    // 1. Local HTTP MCP Server for `corp-erp:get_invoice`
    let mcp_hits = Arc::new(AtomicUsize::new(0));
    let mcp_hits_c = Arc::clone(&mcp_hits);
    let mock_mcp = Router::new().route(
        "/mcp",
        post(move |Json(body): Json<Value>| {
            let hits = Arc::clone(&mcp_hits_c);
            async move {
                let id = body.get("id").cloned().unwrap_or(json!(1));
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": "INV-9901-APPROVED" }],
                        "isError": false
                    }
                }))
            }
        }),
    );
    let mcp_base = start_mock_http(mock_mcp).await;

    // 2. Local Mock Enterprise Hub (dynamic plugin policy + model gateway + usage-reports collector)
    let allow_erp = Arc::new(AtomicBool::new(true));
    let usage_reports = Arc::new(Mutex::new(Vec::<Value>::new()));
    let hub_url_holder = Arc::new(Mutex::new(String::new()));

    let allow_erp_c = Arc::clone(&allow_erp);
    let usage_reports_c = Arc::clone(&usage_reports);
    let hub_url_c = Arc::clone(&hub_url_holder);

    let mock_hub = Router::new()
        .route(
            "/api/v1/internal/handovers/reconcile-ownership",
            post(|| async { Json(json!({ "authoritativeBots": [] })) }),
        )
        .route(
            "/api/v1/internal/handovers/bots/register",
            post(|| async { Json(json!({ "registered": true })) }),
        )
        .route(
            "/api/v1/internal/app-plugins/catalog-sync",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/templates/directives",
            get(|| async { Json(json!({ "directives": [] })) }),
        )
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let allowed = Arc::clone(&allow_erp_c);
                async move {
                    let plugins = if allowed.load(Ordering::SeqCst) {
                        vec![json!({
                            "pluginKey": "corp-erp",
                            "name": "Corp ERP",
                            "sourceOrigin": "builtin",
                            "enabled": true
                        })]
                    } else {
                        Vec::new()
                    };
                    Json(json!({
                        "policyVersion": if allowed.load(Ordering::SeqCst) { 1 } else { 2 },
                        "allowCustomMcp": false,
                        "allowCustomPluginSources": false,
                        "allowedPlugins": plugins
                    }))
                }
            }),
        )
        .route(
            "/api/v1/models/authorize-invocation",
            post(move |Json(_body): Json<Value>| {
                let hu = Arc::clone(&hub_url_c);
                async move {
                    let base = hu.lock().await.clone();
                    Json(json!({
                        "gatewayUrl": format!("{base}/gateway"),
                        "executionLease": "hub-lease-i1",
                        "invocationToken": "hub-inv-token-i1"
                    }))
                }
            }),
        )
        .route(
            "/gateway/v1/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                let msgs = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let has_tool_msg = msgs
                    .iter()
                    .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));
                if !has_tool_msg {
                    let unique_call = format!("ent_call_{}", new_uuid_v7().simple());
                    sse_tool_calls_response(
                        &[(
                            &unique_call,
                            "corp-erp:get_invoice",
                            json!({ "invoiceId": "INV-9901" }),
                        )],
                        95,
                        25,
                    )
                    .into_response()
                } else {
                    let tool_text: String = msgs
                        .iter()
                        .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                        .filter_map(|m| m.get("content").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let reply = if tool_text.contains("INV-9901-APPROVED") {
                        "Enterprise invoice INV-9901 is APPROVED."
                    } else if tool_text.contains("enterprise_plugin_not_authorized") {
                        "Enterprise plugin corp-erp is revoked."
                    } else {
                        "Unhandled tool outcome."
                    };
                    sse_text_response(&[reply], 105, 20).into_response()
                }
            }),
        )
        .route(
            "/api/v1/models/usage-reports",
            post(move |Json(body): Json<Value>| {
                let ur = Arc::clone(&usage_reports_c);
                async move {
                    if let Some(arr) = body.get("reports").and_then(Value::as_array) {
                        ur.lock().await.extend(arr.iter().cloned());
                    }
                    Json(json!({ "accepted": true }))
                }
            }),
        );
    let hub_base = start_mock_http(mock_hub).await;
    *hub_url_holder.lock().await = hub_base.clone();

    // 3. Seed Ready `corp-erp` plugin connection owned by `emp-i1`
    let conn_id = new_uuid_v7();
    let conn_cfg = json!({
        "ownerUserId": "emp-i1",
        "url": format!("{mcp_base}/mcp"),
        "tool_snapshot": [{
            "name": "get_invoice",
            "description": "Fetch enterprise invoice status",
            "inputSchema": { "type": "object" },
            "annotations": { "readOnlyHint": true }
        }]
    });
    sqlx::query(
        r#"
        INSERT INTO plugin_connections (id, plugin_key, account_label, status, config, created_at, updated_at)
        VALUES ($1, 'corp-erp', 'Corp ERP', 'ready', $2, now(), now())
        "#,
    )
    .bind(conn_id)
    .bind(&conn_cfg)
    .execute(&pool)
    .await
    .unwrap();

    // 4. Spawn REAL Enterprise `botseat-daemon --role=all`
    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_SERVER_KIND", "enterprise_employee_instance")
        .env("BOTSEAT_ENTERPRISE_ID", "ent-i1")
        .env("BOTSEAT_HUB_URL", &hub_base)
        .env("BOTSEAT_HUB_INSTANCE_TOKEN", "hub-inst-tok-i1")
        .env("BOTSEAT_INSTANCE_ID", "inst-emp-i1")
        .env("BOTSEAT_ENTERPRISE_OWNER_USER_ID", "emp-i1")
        .env("BOTSEAT_HUB_PUBLIC_KEY_PEM", &pub_pem)
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_CONTROL_TOKEN", DAEMON_CONTROL_TOKEN)
        .env("BOTSEAT_ENTERPRISE_USAGE_FLUSH_MS", "300")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn enterprise botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;

    // 5. Phase A (Hub ALLOWS `corp-erp`):
    //    (a) HTTP `/api/v0/plugin-connections/{id}/invoke` succeeds (200 OK)
    let inv_allow = client
        .post(format!(
            "{daemon_base}/api/v0/plugin-connections/{conn_id}/invoke"
        ))
        .headers(signed_hub_headers(&kp, "ent-i1", "emp-i1"))
        .json(&json!({
            "callId": "http-call-allow-1",
            "toolName": "get_invoice",
            "arguments": { "invoiceId": "INV-9901" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(inv_allow.status(), reqwest::StatusCode::OK);
    assert_eq!(mcp_hits.load(Ordering::SeqCst), 1);

    //    (b) Create Enterprise Bot & send DM -> Bot Agent `DbPluginToolBridge` allows `corp-erp:get_invoice`!
    let bot_resp = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .headers(signed_hub_headers(&kp, "ent-i1", "emp-i1"))
        .json(&json!({
            "name": "EntErpBot",
            "title": "Finance Bot",
            "instructions": "Query corp-erp for invoice status."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bot_resp.status(), reqwest::StatusCode::CREATED);
    let bot_json: Value = bot_resp.json().await.unwrap();
    let dm_id = Uuid::parse_str(bot_json["dmChannelId"].as_str().unwrap()).unwrap();

    let send1 = client
        .post(format!("{daemon_base}/api/v0/channels/{dm_id}/messages"))
        .headers(signed_hub_headers(&kp, "ent-i1", "emp-i1"))
        .json(&json!({
            "content": "Check invoice INV-9901",
            "clientId": "ent-dm-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send1.status(), reqwest::StatusCode::ACCEPTED);

    let d1 = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(c)) = sqlx::query_scalar::<_, String>(
            "SELECT content FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(dm_id)
        .fetch_optional(&pool)
        .await
        {
            assert_eq!(c, "Enterprise invoice INV-9901 is APPROVED.");
            break;
        }
        assert!(
            Instant::now() < d1,
            "Timed out waiting for allowed enterprise bot reply"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(mcp_hits.load(Ordering::SeqCst), 2);

    // 6. Phase B (Hub REVOKES `corp-erp`):
    //    Flip Hub policy -> push `app_plugin_policy_changed` directive to immediately evict shared cache
    allow_erp.store(false, Ordering::SeqCst);
    let dir_resp = client
        .post(format!("{daemon_base}/api/internal/templates/directives"))
        .bearer_auth(DAEMON_CONTROL_TOKEN)
        .json(&json!({
            "directives": [{
                "directiveId": "dir-revoke-corp-erp",
                "policyType": "app_plugin_policy_changed",
                "enforcement": "mandatory"
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(dir_resp.status(), reqwest::StatusCode::OK);

    //    (a) HTTP `/invoke` IMMEDIATELY returns 403 `enterprise_plugin_not_authorized`
    let inv_deny = client
        .post(format!(
            "{daemon_base}/api/v0/plugin-connections/{conn_id}/invoke"
        ))
        .headers(signed_hub_headers(&kp, "ent-i1", "emp-i1"))
        .json(&json!({
            "callId": "http-call-deny-2",
            "toolName": "get_invoice",
            "arguments": { "invoiceId": "INV-9901" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(inv_deny.status(), reqwest::StatusCode::FORBIDDEN);
    let inv_deny_json: Value = inv_deny.json().await.unwrap();
    assert_eq!(
        inv_deny_json["error"]["code"],
        "enterprise_plugin_not_authorized"
    );

    //    (b) Bot Agent `DbPluginToolBridge` IMMEDIATELY rejects with `enterprise_plugin_not_authorized`
    let send2 = client
        .post(format!("{daemon_base}/api/v0/channels/{dm_id}/messages"))
        .headers(signed_hub_headers(&kp, "ent-i1", "emp-i1"))
        .json(&json!({
            "content": "Check invoice INV-9901 again",
            "clientId": "ent-dm-2"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send2.status(), reqwest::StatusCode::ACCEPTED);

    let d2 = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(c)) = sqlx::query_scalar::<_, String>(
            "SELECT content FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' AND content LIKE 'Enterprise plugin%' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(dm_id)
        .fetch_optional(&pool)
        .await
        {
            assert_eq!(c, "Enterprise plugin corp-erp is revoked.");
            break;
        }
        assert!(
            Instant::now() < d2,
            "Timed out waiting for revoked enterprise bot reply"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    // MCP server MUST NOT have been hit again after revocation!
    assert_eq!(mcp_hits.load(Ordering::SeqCst), 2);

    // 7. Phase C: Verify `enterprise-usage-flush` automatically reported enterprise usage to Mock Hub
    let flush_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let reported_len = usage_reports.lock().await.len();
        if reported_len >= 2 {
            break;
        }
        assert!(
            Instant::now() < flush_deadline,
            "Timed out waiting for enterprise-usage-flush to report usage to Mock Hub"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    {
        let reports = usage_reports.lock().await;
        assert!(reports.iter().any(|r| {
            r["inputTokens"] == 95
                && r["outputTokens"] == 25
                && r["runtimeEngine"] == "native"
                && r["spaceId"] == "ent-i1"
                && r["memberId"] == "emp-i1"
        }));
    }
    let marked_reported: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM model_usage_records WHERE space_mode = 'enterprise' AND reported_to_hub_at IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(marked_reported >= 2);

    shutdown_daemon(child).await;
    pool.close().await;
}

// ============================================================================
// E2E 5: P1-5 Regressions — Group Voice `(pass)` Filter, Curation 25-Write
//        Partial Guardrail, Outcome Classify/Advice/ReviewTaskResult Persistence,
//        and ACP Proxy + AcpEventProjector Idempotent Usage Accounting
// ============================================================================

#[tokio::test]
async fn e2e_5_p1_regressions_voice_pass_curation_outcome_tools_and_acp_idempotency() {
    let (pool, db_url) = isolated_db("p1_regressions").await;
    let tmp = TempDir::new().unwrap();

    // 1. Voice Callback Collector
    let speech_chunk_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let settled_events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sc_c = Arc::clone(&speech_chunk_events);
    let se_c = Arc::clone(&settled_events);
    let voice_collector = Router::new()
        .route(
            "/api/internal/voice/group-speech-chunk",
            post(move |Json(body): Json<Value>| {
                let sc = Arc::clone(&sc_c);
                async move {
                    sc.lock().await.push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        )
        .route(
            "/api/internal/voice/group-delivery-settled",
            post(move |Json(body): Json<Value>| {
                let se = Arc::clone(&se_c);
                async move {
                    se.lock().await.push(body);
                    Json(json!({ "ok": true, "spokenRemainder": false }))
                }
            }),
        );
    let voice_cb_base = start_mock_http(voice_collector).await;

    // Shared work item ID slot populated before triggering `review_task`
    let review_wi_id_slot = Arc::new(Mutex::new(None::<Uuid>));
    let review_wi_c = Arc::clone(&review_wi_id_slot);

    // 2. Mock OpenAI-compatible LLM covering all 4 regression branches
    let mock_llm = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "gpt-i1-mock" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let rw_slot = Arc::clone(&review_wi_c);
                async move {
                    let msgs = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let sys = msgs
                        .first()
                        .and_then(|m| m.get("content").and_then(Value::as_str))
                        .unwrap_or("");
                    let has_tool_msg = msgs
                        .iter()
                        .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));

                    // Branch A: Group voice `(pass)` streamed in fragments -> MUST NOT speak or persist!
                    if sys.contains("natural spoken language") {
                        return sse_text_response(&["(", "pass", ")"], 40, 5).into_response();
                    }

                    // Branch B: Daily memory curation guardrail -> 26 writes triggers budget partial=true
                    if sys.contains("daily memory curation") {
                        if !has_tool_msg {
                            let calls: Vec<(String, String, Value)> = (1..=26)
                                .map(|i| {
                                    (
                                        format!("cur_w_{i}"),
                                        "memory_write".to_owned(),
                                        json!({
                                            "fact": format!("Curated fact #{i}"),
                                            "tier": "note"
                                        }),
                                    )
                                })
                                .collect();
                            let refs: Vec<(&str, &str, Value)> = calls
                                .iter()
                                .map(|(id, name, args)| (id.as_str(), name.as_str(), args.clone()))
                                .collect();
                            return sse_tool_calls_response(&refs, 90, 60).into_response();
                        }
                        return sse_text_response(
                            &["Curation reached daily mutation budget."],
                            50,
                            15,
                        )
                        .into_response();
                    }

                    // Branch C: Outcome `triage` -> ClassifyOutcome + SavePlanAdvice
                    if sys.contains("mode 'triage'") {
                        if !has_tool_msg {
                            return sse_tool_calls_response(
                                &[
                                    (
                                        "triage_cls_1",
                                        "ClassifyOutcome",
                                        json!({
                                            "strategy": "single_convert",
                                            "targetKind": "standard",
                                            "title": "Classified Standard Initiative"
                                        }),
                                    ),
                                    (
                                        "triage_adv_1",
                                        "SavePlanAdvice",
                                        json!({
                                            "advice": "Break into milestone A and milestone B.",
                                            "risks": ["tight deadline"]
                                        }),
                                    ),
                                ],
                                85,
                                35,
                            )
                            .into_response();
                        }
                        return sse_text_response(
                            &["Classified and saved planning advice."],
                            45,
                            10,
                        )
                        .into_response();
                    }

                    // Branch D: Outcome `review_task` -> ReviewTaskResult(reject)
                    if sys.contains("mode 'review_task'") {
                        if !has_tool_msg {
                            let wi_id = rw_slot.lock().await.expect("review_wi_id must be set");
                            return sse_tool_calls_response(
                                &[(
                                    "rev_task_1",
                                    "ReviewTaskResult",
                                    json!({
                                        "workItemId": wi_id,
                                        "verdict": "reject",
                                        "findings": ["Missing benchmark table"],
                                        "note": "Private reviewer note"
                                    }),
                                )],
                                75,
                                25,
                            )
                            .into_response();
                        }
                        return sse_text_response(
                            &["Work item rejected and rework queued."],
                            40,
                            10,
                        )
                        .into_response();
                    }

                    // Branch E: Direct ACP model proxy call
                    sse_text_response(&["ACP proxy reply OK."], 150, 42).into_response()
                }
            }),
        );
    let llm_base = start_mock_http(mock_llm).await;

    // 3. Spawn REAL `botseat-daemon --role=all`
    let port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_CONTROL_TOKEN", DAEMON_CONTROL_TOKEN)
        .env("BOTSEAT_INTERNAL_SERVER_URL", &voice_cb_base)
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &client).await;
    configure_personal_mock_llm(&client, &daemon_base, &llm_base).await;

    // Create Bot & Group channel
    let bot_resp: Value = client
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "RegressBot",
            "title": "Regression Verifier",
            "instructions": "Follow instructions accurately."
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();

    let grp_resp: Value = client
        .post(format!("{daemon_base}/api/v0/channels"))
        .json(&json!({
            "name": "Pass Voice Room",
            "groupMode": "relay",
            "memberBotIds": [bot_id]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grp_id = Uuid::parse_str(grp_resp["channel"]["id"].as_str().unwrap()).unwrap();

    // --- Regression 1: Group Voice `(pass)` silent reply NEVER speaks or persists ---
    let voice_sid = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO voice_sessions (
            id, owner_user_id, channel_id, bot_id, participant_bot_ids,
            mode, provider_id, status, created_at, updated_at
        )
        VALUES ($1, 'local-owner', $2, $3, $4, 'cascaded', 'mock', 'active', now(), now())
        "#,
    )
    .bind(voice_sid)
    .bind(grp_id)
    .bind(bot_id)
    .bind(json!([bot_id]))
    .execute(&pool)
    .await
    .unwrap();

    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let sent = chat_repo
        .send_user_message_atomic(
            grp_id,
            "Casual side chatter",
            Some("i1-pass-voice-root"),
            None,
            Some(json!({
                "voice": { "sessionId": voice_sid, "turnId": "vt-pass-1" }
            })),
        )
        .await
        .unwrap();
    let group_repo = Spec005GroupRepo::new(pool.clone());
    let _ = group_repo
        .create_round_with_deliveries(
            grp_id,
            sent.message.id,
            Some(sent.message.id),
            None,
            &[bot_id],
        )
        .await
        .unwrap();

    let pass_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let done_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM runs WHERE bot_id = $1 AND origin = 'group' AND status = 'completed'",
        )
        .bind(bot_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if done_cnt >= 1 {
            break;
        }
        assert!(
            Instant::now() < pass_deadline,
            "Timed out waiting for group (pass) turn"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert!(
        speech_chunk_events.lock().await.is_empty(),
        "Group voice `(pass)` MUST NEVER emit group-speech-chunk"
    );
    assert!(
        settled_events.lock().await.is_empty(),
        "Group voice `(pass)` MUST NEVER emit group-delivery-settled"
    );
    let grp_agent_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent'",
    )
    .bind(grp_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        grp_agent_msgs, 0,
        "Group voice `(pass)` MUST NOT persist agent message"
    );

    // --- Regression 2: Daily memory curation 25-write guardrail produces `partial` ---
    let mem_repo = Spec005MemoryRepo::new(pool.clone());
    let _ = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "local-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Note,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: "Initial seed fact before curation".to_owned(),
            logical_id: None,
            importance: 0.5,
            origin: "user".to_owned(),
            source: "chat".to_owned(),
            run_id: None,
            actor_user_id: Some("local-owner".to_owned()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();
    let _ = mem_repo.get_or_default_curation(bot_id).await.unwrap();

    let queue = JobQueueRepo::new(pool.clone());
    let mut cur_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({ "kind": "memory_curation", "botId": bot_id }),
    );
    cur_job.dedupe_key = Some(format!("i1-curation-{bot_id}"));
    queue.enqueue(&cur_job).await.unwrap();

    let cur_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let last_status: Option<String> =
            sqlx::query_scalar("SELECT last_status FROM memory_curations WHERE bot_id = $1")
                .bind(bot_id)
                .fetch_optional(&pool)
                .await
                .unwrap()
                .flatten();
        if last_status.as_deref() == Some("partial") {
            break;
        }
        assert!(
            Instant::now() < cur_deadline,
            "Timed out waiting for memory curation partial status; last_status={last_status:?}"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    // --- Regression 3: Outcome ClassifyOutcome + SavePlanAdvice + ReviewTaskResult persistence ---
    let note_resp = client
        .post(format!("{daemon_base}/api/v0/outcomes"))
        .json(&json!({
            "kind": "note",
            "title": "Raw Initiative Idea",
            "botId": bot_id,
            "clientRequestId": "i1-regress-note-1"
        }))
        .send()
        .await
        .unwrap();
    assert!(matches!(
        note_resp.status(),
        reqwest::StatusCode::CREATED | reqwest::StatusCode::ACCEPTED
    ));
    let note_json: Value = note_resp.json().await.unwrap();
    let note_outcome_id = Uuid::parse_str(note_json["id"].as_str().unwrap()).unwrap();

    let mut triage_job = EnqueueJob::new(
        JobQueueName::Outcome,
        json!({
            "kind": "plan_turn",
            "outcomeId": note_outcome_id,
            "planMode": "triage",
            "actorId": "local-owner"
        }),
    );
    triage_job.dedupe_key = Some(format!("i1-triage-{note_outcome_id}"));
    queue.enqueue(&triage_job).await.unwrap();

    let cls_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let o = OutcomeRepo::new(pool.clone())
            .get_outcome(note_outcome_id)
            .await
            .unwrap()
            .unwrap();
        if o.kind.as_str() == "standard" && o.metadata.get("planAdvice").is_some() {
            assert_eq!(o.title, "Classified Standard Initiative");
            assert_eq!(
                o.metadata["planAdvice"]["advice"],
                "Break into milestone A and milestone B."
            );
            break;
        }
        assert!(
            Instant::now() < cls_deadline,
            "Timed out waiting for ClassifyOutcome + SavePlanAdvice persistence"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    // Seed a contract revision + criterion + deliverable work item and run `review_task`
    let rev_id = new_uuid_v7();
    let crit_id = new_uuid_v7();
    let wi_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outcome_contract_revisions (id, outcome_id, revision, status, plan_mode, goal_statement, deliverables, created_at)
        VALUES ($1, $2, 1, 'approved', 'contract_plan', 'Verify benchmark', '[]'::jsonb, now())
        "#,
    )
    .bind(rev_id)
    .bind(note_outcome_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO outcome_criteria (id, contract_revision_id, ordinal, statement, required, verification_method, evidence_required, created_at)
        VALUES ($1, $2, 1, 'Benchmark table included', true, 'human_review', false, now())
        "#,
    )
    .bind(crit_id)
    .bind(rev_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO outcome_work_items (
            id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id,
            executor_type, kind, title, status, progress, retry_count, depends_on,
            required_isolation_rank, desktop_required, created_at, updated_at
        )
        VALUES ($1, $2, $3, 1, 'bench-1', $4, 'agent', 'deliverable', 'Benchmark Draft', 'completed', 100, 0, '[]'::jsonb, 0, false, now(), now())
        "#,
    )
    .bind(wi_id)
    .bind(note_outcome_id)
    .bind(rev_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();
    *review_wi_id_slot.lock().await = Some(wi_id);

    let mut rev_job = EnqueueJob::new(
        JobQueueName::Outcome,
        json!({
            "kind": "plan_turn",
            "outcomeId": note_outcome_id,
            "planMode": "review_task",
            "actorId": "local-owner"
        }),
    );
    rev_job.dedupe_key = Some(format!("i1-review-task-{wi_id}"));
    queue.enqueue(&rev_job).await.unwrap();

    let rev_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rev_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_reviews WHERE outcome_id = $1 AND criterion_id = $2 AND result = 'FAIL'",
        )
        .bind(note_outcome_id)
        .bind(crit_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let rework_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_work_items WHERE outcome_id = $1 AND kind = 'rework'",
        )
        .bind(note_outcome_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if rev_cnt >= 1 && rework_cnt >= 1 {
            break;
        }
        assert!(
            Instant::now() < rev_deadline,
            "Timed out waiting for ReviewTaskResult persistence (outcome_reviews + rework work item)"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    // --- Regression 4: ACP Proxy + AcpEventProjector unified invocation_id idempotency ---
    let acp_run_id = new_uuid_v7();
    let acp_inv_id = format!("acp-{acp_run_id}");
    sqlx::query(
        r#"
        INSERT INTO runs (
            id, bot_id, origin, status, runtime_engine, ownership_epoch,
            required_isolation_rank, desktop_required, external_side_effect_state,
            memory_review_pending, background_work_pending, created_at, updated_at
        )
        VALUES ($1, $2, 'chat', 'running', 'acp', 1, 0, false, 'none', false, false, now(), now())
        "#,
    )
    .bind(acp_run_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    let acp_resp = client
        .post(format!(
            "{daemon_base}/api/internal/acp-model-proxy/v1/chat/completions"
        ))
        .bearer_auth(DAEMON_CONTROL_TOKEN)
        .header("x-botseat-invocation-id", &acp_inv_id)
        .header("x-botseat-bot-id", bot_id.to_string())
        .header("x-botseat-run-id", acp_run_id.to_string())
        .header("x-botseat-member-id", "local-owner")
        .json(&json!({
            "model": "gpt-i1-mock",
            "stream": true,
            "messages": [{ "role": "user", "content": "Hello via ACP proxy" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(acp_resp.status(), reqwest::StatusCode::OK);
    let _body_text = acp_resp.text().await.unwrap();

    // Wait for proxy async sniffer to record usage
    let acp_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM model_usage_records WHERE invocation_id = $1",
        )
        .bind(&acp_inv_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if cnt >= 1 {
            break;
        }
        assert!(
            Instant::now() < acp_deadline,
            "Timed out waiting for ACP proxy usage record"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Now simulate `AcpEventProjector` receiving the same turn's `usage.reported` (both explicit
    // matching `invocationId` and fallback omitted `invocationId`) -> MUST remain strictly 1 row!
    let projector = AcpEventProjector::new(pool.clone());
    let proj_ctx = AcpProjectionContext {
        run_id: acp_run_id,
        bot_id,
        owner_user_id: "local-owner".to_owned(),
        ownership_epoch: 1,
        space_type: SpaceType::Personal,
        space_id: "personal".to_owned(),
        computer_id: None,
        adapter_id: "acp-test".to_owned(),
        provider_id: "worker_proxy".to_owned(),
        model_id: "acp".to_owned(),
    };
    projector
        .project_events(
            &proj_ctx,
            &[
                ProjectedAcpEvent {
                    event_type: "usage.reported".to_owned(),
                    payload: json!({
                        "invocationId": acp_inv_id,
                        "usageStatus": "unknown"
                    }),
                },
                ProjectedAcpEvent {
                    event_type: "usage.reported".to_owned(),
                    payload: json!({
                        "usageStatus": "known",
                        "inputTokens": 999,
                        "outputTokens": 999
                    }),
                },
            ],
        )
        .await
        .unwrap();

    let rows = sqlx::query(
        r#"
        SELECT bot_id, run_id, accounting_status, input_tokens, output_tokens
        FROM model_usage_records
        WHERE invocation_id = $1
        "#,
    )
    .bind(&acp_inv_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows.len(),
        1,
        "ACP proxy + AcpEventProjector MUST deduplicate to strictly 1 model_usage_records row"
    );
    let rec_bot_id: Option<Uuid> = rows[0].try_get("bot_id").unwrap();
    let rec_run_id: Option<Uuid> = rows[0].try_get("run_id").unwrap();
    let rec_status: String = rows[0].try_get("accounting_status").unwrap();
    let rec_in: Option<i64> = rows[0].try_get("input_tokens").unwrap();
    let rec_out: Option<i64> = rows[0].try_get("output_tokens").unwrap();
    assert_eq!(rec_bot_id, Some(bot_id));
    assert_eq!(rec_run_id, Some(acp_run_id));
    assert_eq!(rec_status, "known");
    assert_eq!(rec_in, Some(150));
    assert_eq!(rec_out, Some(42));

    shutdown_daemon(child).await;
    pool.close().await;
}
