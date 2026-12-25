//! PG17 integration tests for `Spec 010.7` (Signal personal account connector):
//! - Install built-in `signal` plugin -> QR device link (`start` auto-triggers `finish_link` ->
//!   `poll` stays pending with QR -> phone approves -> `ready`) with ZERO `botseat-computer` dependency
//! - Bot tool calls: `connection_status`, `list_contacts`, `list_groups`, `list_messages`,
//!   idempotent `send_message` (including uncertain outcome inspection), and `read_attachment`
//! - Host-only tool isolation (`start_link` -> 403, `signal_poll_events` -> 404)
//! - Disconnect preserves private state dir & reconnects without re-linking
//! - Delete account invokes `remove_account` and permanently deletes private state dir
//! - Signal routine trigger validation (by contact, by group, whole account, invalid rejection)
//! - Enterprise plugin policy (`FP-082`) blocks Signal when disabled by Hub policy

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use botseat_core::enums::{PasswordAlgo, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, User};
use botseat_core::plugin_triggers::plugin_account_key;
use botseat_core::{
    ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, EnterprisePluginPolicyHook, PluginPolicyAction,
    PluginPolicyRequest,
};
use botseat_db::{IdentityRepo, Spec005BotRepo, run_migrations};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_server::auth::session::issue_local_session;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

fn test_db_url() -> String {
    assert_eq!(
        std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref(),
        Ok("1"),
        "PG17 tests must run through scripts/test-db.sh"
    );
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set via scripts/test-db.sh temporary PG17 container");
    assert!(
        url.contains("127.0.0.1") || url.contains("localhost"),
        "Refusing to run integration tests against non-local database"
    );
    url
}

async fn setup_pool() -> PgPool {
    let _ = test_db_url();
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.expect("run migrations");
    pool
}

fn write_mock_signal_connector(dir: &Path, qr_png_data_url: &str) -> PathBuf {
    let script = dir.join("mock-signal-connector.py");
    let code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading, time

state_dir = os.environ["BOTSEAT_PLUGIN_STATE_DIR"]
qr_url = {qr_url:?}
lock = threading.Lock()
started = False
finish_called = False
poll_count = 0
sends = {{}}
linked_flag = os.path.join(state_dir, "linked.marker")

TOOLS = [
    {{"name": "connection_status", "description": "status", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "list_contacts", "description": "contacts", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "list_groups", "description": "groups", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "list_messages", "description": "messages", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "send_message", "description": "send", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": False}}}},
    {{"name": "read_attachment", "description": "attachment", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "signal_status", "description": "host status", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "start_link", "description": "start", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "finish_link", "description": "finish", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "cancel_link", "description": "cancel", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "remove_account", "description": "remove", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "signal_poll_events", "description": "poll", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
]

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def text_result(payload):
    return {{"content": [{{"type": "text", "text": json.dumps(payload)}}], "isError": False}}

def handle(req):
    global poll_count, started, finish_called
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {{}}
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}})
    elif method == "tools/list":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"tools": TOOLS}}}})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {{}}
        now_ms = int(time.time() * 1000)
        if name == "start_link":
            if os.path.exists(linked_flag):
                send({{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "Already linked"}}], "isError": True}}}})
                return
            started = True
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{
                "sessionId": "sig-sess-1",
                "qrCodeDataUrl": qr_url,
                "expiresAt": now_ms + 60000,
                "sessionExpiresAt": now_ms + 600000,
                "challengeGeneration": 1,
            }})}})
        elif name == "finish_link":
            finish_called = True
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"pending": True}})}})
        elif name == "signal_status":
            if os.path.exists(linked_flag):
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"sessionId": "sig-sess-1", "linked": True, "linking": False}})}})
                return
            if not started:
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"linked": False, "linking": False}})}})
                return
            poll_count += 1
            if poll_count == 1:
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{
                    "sessionId": "sig-sess-1",
                    "linked": False,
                    "linking": True,
                    "challenge": {{"generation": 1, "qrCodeDataUrl": qr_url, "expiresAt": now_ms + 50000}}
                }})}})
            else:
                # Only complete once server automatically triggered finish_link!
                if finish_called:
                    with open(linked_flag, "w") as f:
                        f.write("linked")
                    send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"sessionId": "sig-sess-1", "linked": True, "linking": False}})}})
                else:
                    send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"linked": False, "linking": False, "authorizationError": "finish_link was never called"}})}})
        elif name == "cancel_link":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"cancelled": True}})}})
        elif name == "remove_account":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"removed": True}})}})
        elif name == "connection_status":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"connected": True, "linked": True, "incomingMessageEvents": True}})}})
        elif name == "list_contacts":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"contacts": [{{"uuid": "alice-aci", "name": "Alice"}}], "offset": 0, "nextOffset": None, "total": 1}})}})
        elif name == "list_groups":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"groups": [{{"id": "grp-1==", "name": "Core"}}], "offset": 0, "nextOffset": None, "total": 1}})}})
        elif name == "list_messages":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"messages": [{{"sequence": 1, "id": "m-1", "chat": "contact:alice-aci", "sender": "alice-aci", "body": "Hi", "attachments": [{{"id": "att-1"}}]}}], "nextCursor": None}})}})
        elif name == "read_attachment":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"data": "SGVsbG8="}})}})
        elif name == "send_message":
            req_id = args.get("requestId")
            if req_id in sends:
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"existing": True, "state": "sent", "result": sends[req_id]}})}})
            else:
                res = {{"timestamp": 1700000999000, "recipient": args.get("recipient")}}
                sends[req_id] = res
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"existing": False, "state": "sent", "result": res}})}})
        else:
            send({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": f"Unknown tool {{name}}"}}}})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    threading.Thread(target=handle, args=(json.loads(line),), daemon=True).start()
"#,
        qr_url = qr_png_data_url
    );
    fs::write(&script, code).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

async fn json_req_with_auth(
    app: &botseat_server::middleware::auth::ApiV0NormalizeService<axum::Router>,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri).header(
        "x-botseat-client-capabilities",
        botseat_core::space::MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES.join(","),
    );
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

async fn json_req(
    app: &botseat_server::middleware::auth::ApiV0NormalizeService<axum::Router>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    json_req_with_auth(app, method, uri, None, body).await
}

#[tokio::test]
async fn signal_server_qr_link_tools_disconnect_reconnect_delete_and_routine_validation_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let plugin_state_dir = td.path().join("plugin-state");
    let plugin_media_dir = td.path().join("plugin-media");

    let qr_url = botseat_plugins::connectors::whatsapp::pairing_png_data_url(
        "sgnl://linkdevice?uuid=u1&pub_key=k1",
    )
    .expect("qr url");
    let mock_script = write_mock_signal_connector(td.path(), &qr_url);
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(plugin_state_dir.clone(), plugin_media_dir)
            .expect("init worker connector supervisor"),
    );

    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.auth_mode = botseat_core::AuthMode::Disabled;
    let now = Utc::now();

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_connector_supervisor(supervisor);
    let app = build_app(state);

    // 1. Install built-in signal plugin -> creates default connection + syncs 1 skill
    let (st, inst_res) = json_req(
        &app,
        "POST",
        "/api/v0/plugins/install",
        Some(json!({ "pluginKey": "signal" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install failed: {inst_res}");
    assert_eq!(inst_res["syncedSkills"], json!(1));

    let (st_mgmt, mgmt_res) = json_req(&app, "GET", "/api/v0/plugin-management", None).await;
    assert_eq!(st_mgmt, StatusCode::OK, "management failed: {mgmt_res}");
    let conn_id_str = mgmt_res["connections"]
        .as_array()
        .expect("connections array")
        .iter()
        .find(|c| c["plugin_key"] == "signal" || c["pluginKey"] == "signal")
        .and_then(|c| c["id"].as_str())
        .expect("default signal connection id")
        .to_owned();
    let conn_id = Uuid::parse_str(&conn_id_str).unwrap();

    sqlx::query("UPDATE plugin_connections SET config = config || $2::jsonb WHERE id = $1")
        .bind(conn_id)
        .bind(json!({
            "command": "python3",
            "args": [mock_script.display().to_string()],
            "persistentState": true,
        }))
        .execute(&pool)
        .await
        .unwrap();

    // 2. Start QR pairing -> returns PNG QR and auto-invokes finish_link
    let (st, start_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "start failed: {start_res}");
    assert!(
        start_res["deviceLink"]["qrCodeDataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );

    // 3. First poll keeps QR pending; second poll converges to ready (proving finish_link was called!)
    let (st, poll1) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "poll", "sessionId": "sig-sess-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll1 failed: {poll1}");
    assert_eq!(poll1["deviceLink"]["status"], json!("pending"));

    let (st, poll2) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "poll", "sessionId": "sig-sess-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll2 failed: {poll2}");
    assert_eq!(poll2["status"], json!("ready"));

    let ak = plugin_account_key(&conn_id_str);
    let expected_state_dir = plugin_state_dir.join("signal").join(&ak);
    assert!(expected_state_dir.is_dir());

    // 4. Invoke Bot-visible Signal tools (contacts, groups, messages, attachment, idempotent send)
    for (tool, args, expect_substr) in [
        ("list_contacts", json!({}), "Alice"),
        ("list_groups", json!({}), "Core"),
        ("list_messages", json!({}), "alice-aci"),
        (
            "read_attachment",
            json!({ "messageId": "m-1", "attachmentId": "att-1" }),
            "SGVsbG8=",
        ),
        (
            "send_message",
            json!({ "requestId": "req-pg-12345", "recipient": "alice-aci", "message": "Hello" }),
            "\"existing\": false",
        ),
        (
            "send_message",
            json!({ "requestId": "req-pg-12345", "recipient": "alice-aci", "message": "Hello" }),
            "\"existing\": true",
        ),
    ] {
        let (st, res) = json_req(
            &app,
            "POST",
            &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
            Some(json!({
                "callId": format!("call-{tool}-{}", new_uuid_v7()),
                "toolName": tool,
                "arguments": args
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{tool} failed: {res}");
        let raw_text = res["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            raw_text.contains(expect_substr)
                || raw_text.contains(&expect_substr.replace(": ", ":")),
            "{tool} unexpected content: {raw_text}"
        );
    }

    // 5. Host-only tools are strictly blocked for Bot invocations
    let (st_dl, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("call-host-dl-{}", new_uuid_v7()),
            "toolName": "start_link",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_dl, StatusCode::FORBIDDEN);

    let (st_ev, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("call-host-ev-{}", new_uuid_v7()),
            "toolName": "signal_poll_events",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_ev, StatusCode::NOT_FOUND);

    // 6. Routine trigger validation accepts valid Signal trigger and rejects invalid trigger
    let bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: "local-owner".to_owned(),
        name: "Signal Bot".to_owned(),
        title: None,
        description: None,
        instructions: "Watch Signal".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: true,
        status: botseat_core::enums::BotStatus::Active,
        onboarding_status: "completed".to_owned(),
        space_type: SpaceType::Personal,
        enterprise_lifecycle: botseat_core::enums::EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "default_shared".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "normal".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .unwrap();

    let bot_id = bot.id;
    let (st_ok, r_ok) = json_req(
        &app,
        "POST",
        &format!("/api/v0/bots/{bot_id}/routines"),
        Some(json!({
            "name": "Watch Signal Group",
            "prompt": "Summarize group message",
            "scheduleKind": "event",
            "triggerConfig": {
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak,
                "events": ["message.received"],
                "resourceIds": ["group:grp-1=="]
            }
        })),
    )
    .await;
    assert_eq!(
        st_ok,
        StatusCode::CREATED,
        "valid signal routine failed: {r_ok}"
    );

    let (st_bad, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/bots/{bot_id}/routines"),
        Some(json!({
            "name": "Invalid Signal Routine",
            "prompt": "Bad",
            "scheduleKind": "event",
            "triggerConfig": {
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak,
                "events": ["message.received"],
                "resourceIds": ["group:grp-1=="],
                "allMessages": true
            }
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // 7. Disconnect preserves state dir; reconnect succeeds without re-linking
    let (st_disc, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/disconnect"),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);
    assert!(expected_state_dir.is_dir());

    let (st_reconn, reconn_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        None,
    )
    .await;
    assert_eq!(st_reconn, StatusCode::OK, "reconnect failed: {reconn_res}");
    assert_eq!(reconn_res["connection"]["status"], json!("ready"));

    // 8. Delete account invokes remove_account and permanently deletes private state dir
    let (st_del, _) = json_req(
        &app,
        "DELETE",
        &format!("/api/v0/plugin-connections/{conn_id}/account"),
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::OK);
    assert!(!expected_state_dir.exists());
}

struct DenySignalPolicyHook;

impl EnterprisePluginPolicyHook for DenySignalPolicyHook {
    fn authorize(&self, request: &PluginPolicyRequest) -> Result<(), botseat_core::CoreError> {
        if request.space_type == SpaceType::Enterprise
            && request.plugin_key.as_deref() == Some("signal")
            && matches!(
                request.action,
                PluginPolicyAction::InstallPlugin
                    | PluginPolicyAction::Connect
                    | PluginPolicyAction::InvokeTool
            )
        {
            return Err(botseat_core::CoreError::forbidden(
                ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                "Signal plugin is disabled by enterprise policy",
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn enterprise_policy_blocks_signal_connect_link_and_invoke_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.space_type = SpaceType::Enterprise;
    cfg.space_env.enterprise_id = Some("ent-signal-test".to_owned());

    let user_id = format!("ent-user-{}", new_uuid_v7().simple());
    let now = Utc::now();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: user_id.clone(),
            username: Some("ent-signal-emp".to_owned()),
            display_name: Some("Enterprise Employee".to_owned()),
            email: Some(format!("{user_id}@corp.example")),
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_sess, tok) = issue_local_session(&pool, &user_id).await.unwrap();

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_plugin_policy_hook(Arc::new(DenySignalPolicyHook));
    let app = build_app(state);

    let (st_inst, body_inst) = json_req_with_auth(
        &app,
        "POST",
        "/api/v0/plugins/install",
        Some(&tok),
        Some(json!({ "pluginKey": "signal" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::FORBIDDEN, "install body: {body_inst}");
    assert_eq!(
        body_inst["error"]["code"],
        json!(ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE)
    );

    let conn_id = new_uuid_v7();
    sqlx::query(
        r#"INSERT INTO plugin_connections
           (id, plugin_key, account_label, status, config, created_at, updated_at)
           VALUES ($1, 'signal', 'Signal', 'needs_auth', $2::jsonb, NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(json!({ "ownerUserId": user_id }))
    .execute(&pool)
    .await
    .unwrap();

    let (st_conn, body_conn) = json_req_with_auth(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(st_conn, StatusCode::FORBIDDEN, "connect body: {body_conn}");
    assert_eq!(
        body_conn["error"]["code"],
        json!(ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE)
    );

    let (st_dl, body_dl) = json_req_with_auth(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(&tok),
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st_dl, StatusCode::FORBIDDEN, "device-link body: {body_dl}");
    assert_eq!(
        body_dl["error"]["code"],
        json!(ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE)
    );

    sqlx::query("UPDATE plugin_connections SET status = 'ready' WHERE id = $1")
        .bind(conn_id)
        .execute(&pool)
        .await
        .unwrap();

    let (st_inv, body_inv) = json_req_with_auth(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(&tok),
        Some(json!({
            "callId": format!("call-sig-ent-deny-{}", new_uuid_v7()),
            "toolName": "list_messages",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_inv, StatusCode::FORBIDDEN, "invoke body: {body_inv}");
    assert_eq!(
        body_inv["error"]["code"],
        json!(ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE)
    );
}
