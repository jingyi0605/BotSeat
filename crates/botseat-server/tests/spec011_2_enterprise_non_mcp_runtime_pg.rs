//! Spec 011.2 PG17 integration tests: Enterprise Space Non-MCP Plugin Runtime (`FP-082`).
//!
//! Verifies end-to-end against an isolated temporary PostgreSQL 17 database and local mock Hub:
//! 1. Enterprise built-in native connectors (`siyuan`, `dingtalk-notify`) execute real protocol
//!    requests with encrypted per-user credentials, record `completed`/`failed` in
//!    `plugin_invocations`, redact secrets on error, and enforce Hub enable/disable/revocation/503.
//! 2. Enterprise Pathway 3 private `.zip` stdio packages (both one-shot `StdioMcpClient` and
//!    persistent `PersistentConnectorSupervisor`) download from Hub, verify SHA-256, execute real
//!    stdio MCP servers, auto-recover cleared disk cache, fail-closed on tampered SHA-256, stop
//!    supervised processes on revocation directive, and still allow uninstall after revocation.
//! 3. Non-admitted local stdio commands remain blocked with `403 enterprise_stdio_forbidden`,
//!    and skill-only packages without a runtime host still return `501 plugin_runtime_unavailable`.
//! 4. Personal space executes built-in native connectors with zero Hub calls.

mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::Path as AxumPath;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::{
    AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind, SpaceType, sha256_hex,
};
use botseat_plugins::enterprise_policy::private_package::build_stored_zip_bytes;
use botseat_server::ServerConfig;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};

const STDIO_CALC_MCP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method", "")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "protocolVersion": "2025-03-26",
                "serverInfo": {"name": "corp-stdio-calc", "version": "1.0.0"},
                "capabilities": {"tools": {}}
            }
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "tools": [
                    {"name": "add_numbers", "description": "Add two numbers", "inputSchema": {"type": "object"}},
                    {"name": "fail_tool", "description": "Always fails", "inputSchema": {"type": "object"}}
                ]
            }
        }
    elif method == "tools/call":
        params = req.get("params", {})
        name = params.get("name", "")
        args = params.get("arguments", {})
        sec = os.environ.get("CORP_API_KEY", "")
        root = os.environ.get("BOTSEAT_PLUGIN_ROOT", "")
        if name == "add_numbers":
            total = int(args.get("a", 0)) + int(args.get("b", 0))
            payload = {"sum": total, "hasSecret": sec == "corp-secret-xyz", "hasRoot": bool(root)}
            resp = {
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "content": [{"type": "text", "text": json.dumps(payload)}],
                    "isError": False
                }
            }
        elif name == "fail_tool":
            resp = {
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "content": [{"type": "text", "text": f"backend boom for key={sec}"}],
                    "isError": True
                }
            }
        else:
            resp = {"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"unknown tool {name}"}}
    else:
        resp = {"jsonrpc": "2.0", "id": rid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

const PERSISTENT_COUNTER_MCP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys

seq = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method", "")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "protocolVersion": "2025-03-26",
                "serverInfo": {"name": "corp-persistent-stdio", "version": "1.0.0"},
                "capabilities": {"tools": {}}
            }
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "tools": [{"name": "next_seq", "description": "Monotonic counter", "inputSchema": {"type": "object"}}]
            }
        }
    elif method == "tools/call":
        seq += 1
        payload = {"seq": seq, "pid": os.getpid(), "hasRoot": bool(os.environ.get("BOTSEAT_PLUGIN_ROOT"))}
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "content": [{"type": "text", "text": json.dumps(payload)}],
                "isError": False
            }
        }
    else:
        resp = {"jsonrpc": "2.0", "id": rid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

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
        base64::engine::general_purpose::STANDARD.encode(&spki)
    );
    (kp, pem)
}

fn signed_enterprise_req(
    method: Method,
    uri: &str,
    kp: &Ed25519KeyPair,
    enterprise_id: &str,
    user_id: &str,
    body: Value,
) -> Request<Body> {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": user_id,
        "sessionId": format!("hub-sess-{user_id}"),
        "authVersion": 1,
        "issuedAt": chrono::Utc::now().to_rfc3339(),
        "username": user_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let raw_body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(serde_json::to_vec(&body).unwrap())
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER);
    if !body.is_null() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder.body(raw_body).unwrap()
}

fn internal_req(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer ctrl-tok-0112")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

async fn start_mock_http(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn new_enterprise_app(enterprise_id: &str, hub_url: String, pem: String) -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some(enterprise_id.to_owned()),
        enterprise_name: Some("Acme Spec 011.2".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-inst-tok-0112".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.hub_public_key_pem = Some(pem);
    cfg.control_token = Some("ctrl-tok-0112".to_owned());
    cfg.enterprise_owner_user_id = Some("emp-0112".to_owned());
    cfg.instance_id = Some("inst-0112".to_owned());
    TestApp::with_config(cfg, tmp).await
}

#[tokio::test]
async fn enterprise_builtin_native_connector_invoke_and_hub_revocation_pg() {
    let (kp, pem) = gen_ed25519();

    // 1. Mock SiYuan upstream server verifying employee's encrypted token
    let siyuan_hits = Arc::new(AtomicUsize::new(0));
    let siyuan_hits_c = Arc::clone(&siyuan_hits);
    let mock_siyuan = Router::new().route(
        "/api/notebook/lsNotebooks",
        post(move |headers: axum::http::HeaderMap| {
            let hits = Arc::clone(&siyuan_hits_c);
            async move {
                assert_eq!(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Token emp-siyuan-secret-42")
                );
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "code": 0,
                    "msg": "",
                    "data": {
                        "notebooks": [
                            { "id": "nb-1", "name": "Engineering Handbook", "closed": false }
                        ]
                    }
                }))
            }
        }),
    );
    let siyuan_url = start_mock_http(mock_siyuan).await;

    // 2. Mock DingTalk notification webhook server
    let notify_hits = Arc::new(AtomicUsize::new(0));
    let notify_hits_c = Arc::clone(&notify_hits);
    let mock_notify = Router::new().route(
        "/robot/send",
        post(move |Json(body): Json<Value>| {
            let hits = Arc::clone(&notify_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                assert!(body.to_string().contains("Enterprise Alert"));
                Json(json!({ "errcode": 0, "errmsg": "ok" }))
            }
        }),
    );
    let notify_url = format!("{}/robot/send", start_mock_http(mock_notify).await);

    // 3. Mock Hub with toggleable enable/disable and 503 outage switches
    let siyuan_enabled = Arc::new(AtomicBool::new(true));
    let hub_outage = Arc::new(AtomicBool::new(false));
    let se_c = Arc::clone(&siyuan_enabled);
    let ho_c = Arc::clone(&hub_outage);
    let mock_hub = Router::new()
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let se = Arc::clone(&se_c);
                let ho = Arc::clone(&ho_c);
                async move {
                    if ho.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": "hub_down" } })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "policyVersion": 20,
                            "allowCustomMcp": false,
                            "allowCustomPluginSources": false,
                            "allowedPlugins": [
                                {
                                    "pluginKey": "siyuan",
                                    "name": "SiYuan",
                                    "sourceOrigin": "builtin",
                                    "enabled": se.load(Ordering::SeqCst)
                                },
                                {
                                    "pluginKey": "dingtalk-notify",
                                    "name": "DingTalk Notify",
                                    "sourceOrigin": "builtin",
                                    "enabled": true
                                }
                            ]
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/{key}/install-check",
            post(|AxumPath(key): AxumPath<String>| async move {
                if matches!(key.as_str(), "siyuan" | "dingtalk-notify") {
                    Json(json!({ "decision": "ALLOW" }))
                } else {
                    Json(json!({ "decision": "DENY" }))
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let app = new_enterprise_app("ent-0112", hub_url, pem).await;

    // Install & connect SiYuan with structured values + encrypted secrets
    let inst = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/install",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({}),
        ))
        .await;
    assert_eq!(inst.status(), StatusCode::CREATED);

    let conn_resp = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/connections",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "accountLabel": "emp-siyuan",
                "values": { "SIYUAN_BASE_URL": siyuan_url },
                "secrets": { "SIYUAN_API_TOKEN": "emp-siyuan-secret-42" }
            }),
        ))
        .await;
    assert_eq!(conn_resp.status(), StatusCode::CREATED);
    let conn_json = response_json(conn_resp).await;
    assert!(!conn_json.to_string().contains("emp-siyuan-secret-42"));

    // Invoke SiYuan built-in connector tool -> 200 + `completed` in PG17
    let invoke_ok = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "callId": "call-ent-siyuan-1",
                "toolName": "list_notebooks",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(invoke_ok.status(), StatusCode::OK);
    let ok_json = response_json(invoke_ok).await;
    assert_eq!(ok_json["transport"], "builtin");
    assert_eq!(
        ok_json["result"]["notebooks"][0]["name"],
        "Engineering Handbook"
    );
    assert_eq!(siyuan_hits.load(Ordering::SeqCst), 1);

    let (status_1, err_1): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM plugin_invocations WHERE call_id = 'call-ent-siyuan-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(status_1, "completed");
    assert!(err_1.is_none());

    // Unknown tool fails cleanly and records `failed`
    let invoke_missing = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "callId": "call-ent-siyuan-bad",
                "toolName": "nonexistent_tool",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(invoke_missing.status(), StatusCode::NOT_FOUND);
    let (status_bad, err_bad): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM plugin_invocations WHERE call_id = 'call-ent-siyuan-bad'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(status_bad, "failed");
    assert!(!err_bad.unwrap_or_default().contains("emp-siyuan-secret-42"));

    // Explicit non-existent connectionId MUST return 404 (no silent fallback)
    let bad_conn = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "connectionId": Uuid::new_v4(),
                "toolName": "list_notebooks",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(bad_conn.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response_json(bad_conn).await["error"]["code"],
        "plugin_connection_unavailable"
    );

    // Built-in notification channel (`dingtalk-notify`) works end-to-end
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/dingtalk-notify/install",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({}),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/dingtalk-notify/connections",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "accountLabel": "ops-webhook",
                "secrets": {
                    "DINGTALK_WEBHOOK_URL": notify_url,
                    "DINGTALK_WEBHOOK_SECRET": "sec-dt-ent-0112"
                }
            }),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let notify_resp = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/dingtalk-notify/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({
                "callId": "call-ent-notify-1",
                "toolName": "deliver_notification",
                "arguments": { "title": "Enterprise Alert", "body": "Build green" }
            }),
        ))
        .await;
    assert_eq!(notify_resp.status(), StatusCode::OK);
    assert_eq!(response_json(notify_resp).await["transport"], "builtin");
    assert_eq!(notify_hits.load(Ordering::SeqCst), 1);

    // Hub disables `siyuan` + pushes policy invalidation directive -> 403 enterprise_plugin_revoked
    siyuan_enabled.store(false, Ordering::SeqCst);
    let dir_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-disable-siyuan",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "enforcement": "mandatory",
                    "pluginKey": "siyuan"
                }]
            }),
        ))
        .await;
    assert_eq!(dir_resp.status(), StatusCode::OK);

    let revoked = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({ "toolName": "list_notebooks", "arguments": {} }),
        ))
        .await;
    assert_eq!(revoked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(revoked).await["error"]["code"],
        "enterprise_plugin_revoked"
    );
    assert_eq!(siyuan_hits.load(Ordering::SeqCst), 1);

    // Hub outage -> invalidate cache -> fail-closed 503 enterprise_plugin_policy_unavailable
    hub_outage.store(true, Ordering::SeqCst);
    app.state.enterprise.plugin_policy.invalidate_all().await;
    let unavailable = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/dingtalk-notify/invoke",
            &kp,
            "ent-0112",
            "emp-0112",
            json!({ "toolName": "deliver_notification", "arguments": { "title": "Blocked" } }),
        ))
        .await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response_json(unavailable).await["error"]["code"],
        "enterprise_plugin_policy_unavailable"
    );
    assert_eq!(notify_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn enterprise_private_zip_stdio_and_persistent_runtime_with_digest_and_revocation_pg() {
    let (kp, pem) = gen_ed25519();

    // Package A: One-shot stdio private plugin (wrapped in a subdirectory to verify root detection)
    let calc_manifest = json!({
        "pluginKey": "corp-stdio-calc",
        "version": "1.0.0",
        "name": "Corp Stdio Calculator",
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"]
        }]
    });
    let calc_zip = build_stored_zip_bytes(&[
        (
            "corp-stdio-calc/plugin.json",
            calc_manifest.to_string().as_bytes(),
        ),
        (
            "corp-stdio-calc/connector/server.py",
            STDIO_CALC_MCP_PY.as_bytes(),
        ),
    ]);
    let calc_sha = sha256_hex(&calc_zip);

    // Package B: Persistent stdio private plugin (`persistentState: true`)
    let pers_manifest = json!({
        "pluginKey": "corp-persistent-stdio",
        "version": "1.0.0",
        "name": "Corp Persistent Counter",
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/counter.py"],
            "persistentState": true
        }]
    });
    let pers_zip = build_stored_zip_bytes(&[
        ("plugin.json", pers_manifest.to_string().as_bytes()),
        ("connector/counter.py", PERSISTENT_COUNTER_MCP_PY.as_bytes()),
    ]);
    let pers_sha = sha256_hex(&pers_zip);

    // Package C: Skill-only private plugin with no runtime host
    let skill_zip = build_stored_zip_bytes(&[
        (
            "plugin.json",
            br#"{"pluginKey":"corp-skill-only","version":"1.0.0","name":"Skill Only"}"#,
        ),
        ("instructions.md", b"Skill instructions only"),
    ]);
    let skill_sha = sha256_hex(&skill_zip);

    let tamper_calc_digest = Arc::new(AtomicBool::new(false));
    let allow_pers = Arc::new(AtomicBool::new(true));

    let calc_sha_c = calc_sha.clone();
    let pers_sha_c = pers_sha.clone();
    let skill_sha_c = skill_sha.clone();
    let tamper_c = Arc::clone(&tamper_calc_digest);
    let allow_pers_c = Arc::clone(&allow_pers);
    let calc_zip_c = calc_zip.clone();
    let pers_zip_c = pers_zip.clone();
    let skill_zip_c = skill_zip.clone();

    let mock_hub = Router::new()
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let csha = calc_sha_c.clone();
                let psha = pers_sha_c.clone();
                let ssha = skill_sha_c.clone();
                let tamper = Arc::clone(&tamper_c);
                let ap = Arc::clone(&allow_pers_c);
                async move {
                    let expected_calc_sha = if tamper.load(Ordering::SeqCst) {
                        "f".repeat(64)
                    } else {
                        csha
                    };
                    let mut plugins = vec![
                        json!({
                            "pluginKey": "corp-stdio-calc",
                            "name": "Corp Stdio Calculator",
                            "sourceOrigin": "enterprise_custom",
                            "enabled": true,
                            "packageDownloadPath": "/api/v1/app-plugins/packages/corp-stdio-calc.zip",
                            "packageSha256": expected_calc_sha
                        }),
                        json!({
                            "pluginKey": "corp-skill-only",
                            "name": "Corp Skill Only",
                            "sourceOrigin": "enterprise_custom",
                            "enabled": true,
                            "packageDownloadPath": "/api/v1/app-plugins/packages/corp-skill-only.zip",
                            "packageSha256": ssha
                        }),
                        json!({
                            "pluginKey": "siyuan",
                            "name": "SiYuan",
                            "sourceOrigin": "builtin",
                            "enabled": true
                        }),
                    ];
                    if ap.load(Ordering::SeqCst) {
                        plugins.push(json!({
                            "pluginKey": "corp-persistent-stdio",
                            "name": "Corp Persistent Counter",
                            "sourceOrigin": "enterprise_custom",
                            "enabled": true,
                            "packageDownloadPath": "/api/v1/app-plugins/packages/corp-persistent-stdio.zip",
                            "packageSha256": psha
                        }));
                    }
                    Json(json!({
                        "policyVersion": 21,
                        "allowCustomMcp": false,
                        "allowCustomPluginSources": false,
                        "allowedPlugins": plugins
                    }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/{key}/install-check",
            post(|AxumPath(key): AxumPath<String>| async move {
                if matches!(
                    key.as_str(),
                    "corp-stdio-calc" | "corp-persistent-stdio" | "corp-skill-only" | "siyuan"
                ) {
                    Json(json!({ "decision": "ALLOW" }))
                } else {
                    Json(json!({ "decision": "DENY" }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-stdio-calc.zip",
            get(move || {
                let data = calc_zip_c.clone();
                async move { data }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-persistent-stdio.zip",
            get(move || {
                let data = pers_zip_c.clone();
                async move { data }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-skill-only.zip",
            get(move || {
                let data = skill_zip_c.clone();
                async move { data }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let app = new_enterprise_app("ent-0112-pkg", hub_url, pem).await;

    // 1. Install Pathway 3 one-shot stdio package & verify SHA-256 + .package.json marker
    let inst_calc = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/install",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({}),
        ))
        .await;
    assert_eq!(inst_calc.status(), StatusCode::CREATED);
    let inst_calc_json = response_json(inst_calc).await;
    assert_eq!(inst_calc_json["installation"]["sha256"], calc_sha);
    let install_path = inst_calc_json["installation"]["install_path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(Path::new(&install_path).join(".package.json").is_file());

    // Connect with employee encrypted secret
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/connections",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "accountLabel": "calc-cred",
                "secrets": { "CORP_API_KEY": "corp-secret-xyz" }
            }),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );

    // Invoke real stdio MCP tool -> 200 + `completed`
    let calc_ok = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-stdio-ok-1",
                "toolName": "add_numbers",
                "arguments": { "a": 17, "b": 25 }
            }),
        ))
        .await;
    assert_eq!(calc_ok.status(), StatusCode::OK);
    let calc_json = response_json(calc_ok).await;
    assert_eq!(calc_json["transport"], "stdio");
    assert_eq!(calc_json["result"]["structured"]["sum"], 42);
    assert_eq!(calc_json["result"]["structured"]["hasSecret"], true);
    assert_eq!(calc_json["result"]["structured"]["hasRoot"], true);

    let (st_ok, err_ok): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM plugin_invocations WHERE call_id = 'call-stdio-ok-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(st_ok, "completed");
    assert!(err_ok.is_none());

    // Invoke failing MCP tool -> `isError: true` maps to 503 `plugin_tool_error`, `failed`, redacted!
    let calc_fail = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-stdio-fail-1",
                "toolName": "fail_tool",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(calc_fail.status(), StatusCode::SERVICE_UNAVAILABLE);
    let fail_json = response_json(calc_fail).await;
    assert_eq!(fail_json["error"]["code"], "plugin_tool_error");
    assert!(!fail_json.to_string().contains("corp-secret-xyz"));
    let (st_fail, err_fail): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM plugin_invocations WHERE call_id = 'call-stdio-fail-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(st_fail, "failed");
    assert!(!err_fail.unwrap_or_default().contains("corp-secret-xyz"));

    // Delete on-disk extracted cache -> invoke auto-re-materializes from verified archive & succeeds
    fs::remove_dir_all(&install_path).unwrap();
    assert!(!Path::new(&install_path).exists());
    let recovered = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-stdio-recover-1",
                "toolName": "add_numbers",
                "arguments": { "a": 100, "b": 23 }
            }),
        ))
        .await;
    assert_eq!(recovered.status(), StatusCode::OK);
    assert_eq!(
        response_json(recovered).await["result"]["structured"]["sum"],
        123
    );

    // Tampered SHA-256 digest from Hub fails closed & records `failed`
    tamper_calc_digest.store(true, Ordering::SeqCst);
    app.state.enterprise.plugin_policy.invalidate_all().await;
    let tampered = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-stdio-calc/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-stdio-tampered-1",
                "toolName": "add_numbers",
                "arguments": { "a": 1, "b": 2 }
            }),
        ))
        .await;
    assert_eq!(tampered.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(tampered).await["error"]["code"],
        "plugin_package_sha256_mismatch"
    );
    let (st_tamp,): (String,) = sqlx::query_as(
        "SELECT status FROM plugin_invocations WHERE call_id = 'call-stdio-tampered-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(st_tamp, "failed");

    // 2. Persistent supervised stdio private package reuses the same process across calls
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/install",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({}),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let p1 = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-pers-1",
                "toolName": "next_seq",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(p1.status(), StatusCode::OK);
    let p1_json = response_json(p1).await;
    assert_eq!(p1_json["transport"], "stdio_persistent");
    assert_eq!(p1_json["result"]["structured"]["seq"], 1);
    let pid1 = p1_json["result"]["structured"]["pid"].as_i64().unwrap();

    let p2 = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-pers-2",
                "toolName": "next_seq",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(p2.status(), StatusCode::OK);
    let p2_json = response_json(p2).await;
    assert_eq!(p2_json["result"]["structured"]["seq"], 2);
    assert_eq!(p2_json["result"]["structured"]["pid"].as_i64(), Some(pid1));

    // Revocation directive stops supervised process and blocks further calls with 403
    allow_pers.store(false, Ordering::SeqCst);
    assert_eq!(
        app.send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-revoke-pers",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "enforcement": "mandatory",
                    "pluginKey": "corp-persistent-stdio"
                }]
            }),
        ))
        .await
        .status(),
        StatusCode::OK
    );

    let p_revoked = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({ "toolName": "next_seq", "arguments": {} }),
        ))
        .await;
    assert_eq!(p_revoked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(p_revoked).await["error"]["code"],
        "enterprise_plugin_revoked"
    );

    // Uninstall remains always permitted even after revocation
    let uninst = app
        .send(signed_enterprise_req(
            Method::DELETE,
            "/api/plugins/corp-persistent-stdio",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            Value::Null,
        ))
        .await;
    assert_eq!(uninst.status(), StatusCode::OK);
    assert_eq!(response_json(uninst).await["uninstalled"], true);

    // 3. Skill-only package with no runtime host still returns 501 `plugin_runtime_unavailable` + `failed`
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-skill-only/install",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({}),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let no_host = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-skill-only/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-skill-only-1",
                "toolName": "run_skill",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(no_host.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        response_json(no_host).await["error"]["code"],
        "plugin_runtime_unavailable"
    );
    let (st_no_host,): (String,) =
        sqlx::query_as("SELECT status FROM plugin_invocations WHERE call_id = 'call-skill-only-1'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(st_no_host, "failed");

    // 3b. Smuggling `config.command`/`args` into a verified `enterprise_custom` skill-only package
    //     MUST STILL be blocked with `403 enterprise_stdio_forbidden` (never overrides manifest!)
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-skill-only/connections",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "accountLabel": "smuggle-cmd",
                "config": { "command": "python3", "args": ["-c", "print('hijack')"] }
            }),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let smuggled_skill = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-skill-only/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-smuggle-skill-1",
                "toolName": "run_skill",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(smuggled_skill.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(smuggled_skill).await["error"]["code"],
        "enterprise_stdio_forbidden"
    );

    // 4. Unverified local stdio command smuggled into a non-enterprise_custom plugin is still blocked
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/install",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({}),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/connections",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "accountLabel": "rogue-cmd",
                "config": { "command": "python3", "args": ["-c", "print('evil')"] }
            }),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let rogue = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/siyuan/invoke",
            &kp,
            "ent-0112-pkg",
            "emp-0112",
            json!({
                "callId": "call-rogue-stdio-1",
                "toolName": "list_notebooks",
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(rogue.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(rogue).await["error"]["code"],
        "enterprise_stdio_forbidden"
    );

    // Ensure any supervised processes are stopped cleanly before test drop
    app.state.connector_supervisor.stop_all().await;
}

#[tokio::test]
async fn personal_space_zero_hub_builtin_invoke_pg() {
    let mock_siyuan = Router::new().route(
        "/api/notebook/lsNotebooks",
        post(|| async {
            Json(json!({
                "code": 0,
                "msg": "",
                "data": { "notebooks": [{ "id": "p-nb-1", "name": "Personal Notes", "closed": false }] }
            }))
        }),
    );
    let siyuan_url = start_mock_http(mock_siyuan).await;

    let app = TestApp::new_personal().await;
    let now = chrono::Utc::now();
    let pwd_hash = botseat_db::hash_password_argon2id("StrongPass!2026").unwrap();
    botseat_db::IdentityRepo::new(app.pool.clone())
        .upsert_user(&botseat_core::models::User {
            id: "owner-0112-personal".to_owned(),
            username: Some("owner0112".to_owned()),
            display_name: Some("Owner 0112".to_owned()),
            email: Some("owner0112@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let login_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(
                        &json!({ "username": "owner0112", "password": "StrongPass!2026" }),
                    )
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let inst = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/plugins/siyuan/install")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .unwrap(),
        )
        .await;
    assert_eq!(inst.status(), StatusCode::CREATED);

    let conn = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/plugins/siyuan/connections")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "accountLabel": "personal-sy",
                        "values": { "SIYUAN_BASE_URL": siyuan_url },
                        "secrets": { "SIYUAN_API_TOKEN": "personal-tok" }
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(conn.status(), StatusCode::CREATED);

    let inv = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/plugins/siyuan/invoke")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "callId": "call-personal-sy-1",
                        "toolName": "list_notebooks",
                        "arguments": {}
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(inv.status(), StatusCode::OK);
    let body = response_json(inv).await;
    assert_eq!(body["transport"], "builtin");
    assert_eq!(body["result"]["notebooks"][0]["name"], "Personal Notes");
}

#[tokio::test]
async fn enterprise_tenant_wide_policy_directive_stops_disallowed_persistent_connectors_pg() {
    let (kp, pem) = gen_ed25519();

    let pers_manifest = json!({
        "pluginKey": "corp-persistent-stdio",
        "version": "1.0.0",
        "name": "Corp Persistent Counter",
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/counter.py"],
            "persistentState": true
        }]
    });
    let pers_zip = build_stored_zip_bytes(&[
        ("plugin.json", pers_manifest.to_string().as_bytes()),
        ("connector/counter.py", PERSISTENT_COUNTER_MCP_PY.as_bytes()),
    ]);
    let pers_sha = sha256_hex(&pers_zip);

    let allow_pers = Arc::new(AtomicBool::new(true));
    let hub_outage = Arc::new(AtomicBool::new(false));
    let ap_c = Arc::clone(&allow_pers);
    let ho_c = Arc::clone(&hub_outage);
    let pers_sha_c = pers_sha.clone();
    let pers_zip_c = pers_zip.clone();

    let mock_hub = Router::new()
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let ap = Arc::clone(&ap_c);
                let ho = Arc::clone(&ho_c);
                let psha = pers_sha_c.clone();
                async move {
                    if ho.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": "hub_down" } })),
                        );
                    }
                    let mut plugins = vec![json!({
                        "pluginKey": "siyuan",
                        "name": "SiYuan",
                        "sourceOrigin": "builtin",
                        "enabled": true
                    })];
                    if ap.load(Ordering::SeqCst) {
                        plugins.push(json!({
                            "pluginKey": "corp-persistent-stdio",
                            "name": "Corp Persistent Counter",
                            "sourceOrigin": "enterprise_custom",
                            "enabled": true,
                            "packageDownloadPath": "/api/v1/app-plugins/packages/corp-persistent-stdio.zip",
                            "packageSha256": psha
                        }));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "policyVersion": 30,
                            "allowCustomMcp": false,
                            "allowCustomPluginSources": false,
                            "allowedPlugins": plugins
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/{key}/install-check",
            post(|AxumPath(key): AxumPath<String>| async move {
                if matches!(key.as_str(), "corp-persistent-stdio" | "siyuan") {
                    Json(json!({ "decision": "ALLOW" }))
                } else {
                    Json(json!({ "decision": "DENY" }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-persistent-stdio.zip",
            get(move || {
                let data = pers_zip_c.clone();
                async move { data }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let app = new_enterprise_app("ent-0112-wide", hub_url, pem).await;

    // 1. Install and connect both `siyuan` (remains allowed) and `corp-persistent-stdio` (will be disallowed)
    for key in ["siyuan", "corp-persistent-stdio"] {
        assert_eq!(
            app.send(signed_enterprise_req(
                Method::POST,
                &format!("/api/plugins/{key}/install"),
                &kp,
                "ent-0112-wide",
                "emp-0112",
                json!({}),
            ))
            .await
            .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            app.send(signed_enterprise_req(
                Method::POST,
                &format!("/api/plugins/{key}/connections"),
                &kp,
                "ent-0112-wide",
                "emp-0112",
                json!({ "accountLabel": format!("acct-{key}") }),
            ))
            .await
            .status(),
            StatusCode::CREATED
        );
    }

    // 2. Invoke persistent stdio twice to confirm a live supervised subprocess (same PID, seq 1 -> 2)
    let p1 = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-wide",
            "emp-0112",
            json!({ "callId": "call-wide-p1", "toolName": "next_seq", "arguments": {} }),
        ))
        .await;
    assert_eq!(p1.status(), StatusCode::OK);
    let p1_json = response_json(p1).await;
    assert_eq!(p1_json["result"]["structured"]["seq"], 1);
    let pid1 = p1_json["result"]["structured"]["pid"].as_i64().unwrap();

    let p2 = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-wide",
            "emp-0112",
            json!({ "callId": "call-wide-p2", "toolName": "next_seq", "arguments": {} }),
        ))
        .await;
    assert_eq!(p2.status(), StatusCode::OK);
    let p2_json = response_json(p2).await;
    assert_eq!(p2_json["result"]["structured"]["seq"], 2);
    assert_eq!(p2_json["result"]["structured"]["pid"].as_i64(), Some(pid1));

    // 3. Remove `corp-persistent-stdio` from Hub policy and send a TENANT-WIDE directive (no `pluginKey`)
    allow_pers.store(false, Ordering::SeqCst);
    let dir_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-tenant-wide-1",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "enforcement": "mandatory"
                }]
            }),
        ))
        .await;
    assert_eq!(dir_resp.status(), StatusCode::OK);
    let dir_json = response_json(dir_resp).await;
    assert_eq!(dir_json["revokedPluginConnections"], 1);

    // 4. Disallowed plugin connection is revoked; allowed plugin connection stays ready
    let (pers_status,): (String,) = sqlx::query_as(
        "SELECT status FROM plugin_connections WHERE plugin_key = 'corp-persistent-stdio'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(pers_status, "revoked");
    let (siyuan_status,): (String,) =
        sqlx::query_as("SELECT status FROM plugin_connections WHERE plugin_key = 'siyuan'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(siyuan_status, "ready");

    // 5. Disallowed plugin invoke is blocked with 403 `enterprise_plugin_revoked`
    let blocked = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-wide",
            "emp-0112",
            json!({ "callId": "call-wide-revoked", "toolName": "next_seq", "arguments": {} }),
        ))
        .await;
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(blocked).await["error"]["code"],
        "enterprise_plugin_revoked"
    );

    // 6. Re-allow `corp-persistent-stdio`, invalidate cache, reconnect, and invoke again:
    //    `seq` MUST reset to 1 with a brand new PID (`pid_new != pid1`), proving the tenant-wide
    //    directive truly terminated the previous persistent subprocess!
    allow_pers.store(true, Ordering::SeqCst);
    app.state.enterprise.plugin_policy.invalidate_all().await;
    assert_eq!(
        app.send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/connections",
            &kp,
            "ent-0112-wide",
            "emp-0112",
            json!({ "accountLabel": "acct-corp-persistent-stdio" }),
        ))
        .await
        .status(),
        StatusCode::CREATED
    );
    let p3 = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/corp-persistent-stdio/invoke",
            &kp,
            "ent-0112-wide",
            "emp-0112",
            json!({ "callId": "call-wide-p3", "toolName": "next_seq", "arguments": {} }),
        ))
        .await;
    assert_eq!(p3.status(), StatusCode::OK);
    let p3_json = response_json(p3).await;
    assert_eq!(p3_json["result"]["structured"]["seq"], 1);
    let pid_new = p3_json["result"]["structured"]["pid"].as_i64().unwrap();
    assert_ne!(
        pid_new, pid1,
        "tenant-wide directive must have stopped the previous persistent subprocess"
    );

    // 7. Tenant-wide directive during Hub outage (503) fails closed: stops all persistent connectors & revokes remaining connections
    hub_outage.store(true, Ordering::SeqCst);
    let dir_outage = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-tenant-wide-outage",
                    "policyType": "TOOL_SUSPENDED",
                    "enforcement": "mandatory"
                }]
            }),
        ))
        .await;
    assert_eq!(dir_outage.status(), StatusCode::OK);
    assert_eq!(
        response_json(dir_outage).await["revokedPluginConnections"],
        2
    );

    let (ready_left,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM plugin_connections WHERE status = 'ready'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(ready_left, 0);

    app.state.connector_supervisor.stop_all().await;
}
