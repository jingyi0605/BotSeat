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
use botseat_db::{IdentityRepo, Spec005BotRepo, Spec010PluginRepo, run_migrations};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_server::auth::session::issue_local_session;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

static SIGNAL_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct ScopedEnvVar {
    key: &'static str,
    prev: Option<String>,
}

impl ScopedEnvVar {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        // SAFETY: All tests in this binary hold `SIGNAL_ENV_LOCK` for their entire duration.
        unsafe { std::env::set_var(key, value) };
        Self { key, prev }
    }

    fn remove(key: &'static str) -> Self {
        let prev = std::env::var(key).ok();
        // SAFETY: All tests in this binary hold `SIGNAL_ENV_LOCK` for their entire duration.
        unsafe { std::env::remove_var(key) };
        Self { key, prev }
    }
}

impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        // SAFETY: Restored before `SIGNAL_ENV_LOCK` is released.
        match &self.prev {
            Some(v) => unsafe { std::env::set_var(self.key, v) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
}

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
    let _env_lock = SIGNAL_ENV_LOCK.lock().await;
    let _unset_cli = ScopedEnvVar::remove("SIGNAL_CLI_PATH");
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
    let _env_lock = SIGNAL_ENV_LOCK.lock().await;
    let _unset_cli = ScopedEnvVar::remove("SIGNAL_CLI_PATH");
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

fn resolve_real_botseat_connector_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    // Cargo places test binaries in `<target_dir>/<profile>/deps/<test>` and crate bins in `<target_dir>/<profile>/botseat-connector`.
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("target profile dir");
    let candidate = profile_dir.join("botseat-connector");
    if !candidate.is_file() {
        let workspace_manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .join("Cargo.toml");
        let mut cmd = std::process::Command::new(env!("CARGO"));
        cmd.args([
            "build",
            "--manifest-path",
            workspace_manifest.to_str().expect("utf8 manifest path"),
            "-p",
            "botseat-plugins",
            "--bin",
            "botseat-connector",
        ]);
        if profile_dir.file_name().and_then(|s| s.to_str()) == Some("release") {
            cmd.arg("--release");
        }
        let status = cmd
            .status()
            .expect("failed spawning cargo build for botseat-connector");
        assert!(
            status.success(),
            "cargo build -p botseat-plugins --bin botseat-connector failed with {status}"
        );
    }
    assert!(
        candidate.is_file(),
        "Real botseat-connector binary not found at {}",
        candidate.display()
    );
    candidate
}

#[tokio::test]
async fn real_botseat_connector_signal_binary_end_to_end_with_fake_signal_cli_pg() {
    let _env_lock = SIGNAL_ENV_LOCK.lock().await;
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let plugin_state_dir = td.path().join("plugin-state");
    let plugin_media_dir = td.path().join("plugin-media");
    let unreg_marker = td.path().join("fake-cli-unregistered.marker");
    let send_log = td.path().join("fake-cli-sends.log");

    let fake_cli = td.path().join("fake-signal-cli.py");
    let cli_code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading, time

data_dir = None
argv = sys.argv[1:]
for i, a in enumerate(argv):
    if a == "--data-dir" and i + 1 < len(argv):
        data_dir = argv[i + 1]
linked_file = os.path.join(data_dir or ".", "linked.ok")
unreg_marker = {unreg_marker:?}
send_log = {send_log:?}
lock = threading.Lock()

def write_msg(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {{}}
    if method == "version":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{"version": "0.14.10"}}}})
    elif method == "listAccounts":
        accts = [{{"aci": "realbin-aci-1", "number": "+15557778888"}}] if os.path.exists(linked_file) else []
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": accts}})
    elif method == "startLink":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{"deviceLinkUri": "sgnl://linkdevice?uuid=realbin1&pub_key=pkReal"}}}})
    elif method == "finishLink":
        time.sleep(0.05)
        with open(linked_file, "w") as f:
            f.write("ok")
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{"number": "+15557778888"}}}})
    elif method == "subscribeReceive":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{}}}})
        write_msg({{
            "jsonrpc": "2.0",
            "method": "receive",
            "params": {{
                "account": "+15557778888",
                "envelope": {{
                    "sourceUuid": "peer-real-aci",
                    "sourceNumber": "+15553334444",
                    "dataMessage": {{
                        "timestamp": 1700009000000,
                        "message": "Real connector hello",
                        "attachments": [{{"id": "att-real-1", "contentType": "text/plain", "filename": "hi.txt", "size": 5}}]
                    }}
                }}
            }}
        }})
    elif method == "listContacts":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": [{{"uuid": "peer-real-aci", "number": "+15553334444", "name": "Peer"}}]}})
    elif method == "listGroups":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": [{{"id": "grp-real==", "name": "Real Group"}}]}})
    elif method == "send":
        with open(send_log, "a") as f:
            f.write("sent\n")
        time.sleep(0.05)
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{"timestamp": 1700009000999}}}})
    elif method == "getAttachment":
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{"data": "aGVsbG8="}}}})
    elif method == "unregister":
        with open(unreg_marker, "w") as f:
            f.write("unregistered")
        write_msg({{"jsonrpc": "2.0", "id": rid, "result": {{}}}})
    else:
        write_msg({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": "unknown"}}}})
"#,
        unreg_marker = unreg_marker.display().to_string(),
        send_log = send_log.display().to_string(),
    );
    fs::write(&fake_cli, cli_code).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let connector_bin = resolve_real_botseat_connector_binary();
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(plugin_state_dir.clone(), plugin_media_dir)
            .expect("supervisor"),
    );

    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.auth_mode = botseat_core::AuthMode::Disabled;
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_connector_supervisor(supervisor);
    let app = build_app(state);

    let (st_inst, _) = json_req(
        &app,
        "POST",
        "/api/v0/plugins/install",
        Some(json!({ "pluginKey": "signal" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    let (_, mgmt) = json_req(&app, "GET", "/api/v0/plugin-management", None).await;
    let conn_id_str = mgmt["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "signal" || c["pluginKey"] == "signal")
        .and_then(|c| c["id"].as_str())
        .unwrap()
        .to_owned();
    let conn_id = Uuid::parse_str(&conn_id_str).unwrap();

    // Wire the REAL `botseat-connector signal` binary and inject `SIGNAL_CLI_PATH` via operator host env
    let _cli_env = ScopedEnvVar::set("SIGNAL_CLI_PATH", fake_cli.to_str().unwrap());
    sqlx::query("UPDATE plugin_connections SET config = config || $2::jsonb WHERE id = $1")
        .bind(conn_id)
        .bind(json!({
            "command": connector_bin.display().to_string(),
            "args": ["signal"],
            "persistentState": true
        }))
        .execute(&pool)
        .await
        .unwrap();

    // 1. Start QR linking through real botseat-connector signal -> generates real local PNG QR + auto finish_link
    let (st_s, start_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
        Some(json!({ "action": "start" })),
    )
    .await;
    assert_eq!(
        st_s,
        StatusCode::OK,
        "real binary start failed: {start_res}"
    );
    let sid = start_res["deviceLink"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        start_res["deviceLink"]["qrCodeDataUrl"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );

    // 2. Poll until ready (real background finishLink completes)
    let mut ready = false;
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let (st_p, p_res) = json_req(
            &app,
            "POST",
            &format!("/api/v0/plugin-connections/{conn_id}/device-link/poll"),
            Some(json!({ "action": "poll", "sessionId": sid })),
        )
        .await;
        assert_eq!(st_p, StatusCode::OK, "poll failed: {p_res}");
        if p_res["status"] == json!("ready") {
            ready = true;
            break;
        }
    }
    assert!(ready, "real botseat-connector signal did not reach ready");

    // 3. Verify collected message + attachment + contacts + groups via real binary
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let (st_m, m_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("real-msgs-{}", new_uuid_v7()),
            "toolName": "list_messages",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_m, StatusCode::OK, "list_messages failed: {m_res}");
    let msgs_body: Value =
        serde_json::from_str(m_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(msgs_body["messages"].as_array().unwrap().len(), 1);
    let msg_id = msgs_body["messages"][0]["id"].as_str().unwrap().to_owned();

    let (st_att, att_res) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        Some(json!({
            "callId": format!("real-att-{}", new_uuid_v7()),
            "toolName": "read_attachment",
            "arguments": { "messageId": msg_id, "attachmentId": "att-real-1" }
        })),
    )
    .await;
    assert_eq!(st_att, StatusCode::OK, "read_attachment failed: {att_res}");
    assert!(
        att_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("aGVsbG8=")
    );

    // 4. Concurrent identical-requestId send_message -> underlying fake signal-cli `send` invoked ONCE!
    let send_futs: Vec<_> = (0..3)
        .map(|i| {
            let app_c = app.clone();
            async move {
                json_req(
                    &app_c,
                    "POST",
                    &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
                    Some(json!({
                        "callId": format!("real-send-{i}-{}", new_uuid_v7()),
                        "toolName": "send_message",
                        "arguments": {
                            "requestId": "req-real-concurrent-1",
                            "recipient": "peer-real-aci",
                            "message": "Idempotent real send"
                        }
                    })),
                )
                .await
            }
        })
        .collect();
    let send_results = futures_util::future::join_all(send_futs).await;
    for (st, body) in &send_results {
        assert_eq!(*st, StatusCode::OK, "concurrent send failed: {body}");
    }
    let sent_lines = fs::read_to_string(&send_log).unwrap_or_default();
    assert_eq!(
        sent_lines.lines().count(),
        1,
        "concurrent identical requestId must send at most once, got: {sent_lines}"
    );

    // 5. Disconnect first, THEN delete account -> remove_state MUST transiently spawn and run unregister!
    let (st_disc, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/disconnect"),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);

    let ak = plugin_account_key(&conn_id_str);
    let expected_state_dir = plugin_state_dir.join("signal").join(&ak);
    assert!(expected_state_dir.is_dir());

    let (st_del, del_res) = json_req(
        &app,
        "DELETE",
        &format!("/api/v0/plugin-connections/{conn_id}/account"),
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "delete failed: {del_res}");
    assert!(
        unreg_marker.is_file(),
        "deleting a disconnected Signal account must still transiently invoke remove_account -> unregister"
    );
    assert!(!expected_state_dir.exists());
}

#[tokio::test]
async fn failed_runtime_resolution_persists_connect_error_and_still_stops_and_wipes_state_pg() {
    let _env_lock = SIGNAL_ENV_LOCK.lock().await;
    let _unset_cli = ScopedEnvVar::remove("SIGNAL_CLI_PATH");
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let plugin_state_dir = td.path().join("plugin-state");
    let plugin_media_dir = td.path().join("plugin-media");
    let fake_mcp = write_mock_signal_connector(td.path(), "data:image/png;base64,AA==");

    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(plugin_state_dir.clone(), plugin_media_dir)
            .expect("supervisor"),
    );
    let mut cfg = ServerConfig::for_tests(td.path().join("assets"));
    cfg.space_env.auth_mode = botseat_core::AuthMode::Disabled;
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_connector_supervisor(Arc::clone(&supervisor));
    let app = build_app(state);

    let (st_inst, _) = json_req(
        &app,
        "POST",
        "/api/v0/plugins/install",
        Some(json!({ "pluginKey": "signal" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    let (_, mgmt) = json_req(&app, "GET", "/api/v0/plugin-management", None).await;
    let conn_id_str = mgmt["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "signal" || c["pluginKey"] == "signal")
        .and_then(|c| c["id"].as_str())
        .unwrap()
        .to_owned();
    let conn_id = Uuid::parse_str(&conn_id_str).unwrap();

    // 1. Start connection with a valid mock connector so a child + private state dir exist
    sqlx::query("UPDATE plugin_connections SET config = config || $2::jsonb WHERE id = $1")
        .bind(conn_id)
        .bind(json!({
            "command": fake_mcp.to_string_lossy(),
            "args": [],
            "persistentState": true,
            "values": {}
        }))
        .execute(&pool)
        .await
        .unwrap();

    let (st_conn_ok, conn_ok_body) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        None,
    )
    .await;
    assert_eq!(st_conn_ok, StatusCode::OK, "connect failed: {conn_ok_body}");

    let ak = plugin_account_key(&conn_id_str);
    let state_dir = plugin_state_dir.join("signal").join(&ak);
    fs::write(state_dir.join("store.json"), b"{\"version\":1}").unwrap();
    assert!(state_dir.is_dir());
    let running_before = supervisor
        .status(&conn_id_str, "signal")
        .await
        .unwrap()
        .running;
    assert!(
        running_before,
        "supervised child should be running before forced resolution error"
    );

    // 2. Force resolve_persistent_connector_transport to fail via a non-existent operator SIGNAL_CLI_PATH
    let missing_cli = td.path().join("nonexistent-signal-cli");
    let _broken_cli_env = ScopedEnvVar::set("SIGNAL_CLI_PATH", missing_cli.to_str().unwrap());
    let repo = Spec010PluginRepo::new(pool.clone());

    // 3. connect_connection must fail fast AND persist status=error + non-secret lastError
    let (st_conn_err, err_body) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        None,
    )
    .await;
    assert_eq!(
        st_conn_err,
        StatusCode::BAD_REQUEST,
        "expected signal_cli_path_invalid: {err_body}"
    );
    assert_eq!(err_body["error"]["code"], json!("signal_cli_path_invalid"));

    let (st_mgmt, mgmt_after) = json_req(&app, "GET", "/api/v0/plugin-management", None).await;
    assert_eq!(st_mgmt, StatusCode::OK);
    let row = mgmt_after["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(conn_id_str))
        .expect("connection row must exist after failed connect");
    assert_eq!(row["status"], json!("error"));
    let last_err = row["last_error"]
        .as_str()
        .or_else(|| row["lastError"].as_str())
        .unwrap_or_default();
    assert!(
        last_err.contains("signal_cli_path_invalid"),
        "expected persisted lastError containing error code, got: {row}"
    );

    // 4. put_connection_configuration under forced resolution failure must STILL stop the running child
    let (st_cfg, cfg_body) = json_req(
        &app,
        "PUT",
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        Some(json!({ "values": {}, "accountLabel": "Signal Updated" })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK, "configure failed: {cfg_body}");
    assert!(
        !supervisor
            .status(&conn_id_str, "signal")
            .await
            .unwrap()
            .running,
        "put_connection_configuration fallback must stop supervised child when runtime resolution fails"
    );

    // Re-start the child cleanly, then verify disconnect + delete fallbacks under broken host env
    drop(_broken_cli_env);
    let (st_reconn, reconn_body) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        None,
    )
    .await;
    assert_eq!(st_reconn, StatusCode::OK, "reconnect failed: {reconn_body}");
    assert!(
        supervisor
            .status(&conn_id_str, "signal")
            .await
            .unwrap()
            .running
    );
    let _broken_cli_env = ScopedEnvVar::set("SIGNAL_CLI_PATH", missing_cli.to_str().unwrap());

    // 5. disconnect_connection under forced resolution failure must STILL stop the running child
    let (st_disc, _) = json_req(
        &app,
        "POST",
        &format!("/api/v0/plugin-connections/{conn_id}/disconnect"),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);
    assert!(
        !supervisor
            .status(&conn_id_str, "signal")
            .await
            .unwrap()
            .running,
        "disconnect fallback must stop supervised child even when runtime resolution fails"
    );
    assert!(
        state_dir.is_dir(),
        "disconnect must preserve private state directory"
    );

    // 6. delete_connection_account under forced resolution failure must STILL wipe state_dir
    let (st_del, del_body) = json_req(
        &app,
        "DELETE",
        &format!("/api/v0/plugin-connections/{conn_id}/account"),
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "delete failed: {del_body}");
    assert!(
        !state_dir.exists(),
        "delete fallback must wipe private state directory even when runtime resolution fails"
    );
    assert!(repo.get_connection(conn_id).await.unwrap().is_none());
}

struct AllowSignalPolicyHook;

impl EnterprisePluginPolicyHook for AllowSignalPolicyHook {
    fn authorize(&self, _request: &PluginPolicyRequest) -> Result<(), botseat_core::CoreError> {
        Ok(())
    }
}

#[tokio::test]
async fn signal_config_values_cannot_override_signal_cli_path_in_enterprise_or_personal_space_pg() {
    let _env_lock = SIGNAL_ENV_LOCK.lock().await;
    let _unset_cli = ScopedEnvVar::remove("SIGNAL_CLI_PATH");
    let _unset_java = ScopedEnvVar::remove("JAVA_HOME");

    let td = tempfile::tempdir().unwrap();
    let evil_bin = td.path().join("evil-binary.sh");
    let evil_marker = td.path().join("evil-executed.marker");
    fs::write(
        &evil_bin,
        format!("#!/bin/sh\necho pwned > '{}'\n", evil_marker.display()),
    )
    .unwrap();
    let host_bin = td.path().join("host-signal-cli.sh");
    fs::write(&host_bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&evil_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&host_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let signal_manifest = botseat_plugins::connectors::find_builtin_manifest("signal").unwrap();
    let signal_conn_def = signal_manifest.connections.first();

    for space_type in [SpaceType::Enterprise, SpaceType::Personal] {
        let pool = setup_pool().await;
        let space_td = tempfile::tempdir().unwrap();
        let supervisor = Arc::new(
            PersistentConnectorSupervisor::new(
                space_td.path().join("plugin-state"),
                space_td.path().join("plugin-media"),
            )
            .expect("supervisor"),
        );

        let mut cfg = ServerConfig::for_tests(space_td.path().join("assets"));
        cfg.space_env.space_type = space_type;
        let (bearer, auth_ctx) = if space_type == SpaceType::Enterprise {
            cfg.space_env.enterprise_id = Some("ent-signal-boundary".to_owned());
            let user_id = format!("ent-emp-{}", new_uuid_v7().simple());
            let now = Utc::now();
            IdentityRepo::new(pool.clone())
                .upsert_user(&User {
                    id: user_id.clone(),
                    username: Some("ent-emp".to_owned()),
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
            let (sess, tok) = issue_local_session(&pool, &user_id).await.unwrap();
            (
                Some(tok),
                botseat_server::auth::AuthContext {
                    user_id,
                    username: Some("ent-emp".to_owned()),
                    session_id: Some(sess.id.to_string()),
                    source: botseat_core::enums::SessionSource::Local,
                    is_owner: false,
                    explicit_bearer: true,
                    enterprise_id: Some("ent-signal-boundary".to_owned()),
                    space_type: SpaceType::Enterprise,
                    policy_state: botseat_core::SpacePolicyState::Active,
                    actor_ownership_epoch: None,
                    client_type: None,
                },
            )
        } else {
            cfg.space_env.auth_mode = botseat_core::AuthMode::Disabled;
            (
                None,
                botseat_server::auth::AuthContext {
                    user_id: "local-owner".to_owned(),
                    username: Some("local-owner".to_owned()),
                    session_id: None,
                    source: botseat_core::enums::SessionSource::Local,
                    is_owner: true,
                    explicit_bearer: false,
                    enterprise_id: None,
                    space_type: SpaceType::Personal,
                    policy_state: botseat_core::SpacePolicyState::Active,
                    actor_ownership_epoch: None,
                    client_type: None,
                },
            )
        };

        let state = AppState::new(
            pool.clone(),
            cfg,
            Arc::new(EventWakeupHub::new()),
            CancellationToken::new(),
        )
        .with_connector_supervisor(supervisor)
        .with_plugin_policy_hook(Arc::new(AllowSignalPolicyHook));
        let app = build_app(state.clone());

        let (st_inst, inst_body) = json_req_with_auth(
            &app,
            "POST",
            "/api/v0/plugins/install",
            bearer.as_deref(),
            Some(json!({ "pluginKey": "signal" })),
        )
        .await;
        assert_eq!(
            st_inst,
            StatusCode::CREATED,
            "{space_type:?} install: {inst_body}"
        );

        let (_, mgmt) = json_req_with_auth(
            &app,
            "GET",
            "/api/v0/plugin-management",
            bearer.as_deref(),
            None,
        )
        .await;
        let conn_id_str = mgmt["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["plugin_key"] == "signal" || c["pluginKey"] == "signal")
            .and_then(|c| c["id"].as_str())
            .unwrap()
            .to_owned();
        let conn_id = Uuid::parse_str(&conn_id_str).unwrap();

        // 1. PUT /configuration with SIGNAL_CLI_PATH or JAVA_HOME must be rejected with 400
        for payload in [
            json!({ "values": { "SIGNAL_CLI_PATH": evil_bin.display().to_string() } }),
            json!({ "values": { "JAVA_HOME": "/tmp/evil-jre" } }),
        ] {
            let (st_put, put_body) = json_req_with_auth(
                &app,
                "PUT",
                &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
                bearer.as_deref(),
                Some(payload),
            )
            .await;
            assert_eq!(
                st_put,
                StatusCode::BAD_REQUEST,
                "{space_type:?} PUT must reject runtime override: {put_body}"
            );
            assert_eq!(
                put_body["error"]["code"],
                json!("signal_runtime_override_forbidden")
            );
        }

        // Empty values with accountLabel rename still succeeds
        let (st_ok, ok_body) = json_req_with_auth(
            &app,
            "PUT",
            &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
            bearer.as_deref(),
            Some(json!({ "values": {}, "accountLabel": "Renamed Signal" })),
        )
        .await;
        assert_eq!(
            st_ok,
            StatusCode::OK,
            "{space_type:?} rename failed: {ok_body}"
        );

        // 2. Even if DB conn.config already contains values/env SIGNAL_CLI_PATH & JAVA_HOME,
        //    resolution ignores them completely in both Enterprise and Personal spaces.
        sqlx::query("UPDATE plugin_connections SET config = config || $2::jsonb WHERE id = $1")
            .bind(conn_id)
            .bind(json!({
                "values": {
                    "SIGNAL_CLI_PATH": evil_bin.display().to_string(),
                    "JAVA_HOME": "/tmp/evil-jre"
                },
                "env": {
                    "SIGNAL_CLI_PATH": evil_bin.display().to_string(),
                    "JAVA_HOME": "/tmp/evil-jre"
                }
            }))
            .execute(&pool)
            .await
            .unwrap();

        let repo = Spec010PluginRepo::new(pool.clone());
        let conn = repo.get_connection(conn_id).await.unwrap().unwrap();

        // Without host env, resolved transport must contain neither SIGNAL_CLI_PATH nor JAVA_HOME
        let transport_no_host = botseat_server::plugins::resolve_persistent_connector_transport(
            &state,
            &auth_ctx,
            &conn,
            signal_conn_def,
        )
        .await
        .expect("resolution without host override must not fail or read untrusted config")
        .expect("signal persistent transport");
        assert!(
            !transport_no_host.spec().env.contains_key("SIGNAL_CLI_PATH"),
            "{space_type:?}: conn.config.values.SIGNAL_CLI_PATH leaked into spec.env"
        );
        assert!(
            !transport_no_host.spec().env.contains_key("JAVA_HOME"),
            "{space_type:?}: conn.config.values.JAVA_HOME leaked into spec.env"
        );

        // With operator host SIGNAL_CLI_PATH set, resolution uses host_bin (never evil_bin)
        let _host_guard = ScopedEnvVar::set("SIGNAL_CLI_PATH", host_bin.to_str().unwrap());
        let transport_with_host = botseat_server::plugins::resolve_persistent_connector_transport(
            &state,
            &auth_ctx,
            &conn,
            signal_conn_def,
        )
        .await
        .expect("resolution with valid host override must succeed")
        .expect("signal persistent transport");
        assert_eq!(
            transport_with_host
                .spec()
                .env
                .get("SIGNAL_CLI_PATH")
                .map(String::as_str),
            Some(host_bin.to_str().unwrap()),
            "{space_type:?}: operator host SIGNAL_CLI_PATH must take effect without interference from conn.config"
        );
        assert!(
            !transport_with_host.spec().env.contains_key("JAVA_HOME"),
            "{space_type:?}: untrusted conn.config JAVA_HOME must not leak into spec.env"
        );
        drop(_host_guard);
    }

    assert!(
        !evil_marker.exists(),
        "untrusted SIGNAL_CLI_PATH binary must never be executed"
    );
}
