//! End-to-end HTTP + PG17 integration tests for Spec 010.6 (Extensible External Plugin Platform):
//! - `GET /api/plugins/schema` canonical JSON Schema export
//! - Packaged `stdio` MCP draft import -> manifest edit preserving files -> install materialization
//!   (`${PLUGIN_ROOT}`) -> `skill.path` SKILL.md hydration -> `connect` paginated probe -> `test`
//!   -> `invoke` -> generic `notifications.deliverTool` test -> full sanitized ZIP export
//! - `.cursor-plugin/plugin.json` ZIP import (`format`, `warnings`, `files`, upgrade `changes`).

mod common;

use std::collections::BTreeMap;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::PasswordAlgo;
use botseat_core::models::User;
use botseat_db::{IdentityRepo, Spec010PluginRepo};
use botseat_plugins::package_import::extract_extra_files_from_zip;
use chrono::Utc;
use serde_json::{Value, json};
use tower::ServiceExt;

use common::TestApp;

async fn login_owner(app: &TestApp) -> String {
    let now = Utc::now();
    let pwd_hash = botseat_db::hash_password_argon2id("StrongPass!2026").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: "owner-s106-srv".to_owned(),
            username: Some("owner106".to_owned()),
            display_name: Some("Owner 106".to_owned()),
            email: Some("owner106@example.com".to_owned()),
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
            serde_json::to_vec(&json!({"username": "owner106", "password": "StrongPass!2026"}))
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

async fn send_json(
    app: &TestApp,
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
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

async fn send_raw(
    app: &TestApp,
    method: Method,
    uri: &str,
    cookie: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie);
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let req = builder.body(Body::from(body)).unwrap();
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 8 * 1024 * 1024).await.unwrap();
    (status, bytes.to_vec())
}

fn build_raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

const PACKAGED_PY_MCP: &str = r#"import json, os, sys

initialized = False
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    if "id" not in msg:
        if method == "notifications/initialized":
            initialized = True
        continue
    rid = msg["id"]
    params = msg.get("params") or {}
    if method == "initialize":
        res = {
            "protocolVersion": "2025-03-26",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "packaged-py-mcp", "version": "1.0.0"},
        }
    elif method == "tools/list":
        cursor = params.get("cursor")
        if not cursor:
            res = {
                "tools": [
                    {
                        "name": "greet",
                        "description": "Read-only greeter",
                        "inputSchema": {"properties": {"name": {"type": "string"}}},
                        "annotations": {"readOnlyHint": True},
                    },
                    {
                        "name": "send_notice",
                        "description": "Host-only notification deliver tool",
                        "inputSchema": {"type": "object"},
                    },
                ],
                "nextCursor": "p2",
            }
        else:
            res = {
                "tools": [
                    {
                        "name": "page2_info",
                        "description": "Second page tool",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": True},
                    }
                ]
            }
    elif method == "tools/call":
        tname = params.get("name")
        args = params.get("arguments") or {}
        if tname == "greet":
            prefix = os.environ.get("PLUGIN_GREETING", "Hello")
            cwd_marker = os.path.isfile(os.path.join(os.getcwd(), "connector/server.py"))
            who = args.get("name", "World")
            res = {
                "content": [{"type": "text", "text": f"{prefix}, {who}! init={initialized} cwd_ok={cwd_marker}"}],
                "isError": False,
            }
        elif tname == "send_notice":
            title = args.get("title", "")
            res = {
                "content": [{"type": "text", "text": json.dumps({"status": "sent", "providerMessageId": f"notice:{title}"})}],
                "isError": False,
            }
        else:
            res = {"content": [{"type": "text", "text": "ok"}], "isError": False}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

#[tokio::test]
async fn packaged_stdio_mcp_full_lifecycle_schema_export_and_generic_notification_e2e() {
    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;

    // 1. Canonical PluginManifest JSON Schema endpoint
    let (st, schema) = send_json(&app, Method::GET, "/api/plugins/schema", &cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(schema.get("properties").is_some() || schema.get("$defs").is_some());

    // 2. Import packaged stdio MCP + SKILL.md via /api/plugin-drafts/import
    let manifest_v1 = json!({
        "schemaVersion": 1,
        "key": "ext-greeter",
        "version": "1.0.0",
        "name": { "en": "Ext Greeter" },
        "description": { "en": "Packaged stdio MCP test plugin" },
        "components": ["mcp", "skills"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "cwd": "${PLUGIN_ROOT}",
            "env": { "PLUGIN_GREETING": "${USER_GREETING}" },
            "setup": {
                "fields": [{
                    "name": "USER_GREETING",
                    "label": "Greeting",
                    "required": false,
                    "secret": false,
                    "default": "Hello"
                }]
            },
            "notifications": {
                "deliverTool": "send_notice",
                "maxTextChars": 2000
            }
        }],
        "skills": [{
            "slug": "guide",
            "name": "Greeter Guide",
            "path": "skills/guide/SKILL.md"
        }]
    });

    let (st, imported) = send_json(
        &app,
        Method::POST,
        "/api/plugin-drafts/import",
        &cookie,
        Some(json!({
            "files": {
                "plugin.json": manifest_v1.to_string(),
                "connector/server.py": PACKAGED_PY_MCP,
                "skills/guide/SKILL.md": "---\nname: Greeter Guide\ndescription: How to greet\n---\n# Greeter Guide\nAlways call greet.\n"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "import failed: {imported}");
    assert_eq!(imported["format"], "botseat");
    let files = imported["files"].as_array().unwrap();
    assert!(files.iter().any(|v| v == "connector/server.py"));
    assert!(files.iter().any(|v| v == "skills/guide/SKILL.md"));
    let draft_id = imported["draft"]["id"].as_str().unwrap().to_owned();

    // 3. Edit draft manifest version (1.0.0 -> 1.0.1) and verify attached files are preserved
    let mut manifest_v1_1 = manifest_v1.clone();
    manifest_v1_1["version"] = json!("1.0.1");
    let (st, updated_draft) = send_json(
        &app,
        Method::PUT,
        &format!("/api/plugin-drafts/{draft_id}"),
        &cookie,
        Some(json!({ "manifest": manifest_v1_1 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "update draft failed: {updated_draft}");

    let (st, draft_zip) = send_raw(
        &app,
        Method::GET,
        &format!("/api/plugin-drafts/{draft_id}/export"),
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let draft_extras = extract_extra_files_from_zip(&draft_zip).unwrap();
    assert!(draft_extras.contains_key("connector/server.py"));
    assert!(draft_extras.contains_key("skills/guide/SKILL.md"));

    // 4. Install draft -> materializes package on disk & hydrates saved_skills from SKILL.md
    let (st, inst_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-drafts/{draft_id}/install"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install draft failed: {inst_res}");
    assert_eq!(inst_res["syncedSkills"], 1);
    let install_path = inst_res["installation"]["install_path"].as_str().unwrap();
    assert!(
        std::path::Path::new(install_path)
            .join("connector/server.py")
            .is_file(),
        "expected materialized script under {install_path}"
    );

    let skill_body: String = sqlx::query_scalar(
        "SELECT body FROM saved_skills WHERE source_plugin_id = 'ext-greeter' LIMIT 1",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(skill_body.contains("Always call greet."));

    // 5. Configure connection, connect (paginated stdio probe), test, and invoke read tool
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let conns = repo.list_connections(Some("ext-greeter")).await.unwrap();
    assert_eq!(conns.len(), 1);
    let conn_id = conns[0].id;

    let (st, _) = send_json(
        &app,
        Method::PUT,
        &format!("/api/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({ "values": { "USER_GREETING": "NiHao" }, "secrets": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, connected) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "connect failed: {connected}");
    assert_eq!(connected["connection"]["status"], "ready");
    let snap = connected["connection"]["config"]["tool_snapshot"]
        .as_array()
        .unwrap();
    let names: Vec<&str> = snap.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"greet"));
    assert!(names.contains(&"page2_info"));
    assert!(
        !names.contains(&"send_notice"),
        "host-only notification deliverTool must be hidden from Bot snapshot"
    );

    let (st, test_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "test failed: {test_res}");
    assert_eq!(test_res["ok"], true);

    let (st, inv_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "call-spec0106-greet-1",
            "toolName": "greet",
            "arguments": { "name": "Alice" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "invoke failed: {inv_res}");
    let out_text = inv_res["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(out_text, "NiHao, Alice! init=True cwd_ok=True");

    // 6. Generic manifest-driven `notifications.deliverTool` test delivery (zero builtin enum!)
    let (st, notif_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/notifications/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "notification test failed: {notif_res}");
    assert_eq!(notif_res["outcome"]["sent"], true);
    assert_eq!(
        notif_res["outcome"]["providerResponse"]["providerMessageId"],
        "notice:BotSeat Notification Test"
    );

    // 7. Installed plugin export retains all non-manifest files
    let (st, inst_zip) = send_raw(
        &app,
        Method::GET,
        "/api/plugins/ext-greeter/export",
        &cookie,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let inst_extras: BTreeMap<String, Vec<u8>> = extract_extra_files_from_zip(&inst_zip).unwrap();
    assert!(inst_extras.contains_key("connector/server.py"));
    assert!(inst_extras.contains_key("skills/guide/SKILL.md"));
}

#[tokio::test]
async fn cursor_plugin_zip_import_and_upgrade_diff_e2e() {
    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;

    let cursor_manifest = json!({
        "name": "cursor-helper",
        "displayName": "Cursor Helper",
        "version": "1.0.0",
        "description": "Third-party Cursor plugin",
        "mcpServers": "../mcp.json"
    })
    .to_string();
    let mcp_json = json!({
        "mcpServers": {
            "remote": { "url": "https://mcp.example.com/v1" }
        }
    })
    .to_string();
    let skill_md = b"---\nname: Helper Ops\ndescription: Ops guide\n---\nRun remote tools.\n";

    let zip_v1 = build_raw_zip(&[
        (".cursor-plugin/plugin.json", cursor_manifest.as_bytes()),
        ("mcp.json", mcp_json.as_bytes()),
        ("skills/ops/SKILL.md", skill_md),
        ("hooks/hooks.json", b"{}"),
    ]);

    let (st, resp_bytes) = send_raw(
        &app,
        Method::POST,
        "/api/plugin-drafts/archive",
        &cookie,
        Some("application/zip"),
        zip_v1,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let imported: Value = serde_json::from_slice(&resp_bytes).unwrap();
    assert_eq!(imported["format"], "cursor-plugin");
    assert!(!imported["warnings"].as_array().unwrap().is_empty());
    let draft_id = imported["draft"]["id"].as_str().unwrap();

    let (st, inst_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-drafts/{draft_id}/install"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install failed: {inst_res}");
    assert_eq!(inst_res["syncedSkills"], 1);

    // Re-import v2.0.0 of same key -> server computes `changes` diff against installed v1.0.0
    let cursor_manifest_v2 = json!({
        "name": "cursor-helper",
        "displayName": "Cursor Helper",
        "version": "2.0.0",
        "description": "Third-party Cursor plugin",
        "mcpServers": "../mcp.json"
    })
    .to_string();
    let zip_v2 = build_raw_zip(&[
        (".cursor-plugin/plugin.json", cursor_manifest_v2.as_bytes()),
        ("mcp.json", mcp_json.as_bytes()),
        ("skills/ops/SKILL.md", skill_md),
    ]);
    let (st, resp_bytes_v2) = send_raw(
        &app,
        Method::POST,
        "/api/plugin-drafts/archive",
        &cookie,
        Some("application/zip"),
        zip_v2,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let imported_v2: Value = serde_json::from_slice(&resp_bytes_v2).unwrap();
    let changes = imported_v2["changes"].as_array().unwrap();
    assert!(
        changes
            .iter()
            .any(|c| c.as_str().is_some_and(|s| s.contains("1.0.0 -> 2.0.0"))),
        "expected version diff in changes: {changes:?}"
    );
}

#[tokio::test]
async fn packaged_defaults_upgrade_and_rollback_restore_archive_and_skills_e2e() {
    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;

    let manifest_v1 = json!({
        "schemaVersion": 1,
        "key": "ext-rollback-demo",
        "version": "1.0.0",
        "name": { "en": "Rollback Demo" },
        "description": { "en": "Verify default fields, upgrade refresh, and full rollback" },
        "components": ["mcp", "skills"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "cwd": "${PLUGIN_ROOT}",
            "env": { "PLUGIN_GREETING": "${USER_GREETING}" },
            "setup": {
                "fields": [{
                    "name": "USER_GREETING",
                    "label": "Greeting",
                    "required": false,
                    "secret": false,
                    "default": "DefaultHello"
                }]
            }
        }],
        "skills": [{
            "slug": "guide",
            "name": "Guide",
            "path": "skills/guide"
        }]
    });

    // Install v1
    let (st, imp1) = send_json(
        &app,
        Method::POST,
        "/api/plugin-drafts/import",
        &cookie,
        Some(json!({
            "files": {
                "plugin.json": manifest_v1.to_string(),
                "connector/server.py": PACKAGED_PY_MCP,
                "skills/guide/SKILL.md": "---\nname: Guide\n---\nSkill version 1\n"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "import v1 failed: {imp1}");
    let d1 = imp1["draft"]["id"].as_str().unwrap();
    let (st, inst1) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-drafts/{d1}/install"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install v1 failed: {inst1}");

    // Connect & invoke WITHOUT calling PUT /configuration -> default "DefaultHello" must apply!
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let conn_id = repo
        .list_connections(Some("ext-rollback-demo"))
        .await
        .unwrap()[0]
        .id;
    let (st, conn_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "connect v1 failed: {conn_res}");

    let (st, inv1) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "call-rb-v1",
            "toolName": "greet",
            "arguments": { "name": "Bob" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "invoke v1 failed: {inv1}");
    assert_eq!(
        inv1["result"]["content"][0]["text"].as_str().unwrap(),
        "DefaultHello, Bob! init=True cwd_ok=True"
    );

    // Upgrade to v2 with modified script and SKILL.md
    let mut manifest_v2 = manifest_v1.clone();
    manifest_v2["version"] = json!("2.0.0");
    let script_v2 = PACKAGED_PY_MCP.replace("init={initialized}", "v2=True init={initialized}");
    let (st, imp2) = send_json(
        &app,
        Method::POST,
        "/api/plugin-drafts/import",
        &cookie,
        Some(json!({
            "files": {
                "plugin.json": manifest_v2.to_string(),
                "connector/server.py": script_v2,
                "skills/guide/SKILL.md": "---\nname: Guide\n---\nSkill version 2\n"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "import v2 failed: {imp2}");
    let changes = imp2["changes"].as_array().unwrap();
    assert!(
        changes.iter().any(|c| {
            c.as_str()
                .is_some_and(|s| s.contains("supporting package files") && s.contains("~2"))
        }),
        "expected supporting file modification diff: {changes:?}"
    );
    let d2 = imp2["draft"]["id"].as_str().unwrap();
    let (st, inst2) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-drafts/{d2}/install"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "install v2 failed: {inst2}");

    let (st, inv2) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "call-rb-v2",
            "toolName": "greet",
            "arguments": { "name": "Bob" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "invoke v2 failed: {inv2}");
    assert!(
        inv2["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("v2=True")
    );
    let skill_v2: String = sqlx::query_scalar(
        "SELECT body FROM saved_skills WHERE source_plugin_id = 'ext-rollback-demo' LIMIT 1",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(skill_v2.contains("Skill version 2"));

    // Rollback to v1 -> archive, script, and saved_skills must all revert to v1!
    let (st, rb_res) = send_json(
        &app,
        Method::POST,
        "/api/plugins/ext-rollback-demo/rollback",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rollback failed: {rb_res}");
    assert_eq!(rb_res["rolledBack"], true);
    assert_eq!(rb_res["installation"]["version"], "1.0.0");

    let skill_after_rb: String = sqlx::query_scalar(
        "SELECT body FROM saved_skills WHERE source_plugin_id = 'ext-rollback-demo' LIMIT 1",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(skill_after_rb.contains("Skill version 1"));

    let (st, inv3) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "call-rb-v1-restored",
            "toolName": "greet",
            "arguments": { "name": "Bob" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "invoke after rollback failed: {inv3}");
    assert_eq!(
        inv3["result"]["content"][0]["text"].as_str().unwrap(),
        "DefaultHello, Bob! init=True cwd_ok=True"
    );
}

#[tokio::test]
async fn enterprise_blocks_external_persistent_stdio_and_supervisor_json_has_zero_secrets() {
    use std::sync::Arc;
    // 1. Enterprise space must reject non-whitelisted persistentState:true external stdio plugins
    let mut ent_app = TestApp::new_enterprise("ent-s106", None).await;
    ent_app.state.plugins = Arc::new(botseat_server::plugins::PluginServerState {
        policy_hook: Arc::new(
            botseat_core::DefaultEnterprisePluginPolicyHook::new()
                .with_allowed_plugins(["ext-persistent-stdio"]),
        ),
        oauth_states: Default::default(),
        oauth_refresh_locks: Default::default(),
        file_transfers: Default::default(),
        secure_fill_leases: Default::default(),
        slack_chrome_selections: Default::default(),
        dsh_pairing_active: Default::default(),
    });
    let ent_token = "ent-s106-tok-123456";
    let ent_hash = botseat_core::sha256_hex(ent_token.as_bytes());
    sqlx::query(
        "INSERT INTO users (id, username, account_source) VALUES ('emp-s106', 'emps106', 'hub_shadow')",
    )
    .execute(&ent_app.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sessions (id, user_id, token_hash, source, expires_at) VALUES ('sess-s106', 'emp-s106', $1, 'hub_shadow', now() + interval '1 day')")
        .bind(&ent_hash)
        .execute(&ent_app.pool)
        .await
        .unwrap();

    let persistent_manifest = json!({
        "schemaVersion": 1,
        "key": "ext-persistent-stdio",
        "version": "1.0.0",
        "name": { "en": "Ext Persistent" },
        "description": { "en": "External persistent stdio plugin" },
        "components": ["mcp"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "persistentState": true
        }]
    });
    let now = Utc::now();
    let ent_repo = Spec010PluginRepo::new(ent_app.pool.clone());
    ent_repo
        .upsert_installation(&botseat_core::models::PluginInstallation {
            id: botseat_core::ids::new_uuid_v7(),
            plugin_key: "ext-persistent-stdio".to_owned(),
            version: "1.0.0".to_owned(),
            source_id: None,
            status: botseat_core::enums::PluginInstallationStatus::Installed,
            manifest: persistent_manifest,
            install_path: "plugins/ext-persistent-stdio".to_owned(),
            sha256: "abc".to_owned(),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let ent_conn_id = botseat_core::ids::new_uuid_v7();
    ent_repo
        .insert_connection(&botseat_core::models::PluginConnection {
            id: ent_conn_id,
            plugin_key: "ext-persistent-stdio".to_owned(),
            account_label: "Default".to_owned(),
            status: botseat_core::enums::PluginConnectionStatus::Disconnected,
            config: json!({
                "ownerUserId": "emp-s106",
                "command": "python3",
                "args": ["${PLUGIN_ROOT}/connector/server.py"],
                "persistentState": true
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

    for path in [
        format!("/api/plugin-connections/{ent_conn_id}/connect"),
        format!("/api/plugin-connections/{ent_conn_id}/test"),
    ] {
        let resp = ent_app
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri(&path)
                    .header(header::AUTHORIZATION, format!("Bearer {ent_token}"))
                    .header(
                        "x-botseat-client-capabilities",
                        common::ENTERPRISE_CAPS_HEADER,
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let body = common::response_json(resp).await;
        assert_eq!(body["error"]["code"], "enterprise_stdio_forbidden");
    }

    // 2. Personal space persistent connector must NEVER leak connection secrets into supervisor.json
    let p_app = TestApp::new_personal().await;
    let p_cookie = login_owner(&p_app).await;
    let secret_manifest = json!({
        "schemaVersion": 1,
        "key": "ext-persistent-secret",
        "version": "1.0.0",
        "name": { "en": "Ext Persistent Secret" },
        "description": { "en": "Ensure supervisor.json never receives plaintext secrets" },
        "components": ["mcp"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py", "--tok=${MY_SECRET}"],
            "persistentState": true
        }]
    });
    let (st, imp_p) = send_json(
        &p_app,
        Method::POST,
        "/api/plugin-drafts/import",
        &p_cookie,
        Some(json!({
            "files": {
                "plugin.json": secret_manifest.to_string(),
                "connector/server.py": PACKAGED_PY_MCP
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let p_did = imp_p["draft"]["id"].as_str().unwrap();
    let (st, _) = send_json(
        &p_app,
        Method::POST,
        &format!("/api/plugin-drafts/{p_did}/install"),
        &p_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let p_repo = Spec010PluginRepo::new(p_app.pool.clone());
    let p_conn_id = p_repo
        .list_connections(Some("ext-persistent-secret"))
        .await
        .unwrap()[0]
        .id;
    let (st, _) = send_json(
        &p_app,
        Method::PUT,
        &format!("/api/plugin-connections/{p_conn_id}/configuration"),
        &p_cookie,
        Some(json!({
            "values": {},
            "secrets": {
                "MY_SECRET": { "mode": "replace", "value": "TOP-SECRET-DO-NOT-PERSIST" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, conn_p) = send_json(
        &p_app,
        Method::POST,
        &format!("/api/plugin-connections/{p_conn_id}/connect"),
        &p_cookie,
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "personal persistent connect failed: {conn_p}"
    );

    let (_, state_dir) = p_app
        .state
        .connector_supervisor
        .account_state_dir("ext-persistent-secret", &p_conn_id.to_string())
        .unwrap();
    let sup_json_path = state_dir.join("supervisor.json");
    let raw = std::fs::read_to_string(&sup_json_path)
        .expect("supervisor.json should exist after persistent connect");
    assert!(
        !raw.contains("TOP-SECRET-DO-NOT-PERSIST"),
        "plaintext secret leaked into supervisor.json!"
    );
    assert!(
        raw.contains("--tok=${MY_SECRET}"),
        "expected unexpanded secret placeholder in supervisor.json, got: {raw}"
    );

    let (st, _) = send_json(
        &p_app,
        Method::POST,
        &format!("/api/plugin-connections/{p_conn_id}/disconnect"),
        &p_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn github_topic_botseat_plugin_marketplace_discovery_detail_install_and_invoke_e2e() {
    use axum::extract::Query;
    use axum::routing::get;
    use axum::{Json as AxumJson, Router};
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    let gh_manifest = json!({
        "schemaVersion": 1,
        "key": "gh-weather-helper",
        "version": "1.2.0",
        "name": { "en": "GH Weather Helper", "zhCn": "社区天气助手" },
        "description": { "en": "Community weather plugin", "zhCn": "社区天气插件" },
        "components": ["mcp", "skills"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "cwd": "${PLUGIN_ROOT}",
            "env": { "PLUGIN_GREETING": "${DEFAULT_CITY}" },
            "setup": {
                "fields": [
                    {
                        "name": "DEFAULT_CITY",
                        "label": "Default City",
                        "required": false,
                        "secret": false,
                        "default": "Shanghai"
                    },
                    {
                        "name": "WEATHER_API_KEY",
                        "label": "API Key",
                        "required": false,
                        "secret": true
                    }
                ]
            }
        }],
        "skills": [{
            "slug": "weather-guide",
            "name": "Weather Guide",
            "path": "skills/guide/SKILL.md"
        }]
    });
    let manifest_str = gh_manifest.to_string();
    // Simulate a standard GitHub branch archive ZIP with a top-level `<repo>-<branch>/` folder
    let wrapped_zip = build_raw_zip(&[
        ("botseat-weather-main/plugin.json", manifest_str.as_bytes()),
        (
            "botseat-weather-main/connector/server.py",
            PACKAGED_PY_MCP.as_bytes(),
        ),
        (
            "botseat-weather-main/skills/guide/SKILL.md",
            b"---\nname: Weather Guide\n---\nAlways check weather.\n",
        ),
    ]);

    let manifest_for_raw = manifest_str.clone();
    let zip_for_archive = wrapped_zip.clone();
    let mock_gh = Router::new()
        .route(
            "/search/repositories",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let q = params.get("q").cloned().unwrap_or_default();
                assert!(
                    q.contains("topic:botseat-plugin"),
                    "expected botseat-plugin topic filter, got: {q}"
                );
                AxumJson(json!({
                    "total_count": 1,
                    "items": [{
                        "full_name": "alice/botseat-weather",
                        "name": "botseat-weather",
                        "description": "Weather plugin for BotSeat",
                        "html_url": "https://github.com/alice/botseat-weather",
                        "archived": false,
                        "owner": { "avatar_url": "https://avatars.githubusercontent.com/u/1" }
                    }]
                }))
            }),
        )
        .route(
            "/repos/alice/botseat-weather",
            get(|| async {
                AxumJson(json!({
                    "full_name": "alice/botseat-weather",
                    "default_branch": "main",
                    "description": "Weather plugin for BotSeat",
                    "html_url": "https://github.com/alice/botseat-weather",
                    "owner": { "avatar_url": "https://avatars.githubusercontent.com/u/1" }
                }))
            }),
        )
        .route(
            "/repos/alice/botseat-weather/releases/latest",
            get(|| async { StatusCode::NOT_FOUND }),
        )
        .route(
            "/alice/botseat-weather/main/plugin.json",
            get(move || {
                let body = manifest_for_raw.clone();
                async move { body }
            }),
        )
        .route(
            "/alice/botseat-weather/zip/refs/heads/main",
            get(move || {
                let bytes = zip_for_archive.clone();
                async move { bytes }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_gh).await;
    });
    let base = format!("http://{addr}");

    // Point GitHub marketplace + dummy registry/modelscope at local mock so test is 100% hermetic
    unsafe {
        std::env::set_var("BOTSEAT_GITHUB_API_URL", &base);
        std::env::set_var("BOTSEAT_GITHUB_RAW_URL", &base);
        std::env::set_var("BOTSEAT_GITHUB_ARCHIVE_URL", &base);
        std::env::set_var("BOTSEAT_ONLINE_REGISTRY_URL", format!("{base}/empty-reg"));
        std::env::set_var("BOTSEAT_MODELSCOPE_API_URL", format!("{base}/empty-ms"));
    }

    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;

    // 1. Browse online marketplace (both full and `source=github_community` filter)
    let (st, dir_gh_only) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory?source=github_community",
        &cookie,
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "github-only directory failed: {dir_gh_only}"
    );
    assert_eq!(dir_gh_only["sources"], json!(["github_community"]));
    assert_eq!(dir_gh_only["items"].as_array().unwrap().len(), 1);

    let (st, dir) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "online directory failed: {dir}");
    let items = dir["items"].as_array().unwrap();
    let gh_card = items
        .iter()
        .find(|i| i["id"] == "github:alice/botseat-weather")
        .expect("expected github:alice/botseat-weather in marketplace");
    assert_eq!(gh_card["source"], "github_community");
    assert_eq!(gh_card["needsDetail"], true);
    assert_eq!(gh_card["installed"], false);

    // 2. Detail lookup resolves plugin.json, fields, and fallback branch ZIP URL
    let (st, detail_resp) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory/app?id=github%3Aalice%2Fbotseat-weather",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "detail lookup failed: {detail_resp}");
    let detail_app = &detail_resp["app"];
    assert_eq!(detail_app["installKind"], "github_package");
    assert_eq!(detail_app["title"], "GH Weather Helper");
    assert_eq!(detail_app["titleZh"], "社区天气助手");
    assert_eq!(detail_app["version"], "1.2.0");
    assert_eq!(detail_app["requiresLocalConfirm"], true);
    assert!(
        detail_app["packageUrl"]
            .as_str()
            .unwrap()
            .ends_with("/alice/botseat-weather/zip/refs/heads/main")
    );

    // 3. Stdio community plugin requires explicit confirmation
    let (st_unconfirmed, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": detail_app,
            "values": {},
            "confirmLocalPackage": false
        })),
    )
    .await;
    assert_eq!(st_unconfirmed, StatusCode::BAD_REQUEST);

    // 4. Confirmed install downloads ZIP, strips top-level folder, hydrates skills, probes tools
    let (st_inst, inst) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/online-directory/install",
        &cookie,
        Some(json!({
            "app": detail_app,
            "values": { "WEATHER_API_KEY": "secret-weather-key" },
            "confirmLocalPackage": true
        })),
    )
    .await;
    assert_eq!(
        st_inst,
        StatusCode::CREATED,
        "github install failed: {inst}"
    );
    assert_eq!(inst["pluginKey"], "gh-weather-helper");
    assert_eq!(inst["syncedSkills"], 1);
    assert_eq!(inst["connection"]["status"], "ready");
    let conn_id = inst["connection"]["id"].as_str().unwrap();

    // 5. Invoke tool on installed GitHub community plugin (uses default DEFAULT_CITY="Shanghai")
    let (st_inv, inv) = send_json(
        &app,
        Method::POST,
        &format!("/api/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": "call-gh-community-1",
            "toolName": "greet",
            "arguments": { "name": "Bob" }
        })),
    )
    .await;
    assert_eq!(st_inv, StatusCode::OK, "invoke failed: {inv}");
    assert_eq!(
        inv["result"]["content"][0]["text"].as_str().unwrap(),
        "Shanghai, Bob! init=True cwd_ok=True"
    );

    // 6. Marketplace listing now marks the GitHub community plugin as installed,
    //    and `GET /api/v0/plugins` marks it `thirdParty: true` while built-ins are `thirdParty: false`.
    let (st_plugins, plugins_resp) =
        send_json(&app, Method::GET, "/api/v0/plugins", &cookie, None).await;
    assert_eq!(st_plugins, StatusCode::OK);
    let cards = plugins_resp["plugins"].as_array().unwrap();
    let gh_installed_card = cards
        .iter()
        .find(|p| p["key"] == "gh-weather-helper")
        .expect("installed community plugin must appear in GET /api/v0/plugins");
    assert_eq!(gh_installed_card["thirdParty"], true);
    let builtin_card = cards
        .iter()
        .find(|p| p["key"] == "email")
        .expect("builtin email plugin must appear");
    assert_eq!(builtin_card["thirdParty"], false);

    let (st_after, dir_after) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugins/online-directory",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_after, StatusCode::OK);
    let gh_after = dir_after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "github:alice/botseat-weather")
        .unwrap();
    assert_eq!(gh_after["installed"], true);

    unsafe {
        std::env::remove_var("BOTSEAT_GITHUB_API_URL");
        std::env::remove_var("BOTSEAT_GITHUB_RAW_URL");
        std::env::remove_var("BOTSEAT_GITHUB_ARCHIVE_URL");
        std::env::remove_var("BOTSEAT_ONLINE_REGISTRY_URL");
        std::env::remove_var("BOTSEAT_MODELSCOPE_API_URL");
    }
}
