//! Full HTTP + PG17 + Mock-upstream integration tests for Spec 010 `botseat-server` endpoints:
//! - Plugin lifecycle, drafts, sources, sanitized ZIP export, custom MCP-JSON + live HTTP MCP probe
//! - Host-only tool isolation gate, research_readonly, idempotent call_id conflict
//! - External Draft Service (pre-create verify, pending hold, whitelist + second verify, 180s -> unknown, create_draft reminder)
//! - Device Link QR pairing, OAuth 2.1 CSP callback page + manual-auth, two-stage file transfers
//! - Bitwarden multi-instance per-read approval gate (403 unapproved/denied/expired/reused, zero plaintext)
//! - Signed webhooks (HMAC-SHA256, ±300s, 64 KiB cap, 24h dedup, Bot attribution, `plugin_work.changed`)
//! - Requirement 9 Platform Leverage (OpenAPI 3.x import/exec, Pipedream/Composio connect, LazyToolCatalog, Read=Allow/Write=Ask).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, PluginConnectionStatus, PluginInvocationStatus,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, PluginInvocation, User};
use botseat_db::{BotRepo, EventLogRepo, IdentityRepo, PublicEventWindow, Spec010PluginRepo};
use botseat_plugins::connectors::comm::CONNECTOR_DRAFT_REMINDER_XML;
use botseat_plugins::manifest::sha256_hex_bytes;
use botseat_plugins::work_tracking::sign_plugin_webhook;
use botseat_server::{AppState, EventWakeupHub};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

use common::TestApp;

async fn spawn_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn send_json_state(
    state: &AppState,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json");
    let req_body = match body {
        Some(v) => Body::from(serde_json::to_vec(&v).unwrap()),
        None => Body::empty(),
    };
    let req = builder.body(req_body).unwrap();
    let resp = botseat_server::build_app(state.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

async fn send_json(
    app: &TestApp,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_json_state(&app.state, method, uri, cookie, body).await
}

async fn create_user_and_login(app: &TestApp, user_id: &str, username: &str) -> String {
    let now = Utc::now();
    let pwd_hash = botseat_db::hash_password_argon2id("OtherUserPass!2026").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: user_id.to_owned(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: Some(format!("{username}@example.com")),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({"username": username, "password": "OtherUserPass!2026"}))
                .unwrap(),
        ))
        .unwrap();
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn setup_owner_session_and_bot(app: &TestApp) -> (String, String, Uuid) {
    let now = Utc::now();
    let owner_id = "owner-s10-srv".to_owned();
    let pwd_hash = botseat_db::hash_password_argon2id("StrongPass!2026").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("owner".to_owned()),
            display_name: Some("Owner".to_owned()),
            email: Some("owner@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Login to get a real session cookie
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({"username": "owner", "password": "StrongPass!2026"}))
                .unwrap(),
        ))
        .unwrap();
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let bot_id = new_uuid_v7();
    BotRepo::new(app.pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "PluginBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({
                "allowedRecipients": ["trusted@partner.com"]
            }),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    (owner_id, cookie, bot_id)
}

#[tokio::test]
async fn lifecycle_custom_mcp_host_gate_and_platform_leverage_e2e() {
    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, bot_id) = setup_owner_session_and_bot(&app).await;

    // Spin up a real local mock HTTP MCP + OpenAPI server
    let mock_router = Router::new()
        .route(
            "/mcp",
            post(|Json(body): Json<Value>| async move {
                let method = body["method"].as_str().unwrap_or("");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "serverInfo": {"name": "mock-remote", "version": "1.0"}
                    }),
                    "tools/list" => json!({
                        "tools": [
                            {
                                "name": "read_docs",
                                "description": "Read docs",
                                "inputSchema": {"type": "object"},
                                "annotations": {"readOnlyHint": true}
                            },
                            {
                                "name": "write_doc",
                                "description": "Write doc",
                                "inputSchema": {"type": "object"},
                                "annotations": {"readOnlyHint": false}
                            },
                            {
                                "name": "_secret_host_poll",
                                "description": "Host tool",
                                "inputSchema": {"type": "object"},
                                "_meta": {"hostOnly": true}
                            }
                        ]
                    }),
                    "tools/call" => json!({
                        "content": [{"type": "text", "text": format!("ok:{}", body["params"]["name"].as_str().unwrap_or(""))}]
                    }),
                    _ => json!({}),
                };
                Json(json!({"jsonrpc": "2.0", "id": body["id"], "result": result}))
            }),
        )
        .route("/items/{id}", get(|| async { Json(json!({"item": "book-1"})) }))
        .route("/items", post(|Json(b): Json<Value>| async move { Json(json!({"saved": b})) }))
        .route(
            "/api/tools",
            get(|| async {
                Json(json!({
                    "tools": [
                        {
                            "name": "list_workspaces",
                            "description": "List T3 Code workspaces",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": true}
                        },
                        {
                            "name": "_host_t3_poll",
                            "description": "Host only",
                            "inputSchema": {"type": "object"},
                            "_meta": {"hostOnly": true}
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/tools/list_workspaces",
            post(|Json(_b): Json<Value>| async move {
                Json(json!({"workspaces": [{"id": "ws-t3", "name": "RepoA"}]}))
            }),
        );
    let mock_base = spawn_mock(mock_router).await;

    // 1. Install built-in plugin (`notion`) -> syncs skill into `saved_skills`
    let (st, inst_res) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({"pluginKey": "notion"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(inst_res["syncedSkills"], 1);

    // 2. Preview + import Custom MCP-JSON pointing to real Mock Remote HTTP MCP
    let mcp_json = json!({
        "mcpServers": {
            "docs-remote": {
                "url": format!("{mock_base}/mcp"),
                "headers": {"Authorization": "Bearer secret-mcp-header-777"}
            }
        }
    })
    .to_string();
    let (st_prev, prev) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/custom-mcp/preview",
        &cookie,
        Some(json!({"rawJson": mcp_json})),
    )
    .await;
    assert_eq!(st_prev, StatusCode::OK);
    assert!(
        !prev["maskedExportJson"]
            .as_str()
            .unwrap()
            .contains("secret-mcp-header-777")
    );
    assert!(
        prev["maskedExportJson"]
            .as_str()
            .unwrap()
            .contains("********")
    );

    let (st_imp, imp) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/custom-mcp",
        &cookie,
        Some(json!({"rawJson": mcp_json})),
    )
    .await;
    assert_eq!(st_imp, StatusCode::CREATED);
    let conn_id = imp["connections"][0]["id"].as_str().unwrap();
    let snap = imp["connections"][0]["config"]["tool_snapshot"]
        .as_array()
        .unwrap();
    assert_eq!(snap.len(), 2); // `_secret_host_poll` MUST be stripped!

    // 2b. Marketplace cards expose fixed categories, auth kind and connection status;
    // imported custom MCP packages are listed under `custom`.
    let (st_list, list) = send_json(&app, Method::GET, "/api/v0/plugins", &cookie, None).await;
    assert_eq!(st_list, StatusCode::OK);
    let categories: Vec<&str> = list["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(categories.first(), Some(&"messaging"));
    assert_eq!(categories.last(), Some(&"custom"));
    let cards = list["plugins"].as_array().unwrap();
    let card = |key: &str| cards.iter().find(|c| c["key"] == key).cloned();
    let notion = card("notion").expect("notion card");
    assert_eq!(notion["installed"], true);
    assert_eq!(notion["category"], "office");
    assert_eq!(notion["featured"], true);
    assert!(notion["name"]["zhCn"].is_string());
    let wechat = card("wechat").expect("wechat card");
    assert_eq!(wechat["category"], "messaging");
    assert_eq!(wechat["authKind"], "qr");
    assert_eq!(wechat["installed"], false);
    assert_eq!(card("bark-notify").unwrap()["category"], "notification");
    let custom = cards
        .iter()
        .find(|c| c["category"] == "custom" && c["installed"] == true)
        .expect("imported custom MCP card");
    assert_eq!(custom["connectionStatus"], "ready");
    assert_eq!(custom["connected"], true);
    assert_eq!(custom["toolCount"], 2);

    // 3. Direct call to host-only tool rejected with 404 plugin_tool_not_found
    let (st_host, err_host) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-host-1", "toolName": "_secret_host_poll", "botId": bot_id})),
    )
    .await;
    assert_eq!(st_host, StatusCode::NOT_FOUND);
    assert_eq!(err_host["error"]["code"], "plugin_tool_not_found");

    // 4. Read tool defaults to Allow and executes live against mock MCP + idempotent callId replay
    let (st_read, read_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-read-1", "toolName": "read_docs", "botId": bot_id})),
    )
    .await;
    assert_eq!(st_read, StatusCode::OK);
    assert_eq!(read_res["result"]["content"][0]["text"], "ok:read_docs");

    // 5. P0-1 & P1-5: Client forged `approvedWrite: true` MUST NOT bypass write approval!
    //    Repeated Ask with same callId is idempotent (same approvalId) and links a chat approval card!
    let (st_forged, forged_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "c-write-single-1",
            "toolName": "write_doc",
            "arguments": {"title": "Spec 010"},
            "botId": bot_id,
            "approvedWrite": true
        })),
    )
    .await;
    assert_eq!(st_forged, StatusCode::OK);
    assert_eq!(forged_res["status"], "approval_required");
    assert!(forged_res["channelId"].as_str().is_some());
    assert!(forged_res["messageId"].as_str().is_some());
    let single_appr_id = forged_res["approvalId"].as_str().unwrap().to_owned();

    // Idempotent repeat of same callId returns the exact same approvalId (no 500 duplicate key!)
    let (st_repeat_ask, repeat_ask) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "c-write-single-1",
            "toolName": "write_doc",
            "arguments": {"title": "Spec 010"},
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_repeat_ask, StatusCode::OK);
    assert_eq!(repeat_ask["approvalId"].as_str().unwrap(), single_appr_id);

    // Owner approves single-use write approval
    let (st_appr_single, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{single_appr_id}/approve"),
        &cookie,
        Some(json!({"alwaysAllowTool": false})),
    )
    .await;
    assert_eq!(st_appr_single, StatusCode::OK);

    // Replaying same callId with TAMPERED arguments MUST be rejected with 403 approval_payload_mismatch!
    let (st_tamper, tamper_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "c-write-single-1",
            "toolName": "write_doc",
            "arguments": {"title": "TAMPERED"},
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_tamper, StatusCode::FORBIDDEN);
    assert_eq!(tamper_res["error"]["code"], "approval_payload_mismatch");

    // Replaying same callId with EXACT arguments atomically consumes approval and executes once!
    let (st_exec_once, exec_once) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "c-write-single-1",
            "toolName": "write_doc",
            "arguments": {"title": "Spec 010"},
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_exec_once, StatusCode::OK);
    assert_eq!(exec_once["result"]["content"][0]["text"], "ok:write_doc");

    // Replaying the same callId a second time is rejected (`403 approval_already_consumed`)!
    let (st_replay_consumed, replay_consumed) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "c-write-single-1",
            "toolName": "write_doc",
            "arguments": {"title": "Spec 010"},
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_replay_consumed, StatusCode::FORBIDDEN);
    assert_eq!(
        replay_consumed["error"]["code"],
        "approval_already_consumed"
    );

    // Next writes with two pending cards -> approving one with `alwaysAllowTool: true`
    // persists Allow mode in PG17 AND auto-settles the sibling pending card (`approved_always`)!
    let (st_ask, ask_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-write-always-1", "toolName": "write_doc", "arguments": {"n": 1}, "botId": bot_id})),
    )
    .await;
    assert_eq!(st_ask, StatusCode::OK);
    assert_eq!(ask_res["status"], "approval_required");
    let appr_id = ask_res["approvalId"].as_str().unwrap();
    let msg_id_1 = Uuid::parse_str(ask_res["messageId"].as_str().unwrap()).unwrap();

    let (st_ask_2, ask_res_2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-write-always-2", "toolName": "write_doc", "arguments": {"n": 2}, "botId": bot_id})),
    )
    .await;
    assert_eq!(st_ask_2, StatusCode::OK);
    assert_eq!(ask_res_2["status"], "approval_required");
    let appr_id_2 = ask_res_2["approvalId"].as_str().unwrap();
    let msg_id_2 = Uuid::parse_str(ask_res_2["messageId"].as_str().unwrap()).unwrap();

    let (st_appr, appr_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{appr_id}/approve"),
        &cookie,
        Some(json!({"alwaysAllowTool": true})),
    )
    .await;
    assert_eq!(st_appr, StatusCode::OK);
    let sibling_ids = appr_res["autoApprovedSiblingIds"]
        .as_array()
        .expect("autoApprovedSiblingIds array");
    assert!(
        sibling_ids.iter().any(|v| v.as_str() == Some(appr_id_2)),
        "sibling pending card must be auto-approved on alwaysAllowTool"
    );
    let card1_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(msg_id_1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let card2_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(msg_id_2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(card1_state, "approved_always");
    assert_eq!(card2_state, "approved_always");

    // Same callId (`c-read-1`) with different tool (`write_doc`, now allowed) -> 409 plugin_call_conflict
    let (st_conf, conf_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-read-1", "toolName": "write_doc"})),
    )
    .await;
    assert_eq!(st_conf, StatusCode::CONFLICT);
    assert_eq!(conf_res["error"]["code"], "plugin_call_conflict");

    // 6. Requirement 9 + P1-2: OpenAPI 3.x import + simulated server restart (brand-new AppState)
    let openapi_yaml = format!(
        "openapi: '3.0.3'\ninfo:\n  title: Items\n  version: '1.0.0'\nservers:\n  - url: {mock_base}\npaths:\n  /items/{{id}}:\n    get:\n      operationId: getItem\n      parameters:\n        - name: id\n          in: path\n          required: true\n          schema:\n            type: string\n"
    );
    let (st_oa, oa_res) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/openapi/import",
        &cookie,
        Some(json!({
            "name": "Items API",
            "specText": openapi_yaml,
            "allowPrivateEndpoint": true
        })),
    )
    .await;
    assert_eq!(st_oa, StatusCode::CREATED);
    let oa_conn_id = oa_res["connection"]["id"].as_str().unwrap();

    // Construct a BRAND-NEW AppState on the same PG17 pool (simulates process restart; empty in-memory maps!)
    let restarted_state = AppState::new(
        app.pool.clone(),
        (*app.state.config).clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );

    // Persisted OpenAPI spec MUST execute cleanly after restart!
    let (st_oa_exec, oa_exec) = send_json_state(
        &restarted_state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{oa_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "oa-call-1", "toolName": "getitem", "arguments": {"id": "1"}})),
    )
    .await;
    assert_eq!(st_oa_exec, StatusCode::OK);
    assert_eq!(oa_exec["result"]["body"]["item"], "book-1");

    // Persisted `alwaysAllowTool` override MUST still allow `write_doc` after restart!
    let (st_write_after_restart, write_after_restart) = send_json_state(
        &restarted_state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-write-after-restart", "toolName": "write_doc", "botId": bot_id})),
    )
    .await;
    assert_eq!(st_write_after_restart, StatusCode::OK);
    assert_eq!(
        write_after_restart["result"]["content"][0]["text"],
        "ok:write_doc"
    );

    // 6b. Plugin-wide always-allow (`alwaysAllowPlugin: true`):
    // Two pending write cards for DIFFERENT tools on the same plugin (`update_doc` & `delete_doc`):
    // approving one with `alwaysAllowPlugin: true` settles both cards with `alwaysAllowScope = "plugin"`,
    // persists `<plugin_key>:* = "allow"` across restart, and immediately allows a third tool (`archive_doc`).
    let batch_repo = Spec010PluginRepo::new(app.pool.clone());
    let batch_conn_id = new_uuid_v7();
    let batch_now = Utc::now();
    batch_repo
        .insert_connection(&PluginConnection {
            id: batch_conn_id,
            plugin_key: "docs-batch".to_owned(),
            account_label: "Batch Docs".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": _owner_id,
                "transport": "remote_http_mcp",
                "url": format!("{mock_base}/mcp"),
                "allowPrivateEndpoint": true,
                "tool_snapshot": [
                    {
                        "name": "update_doc",
                        "description": "Update doc",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": false}
                    },
                    {
                        "name": "delete_doc",
                        "description": "Delete doc",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": false, "destructiveHint": true}
                    },
                    {
                        "name": "archive_doc",
                        "description": "Archive doc",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": false}
                    }
                ]
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: batch_now,
            updated_at: batch_now,
        })
        .await
        .unwrap();

    let (st_upd_ask, upd_ask) = send_json_state(
        &restarted_state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{batch_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-plugin-all-1", "toolName": "update_doc", "arguments": {"id": 1}, "botId": bot_id})),
    )
    .await;
    assert_eq!(st_upd_ask, StatusCode::OK);
    assert_eq!(upd_ask["status"], "approval_required");
    let upd_appr_id = upd_ask["approvalId"].as_str().unwrap();
    let upd_msg_id = Uuid::parse_str(upd_ask["messageId"].as_str().unwrap()).unwrap();

    let (st_del_ask, del_ask) = send_json_state(
        &restarted_state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{batch_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-plugin-all-2", "toolName": "delete_doc", "arguments": {"id": 2}, "botId": bot_id})),
    )
    .await;
    assert_eq!(st_del_ask, StatusCode::OK);
    assert_eq!(del_ask["status"], "approval_required");
    let del_appr_id = del_ask["approvalId"].as_str().unwrap();
    let del_msg_id = Uuid::parse_str(del_ask["messageId"].as_str().unwrap()).unwrap();

    let (st_appr_plugin, appr_plugin_res) = send_json_state(
        &restarted_state,
        Method::POST,
        &format!("/api/v0/approvals/{upd_appr_id}/approve"),
        &cookie,
        Some(json!({"alwaysAllowTool": true, "alwaysAllowPlugin": true})),
    )
    .await;
    assert_eq!(st_appr_plugin, StatusCode::OK);
    assert!(
        appr_plugin_res["autoApprovedSiblingIds"]
            .as_array()
            .expect("autoApprovedSiblingIds")
            .iter()
            .any(|v| v.as_str() == Some(del_appr_id)),
        "sibling pending card of another tool in same plugin must be auto-approved"
    );
    let (upd_card_state, upd_scope): (String, Option<String>) = sqlx::query_as(
        "SELECT metadata->>'cardState', metadata->>'alwaysAllowScope' FROM channel_messages WHERE id = $1",
    )
    .bind(upd_msg_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let (del_card_state, del_scope): (String, Option<String>) = sqlx::query_as(
        "SELECT metadata->>'cardState', metadata->>'alwaysAllowScope' FROM channel_messages WHERE id = $1",
    )
    .bind(del_msg_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(upd_card_state, "approved_always");
    assert_eq!(upd_scope.as_deref(), Some("plugin"));
    assert_eq!(del_card_state, "approved_always");
    assert_eq!(del_scope.as_deref(), Some("plugin"));

    // Brand-new AppState (simulates restart): an unseen write tool on the same plugin executes without approval!
    let restarted_state_2 = AppState::new(
        app.pool.clone(),
        (*app.state.config).clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let (st_archive, archive_res) = send_json_state(
        &restarted_state_2,
        Method::POST,
        &format!("/api/v0/plugin-connections/{batch_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "c-plugin-all-3", "toolName": "archive_doc", "botId": bot_id})),
    )
    .await;
    assert_eq!(st_archive, StatusCode::OK);
    assert_eq!(
        archive_res["result"]["content"][0]["text"],
        "ok:archive_doc"
    );

    // 7. P0-3: Real built-in connector dispatch (t3-code hits real Mock HTTP; unconfigured github returns 501!)
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();
    let t3_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: t3_conn_id,
        plugin_key: "t3-code".to_owned(),
        account_label: "Local T3".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": _owner_id,
            "values": { "T3_CODE_BASE_URL": mock_base },
            "tool_snapshot": [{
                "name": "list_workspaces",
                "inputSchema": {"type": "object"},
                "risk": "read",
                "annotations": {"readOnlyHint": true}
            }]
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
    repo.set_connection_secrets(
        t3_conn_id,
        &app.state.config.auth_secret,
        &json!({"T3_CODE_ACCESS_TOKEN": "t3-live-token-1"}),
    )
    .await
    .unwrap();
    let (st_t3, t3_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{t3_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "t3-real-1", "toolName": "list_workspaces"})),
    )
    .await;
    assert_eq!(st_t3, StatusCode::OK);
    assert_eq!(t3_res["result"]["workspaces"][0]["id"], "ws-t3");

    let gh_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: gh_conn_id,
        plugin_key: "github".to_owned(),
        account_label: "Unconfigured GH".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": _owner_id,
            "values": {},
            "tool_snapshot": [{
                "name": "search_issues",
                "inputSchema": {"type": "object"},
                "risk": "read",
                "annotations": {"readOnlyHint": true}
            }]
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
    let (st_gh_unconf, gh_unconf) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{gh_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "gh-unconf-1", "toolName": "search_issues"})),
    )
    .await;
    assert_eq!(st_gh_unconf, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(gh_unconf["error"]["code"], "connector_runtime_unavailable");

    // 8. P1-3: Cross-owner isolation across connection routes -> 403 connection_owner_forbidden
    let other_cookie = create_user_and_login(&app, "other-user-s10", "intruder").await;
    let (st_x_cfg, x_cfg) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &other_cookie,
        None,
    )
    .await;
    assert_eq!(st_x_cfg, StatusCode::FORBIDDEN);
    assert_eq!(x_cfg["error"]["code"], "connection_owner_forbidden");

    let (st_x_inv, x_inv) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &other_cookie,
        Some(json!({"callId": "x-owner-1", "toolName": "read_docs"})),
    )
    .await;
    assert_eq!(st_x_inv, StatusCode::FORBIDDEN);
    assert_eq!(x_inv["error"]["code"], "connection_owner_forbidden");

    // 8b. P2-1: Concurrent per-owner `system_settings('tool_catalog')` updates MUST NOT lose updates
    let (r_p1, r_p2, r_p3) = tokio::join!(
        send_json(
            &app,
            Method::PUT,
            "/api/v0/plugins/tool-catalog/permission",
            &cookie,
            Some(json!({"toolId": "demo:tool_a", "mode": "allow"})),
        ),
        send_json(
            &app,
            Method::PUT,
            "/api/v0/plugins/tool-catalog/permission",
            &other_cookie,
            Some(json!({"toolId": "demo:tool_b", "mode": "block"})),
        ),
        send_json(
            &app,
            Method::PUT,
            "/api/v0/plugins/tool-catalog/pin",
            &cookie,
            Some(json!({"toolId": "demo:tool_a", "mode": "pin", "threshold": 15})),
        ),
    );
    assert_eq!(r_p1.0, StatusCode::OK);
    assert_eq!(r_p2.0, StatusCode::OK);
    assert_eq!(r_p3.0, StatusCode::OK);
    let tc_setting = IdentityRepo::new(app.pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::ToolCatalog)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tc_setting.value["owners"]["owner-s10-srv"]["permissions"]["demo:tool_a"],
        "allow"
    );
    assert_eq!(
        tc_setting.value["owners"]["owner-s10-srv"]["lazyCatalog"]["threshold"],
        15
    );
    assert_eq!(
        tc_setting.value["owners"]["other-user-s10"]["permissions"]["demo:tool_b"],
        "block"
    );

    // 8c. Batch permission and loading-mode endpoints atomically update multiple tools without clobbering siblings or other owners
    let (st_batch_perm, batch_perm) = send_json(
        &app,
        Method::PUT,
        "/api/v0/plugins/tool-catalog/permissions",
        &cookie,
        Some(json!({
            "toolIds": ["notion:search", "notion:create_page", " notion:search ", ""],
            "mode": "allow"
        })),
    )
    .await;
    assert_eq!(st_batch_perm, StatusCode::OK);
    assert_eq!(batch_perm["ok"], true);
    assert_eq!(batch_perm["updatedCount"], 2);
    assert_eq!(batch_perm["mode"], "allow");

    let (r_batch_pin_a, r_batch_pin_b) = tokio::join!(
        send_json(
            &app,
            Method::PUT,
            "/api/v0/plugins/tool-catalog/pins",
            &cookie,
            Some(json!({
                "toolIds": ["notion:search", "notion:create_page"],
                "mode": "lazy"
            })),
        ),
        send_json(
            &app,
            Method::PUT,
            "/api/v0/plugins/tool-catalog/pins",
            &cookie,
            Some(json!({
                "toolIds": ["slack:post_message"],
                "mode": "pin"
            })),
        ),
    );
    assert_eq!(r_batch_pin_a.0, StatusCode::OK);
    assert_eq!(r_batch_pin_a.1["ok"], true);
    assert_eq!(r_batch_pin_a.1["updatedCount"], 2);
    assert_eq!(r_batch_pin_b.0, StatusCode::OK);
    assert_eq!(r_batch_pin_b.1["ok"], true);
    assert_eq!(r_batch_pin_b.1["updatedCount"], 1);

    let tc_after_batch = IdentityRepo::new(app.pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::ToolCatalog)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["permissions"]["demo:tool_a"],
        "allow"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["permissions"]["notion:search"],
        "allow"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["permissions"]["notion:create_page"],
        "allow"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["other-user-s10"]["permissions"]["demo:tool_b"],
        "block"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["lazyCatalog"]["pinOverrides"]["notion:search"],
        "lazy"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["lazyCatalog"]["pinOverrides"]["notion:create_page"],
        "lazy"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["lazyCatalog"]["pinOverrides"]["slack:post_message"],
        "pin"
    );
    assert_eq!(
        tc_after_batch.value["owners"]["owner-s10-srv"]["lazyCatalog"]["threshold"],
        15
    );

    // Batch reset back to auto removes pin overrides while keeping untouched pins
    let (st_batch_auto, _) = send_json(
        &app,
        Method::PUT,
        "/api/v0/plugins/tool-catalog/pins",
        &cookie,
        Some(json!({
            "toolIds": ["notion:search", "notion:create_page"],
            "mode": "auto"
        })),
    )
    .await;
    assert_eq!(st_batch_auto, StatusCode::OK);
    let tc_after_auto = IdentityRepo::new(app.pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::ToolCatalog)
        .await
        .unwrap()
        .unwrap();
    assert!(
        tc_after_auto.value["owners"]["owner-s10-srv"]["lazyCatalog"]["pinOverrides"]
            .get("notion:search")
            .is_none()
    );
    assert_eq!(
        tc_after_auto.value["owners"]["owner-s10-srv"]["lazyCatalog"]["pinOverrides"]["demo:tool_a"],
        "pin"
    );

    // LazyToolCatalog view with low threshold=2 folds remaining tools into 3 meta-tools
    let (st_cat, cat_res) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/tool-catalog/view?threshold=2&taskContext=items",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cat, StatusCode::OK);
    assert_eq!(cat_res["lazyModeActive"], true);
    assert_eq!(cat_res["metaTools"].as_array().unwrap().len(), 3);

    // Connect Pipedream & Composio against local mock MCP/OAuth endpoints to verify
    // saved platform credentials (encrypted in system_settings) -> app search -> OAuth token ->
    // zero-reentry connect -> Plugin Center card -> live tool execution loop
    let managed_mock = spawn_mock(
        Router::new()
            .route(
                "/v1/oauth/token",
                post(|| async {
                    Json(json!({ "access_token": "pd-tok-test", "expires_in": 3600 }))
                }),
            )
            .route(
                "/v1/apps",
                get(|| async {
                    Json(json!({
                        "data": [
                            { "name_slug": "slack", "name": "Slack", "description": "Team chat", "auth_type": "oauth" },
                            { "name_slug": "notion", "name": "Notion", "description": "Docs & wiki", "auth_type": "oauth" }
                        ]
                    }))
                }),
            )
            .route(
                "/v1/connect/proj_test/tokens",
                post(|| async {
                    Json(json!({
                        "token": "ctok_live_1",
                        "connect_link_url": "https://pipedream.com/_static/connect.html?token=ctok_live_1",
                        "expires_at": "2026-12-23T19:00:00Z"
                    }))
                }),
            )
            .route(
                "/pd-mcp",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    match method {
                        "tools/list" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "slack_list_channels",
                                    "description": "List Slack channels",
                                    "inputSchema": { "type": "object" },
                                    "annotations": { "readOnlyHint": true }
                                }]
                            }
                        })),
                        "tools/call" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "pd-channels-ok" }],
                                "isError": false
                            }
                        })),
                        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    }
                }),
            )
            .route(
                "/comp-mcp",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    match method {
                        "tools/list" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "notion_search_pages",
                                    "description": "Search Notion pages",
                                    "inputSchema": { "type": "object" },
                                    "annotations": { "readOnlyHint": true }
                                }]
                            }
                        })),
                        "tools/call" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "composio-pages-ok" }],
                                "isError": false
                            }
                        })),
                        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    }
                }),
            ),
    )
    .await;

    // 9a. Save Pipedream & Composio platform credentials once via UI config endpoint (encrypted at rest)
    let (st_cfg_save, cfg_saved) = send_json(
        &app,
        Method::PUT,
        "/api/v0/plugins/managed-catalog/config",
        &cookie,
        Some(json!({
            "pipedream": {
                "clientId": "pd-cid",
                "clientSecret": "pd-secret-plaintext",
                "projectId": "proj_test",
                "environment": "production",
                "apiBaseUrl": managed_mock,
                "remoteMcpUrl": format!("{managed_mock}/pd-mcp"),
            },
            "composio": {
                "mode": "personal_mcp",
                "apiKey": "comp-key-plaintext",
                "mcpUrl": format!("{managed_mock}/comp-mcp"),
            }
        })),
    )
    .await;
    assert_eq!(st_cfg_save, StatusCode::OK);
    assert_eq!(cfg_saved["pipedream"]["configured"], true);
    assert_eq!(cfg_saved["pipedream"]["source"], "saved");
    assert_eq!(cfg_saved["pipedream"]["hasClientSecret"], true);
    assert_eq!(cfg_saved["composio"]["configured"], true);
    assert_eq!(cfg_saved["composio"]["source"], "saved");
    assert_eq!(cfg_saved["composio"]["hasApiKey"], true);
    // Plaintext secrets MUST NEVER be echoed in API responses or stored unencrypted in PG
    let cfg_str = cfg_saved.to_string();
    assert!(!cfg_str.contains("pd-secret-plaintext"));
    assert!(!cfg_str.contains("comp-key-plaintext"));
    let stored_tc = IdentityRepo::new(app.pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::ToolCatalog)
        .await
        .unwrap()
        .unwrap();
    let stored_str = stored_tc.value.to_string();
    assert!(!stored_str.contains("pd-secret-plaintext"));
    assert!(!stored_str.contains("comp-key-plaintext"));

    // 9b. Search Pipedream apps & request browser OAuth link using saved credentials (zero re-entry!)
    let (st_pd_apps, pd_apps) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/managed-catalog/pipedream/apps?q=slack",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_pd_apps, StatusCode::OK);
    assert_eq!(pd_apps["apps"][0]["nameSlug"], "slack");

    let (st_pd_tok, pd_tok) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/managed-catalog/pipedream/connect-token",
        &cookie,
        Some(json!({ "appSlug": "slack" })),
    )
    .await;
    assert_eq!(st_pd_tok, StatusCode::OK);
    assert!(
        pd_tok["connectLinkUrl"]
            .as_str()
            .unwrap()
            .contains("app=slack")
    );

    // 9c. Connect Pipedream with ONLY `{ "appSlug": "slack" }` and Composio with `{}` (reusing saved creds!)
    let (st_pd, pd_res) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/managed-catalog/pipedream/connect",
        &cookie,
        Some(json!({ "appSlug": "slack" })),
    )
    .await;
    assert_eq!(st_pd, StatusCode::CREATED);
    let pd_conn_id = pd_res["connection"]["id"].as_str().unwrap().to_owned();

    let (st_comp, comp_res) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/managed-catalog/composio/connect",
        &cookie,
        Some(json!({})),
    )
    .await;
    assert_eq!(st_comp, StatusCode::CREATED);
    let comp_conn_id = comp_res["connection"]["id"].as_str().unwrap().to_owned();

    // Verify live tool execution through both Pipedream and Composio connections
    let (st_pd_exec, pd_exec) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{pd_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "pd-call-1", "toolName": "slack_list_channels"})),
    )
    .await;
    assert_eq!(st_pd_exec, StatusCode::OK);
    assert_eq!(pd_exec["result"]["content"][0]["text"], "pd-channels-ok");

    let (st_comp_exec, comp_exec) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{comp_conn_id}/invoke"),
        &cookie,
        Some(json!({"callId": "comp-call-1", "toolName": "notion_search_pages"})),
    )
    .await;
    assert_eq!(st_comp_exec, StatusCode::OK);
    assert_eq!(
        comp_exec["result"]["content"][0]["text"],
        "composio-pages-ok"
    );

    // Threshold update endpoint persists cleanly and `GET /api/v0/plugins` exposes
    // OpenAPI / Pipedream / Composio cards + live tools + lazyThreshold for Plugin Center UI
    let (st_thr, _) = send_json(
        &app,
        Method::PUT,
        "/api/v0/plugins/tool-catalog/threshold",
        &cookie,
        Some(json!({ "threshold": 12 })),
    )
    .await;
    assert_eq!(st_thr, StatusCode::OK);

    let (st_center, center) = send_json(&app, Method::GET, "/api/v0/plugins", &cookie, None).await;
    assert_eq!(st_center, StatusCode::OK);
    assert_eq!(center["lazyThreshold"], 12);
    let cards = center["plugins"].as_array().unwrap();
    assert!(
        cards
            .iter()
            .any(|p| p["source"] == "openapi" && p["installed"] == true && p["connected"] == true),
        "OpenAPI connector must appear as an installed ready card in GET /api/v0/plugins"
    );
    assert!(
        cards.iter().any(|p| p["source"] == "pipedream"
            && p["installed"] == true
            && p["connected"] == true),
        "Pipedream connector must appear as an installed ready card in GET /api/v0/plugins"
    );
    assert!(
        cards
            .iter()
            .any(|p| p["source"] == "composio" && p["installed"] == true && p["connected"] == true),
        "Composio connector must appear as an installed ready card in GET /api/v0/plugins"
    );
    let tools = center["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|t| t["source"] == "OpenAPI"),
        "GET /api/v0/plugins must expose discovered OpenAPI tools for Settings -> Tools"
    );
    // Spec 005.4: third-party tools carry no curated display text; the UI falls back to
    // a humanized `toolName` plus the tool's own description.
    let openapi_tool = tools.iter().find(|t| t["source"] == "OpenAPI").unwrap();
    assert!(openapi_tool["title"].is_null());
    assert!(
        openapi_tool["toolName"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        openapi_tool["pluginKey"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    // Spec 005.4 smart mode: customized flags follow stored overrides, and reset clears
    // them while keeping the collapse threshold.
    let openapi_id = openapi_tool["name"].as_str().unwrap().to_owned();
    let find_tool = |center: &Value| {
        center["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == openapi_id.as_str())
            .cloned()
            .unwrap()
    };
    assert_eq!(openapi_tool["approvalCustomized"], false);
    assert_eq!(openapi_tool["catalogModeCustomized"], false);
    for (path, mode) in [
        ("/api/v0/plugins/tool-catalog/permission", "block"),
        ("/api/v0/plugins/tool-catalog/pin", "pin"),
    ] {
        let (st, _) = send_json(
            &app,
            Method::PUT,
            path,
            &cookie,
            Some(json!({"toolId": openapi_id, "mode": mode})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (_, center) = send_json(&app, Method::GET, "/api/v0/plugins", &cookie, None).await;
    let customized = find_tool(&center);
    assert_eq!(customized["approval"], "block");
    assert_eq!(customized["approvalCustomized"], true);
    assert_eq!(customized["catalogModeCustomized"], true);
    let (st_reset, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/tool-catalog/reset",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_reset, StatusCode::OK);
    let (_, center) = send_json(&app, Method::GET, "/api/v0/plugins", &cookie, None).await;
    let reset = find_tool(&center);
    assert_eq!(reset["approvalCustomized"], false);
    assert_eq!(reset["catalogModeCustomized"], false);
    assert_eq!(reset["catalogMode"], "auto");
    assert_eq!(center["lazyThreshold"], 12);
    assert!(
        tools.iter().any(|t| t["source"] == "Pipedream"),
        "GET /api/v0/plugins must expose discovered Pipedream tools for Settings -> Tools"
    );
    assert!(
        tools.iter().any(|t| t["source"] == "Composio"),
        "GET /api/v0/plugins must expose discovered Composio tools for Settings -> Tools"
    );
}

#[tokio::test]
async fn online_directory_normalizes_public_registry_and_installs_guided_remote_app_e2e() {
    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, _bot_id) = setup_owner_session_and_bot(&app).await;

    let seen_auth = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let seen_auth_clone = Arc::clone(&seen_auth);

    // Local mock of the official MCP Registry + target remote MCP endpoint
    let mock_remote_url_holder = Arc::new(tokio::sync::OnceCell::<String>::new());
    let holder_for_reg = Arc::clone(&mock_remote_url_holder);
    let holder_for_ms = Arc::clone(&mock_remote_url_holder);
    let ms_pages = Arc::new(tokio::sync::Mutex::new(Vec::<u64>::new()));
    let ms_pages_clone = Arc::clone(&ms_pages);
    let reg_hits = Arc::new(AtomicUsize::new(0));
    let reg_hits_clone = Arc::clone(&reg_hits);

    let mock_base = spawn_mock(
        Router::new()
            .route(
                "/v0.1/servers",
                get(move || {
                    let h = Arc::clone(&holder_for_reg);
                    let hits = Arc::clone(&reg_hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let base = h.get().cloned().unwrap_or_default();
                        Json(json!({
                            "servers": [
                                {
                                    "server": {
                                        "name": "ai.casefetch/casefetch",
                                        "title": "CaseFetch",
                                        "description": "Free public legal search",
                                        "i18n": {
                                            "zh-CN": {
                                                "title": "CaseFetch 法律检索",
                                                "description": "免密钥检索公开判例与法律条文"
                                            }
                                        },
                                        "version": "1.2.0",
                                        "websiteUrl": "https://casefetch.ai",
                                        "icons": [{ "src": "https://casefetch.ai/icon.png" }],
                                        "remotes": [{ "type": "streamable-http", "url": format!("{base}/free-mcp") }]
                                    },
                                    "_meta": { "io.modelcontextprotocol.registry/official": { "isLatest": true } }
                                },
                                {
                                    "server": {
                                        "name": "com.notion/mcp",
                                        "title": "Notion",
                                        "description": "Search and manage Notion pages",
                                        "version": "2.0.0",
                                        "websiteUrl": "https://notion.so/integrations",
                                        "remotes": [{
                                            "type": "streamable-http",
                                            "url": format!("{base}/key-mcp"),
                                            "headers": [{
                                                "name": "Authorization",
                                                "description": "Notion integration token",
                                                "value": "Bearer {notion_api_key}",
                                                "isRequired": true,
                                                "isSecret": true
                                            }]
                                        }]
                                    },
                                    "_meta": { "io.modelcontextprotocol.registry/official": { "isLatest": true } }
                                },
                                {
                                    "server": {
                                        "name": "ai.clawfetch/mcp",
                                        "description": "Local npm MCP package",
                                        "version": "0.4.3",
                                        "packages": [{
                                            "registryType": "npm",
                                            "identifier": "@clawfetch/mcp",
                                            "transport": { "type": "stdio" },
                                            "environmentVariables": [{
                                                "name": "CLAWFETCH_KEY",
                                                "description": "API key",
                                                "isRequired": true,
                                                "isSecret": true
                                            }]
                                        }]
                                    },
                                    "_meta": { "io.modelcontextprotocol.registry/official": { "isLatest": true } }
                                }
                            ],
                            "metadata": { "nextCursor": "cursor-page-2", "count": 3 }
                        }))
                    }
                }),
            )
            .route(
                "/key-mcp",
                post(move |headers: axum::http::HeaderMap, Json(req): Json<Value>| {
                    let auth_log = Arc::clone(&seen_auth_clone);
                    async move {
                        if let Some(auth) = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                        {
                            auth_log.lock().await.push(auth.to_owned());
                        }
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        match method {
                            "initialize" => Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2024-11-05",
                                    "serverInfo": { "name": "notion-mock", "version": "1.0.0" },
                                    "capabilities": {}
                                }
                            })),
                            "tools/list" => Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{
                                        "name": "search_pages",
                                        "description": "Search Notion pages",
                                        "inputSchema": { "type": "object" },
                                        "annotations": { "readOnlyHint": true }
                                    }]
                                }
                            })),
                            _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                        }
                    }
                }),
            )
            // ModelScope (魔搭) mock: PUT list + GET detail
            .route(
                "/ms/servers",
                put(move |Json(body): Json<Value>| {
                    let pages = Arc::clone(&ms_pages_clone);
                    async move {
                        let search = body["search"].as_str().unwrap_or("").to_owned();
                        pages
                            .lock()
                            .await
                            .push(body["page_number"].as_u64().unwrap_or(1));
                        let siyuan = json!({
                            "id": "ZHiZhi01/SiYuanMCPServer",
                            "name": "思源笔记MCP",
                            "chinese_name": "思源笔记MCP",
                            "description": "为思源笔记提供的 MCP 服务器",
                            "locales": {
                                "zh": { "name": "思源笔记MCP", "description": "为思源笔记提供的 MCP 服务器" },
                                "en": { "name": "SiYuan MCP", "description": "MCP server for SiYuan notes" }
                            }
                        });
                        let notion = json!({
                            "id": "@mock/notion-ms",
                            "name": "Notion 助手",
                            "chinese_name": "Notion 助手",
                            "description": "魔搭上的 Notion 服务",
                            "locales": {
                                "zh": { "name": "Notion 助手", "description": "魔搭上的 Notion 服务" },
                                "en": { "name": "Notion Helper", "description": "Notion on ModelScope" }
                            }
                        });
                        let (list, total) = if search.contains("思源") {
                            (vec![siyuan], 1)
                        } else if search.to_lowercase().contains("notion") {
                            (vec![notion], 1)
                        } else {
                            (vec![siyuan, notion], 30)
                        };
                        Json(json!({
                            "success": true,
                            "data": { "mcp_server_list": list, "total_count": total }
                        }))
                    }
                }),
            )
            .route(
                "/ms/servers/{*id}",
                get(move |Path(id): Path<String>| {
                    let holder = Arc::clone(&holder_for_ms);
                    async move {
                        let base = holder.get().cloned().unwrap_or_default();
                        let data = match id.as_str() {
                            "ZHiZhi01/SiYuanMCPServer" => json!({
                                "id": id,
                                "name": "思源笔记MCP",
                                "chinese_name": "思源笔记MCP",
                                "description": "为思源笔记提供的 MCP 服务器",
                                "server_config": [{
                                    "mcpServers": { "siyuan-mcp": {
                                        "command": "npx",
                                        "args": ["-y", "siyuan-mcp@latest"],
                                        "env": {
                                            "SIYUAN_HOST": "127.0.0.1",
                                            "SIYUAN_PORT": "6806",
                                            "SIYUAN_TOKEN": "your-api-token-here"
                                        }
                                    }}
                                }],
                                "env_schema": {
                                    "properties": {
                                        "SIYUAN_HOST": { "description": "思源内核地址" },
                                        "SIYUAN_PORT": { "description": "思源内核端口" },
                                        "SIYUAN_TOKEN": { "description": "思源设置里的 API 令牌" }
                                    },
                                    "required": ["SIYUAN_HOST", "SIYUAN_PORT", "SIYUAN_TOKEN"]
                                }
                            }),
                            "@mock/notion-ms" => json!({
                                "id": id,
                                "name": "Notion 助手",
                                "chinese_name": "Notion 助手",
                                "description": "魔搭上的 Notion 服务",
                                "server_config": [{
                                    "mcpServers": { "notion": {
                                        "url": format!("{base}/key-mcp"),
                                        "headers": { "Authorization": "Bearer your-token" }
                                    }}
                                }]
                            }),
                            _ => json!({}),
                        };
                        Json(json!({ "success": true, "data": data }))
                    }
                }),
            ),
    )
    .await;
    mock_remote_url_holder.set(mock_base.clone()).unwrap();

    // Point online directory to our hermetic mock registry for this test
    unsafe {
        std::env::set_var(
            "BOTSEAT_ONLINE_REGISTRY_URL",
            format!("{mock_base}/v0.1/servers"),
        );
        std::env::set_var(
            "BOTSEAT_MODELSCOPE_API_URL",
            format!("{mock_base}/ms/servers"),
        );
    }

    let (st_dir, dir) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=notion",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_dir, StatusCode::OK);
    assert_eq!(dir["hasMore"], true);
    let all_items = dir["items"].as_array().unwrap();
    let items: Vec<Value> = all_items
        .iter()
        .filter(|i| i["source"] == "mcp_registry")
        .cloned()
        .collect();
    assert_eq!(items.len(), 3);
    // Registry cards come first, then ModelScope, then the offline Pipedream / Composio snapshot.
    assert_eq!(all_items[0]["source"], "mcp_registry");
    assert_eq!(dir["failedSources"], json!([]));
    assert_eq!(items[0]["installKind"], "remote_free");
    assert_eq!(items[0]["titleZh"], "CaseFetch 法律检索");
    assert_eq!(items[0]["descriptionZh"], "免密钥检索公开判例与法律条文");
    assert_eq!(items[1]["installKind"], "remote_key");
    assert!(
        items[1]["descriptionZh"]
            .as_str()
            .unwrap()
            .contains("Notion")
    );
    assert_eq!(items[1]["fields"][0]["label"], "Notion API Key");
    assert_eq!(
        items[1]["fields"][0]["valueTemplate"],
        "Bearer {notion_api_key}"
    );
    assert_eq!(items[2]["installKind"], "local_package");
    assert_eq!(items[2]["packageCommand"], "npx");

    // 1. Missing required key -> 400 missing_required_field
    let (st_missing, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": items[1],
            "values": {}
        })),
    )
    .await;
    assert_eq!(st_missing, StatusCode::BAD_REQUEST);

    // 2. Guided install with plain user key -> auto-renders `Bearer sk-user-notion-123` and probes tools
    let (st_inst, inst) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": items[1],
            "values": { "header:Authorization": "sk-user-notion-123" }
        })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);
    assert_eq!(inst["ok"], true);
    assert_eq!(inst["toolCount"], 1);
    assert_eq!(inst["connection"]["status"], "ready");
    let captured_auth = seen_auth.lock().await.clone();
    assert!(
        captured_auth
            .iter()
            .any(|h| h == "Bearer sk-user-notion-123"),
        "Guided install must expand valueTemplate into Authorization header: {captured_auth:?}"
    );

    // 3. Subsequent online directory fetch marks Notion as `installed: true`
    let (st_dir2, dir2) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=notion",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_dir2, StatusCode::OK);
    let notion_after = dir2["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "mcp-registry:com.notion/mcp")
        .unwrap();
    assert_eq!(notion_after["installed"], true);

    // 4. ModelScope list cards are merged for English keywords and flagged `needsDetail`
    let ms_card = all_items
        .iter()
        .find(|i| i["source"] == "modelscope")
        .expect("ModelScope card for q=notion");
    assert_eq!(ms_card["id"], "modelscope:@mock/notion-ms");
    assert_eq!(ms_card["titleZh"], "Notion 助手");
    assert_eq!(ms_card["needsDetail"], true);
    assert_eq!(
        dir["sources"],
        json!(["mcp_registry", "modelscope", "pipedream", "composio"])
    );

    // 5. Pipedream / Composio are searchable from the offline snapshot with zero credentials
    let pd_card = all_items
        .iter()
        .find(|i| i["source"] == "pipedream" && i["appSlug"] == "notion")
        .expect("Pipedream snapshot card");
    assert_eq!(pd_card["installKind"], "pipedream_oauth");
    assert_eq!(pd_card["title"], "Notion");
    let comp_card = all_items
        .iter()
        .find(|i| i["source"] == "composio" && i["appSlug"] == "notion")
        .expect("Composio snapshot card");
    assert_eq!(comp_card["installKind"], "composio_oauth");

    // 6. Chinese keywords skip the English-only registry and snapshot, and reach ModelScope
    let (st_cn, cn) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=%E6%80%9D%E6%BA%90",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cn, StatusCode::OK);
    assert_eq!(cn["sources"], json!(["modelscope"]));
    let cn_items = cn["items"].as_array().unwrap();
    assert_eq!(cn_items.len(), 1);
    assert_eq!(cn_items[0]["id"], "modelscope:ZHiZhi01/SiYuanMCPServer");
    assert_eq!(cn_items[0]["titleZh"], "思源笔记MCP");
    assert_eq!(cn["hasMore"], false);

    // 7. Composite cursor pages the registry and ModelScope independently
    let (st_browse, browse) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_browse, StatusCode::OK);
    assert_eq!(browse["hasMore"], true);
    let cursor = browse["nextCursor"].as_str().unwrap().to_owned();
    let (st_next, next_page) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugins/online-directory?cursor={cursor}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_next, StatusCode::OK);
    assert_eq!(
        ms_pages.lock().await.last().copied(),
        Some(2),
        "second page must request ModelScope page 2"
    );
    assert!(
        next_page["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["source"] != "pipedream" && i["source"] != "composio"),
        "snapshot apps are first-page only"
    );

    // 8. Detail lookup resolves a ModelScope card into a guided install recipe
    let (st_detail, detail) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory/app?id=modelscope%3AZHiZhi01%2FSiYuanMCPServer",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_detail, StatusCode::OK);
    let siyuan = detail["app"].clone();
    assert_eq!(siyuan["installKind"], "local_package");
    assert_eq!(siyuan["needsDetail"], false);
    assert_eq!(siyuan["packageCommand"], "npx");
    let host_field = siyuan["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "env:SIYUAN_HOST")
        .unwrap();
    assert_eq!(host_field["defaultValue"], "127.0.0.1");
    assert_eq!(host_field["description"], "思源内核地址");
    let (st_bad_detail, _) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory/app?id=mcp-registry%3Aai.x%2Fy",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_bad_detail, StatusCode::BAD_REQUEST);

    // 9. Local package: confirmation and the secret token are required; plain defaults fill the rest
    let (st_noconfirm, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({ "app": siyuan, "values": { "env:SIYUAN_TOKEN": "tok" }, "skipProbe": true })),
    )
    .await;
    assert_eq!(st_noconfirm, StatusCode::BAD_REQUEST);
    let (st_notoken, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(
            json!({ "app": siyuan, "values": {}, "confirmLocalPackage": true, "skipProbe": true }),
        ),
    )
    .await;
    assert_eq!(
        st_notoken,
        StatusCode::BAD_REQUEST,
        "a placeholder token must never satisfy a required secret"
    );
    let (st_local, local) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": siyuan,
            "values": { "env:SIYUAN_TOKEN": "tok" },
            "confirmLocalPackage": true,
            "skipProbe": true
        })),
    )
    .await;
    assert_eq!(st_local, StatusCode::CREATED);
    let env_keys = local["connection"]["config"]["env_keys"]
        .as_array()
        .unwrap();
    for key in ["SIYUAN_HOST", "SIYUAN_PORT", "SIYUAN_TOKEN"] {
        assert!(
            env_keys.iter().any(|k| k == key),
            "{key} missing in {env_keys:?}"
        );
    }

    // 10. ModelScope remote app installs through the same Bearer template + real probe
    let (st_ms_detail, ms_detail) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory/app?id=modelscope%3A%40mock%2Fnotion-ms",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_ms_detail, StatusCode::OK);
    let ms_remote = ms_detail["app"].clone();
    assert_eq!(ms_remote["installKind"], "remote_key");
    assert_eq!(ms_remote["fields"][0]["valueTemplate"], "Bearer {token}");
    let (st_ms_inst, ms_inst) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({ "app": ms_remote, "values": { "header:Authorization": "sk-ms-456" } })),
    )
    .await;
    assert_eq!(st_ms_inst, StatusCode::CREATED);
    assert_eq!(ms_inst["connection"]["status"], "ready");
    assert!(
        seen_auth
            .lock()
            .await
            .iter()
            .any(|h| h == "Bearer sk-ms-456")
    );
    let (_, dir3) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=notion",
        &cookie,
        None,
    )
    .await;
    let ms_after = dir3["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "modelscope:@mock/notion-ms")
        .unwrap();
    assert_eq!(ms_after["installed"], true);

    // 11. A snapshot app can be discovered without credentials but cannot be installed until
    // the platform credentials exist.
    let (st_pd_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({ "app": pd_card, "values": {} })),
    )
    .await;
    assert!(
        st_pd_inst.is_client_error(),
        "installing without Pipedream credentials must fail, got {st_pd_inst}"
    );

    // 11b. Installing one Composio app (`composio.notion`) only marks that app installed;
    // other Composio apps (`composio.slack`) remain installable independently.
    let (st_comp_cfg, _) = send_json(
        &app,
        Method::PUT,
        "/api/v0/plugins/managed-catalog/config",
        &cookie,
        Some(json!({
            "composio": {
                "mode": "personal_mcp",
                "apiKey": "comp-live-test-key",
                "mcpUrl": format!("{mock_base}/key-mcp"),
                "apiBaseUrl": format!("{mock_base}/comp-api-empty"),
            }
        })),
    )
    .await;
    assert_eq!(st_comp_cfg, StatusCode::OK);

    let (st_comp_notion, comp_notion_inst) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({ "app": comp_card, "values": {} })),
    )
    .await;
    assert_eq!(st_comp_notion, StatusCode::CREATED, "{comp_notion_inst}");
    assert_eq!(
        comp_notion_inst["connection"]["plugin_key"],
        "composio.notion"
    );

    let (_, dir_notion_after) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=notion",
        &cookie,
        None,
    )
    .await;
    let comp_notion_after = dir_notion_after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["source"] == "composio" && i["appSlug"] == "notion")
        .expect("Composio Notion card after install");
    assert_eq!(comp_notion_after["installed"], true);

    let (_, dir_slack_after) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=slack",
        &cookie,
        None,
    )
    .await;
    let comp_slack_after = dir_slack_after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["source"] == "composio" && i["appSlug"] == "slack")
        .expect("Composio Slack card after installing Notion");
    assert_eq!(
        comp_slack_after["installed"], false,
        "installing Composio Notion must not mark Composio Slack installed"
    );

    // 12. Cached per-source counts: MCP Registry is fixed at 100,000+ (never crawled during
    // stats refresh; queried on demand when searching), ModelScope reports 30, and
    // Pipedream/Composio come from the embedded snapshot.
    let reg_hits_before_stats = reg_hits.load(Ordering::SeqCst);
    let stats_path = "/api/v0/plugins/online-directory/stats";
    let mut stats = Value::Null;
    for _ in 0..100 {
        let (st, body) = send_json(&app, Method::GET, stats_path, &cookie, None).await;
        assert_eq!(st, StatusCode::OK);
        stats = body;
        if stats["refreshing"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(stats["refreshing"], false, "recount must finish: {stats}");
    assert_eq!(
        reg_hits.load(Ordering::SeqCst),
        reg_hits_before_stats,
        "stats refresh must never crawl MCP Registry"
    );
    let counts: std::collections::BTreeMap<String, u64> = stats["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["source"].as_str().unwrap().to_owned(),
                e["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(counts["mcp_registry"], 100_000);
    assert_eq!(counts["modelscope"], 30);
    assert!(counts["pipedream"] > 2000, "{counts:?}");
    assert!(counts["composio"] > 1500, "{counts:?}");
    assert_eq!(
        stats["total"].as_u64().unwrap(),
        counts.values().sum::<u64>()
    );
    assert_eq!(stats["capped"], true);
    let sources_arr = stats["sources"].as_array().unwrap();
    assert_eq!(sources_arr[0]["source"], "mcp_registry");
    assert_eq!(sources_arr[0]["capped"], true);
    assert!(sources_arr[1..].iter().all(|s| s["capped"] == false));
    let updated_at = stats["updatedAt"]
        .as_str()
        .expect("full refresh stamps updatedAt")
        .to_owned();

    // Persisted for restarts, and a second request neither recounts nor changes the stamp.
    let persisted = IdentityRepo::new(app.pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::OnlineDirectoryStats)
        .await
        .unwrap()
        .expect("stats persisted in system_settings");
    assert_eq!(persisted.value["counts"]["modelscope"], 30);
    assert_eq!(persisted.value["updatedAt"], stats["updatedAt"]);
    let hits_before = reg_hits.load(Ordering::SeqCst);
    let (_, again) = send_json(&app, Method::GET, stats_path, &cookie, None).await;
    assert_eq!(again["refreshing"], false);
    assert_eq!(again["updatedAt"], updated_at);
    assert_eq!(
        reg_hits.load(Ordering::SeqCst),
        hits_before,
        "served from cache"
    );

    unsafe {
        std::env::remove_var("BOTSEAT_ONLINE_REGISTRY_URL");
        std::env::remove_var("BOTSEAT_MODELSCOPE_API_URL");
    }
}

/// Real-network acceptance (`bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg
/// -- --ignored live_online_directory`): talks to the real MCP Registry and ModelScope, no mocks.
#[tokio::test]
#[ignore = "hits the real MCP Registry and ModelScope APIs"]
async fn live_online_directory_chinese_search_detail_and_install_e2e() {
    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, _bot_id) = setup_owner_session_and_bot(&app).await;

    // Chinese keyword: only ModelScope can answer, and it must find the real 思源 apps.
    let (st, cn) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=%E6%80%9D%E6%BA%90",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cn}");
    assert_eq!(cn["sources"], json!(["modelscope"]));
    let cn_items = cn["items"].as_array().unwrap();
    assert!(
        cn_items
            .iter()
            .any(|i| i["titleZh"].as_str().is_some_and(|t| t.contains("思源"))),
        "expected a 思源 app, got {cn_items:?}"
    );

    // English keyword: registry + ModelScope + offline Pipedream / Composio snapshot.
    let (st, en) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?q=notion",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{en}");
    let sources = en["sources"].as_array().unwrap();
    for expected in ["mcp_registry", "modelscope", "pipedream", "composio"] {
        assert!(
            sources.iter().any(|s| s == expected),
            "{expected} missing in {sources:?}"
        );
    }
    assert_eq!(en["failedSources"], json!([]));
    let en_items = en["items"].as_array().unwrap();
    assert!(
        en_items
            .iter()
            .any(|i| i["source"] == "pipedream" && i["appSlug"] == "notion")
    );
    assert!(
        en_items
            .iter()
            .any(|i| i["source"] == "composio" && i["appSlug"] == "notion")
    );

    // Browsing pages through the composite cursor without repeating the first page.
    let (_, first) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory",
        &cookie,
        None,
    )
    .await;
    let cursor = first["nextCursor"]
        .as_str()
        .expect("browse has a next page")
        .to_owned();
    let (st, second) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugins/online-directory?cursor={cursor}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{second}");
    let first_ids: Vec<&Value> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["id"])
        .collect();
    assert!(
        second["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| !first_ids.contains(&&i["id"])),
        "second page must not repeat the first"
    );

    // Real detail -> guided recipe -> install (probe skipped: it would run npx).
    let (st, detail) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory/app?id=modelscope%3A%40amap%2Famap-maps",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{detail}");
    let amap = detail["app"].clone();
    assert_eq!(amap["installKind"], "local_package");
    assert_eq!(amap["packageCommand"], "npx");
    let key_field = amap["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "env:AMAP_MAPS_API_KEY")
        .expect("AMAP key field");
    assert_eq!(key_field["required"], true);
    assert_eq!(key_field["secret"], true);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({ "app": amap, "values": {}, "confirmLocalPackage": true, "skipProbe": true })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "the real key field must be required"
    );
    let (st, inst) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": amap,
            "values": { "env:AMAP_MAPS_API_KEY": "live-test-key" },
            "confirmLocalPackage": true,
            "skipProbe": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inst}");
    assert_eq!(
        inst["connection"]["config"]["onlineDirectoryId"],
        "modelscope:@amap/amap-maps"
    );

    // Real per-source counts: MCP Registry is fixed at 100,000+, ModelScope fetches live total.
    let stats_path = "/api/v0/plugins/online-directory/stats";
    let started = std::time::Instant::now();
    let mut stats = Value::Null;
    while started.elapsed() < std::time::Duration::from_secs(60) {
        let (st, body) = send_json(&app, Method::GET, stats_path, &cookie, None).await;
        assert_eq!(st, StatusCode::OK);
        stats = body;
        if stats["refreshing"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    eprintln!("live stats after {:?}: {stats}", started.elapsed());
    assert_eq!(stats["refreshing"], false, "{stats}");
    assert_eq!(stats["capped"], true, "{stats}");
    assert!(
        stats["updatedAt"].is_string(),
        "every source counted: {stats}"
    );
    let sources = stats["sources"].as_array().unwrap();
    assert_eq!(sources[0]["source"], "mcp_registry");
    assert_eq!(sources[0]["count"], 100_000);
    assert_eq!(sources[0]["capped"], true);
    for source in sources {
        assert!(source["count"].as_u64().unwrap() > 1000, "{source}");
    }
}

#[tokio::test]
async fn external_drafts_oauth_device_link_file_transfers_bitwarden_and_webhooks_e2e() {
    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, bot_id) = setup_owner_session_and_bot(&app).await;
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();

    // Mock SMTP gateway to count real outbound emails
    let smtp_sent = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&smtp_sent);
    let smtp_base = spawn_mock(
        Router::new().route(
            "/smtp",
            post(
                move |State(c): State<Arc<AtomicUsize>>, Json(_b): Json<Value>| async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    Json(json!({"messageId": format!("smtp-msg-{n}")}))
                },
            )
            .with_state(sc),
        ),
    )
    .await;

    // Seed ready Email connection
    let email_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: email_conn_id,
        plugin_key: "email".to_owned(),
        account_label: "Owner Mail".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": _owner_id,
            "values": {
                "EMAIL_ADDRESS": "owner@example.com",
                "SMTP_GATEWAY_URL": format!("{smtp_base}/smtp"),
                "ALLOW_PRIVATE_SMTP_GATEWAY": true,
            },
            "tool_snapshot": [{
                "name": "create_draft",
                "inputSchema": {"type": "object"},
                "risk": "write"
            }]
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

    // 1. Non-whitelisted draft MUST stay `pending` and NEVER call SMTP
    let (st_d1, d1) = send_json(
        &app,
        Method::POST,
        "/api/v0/external-drafts",
        &cookie,
        Some(json!({
            "connectionId": email_conn_id,
            "botId": bot_id,
            "from": "owner@example.com",
            "to": ["stranger@external.com"],
            "subject": "Confidential",
            "body": "Needs review"
        })),
    )
    .await;
    assert_eq!(st_d1, StatusCode::CREATED);
    assert_eq!(d1["cardState"], "pending");
    assert_eq!(smtp_sent.load(Ordering::SeqCst), 0);

    // Owner confirms send -> triggers second verify + real SMTP call (count = 1), replay blocked!
    let mid1 = d1["messageId"].as_str().unwrap();
    let (st_send1, send1) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/channel-messages/{mid1}/external-draft"),
        &cookie,
        Some(json!({"action": "send"})),
    )
    .await;
    assert_eq!(st_send1, StatusCode::OK);
    assert_eq!(send1["cardState"], "sent");
    assert_eq!(smtp_sent.load(Ordering::SeqCst), 1);

    let (st_replay, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/channel-messages/{mid1}/external-draft"),
        &cookie,
        Some(json!({"action": "send"})),
    )
    .await;
    assert_eq!(st_replay, StatusCode::CONFLICT);
    assert_eq!(smtp_sent.load(Ordering::SeqCst), 1);

    // 2. Whitelisted recipient auto-sends (with second verify) unless waitForReview == true
    let (st_d2, d2) = send_json(
        &app,
        Method::POST,
        "/api/v0/external-drafts",
        &cookie,
        Some(json!({
            "connectionId": email_conn_id,
            "botId": bot_id,
            "from": "owner@example.com",
            "to": ["trusted@partner.com"],
            "subject": "Weekly Sync",
            "body": "Auto send ok"
        })),
    )
    .await;
    assert_eq!(st_d2, StatusCode::CREATED);
    assert_eq!(d2["cardState"], "sent");
    assert_eq!(smtp_sent.load(Ordering::SeqCst), 2);

    // 3. `create_draft` goes through real server-side approval and appends `<system_reminder>`
    let (st_cd_ask, cd_ask) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "email-create-draft-1",
            "toolName": "create_draft",
            "arguments": {
                "from": "owner@example.com",
                "to": ["partner@example.com"],
                "subject": "Draft Subject",
                "body": "Hello"
            }
        })),
    )
    .await;
    assert_eq!(st_cd_ask, StatusCode::OK);
    assert_eq!(cd_ask["status"], "approval_required");
    let cd_appr_id = cd_ask["approvalId"].as_str().unwrap();
    let (st_cd_appr, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{cd_appr_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cd_appr, StatusCode::OK);

    let (st_cd, cd_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "email-create-draft-1",
            "toolName": "create_draft",
            "arguments": {
                "from": "owner@example.com",
                "to": ["partner@example.com"],
                "subject": "Draft Subject",
                "body": "Hello"
            }
        })),
    )
    .await;
    assert_eq!(st_cd, StatusCode::OK);
    assert!(
        cd_res["result"]["content"]
            .as_str()
            .unwrap()
            .contains(CONNECTOR_DRAFT_REMINDER_XML)
    );

    // 4. OAuth 2.1 strict CSP callback page & zero code echo on malformed manual-auth
    let cb_resp = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/plugin-oauth/callback?state=abc&code=secret_oauth_code_1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_resp.status(), StatusCode::OK);
    let csp = cb_resp
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("script-src 'nonce-"));
    assert_eq!(
        cb_resp.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert_eq!(
        cb_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let cb_html = String::from_utf8(
        to_bytes(cb_resp.into_body(), 64 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(cb_html.contains("history.replaceState"));

    let (st_man_err, man_err) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/manual-auth"),
        &cookie,
        Some(json!({"callbackUrl": "https://cb.test/cb?code=LEAK_ME_NOT"})),
    )
    .await;
    assert_eq!(st_man_err, StatusCode::BAD_REQUEST);
    assert!(!man_err.to_string().contains("LEAK_ME_NOT"));

    // 5. Device Link QR pairing: rotation preserves fixed sessionExpiresAt & stale sessionId ignored
    let (st_dl1, dl1) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({
            "action": "start",
            "sessionId": "sid-1",
            "qrCodeDataUrl": "data:image/png;base64,iVBORw0KGgo=",
            "ttlSeconds": 120
        })),
    )
    .await;
    assert_eq!(st_dl1, StatusCode::OK);
    let fixed_exp = dl1["deviceLink"]["sessionExpiresAt"]
        .as_str()
        .unwrap()
        .to_owned();

    let (st_dl2, dl2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({
            "action": "rotate",
            "sessionId": "sid-1",
            "qrCodeDataUrl": "data:image/png;base64,iVBORw0KGgo="
        })),
    )
    .await;
    assert_eq!(st_dl2, StatusCode::OK);
    assert_eq!(dl2["deviceLink"]["challengeGeneration"], 2);
    assert_eq!(dl2["deviceLink"]["sessionExpiresAt"], fixed_exp);

    let (st_stale, stale) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({"action": "poll", "sessionId": "old-sid"})),
    )
    .await;
    assert_eq!(st_stale, StatusCode::OK);
    assert_eq!(stale["status"], "stale");

    // 6. Two-stage File Transfers: disconnect -> uncertain, replay blocked with 409
    let asset_sha = sha256_hex_bytes(b"file-payload");
    let (st_prep, prep) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/file-transfers/prepare"),
        &cookie,
        Some(json!({
            "callId": "ft-1",
            "direction": "upload",
            "assetSha256": asset_sha,
            "byteSize": 12
        })),
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let fp = prep["transfer"]["fingerprint"].as_str().unwrap();

    let (st_ex1, ex1) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/file-transfers/execute"),
        &cookie,
        Some(json!({"callId": "ft-1", "fingerprint": fp, "simulateDisconnect": true})),
    )
    .await;
    assert_eq!(st_ex1, StatusCode::OK);
    assert_eq!(ex1["transfer"]["status"], "uncertain");

    let (st_ex2, ex2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{email_conn_id}/file-transfers/execute"),
        &cookie,
        Some(json!({"callId": "ft-1", "fingerprint": fp})),
    )
    .await;
    assert_eq!(st_ex2, StatusCode::CONFLICT);
    assert_eq!(ex2["error"]["code"], "plugin_call_outcome_unknown");

    // 7. Bitwarden multi-instance per-read approval gate (`P1-1` & `Spec 010.4`: real EncString
    //    Type 2 ciphertext from Mock Vaultwarden + required lease digest + bot_id binding)
    let vault_hits = Arc::new(AtomicUsize::new(0));
    let vh = Arc::clone(&vault_hits);
    let bw_mk = botseat_plugins::connectors::derive_master_key(
        "master-password-xyz",
        "owner@example.com",
        botseat_plugins::connectors::BitwardenKdfParams::Pbkdf2Sha256 { iterations: 1000 },
    )
    .unwrap();
    let bw_stretched = botseat_plugins::connectors::stretch_master_key(&bw_mk).unwrap();
    let bw_user_key = botseat_plugins::connectors::SymmetricKey {
        enc_key: [0x33u8; 32],
        mac_key: Some([0x44u8; 32]),
    };
    let mut raw_user_key = [0u8; 64];
    raw_user_key[..32].copy_from_slice(&bw_user_key.enc_key);
    raw_user_key[32..].copy_from_slice(bw_user_key.mac_key.as_ref().unwrap());
    let bw_protected_key =
        botseat_plugins::connectors::encrypt_enc_string_type2(&bw_stretched, &raw_user_key)
            .unwrap();
    let bw_enc_user =
        botseat_plugins::connectors::encrypt_enc_string_type2(&bw_user_key, b"corp-user").unwrap();
    let bw_enc_pass = botseat_plugins::connectors::encrypt_enc_string_type2(
        &bw_user_key,
        b"MUST_NEVER_BE_RETURNED",
    )
    .unwrap();
    let bw_enc_name =
        botseat_plugins::connectors::encrypt_enc_string_type2(&bw_user_key, b"GitHub Corp")
            .unwrap();
    let bw_enc_uri =
        botseat_plugins::connectors::encrypt_enc_string_type2(&bw_user_key, b"https://github.com")
            .unwrap();
    let tok_key = bw_protected_key.clone();
    let sync_key = bw_protected_key.clone();
    let sync_name = bw_enc_name.clone();
    let sync_uri = bw_enc_uri.clone();
    let mock_vault_base = spawn_mock(
        Router::new()
            .route(
                "/identity/connect/token",
                post(move || {
                    let k = tok_key.clone();
                    async move {
                        Json(json!({
                            "access_token": "vw-token-live-1",
                            "Kdf": 0,
                            "KdfIterations": 1000,
                            "Key": k
                        }))
                    }
                }),
            )
            .route(
                "/api/sync",
                get(move || {
                    let k = sync_key.clone();
                    let n = sync_name.clone();
                    let u = sync_uri.clone();
                    async move {
                        Json(json!({
                            "profile": { "email": "owner@example.com", "key": k },
                            "ciphers": [{
                                "id": "bw-item-1",
                                "type": 1,
                                "name": n,
                                "login": {
                                    "uris": [{ "uri": u }]
                                }
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/api/ciphers/bw-item-1",
                get(move |State(c): State<Arc<AtomicUsize>>| {
                    let u = bw_enc_user.clone();
                    let p = bw_enc_pass.clone();
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "id": "bw-item-1",
                            "type": 1,
                            "login": {
                                "username": u,
                                "password": p
                            }
                        }))
                    }
                })
                .with_state(vh),
            ),
    )
    .await;

    let bw_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: bw_conn_id,
        plugin_key: "bitwarden".to_owned(),
        account_label: "Vault Corp".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": _owner_id,
            "values": {
                "BW_SERVER_URL": mock_vault_base,
                "BW_ALLOW_LOCAL_TEST_HTTP": true
            },
            "vault_index": [{
                "itemId": "bw-item-1",
                "itemType": "login",
                "title": "GitHub Corp",
                "uris": ["https://github.com"],
                "password": "MUST_NEVER_BE_RETURNED"
            }]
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

    // Search never exposes password
    let (st_bws, bws) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/search",
        &cookie,
        Some(json!({"hostname": "github.com"})),
    )
    .await;
    assert_eq!(st_bws, StatusCode::OK);
    assert!(!bws.to_string().contains("MUST_NEVER_BE_RETURNED"));
    assert_eq!(bws["items"][0]["accountLabel"], "Vault Corp");

    // Unapproved read (and missing readLeaseDigest) MUST fail with 403 bitwarden_approval_required
    let (st_bwr0, bwr0) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/read",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "field": "password",
            "taskScopeId": "task-bw-1",
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_bwr0, StatusCode::FORBIDDEN);
    assert_eq!(bwr0["error"]["code"], "bitwarden_approval_required");

    // Without vault credentials configured, approved read MUST honestly fail with 501 bitwarden_vault_unconfigured (no fake stub!)
    let (st_bwreq0, bwreq0) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/request-approval",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "itemTitle": "GitHub Corp",
            "targetHostname": "github.com",
            "fields": ["password"],
            "taskScopeId": "task-bw-unconf",
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_bwreq0, StatusCode::CREATED);
    let bw_appr_id0 = bwreq0["approvalId"].as_str().unwrap();
    let (_, bwapp0) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{bw_appr_id0}/approve"),
        &cookie,
        None,
    )
    .await;
    let digest0 = bwapp0["readLeaseDigest"].as_str().unwrap();
    let (st_unconf_bw, unconf_bw) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/read",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "field": "password",
            "taskScopeId": "task-bw-unconf",
            "readLeaseDigest": digest0,
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_unconf_bw, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(unconf_bw["error"]["code"], "bitwarden_vault_unconfigured");

    // Now configure real Bitwarden vault credentials -> request approval -> owner approves ->
    // wrong botId rejected 403 -> exact digest + botId fetches from Mock Vaultwarden once -> second read rejected 403!
    repo.set_connection_secrets(
        bw_conn_id,
        &app.state.config.auth_secret,
        &json!({
            "BW_EMAIL": "owner@example.com",
            "BW_CLIENT_ID": "user.123",
            "BW_CLIENT_SECRET": "bw-secret-abc",
            "BW_MASTER_PASSWORD": "master-password-xyz"
        }),
    )
    .await
    .unwrap();

    let (st_bwreq, bwreq) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/request-approval",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "itemTitle": "GitHub Corp",
            "targetHostname": "github.com",
            "fields": ["password"],
            "taskScopeId": "task-bw-1",
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_bwreq, StatusCode::CREATED);
    let bw_appr_id = bwreq["approvalId"].as_str().unwrap();

    let (st_bwapp, bwapp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/approvals/{bw_appr_id}/approve"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_bwapp, StatusCode::OK);
    let digest = bwapp["readLeaseDigest"].as_str().unwrap();

    // Wrong botId -> 403
    let (st_bw_wrong_bot, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/read",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "field": "password",
            "taskScopeId": "task-bw-1",
            "readLeaseDigest": digest,
            "botId": new_uuid_v7()
        })),
    )
    .await;
    assert_eq!(st_bw_wrong_bot, StatusCode::FORBIDDEN);

    let (st_bwr1, bwr1) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/read",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "field": "password",
            "taskScopeId": "task-bw-1",
            "readLeaseDigest": digest,
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_bwr1, StatusCode::OK);
    assert_eq!(bwr1["deliveredToSecureFill"], true);
    assert_eq!(bwr1["vaultVerified"], true);
    assert_eq!(vault_hits.load(Ordering::SeqCst), 1);
    assert!(!bwr1.to_string().contains("MUST_NEVER_BE_RETURNED"));

    // Consumed -> second read MUST return 403!
    let (st_bwr2, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/bitwarden/read",
        &cookie,
        Some(json!({
            "connectionId": bw_conn_id,
            "itemId": "bw-item-1",
            "field": "password",
            "taskScopeId": "task-bw-1",
            "readLeaseDigest": digest,
            "botId": bot_id
        })),
    )
    .await;
    assert_eq!(st_bwr2, StatusCode::FORBIDDEN);

    // 8. Signed plugin webhook + plugin-webhook-base-url setting + `plugin_work.changed` event
    let (st_whu, whu) = send_json(
        &app,
        Method::PUT,
        "/api/v0/server-settings/plugin-webhook-base-url",
        &cookie,
        Some(json!({"pluginWebhookBaseUrl": "https://botseat.example.com/"})),
    )
    .await;
    assert_eq!(st_whu, StatusCode::OK);
    assert_eq!(whu["pluginWebhookBaseUrl"], "https://botseat.example.com");

    let dsh_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: dsh_conn_id,
        plugin_key: "dsh-web".to_owned(),
        account_label: "My DSH".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({}),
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
    repo.set_connection_secrets(
        dsh_conn_id,
        &app.state.config.auth_secret,
        &json!({"WEBHOOK_SECRET": "whsec_test_12345"}),
    )
    .await
    .unwrap();
    // Seed local invocation for trusted Bot attribution folding
    repo.begin_invocation(&PluginInvocation {
        id: new_uuid_v7(),
        call_id: "dsh-start-1".to_owned(),
        connection_id: Some(dsh_conn_id),
        bot_id: Some(bot_id),
        run_id: None,
        tool_name: "start_session".to_owned(),
        status: PluginInvocationStatus::Completed,
        duration_ms: Some(15),
        error: None,
        created_at: now,
        completed_at: Some(now),
    })
    .await
    .unwrap();

    assert!(
        repo.find_bot_attribution(dsh_conn_id, "start_session", None)
            .await
            .unwrap()
            .is_none()
    );
    let wh_body = serde_json::to_vec(&json!({
        "eventId": "ev-dsh-100",
        "createdByTool": "start_session",
        "sourceCallId": "dsh-start-1",
        "session": {
            "externalId": "dsh-sess-42",
            "title": "Fix clippy",
            "scopeId": "test-workspace",
            "agentType": "Test agent",
            "rawStatus": "waiting_owner",
            "hasPendingQuestion": true,
            "revision": 2
        }
    }))
    .unwrap();
    let ts_now = Utc::now().timestamp();
    let valid_sig = sign_plugin_webhook(b"whsec_test_12345", ts_now, &wh_body);

    // Invalid signature -> 401
    let bad_wh = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/plugin-webhooks/{dsh_conn_id}"))
                .header("x-botseat-timestamp", ts_now.to_string())
                .header("x-botseat-signature", "deadbeef")
                .body(Body::from(wh_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_wh.status(), StatusCode::UNAUTHORIZED);

    // Stale timestamp (>300s) -> 401
    let old_ts = (Utc::now() - Duration::seconds(600)).timestamp();
    let old_sig = sign_plugin_webhook(b"whsec_test_12345", old_ts, &wh_body);
    let stale_wh = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/plugin-webhooks/{dsh_conn_id}"))
                .header("x-botseat-timestamp", old_ts.to_string())
                .header("x-botseat-signature", old_sig)
                .body(Body::from(wh_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale_wh.status(), StatusCode::UNAUTHORIZED);

    // Valid signature -> accepted, emits `plugin_work.changed`, second call deduped!
    let ok_wh = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/plugin-webhooks/{dsh_conn_id}"))
                .header("x-botseat-timestamp", ts_now.to_string())
                .header("x-botseat-signature", valid_sig.clone())
                .body(Body::from(wh_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_wh.status(), StatusCode::OK);
    let ok_val: Value =
        serde_json::from_slice(&to_bytes(ok_wh.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(ok_val["duplicate"], false);
    assert_eq!(ok_val["pluginWorkChangedEmitted"], true);

    let dup_wh = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/plugin-webhooks/{dsh_conn_id}"))
                .header("x-botseat-timestamp", ts_now.to_string())
                .header("x-botseat-signature", valid_sig)
                .body(Body::from(wh_body))
                .unwrap(),
        )
        .await
        .unwrap();
    let dup_val: Value =
        serde_json::from_slice(&to_bytes(dup_wh.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(dup_val["duplicate"], true);

    let path = "/api/v0/plugin-work?includeAll=true";
    let (status, feed) = send_json(&app, Method::GET, path, &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    let work = &feed["items"][0];
    assert_eq!(work["plugin"], "dsh-web");
    assert_eq!(work["agentType"], "Test agent");
    assert_eq!(work["botId"], json!(bot_id));
    assert_eq!(work["summary"]["workspace"], "test-workspace");
    assert_eq!(work["attention"], "question");
    let ack = format!(
        "/api/v0/plugin-work/{}/acknowledge",
        work["id"].as_str().unwrap()
    );
    let other = create_user_and_login(&app, "s10-work-reader", "workreader").await;
    let (_, invisible) = send_json(&app, Method::GET, path, &other, None).await;
    assert_eq!(invisible["items"], json!([]));
    for (session, revision, expected) in [
        (&other, 2, StatusCode::NOT_FOUND),
        (&cookie, 1, StatusCode::NOT_FOUND),
        (&cookie, 2, StatusCode::OK),
    ] {
        let (status, _) = send_json(
            &app,
            Method::POST,
            &ack,
            session,
            Some(json!({"revision":revision})),
        )
        .await;
        assert_eq!(status, expected);
    }
    let (_, readback) = send_json(&app, Method::GET, path, &cookie, None).await;
    assert!(readback["items"][0]["attention"].is_null());
    assert_eq!(readback["items"][0]["summary"]["acknowledgedRevision"], 2);

    let ev_window = EventLogRepo::new(app.pool.clone())
        .read_public_after(0, 100)
        .await
        .unwrap();
    let PublicEventWindow::Events { events, .. } = ev_window else {
        panic!("expected Events window");
    };
    assert!(
        events
            .iter()
            .any(|e| e.topic == botseat_core::event_topics::PLUGIN_WORK_CHANGED)
    );
}

#[tokio::test]
async fn spec010_1_plugin_management_status_notifications_and_accounts() {
    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, _bot_id) = setup_owner_session_and_bot(&app).await;

    // 1. Install bark-notify and verify GET /api/v0/plugin-management exposes connections with device_link_state & last_error
    let (st_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "bark-notify" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    let (st_mgmt, mgmt) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_mgmt, StatusCode::OK);
    let conns = mgmt["connections"].as_array().unwrap();
    let bark_conn = conns
        .iter()
        .find(|c| c["plugin_key"] == "bark-notify")
        .expect("bark-notify default connection");
    assert!(bark_conn.get("device_link_state").is_some());
    assert!(bark_conn.get("last_error").is_some());
    assert!(bark_conn.get("secrets_enc").is_none());
    let conn_id = bark_conn["id"].as_str().unwrap().to_owned();

    // 2. GET /notifications on unsubscribed connection returns 200 with default disabled state
    let (st_notif, notif) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/{conn_id}/notifications"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_notif, StatusCode::OK);
    assert_eq!(notif["subscription"]["enabled"], false);

    // 3. Configure bark-notify against local mock server and run POST /notifications/test
    let mock_bark = spawn_mock(Router::new().route(
        "/push",
        post(|| async { Json(json!({ "code": 200, "message": "success" })) }),
    ))
    .await;
    let (st_cfg, cfg) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": { "BARK_SERVER_URL": format!("{mock_bark}/push") },
            "secrets": { "BARK_DEVICE_KEY": { "mode": "replace", "value": "bark_dev_key_1" } }
        })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);
    assert_eq!(cfg["secrets"]["BARK_DEVICE_KEY"]["configured"], true);
    assert!(!cfg.to_string().contains("bark_dev_key_1"));

    let (st_test_n, test_n) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/notifications/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_test_n, StatusCode::OK);
    assert_eq!(test_n["outcome"]["sent"], true);

    // 4. Device link state appears in batch status endpoint
    let (st_dl, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        &cookie,
        Some(json!({
            "action": "start",
            "sessionId": "sid-status-1",
            "qrCodeDataUrl": "data:image/png;base64,iVBORw0KGgo=",
            "ttlSeconds": 120
        })),
    )
    .await;
    assert_eq!(st_dl, StatusCode::OK);

    let (st_batch, batch) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/status?id={conn_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_batch, StatusCode::OK);
    assert_eq!(batch["connections"][0]["status"], "needs_auth");
    assert_eq!(
        batch["connections"][0]["deviceLinkState"]["sessionId"],
        "sid-status-1"
    );

    // 5. Multi-account create & delete preserves plugin installation
    let (st_acc, acc) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/accounts"),
        &cookie,
        Some(json!({ "accountLabel": "Work Phone" })),
    )
    .await;
    assert_eq!(st_acc, StatusCode::CREATED);
    let acc2_id = acc["connection"]["id"].as_str().unwrap().to_owned();

    let (st_del1, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{acc2_id}/account"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del1, StatusCode::OK);
    let (st_del2, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{conn_id}/account"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del2, StatusCode::OK);

    // Installation remains intact after deleting last account
    let (st_mgmt2, mgmt2) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_mgmt2, StatusCode::OK);
    assert!(
        mgmt2["installations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["plugin_key"] == "bark-notify")
    );
    assert!(
        !mgmt2["connections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["plugin_key"] == "bark-notify")
    );

    // 6. P1-7(b): Unconfigured Bark/PushPlus/Ntfy MUST return 400 without making outbound requests
    for key in ["bark-notify", "pushplus-notify", "ntfy-notify"] {
        let (st_i, _) = send_json(
            &app,
            Method::POST,
            "/api/v0/plugins/install",
            &cookie,
            Some(json!({ "pluginKey": key })),
        )
        .await;
        assert_eq!(st_i, StatusCode::CREATED);
        let (_, m) = send_json(
            &app,
            Method::GET,
            "/api/v0/plugin-management",
            &cookie,
            None,
        )
        .await;
        let cid = m["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["plugin_key"] == key)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (st_t, body_t) = send_json(
            &app,
            Method::POST,
            &format!("/api/v0/plugin-connections/{cid}/notifications/test"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(
            st_t,
            StatusCode::BAD_REQUEST,
            "expected 400 for unconfigured {key}"
        );
        assert_eq!(body_t["error"]["code"], "notification_credential_missing");
    }

    // 7. P0-1 & P0-2: OAuth accepts client-supplied state (matching Tauri loopback) & callback page postMessages opener
    let (st_no, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "notion" })),
    )
    .await;
    assert_eq!(st_no, StatusCode::CREATED);
    let (_, mgmt_no) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let notion_cid = mgmt_no["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "notion")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let client_state = "tauri_loopback_state_0123456789abcdef";
    let (st_oa, oa) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{notion_cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": "https://api.notion.com/v1/oauth/authorize",
            "clientId": "test-client-id",
            "redirectUri": "http://127.0.0.1:41234/callback",
            "state": client_state
        })),
    )
    .await;
    assert_eq!(st_oa, StatusCode::OK);
    assert_eq!(oa["state"], client_state);
    assert!(
        oa["authorizationUrl"]
            .as_str()
            .unwrap()
            .contains(&format!("state={client_state}"))
    );
    let (st_cb, cb) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{notion_cid}/authenticate/callback"),
        &cookie,
        Some(json!({ "state": client_state, "code": "code_from_tauri" })),
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK);
    assert_eq!(cb["authenticated"], true);

    let cb_page = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/plugin-oauth/callback?state=webstate1234567890&code=webcode1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_page.status(), StatusCode::OK);
    let cb_html = String::from_utf8(
        to_bytes(cb_page.into_body(), 64 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(cb_html.contains("botseat:plugin-oauth-callback"));
    assert!(cb_html.contains("window.opener.postMessage"));
    assert!(cb_html.contains("history.replaceState"));
    assert!(!cb_html.contains("botseat://app/v1/oauth/callback"));

    // 7b. Mobile OAuth HTTPS relay handoff & peek-then-remove state protection:
    // - Mismatched connection_id must NOT consume a valid single-use state.
    // - Mobile-initiated HTTPS callback page renders/redirects to botseat://app/v1/oauth/callback.
    // - Valid connection_id consumes the state once; replay is rejected.
    let mobile_state = "mobile_relay_state_0123456789abcdef";
    let (st_moa, moa) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{notion_cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": "https://api.notion.com/v1/oauth/authorize",
            "clientId": "mobile-client-id",
            "redirectUri": "https://botseat.example.com/api/v0/plugin-oauth/callback",
            "state": mobile_state,
            "mobileHandoff": true
        })),
    )
    .await;
    assert_eq!(st_moa, StatusCode::OK);
    assert_eq!(moa["state"], mobile_state);

    let mobile_cb_page = botseat_server::build_app(app.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!(
                    "/api/v0/plugin-oauth/callback?state={mobile_state}&code=mobile_code_42"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mobile_cb_page.status(), StatusCode::OK);
    assert!(
        mobile_cb_page
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    let mobile_cb_html = String::from_utf8(
        to_bytes(mobile_cb_page.into_body(), 64 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(mobile_cb_html.contains("botseat-mobile-return"));
    assert!(mobile_cb_html.contains("history.replaceState"));
    assert!(mobile_cb_html.contains(&format!(
        "botseat://app/v1/oauth/callback?state={mobile_state}&amp;code=mobile_code_42"
    )));
    assert!(mobile_cb_html.contains(&format!(
        "window.location.replace(\"botseat://app/v1/oauth/callback?state={mobile_state}&code=mobile_code_42\")"
    )));

    // Wrong connection_id must fail (unknown connection -> 404) WITHOUT burning `mobile_state`.
    let wrong_cid = new_uuid_v7();
    let (st_wrong_cb, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wrong_cid}/authenticate/callback"),
        &cookie,
        Some(json!({ "state": mobile_state, "code": "mobile_code_42" })),
    )
    .await;
    assert!(
        matches!(st_wrong_cb, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND),
        "unexpected status for mismatched connection: {st_wrong_cb}"
    );

    // Correct connection_id still succeeds after the mismatched attempt.
    let (st_good_cb, good_cb) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{notion_cid}/authenticate/callback"),
        &cookie,
        Some(json!({ "state": mobile_state, "code": "mobile_code_42" })),
    )
    .await;
    assert_eq!(st_good_cb, StatusCode::OK);
    assert_eq!(good_cb["authenticated"], true);

    // Replay of the same state after valid consumption must still fail (single-use).
    let (st_replay_cb, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{notion_cid}/authenticate/callback"),
        &cookie,
        Some(json!({ "state": mobile_state, "code": "mobile_code_42" })),
    )
    .await;
    assert_eq!(st_replay_cb, StatusCode::BAD_REQUEST);

    // 8. P1-8: Custom MCP plugin can recreate default connection via install after deleting last account
    let custom_manifest = json!({
        "schemaVersion": 1,
        "key": "custom-recreate-mcp",
        "version": "1.0.0",
        "name": { "en": "Custom Recreate MCP", "zhCn": "自定义重建 MCP" },
        "description": { "en": "Custom MCP test", "zhCn": "自定义测试" },
        "components": ["mcp"],
        "connections": [{
            "id": "custom-recreate-mcp",
            "transport": "http",
            "auth": "none",
            "endpoint": "https://example.com/mcp",
            "tools": []
        }]
    });
    let (st_cm1, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "manifest": custom_manifest })),
    )
    .await;
    assert_eq!(st_cm1, StatusCode::CREATED);
    let (_, mgmt_cm1) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let cm_cid = mgmt_cm1["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "custom-recreate-mcp")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st_del_cm, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{cm_cid}/account"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del_cm, StatusCode::OK);

    // Re-calling install with only pluginKey recreates default connection from stored manifest
    let (st_cm2, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "custom-recreate-mcp" })),
    )
    .await;
    assert_eq!(st_cm2, StatusCode::CREATED);
    let (_, mgmt_cm2) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let recreated_http = mgmt_cm2["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "custom-recreate-mcp")
        .expect("recreated custom HTTP MCP connection");
    assert_eq!(recreated_http["config"]["url"], "https://example.com/mcp");

    // Also verify stdio custom MCP preserves command & args when recreated
    let custom_stdio_manifest = json!({
        "schemaVersion": 1,
        "key": "custom-recreate-stdio",
        "version": "1.0.0",
        "name": { "en": "Custom Stdio MCP", "zhCn": "自定义 Stdio MCP" },
        "description": { "en": "Custom stdio test", "zhCn": "自定义 stdio 测试" },
        "components": ["mcp"],
        "connections": [{
            "id": "custom-recreate-stdio",
            "transport": "stdio",
            "auth": "none",
            "command": "npx",
            "args": ["-y", "example-mcp"],
            "tools": []
        }]
    });
    let (st_cs1, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "manifest": custom_stdio_manifest })),
    )
    .await;
    assert_eq!(st_cs1, StatusCode::CREATED);
    let (_, mgmt_cs1) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let cs_cid = mgmt_cs1["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "custom-recreate-stdio")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st_del_cs, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{cs_cid}/account"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_del_cs, StatusCode::OK);
    let (st_cs2, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "custom-recreate-stdio" })),
    )
    .await;
    assert_eq!(st_cs2, StatusCode::CREATED);
    let (_, mgmt_cs2) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let recreated_stdio = mgmt_cs2["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "custom-recreate-stdio")
        .expect("recreated custom stdio MCP connection");
    assert_eq!(recreated_stdio["config"]["command"], "npx");
    assert_eq!(
        recreated_stdio["config"]["args"],
        json!(["-y", "example-mcp"])
    );
}

#[tokio::test]
async fn wechat_live_device_link_lifecycle_pg() {
    use botseat_core::models::ExternalMessagingBinding;

    let app = TestApp::new_personal().await;
    let (owner_id, cookie, bot_id) = setup_owner_session_and_bot(&app).await;
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let now = Utc::now();

    // Mock Tencent iLink QR endpoints
    let qr_counter = Arc::new(AtomicUsize::new(0));
    let qc = Arc::clone(&qr_counter);
    let status_step = Arc::new(AtomicUsize::new(0));
    let ss = Arc::clone(&status_step);

    let mock_ilink_base = spawn_mock(
        Router::new()
            .route(
                "/ilink/bot/get_bot_qrcode",
                get(move || {
                    let qc = Arc::clone(&qc);
                    async move {
                        let n = qc.fetch_add(1, Ordering::SeqCst) + 1;
                        Json(json!({
                            "ret": 0,
                            "qrcode": format!("wx-live-qr-{n}"),
                            "qrcode_img_content": format!("https://weixin.qq.com/x/live-{n}")
                        }))
                    }
                }),
            )
            .route(
                "/ilink/bot/get_qrcode_status",
                get(move || {
                    let ss = Arc::clone(&ss);
                    async move {
                        let step = ss.fetch_add(1, Ordering::SeqCst);
                        match step {
                            0 => Json(json!({ "ret": 0, "status": "wait" })),
                            1 => Json(json!({
                                "ret": 0,
                                "status": "scaned_but_redirect",
                                "redirect_host": "evil.example.com"
                            })),
                            2 => Json(json!({
                                "ret": 0,
                                "status": "confirmed",
                                "bot_token": "wx-confirmed-bot-token",
                                "ilink_bot_id": "wx-bot-88",
                                "ilink_user_id": "wx-user-99"
                            })),
                            _ => Json(json!({ "ret": 0, "status": "expired" })),
                        }
                    }
                }),
            ),
    )
    .await;

    // Install built-in `wechat` catalog manifest so `load_connector_def_for_device_link` resolves it
    let (st_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "wechat" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    let wx_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: wx_conn_id,
        plugin_key: "wechat".to_owned(),
        account_label: "WeChat QR E2E".to_owned(),
        status: PluginConnectionStatus::NeedsAuth,
        config: json!({
            "ownerUserId": owner_id,
            "command": "bun",
            "_wechatContextTokens": { "old-peer": { "token": "stale-tok", "updatedAt": 1 } },
            "values": {
                "WECHAT_ILINK_BASE_URL": mock_ilink_base,
                "_wechatContextTokens": { "old-peer": "stale-tok" }
            }
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: Some("previous expired".to_owned()),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Seed an existing binding with an old cursor to verify confirmed re-link resets it
    let binding_id = new_uuid_v7();
    repo.upsert_messaging_binding(&ExternalMessagingBinding {
        id: binding_id,
        platform: "wechat".to_owned(),
        connection_id: wx_conn_id,
        bot_id,
        enabled: true,
        inbound_cursor: Some("old-cursor-buf".to_owned()),
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours: Some(24),
        config: json!({}),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // Config save rejects SSRF lookalike WECHAT_ILINK_BASE_URL
    let (st_bad_cfg, bad_cfg) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": { "WECHAT_ILINK_BASE_URL": "http://localhost.evil.com" },
            "secrets": {}
        })),
    )
    .await;
    assert_eq!(st_bad_cfg, StatusCode::FORBIDDEN);
    assert_eq!(bad_cfg["error"]["code"], "wechat_domain_not_allowed");

    // 1. Start live QR link (even though legacy `command: "bun"` is present!)
    let (st_start, start_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st_start, StatusCode::OK);
    assert_eq!(start_body["deviceLink"]["sessionId"], "wx-live-qr-1");
    assert!(
        start_body["deviceLink"]["qrCodeDataUrl"]
            .as_str()
            .unwrap_or_default()
            .starts_with("data:image/png;base64,")
    );

    // 2. Poll -> wait
    let (st_p1, p1) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "poll", "sessionId": "wx-live-qr-1" })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK);
    assert_eq!(p1["deviceLink"]["status"], "pending");

    // 3. Poll -> scaned_but_redirect with invalid host must ignore redirect_host & keep mock baseUrl
    let (st_p2, p2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "poll", "sessionId": "wx-live-qr-1" })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::OK);
    assert_eq!(p2["deviceLink"]["status"], "scanned");
    assert_eq!(p2["deviceLink"]["baseUrl"], mock_ilink_base);

    // 4. Poll -> confirmed: ready, device_link_state cleared, legacy/stale fields stripped, cursor reset
    let (st_p3, p3) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "poll", "sessionId": "wx-live-qr-1" })),
    )
    .await;
    assert_eq!(st_p3, StatusCode::OK);
    assert_eq!(p3["status"], "ready");

    let conn_ready = repo.get_connection(wx_conn_id).await.unwrap().unwrap();
    assert_eq!(conn_ready.status, PluginConnectionStatus::Ready);
    assert!(
        conn_ready.device_link_state.is_none(),
        "device_link_state must be cleared after confirmed link"
    );
    assert!(conn_ready.config.get("command").is_none());
    assert!(conn_ready.config.get("_wechatContextTokens").is_none());
    assert!(
        conn_ready.config["values"]
            .get("_wechatContextTokens")
            .is_none()
    );
    assert_eq!(
        conn_ready.config["values"]["WECHAT_ILINK_BOT_ID"],
        "wx-bot-88"
    );
    assert_eq!(
        conn_ready.config["values"]["WECHAT_ILINK_USER_ID"],
        "wx-user-99"
    );
    let decrypted = repo
        .decrypt_connection_secrets(&conn_ready, &app.state.config.auth_secret)
        .await
        .unwrap();
    assert_eq!(decrypted["WECHAT_BOT_TOKEN"], "wx-confirmed-bot-token");

    let binding_after = repo
        .get_messaging_binding_by_connection(wx_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        binding_after.inbound_cursor.is_none(),
        "inbound_cursor must be reset upon confirmed WeChat re-link"
    );

    // 5. Second QR start -> poll returns expired: status=needs_auth and device_link_state cleared
    let (st_start2, start2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st_start2, StatusCode::OK);
    let sid2 = start2["deviceLink"]["sessionId"].as_str().unwrap();

    let (st_exp, exp_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/device-link/poll"),
        &cookie,
        Some(json!({ "action": "poll", "sessionId": sid2 })),
    )
    .await;
    assert_eq!(st_exp, StatusCode::OK);
    assert_eq!(exp_body["status"], "expired");

    let conn_exp = repo.get_connection(wx_conn_id).await.unwrap().unwrap();
    assert_eq!(conn_exp.status, PluginConnectionStatus::NeedsAuth);
    assert!(
        conn_exp.device_link_state.is_none(),
        "device_link_state must be cleared after QR expiry"
    );

    // 6. External Messaging Binding API: GET returns supported/replyWindowHours/diagnostics;
    //    PUT saves bot binding + 24h keep-alive reminder; DELETE unbinds cleanly.
    let (st_msg_get, msg_get) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/messaging"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_msg_get, StatusCode::OK);
    assert_eq!(msg_get["supported"], true);
    assert_eq!(msg_get["platform"], "wechat");
    assert_eq!(msg_get["replyWindowHours"], 24);
    assert_eq!(msg_get["binding"]["bot_id"], bot_id.to_string());

    let (st_msg_put, msg_put) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/messaging"),
        &cookie,
        Some(json!({
            "botId": bot_id,
            "enabled": true,
            "reminderEnabled": true,
            "reminderTime": "20:30",
            "timeZone": "Asia/Shanghai"
        })),
    )
    .await;
    assert_eq!(st_msg_put, StatusCode::OK);
    assert_eq!(msg_put["binding"]["enabled"], true);
    assert_eq!(msg_put["binding"]["reply_window_hours"], 24);
    assert_eq!(msg_put["binding"]["config"]["reminderEnabled"], true);
    assert_eq!(msg_put["binding"]["config"]["reminderTime"], "20:30");
    assert_eq!(msg_put["binding"]["config"]["timeZone"], "Asia/Shanghai");

    let (st_msg_del, msg_del) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v0/plugin-connections/{wx_conn_id}/messaging"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_msg_del, StatusCode::OK);
    assert_eq!(msg_del["deleted"], true);
}

#[tokio::test]
#[ignore = "requires disposable PG17 via bash scripts/test-db.sh"]
async fn spec010_dsh_web_lan_login_pairing_and_codingns_webhooks() {
    use axum::ServiceExt as _;

    let app = TestApp::new_personal().await;
    let (_owner_id, cookie, _bot_id) = setup_owner_session_and_bot(&app).await;

    // Bind a real ephemeral HTTP listener for BotSeat so the mock DSH-WEB host can deliver
    // a real `X-CodingNS-*` signed `webhook.test` callback back during `POST /dsh-pair`.
    let bs_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bs_addr = bs_listener.local_addr().unwrap();
    let bs_router = botseat_server::build_app(app.state.clone());
    let bs_server = tokio::spawn(async move {
        axum::serve(bs_listener, bs_router.into_make_service())
            .await
            .unwrap()
    });

    let (st_whu, _) = send_json(
        &app,
        Method::PUT,
        "/api/v0/server-settings/plugin-webhook-base-url",
        &cookie,
        Some(json!({ "pluginWebhookBaseUrl": format!("http://{bs_addr}") })),
    )
    .await;
    assert_eq!(st_whu, StatusCode::OK);

    // Install `dsh-web` and pre-configure EXCLUDED_WORKSPACES to verify pairing preserves it.
    let (st_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "dsh-web" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    let (_, mgmt) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    let dsh_conn_id = mgmt["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "dsh-web" || c["pluginKey"] == "dsh-web")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (st_pre_cfg, _) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{dsh_conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": { "EXCLUDED_WORKSPACES": "ws-hidden" },
            "secrets": {}
        })),
    )
    .await;
    assert_eq!(st_pre_cfg, StatusCode::OK);

    // Start a mock DSH-WEB server implementing login, pair-botseat, Streamable HTTP MCP,
    // webhook-test (which posts back to BotSeat with X-CodingNS-* headers), and logout.
    let captured_webhook_url = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let logged_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let expected_token = "dsh-api-key-live-123".to_owned();
    let expected_whsec = "dsh-whsec-live-456".to_owned();

    let cap_pair = captured_webhook_url.clone();
    let tok_pair = expected_token.clone();
    let sec_pair = expected_whsec.clone();
    let cap_test = captured_webhook_url.clone();
    let sec_test = expected_whsec.clone();
    let tok_mcp = expected_token.clone();
    let lo_flag = logged_out.clone();

    let dsh_app = axum::Router::new()
        .route(
            "/__codingns/login",
            axum::routing::post(|body: axum::body::Bytes| async move {
                let form = String::from_utf8_lossy(&body);
                assert!(form.contains("username=lanadmin"));
                assert!(form.contains("password=lansecret"));
                (
                    StatusCode::SEE_OTHER,
                    [(axum::http::header::SET_COOKIE, "codingns_sid=abc123; HttpOnly")],
                )
            }),
        )
        .route(
            "/codingns/workspaceMcp/pair-botseat",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let cap_pair = cap_pair.clone();
                let tok_pair = tok_pair.clone();
                let sec_pair = sec_pair.clone();
                async move {
                    assert_eq!(headers.get("cookie").unwrap(), "codingns_sid=abc123");
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    let wh = v["payload"]["webhookUrl"].as_str().unwrap().to_owned();
                    *cap_pair.lock().unwrap() = wh;
                    axum::Json(json!({
                        "rpcId": v["rpcId"],
                        "result": {
                            "ok": true,
                            "value": {
                                "token": tok_pair,
                                "webhookSecret": sec_pair,
                                "destinationId": "dest-99"
                            }
                        }
                    }))
                }
            }),
        )
        .route(
            "/mcp",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let tok_mcp = tok_mcp.clone();
                async move {
                    assert_eq!(
                        headers.get("authorization").unwrap(),
                        &format!("Bearer {tok_mcp}")
                    );
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let id = req["id"].clone();
                    let method = req["method"].as_str().unwrap_or("");
                    match method {
                        "initialize" => axum::Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "dsh-web-mock", "version": "1.0.0" }
                            }
                        })),
                        "tools/list" => axum::Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    { "name": "workspace_list", "description": "List workspaces", "inputSchema": { "type": "object" } },
                                    { "name": "session_list", "description": "List sessions", "inputSchema": { "type": "object" } },
                                    { "name": "session_create", "description": "Create session", "inputSchema": { "type": "object" } }
                                ]
                            }
                        })),
                        _ => axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    }
                }
            }),
        )
        .route(
            "/codingns/workspaceMcp/webhook-test",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let cap_test = cap_test.clone();
                let sec_test = sec_test.clone();
                async move {
                    assert_eq!(headers.get("cookie").unwrap(), "codingns_sid=abc123");
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(v["payload"]["id"], "dest-99");
                    let target_url = cap_test.lock().unwrap().clone();
                    let ts = Utc::now().timestamp();
                    let test_body = serde_json::to_vec(&json!({
                        "eventId": "ev-webhook-test-1",
                        "eventType": "webhook.test",
                        "occurredAt": Utc::now().to_rfc3339(),
                    }))
                    .unwrap();
                    let sig = format!(
                        "sha256={}",
                        sign_plugin_webhook(sec_test.as_bytes(), ts, &test_body)
                    );
                    let resp = reqwest::Client::builder()
                        .no_proxy()
                        .build()
                        .unwrap()
                        .post(&target_url)
                        .header("X-CodingNS-Timestamp", ts.to_string())
                        .header("X-CodingNS-Signature", sig)
                        .header("Content-Type", "application/json")
                        .body(test_body)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(resp.status(), StatusCode::OK);
                    axum::Json(json!({
                        "rpcId": v["rpcId"],
                        "result": { "ok": true, "value": { "ok": true } }
                    }))
                }
            }),
        )
        .route(
            "/__codingns/logout",
            axum::routing::post(move |headers: axum::http::HeaderMap| {
                let lo_flag = lo_flag.clone();
                async move {
                    assert_eq!(headers.get("cookie").unwrap(), "codingns_sid=abc123");
                    lo_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    StatusCode::SEE_OTHER
                }
            }),
        );

    let dsh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dsh_addr = dsh_listener.local_addr().unwrap();
    let dsh_server = tokio::spawn(async move { axum::serve(dsh_listener, dsh_app).await.unwrap() });

    let (st_pair, pair_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{dsh_conn_id}/dsh-pair"),
        &cookie,
        Some(json!({
            "hostUrl": format!("http://{dsh_addr}"),
            "username": "lanadmin",
            "password": "lansecret"
        })),
    )
    .await;
    assert_eq!(st_pair, StatusCode::OK, "pair failed: {pair_body}");
    assert_eq!(pair_body["ok"], true);
    assert_eq!(pair_body["paired"], true);
    assert!(logged_out.load(std::sync::atomic::Ordering::SeqCst));

    // Verify configuration view reflects MCP_URL, preserved EXCLUDED_WORKSPACES, secrets, and webhookReceivedAt.
    let (st_cfg, cfg_body) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/{dsh_conn_id}/configuration"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);
    assert_eq!(cfg_body["status"], "ready");
    assert_eq!(
        cfg_body["values"]["MCP_URL"],
        format!("http://{dsh_addr}/mcp")
    );
    assert_eq!(cfg_body["values"]["EXCLUDED_WORKSPACES"], "ws-hidden");
    assert_eq!(cfg_body["secrets"]["API_TOKEN"]["configured"], true);
    assert_eq!(cfg_body["secrets"]["WEBHOOK_SECRET"]["configured"], true);
    assert_eq!(cfg_body["supportsWorkWebhook"], true);
    assert_eq!(
        cfg_body["webhookUrl"],
        format!("http://{bs_addr}/api/plugin-webhooks/{dsh_conn_id}")
    );
    assert!(cfg_body["webhookReceivedAt"].as_str().is_some());

    // Deliver a real DSH-WEB `session.question_asked` webhook signed with `X-CodingNS-*` headers.
    let q_body = serde_json::to_vec(&json!({
        "eventId": "ev-dsh-native-q1",
        "eventType": "session.question_asked",
        "occurredAt": Utc::now().to_rfc3339(),
        "agentId": "agent-1",
        "workspace": { "id": "ws-prod", "name": "Prod Repo" },
        "session": { "id": "sess-native-1", "title": "Refactor auth", "adapterName": "Codex" },
        "data": { "callId": "call-77", "questions": [{ "text": "Proceed with deploy?" }] }
    }))
    .unwrap();
    let ts = Utc::now().timestamp();
    let sig = format!(
        "sha256={}",
        sign_plugin_webhook(expected_whsec.as_bytes(), ts, &q_body)
    );
    let q_resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!(
            "http://{bs_addr}/api/plugin-webhooks/{dsh_conn_id}"
        ))
        .header("X-CodingNS-Timestamp", ts.to_string())
        .header("X-CodingNS-Signature", sig)
        .header("Content-Type", "application/json")
        .body(q_body)
        .send()
        .await
        .unwrap();
    assert_eq!(q_resp.status(), StatusCode::OK);
    let q_val: Value = q_resp.json().await.unwrap();
    assert_eq!(q_val["pluginWorkChangedEmitted"], true);

    let (st_work, work_feed) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-work?includeAll=true",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_work, StatusCode::OK);
    let item = work_feed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["externalId"] == "sess-native-1")
        .expect("DSH-WEB native webhook work item must be present");
    assert_eq!(item["state"], "waiting_owner");
    assert_eq!(item["attention"], "question");
    assert_eq!(item["agentType"], "Codex");
    assert_eq!(item["summary"]["workspace"], "Prod Repo");
    assert_eq!(item["summary"]["detail"], "Proceed with deploy?");

    dsh_server.abort();
    bs_server.abort();
}
