//! PG17 integration tests for `Spec 010.5` (`FP-101`):
//! - Live QR device-link lifecycle (start -> poll rotation -> linked/ready) hosted in worker/daemon
//!   (ZERO `botseat-computer` dependency!)
//! - Bot tool invocation without extra approval gates (`FP-073` parity) + host-tool isolation
//! - Disconnect preserves private state dir & reconnects without re-linking
//! - Delete account invokes `whatsapp_remove_account` and permanently deletes private state dir
//! - WhatsApp routine trigger validation (`actors`, `resourceIds`, `allMessages`)
//! - Enterprise plugin policy (`FP-082`) blocks WhatsApp when disabled by Hub policy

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

fn write_mock_whatsapp_connector(dir: &Path, qr_png_data_url: &str) -> PathBuf {
    let script = dir.join("mock-wa-connector.py");
    let code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading, time

state_dir = os.environ["BOTSEAT_PLUGIN_STATE_DIR"]
account_id = os.environ["BOTSEAT_PLUGIN_ACCOUNT_ID"]
qr_url = {qr_url:?}
lock = threading.Lock()
started = False
poll_count = 0
linked_flag = os.path.join(state_dir, "linked.marker")

TOOLS = [
    {{"name": "connection_status", "description": "status", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "list_chats", "description": "chats", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
    {{"name": "send_text", "description": "send", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": False}}}},
    {{"name": "whatsapp_start_link", "description": "start", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "whatsapp_finish_link", "description": "finish", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "whatsapp_link_status", "description": "status", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "whatsapp_cancel_link", "description": "cancel", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "whatsapp_remove_account", "description": "remove", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
    {{"name": "whatsapp_poll_events", "description": "poll", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
]

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def text_result(payload):
    return {{"content": [{{"type": "text", "text": json.dumps(payload)}}], "isError": False}}

def handle(req):
    global poll_count, started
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
        if name == "whatsapp_start_link":
            if os.path.exists(linked_flag):
                send({{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "Already linked"}}], "isError": True}}}})
                return
            started = True
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{
                "sessionId": "wa-sess-1",
                "qrCodeDataUrl": qr_url,
                "expiresAt": now_ms + 60000,
                "sessionExpiresAt": now_ms + 600000,
                "challengeGeneration": 1,
            }})}})
        elif name == "whatsapp_link_status":
            if os.path.exists(linked_flag):
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"sessionId": "wa-sess-1", "linked": True, "linking": False}})}})
                return
            if not started:
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"linked": False, "linking": False}})}})
                return
            poll_count += 1
            if poll_count == 1:
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{
                    "sessionId": "wa-sess-1",
                    "linked": False,
                    "linking": True,
                    "challenge": {{"generation": 2, "qrCodeDataUrl": qr_url, "expiresAt": now_ms + 20000}}
                }})}})
            else:
                with open(linked_flag, "w") as f:
                    f.write("linked")
                send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"sessionId": "wa-sess-1", "linked": True, "linking": False}})}})
        elif name == "whatsapp_cancel_link":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"cancelled": True}})}})
        elif name == "whatsapp_remove_account":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"removed": True}})}})
        elif name == "list_chats":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"success": True, "data": [{{"jid": "8613800138000@s.whatsapp.net", "name": "Alice"}}]}} )}})
        elif name == "send_text":
            send({{"jsonrpc": "2.0", "id": rid, "result": text_result({{"success": True, "data": {{"message_id": "WA-MSG-1", "to": args.get("to")}}}} )}})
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
async fn whatsapp_server_qr_link_tools_disconnect_reconnect_delete_and_routine_validation_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let plugin_state_dir = td.path().join("plugin-state");
    let plugin_media_dir = td.path().join("plugin-media");

    let qr_url = botseat_plugins::connectors::whatsapp::pairing_png_data_url("2@test,a,b,sec,1")
        .expect("qr url");
    let mock_script = write_mock_whatsapp_connector(td.path(), &qr_url);
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(plugin_state_dir.clone(), plugin_media_dir)
            .expect("init worker connector supervisor"),
    );

    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.auth_mode = botseat_core::AuthMode::Disabled;
    // Deliberately leave computer_base_url = None and insert ZERO computers rows:
    // proves WhatsApp runs purely inside worker/daemon with ZERO botseat-computer dependency!
    let now = Utc::now();

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_connector_supervisor(supervisor);
    let app = build_app(state);

    // 1. Install built-in whatsapp plugin -> creates default connection + syncs 2 skills
    let (st, inst_res) = json_req(
        &app,
        "POST",
        "/api/v0/plugins/install",
        Some(json!({ "pluginKey": "whatsapp" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install failed: {inst_res}");
    assert_eq!(inst_res["syncedSkills"], json!(2));

    let (st_mgmt, mgmt_res) = json_req(&app, "GET", "/api/v0/plugin-management", None).await;
    assert_eq!(st_mgmt, StatusCode::OK, "management failed: {mgmt_res}");
    let conn_id_str = mgmt_res["connections"]
        .as_array()
        .expect("connections array")
        .iter()
        .find(|c| c["plugin_key"] == "whatsapp" || c["pluginKey"] == "whatsapp")
        .and_then(|c| c["id"].as_str())
        .expect("default whatsapp connection id")
        .to_owned();
    let conn_id = Uuid::parse_str(&conn_id_str).unwrap();

    // Point the connection's command to our mock python stdio connector for deterministic PG17 E2E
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

    // 1b. Testing an unlinked WhatsApp connection must NOT flip it to Ready (`H-1` regression guard)
    let (st_unlinked_test, unlinked_test_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/test"),
        None,
    )
    .await;
    assert_eq!(st_unlinked_test, StatusCode::OK);
    assert_eq!(unlinked_test_res["ok"], json!(false));
    assert_ne!(unlinked_test_res["connection"]["status"], json!("ready"));

    // 2. Start QR pairing -> receives valid local PNG QR data URL
    let (st, start_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "start failed: {start_res}");
    assert_eq!(start_res["deviceLink"]["challengeGeneration"], json!(1));
    assert!(
        start_res["deviceLink"]["qrCodeDataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    let fixed_session_exp = start_res["deviceLink"]["sessionExpiresAt"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. First poll -> QR rotated to generation 2 while keeping fixed sessionExpiresAt
    let (st, poll1) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "poll", "sessionId": "wa-sess-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll1 failed: {poll1}");
    assert_eq!(poll1["deviceLink"]["challengeGeneration"], json!(2));
    assert_eq!(
        poll1["deviceLink"]["sessionExpiresAt"],
        json!(fixed_session_exp)
    );

    // 4. Second poll -> phone linked -> connection transitions to ready
    let (st, poll2) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "poll", "sessionId": "wa-sess-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll2 failed: {poll2}");
    assert_eq!(poll2["status"], json!("ready"));

    let ak = plugin_account_key(&conn_id_str);
    let expected_state_dir = plugin_state_dir.join("whatsapp").join(&ak);
    assert!(
        expected_state_dir.is_dir(),
        "private account state dir must exist under worker plugin-state root"
    );

    // 5. Invoke list_chats and send_text directly without extra approval card gate
    let (st, chats_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("call-chats-{}", new_uuid_v7()),
            "toolName": "list_chats",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "list_chats failed: {chats_res}");
    assert!(chats_res["result"]["content"].to_string().contains("Alice"));

    let (st, send_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("call-send-{}", new_uuid_v7()),
            "toolName": "send_text",
            "arguments": { "to": "8613800138000@s.whatsapp.net", "message": "Hi Alice" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "send_text failed: {send_res}");
    assert!(
        send_res["result"]["content"]
            .to_string()
            .contains("WA-MSG-1")
    );

    // 6. Host-only tools are strictly blocked for Bot invocations
    let (st_dl, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("call-host-dl-{}", new_uuid_v7()),
            "toolName": "whatsapp_start_link",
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
            "toolName": "whatsapp_poll_events",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_ev, StatusCode::NOT_FOUND);

    // 7. Disconnect preserves private state dir; reconnect returns straight to ready without QR!
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/disconnect"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        expected_state_dir.is_dir(),
        "disconnect must preserve private state directory"
    );

    let (st, reconn) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reconnect failed: {reconn}");
    assert_eq!(reconn["connection"]["status"], json!("ready"));

    // 8. Routine trigger validation on HTTP endpoint (accepts contact / allMessages, rejects invalid)
    let bot_id = new_uuid_v7();
    let bot = Bot {
        id: bot_id,
        owner_user_id: "local-owner".to_owned(),
        name: "WA Bot".to_owned(),
        title: None,
        description: None,
        instructions: String::new(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: false,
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

    // Invalid: allMessages combined with resourceIds
    let (st_bad, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/bots/{bot_id}/routines"),
        Some(json!({
            "name": "Bad WA Routine",
            "prompt": "Handle",
            "scheduleKind": "event",
            "triggerConfig": {
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak,
                "events": ["message.received"],
                "resourceIds": ["8613800138000@s.whatsapp.net"],
                "allMessages": true
            }
        })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // Valid: contact actor subscription
    let (st_ok, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/bots/{bot_id}/routines"),
        Some(json!({
            "name": "Alice WA Routine",
            "prompt": "Summarize Alice's message",
            "scheduleKind": "event",
            "triggerConfig": {
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak,
                "events": ["message.received"],
                "actors": ["8613800138000@s.whatsapp.net"]
            }
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED);

    // 9. Deleting the account stops the connector and permanently deletes private state!
    let (st, del_res) = json_req(
        &app,
        "DELETE",
        &format!("/api/v0/plugin-connections/{conn_id}/account"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "delete failed: {del_res}");
    assert!(
        !expected_state_dir.exists(),
        "deleting account MUST permanently remove private state directory"
    );
}

struct DenyWhatsAppEnterpriseHook;

impl EnterprisePluginPolicyHook for DenyWhatsAppEnterpriseHook {
    fn authorize(&self, req: &PluginPolicyRequest) -> Result<(), botseat_core::CoreError> {
        if req.space_type == SpaceType::Enterprise
            && req.plugin_key.as_deref() == Some("whatsapp")
            && matches!(
                req.action,
                PluginPolicyAction::Connect | PluginPolicyAction::InvokeTool
            )
        {
            return Err(botseat_core::CoreError::forbidden(
                ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                "WhatsApp plugin is disabled by enterprise policy",
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn enterprise_policy_fp082_blocks_whatsapp_when_disabled() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.space_type = SpaceType::Enterprise;
    cfg.space_env.enterprise_id = Some("ent-1".to_owned());

    let uid = format!("usr-{}", new_uuid_v7());
    let now = Utc::now();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: uid.clone(),
            username: Some("ent-emp-1".to_owned()),
            display_name: Some("Enterprise Employee".to_owned()),
            email: None,
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_sess, tok) = issue_local_session(&pool, &uid).await.unwrap();

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_plugin_policy_hook(Arc::new(DenyWhatsAppEnterpriseHook));
    let app = build_app(state);

    let conn_id = new_uuid_v7();
    sqlx::query(
        r#"INSERT INTO plugin_connections
           (id, plugin_key, account_label, status, config, created_at, updated_at)
           VALUES ($1, 'whatsapp', 'WhatsApp', 'needs_auth', $2::jsonb, NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(json!({ "ownerUserId": uid }))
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

    // Flip connection to `ready` to simulate policy disabling an existing connection before `/invoke`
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
            "callId": format!("call-ent-deny-{}", new_uuid_v7()),
            "toolName": "list_chats",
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
