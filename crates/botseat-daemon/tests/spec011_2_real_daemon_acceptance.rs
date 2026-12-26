//! Spec 011.2 Business Acceptance E2E Test:
//! Launches the REAL `botseat-daemon` binary against a disposable temporary PG17 database and a
//! local test Mock Hub HTTP server, exercising the full enterprise non-MCP plugin runtime flow
//! over real TCP HTTP requests and asserting real PG17 `plugin_invocations` audit records.

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::Path as AxumPath;
use axum::http::{StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::sha256_hex;
use botseat_db::{PgPoolFactory, validate_test_database_url};
use botseat_plugins::enterprise_policy::private_package::build_stored_zip_bytes;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

const ACCEPTANCE_STDIO_MCP_PY: &str = r#"#!/usr/bin/env python3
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
                "serverInfo": {"name": "corp-invoice-cli", "version": "1.0.0"},
                "capabilities": {"tools": {}}
            }
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/call":
        params = req.get("params", {})
        args = params.get("arguments", {})
        payload = {
            "invoiceTotal": int(args.get("qty", 1)) * int(args.get("unitPrice", 10)),
            "currency": "CNY",
            "tokenPresent": os.environ.get("CORP_INVOICE_KEY") == "emp-inv-key-88"
        }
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

const ENTERPRISE_CAPS_HEADER: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
        base64::engine::general_purpose::STANDARD.encode(&spki)
    );
    (kp, pem)
}

fn sign_hub_context(kp: &Ed25519KeyPair, enterprise_id: &str, user_id: &str) -> (String, String) {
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
    (ctx_b64, sig_b64)
}

async fn start_mock_http(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

fn pick_free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test]
async fn real_daemon_enterprise_non_mcp_runtime_business_acceptance() {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");

    // Create a clean isolated database on the ephemeral PG17 container for this daemon run
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_accept_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed_db = Url::parse(&base_url).unwrap();
    parsed_db.set_path(&format!("/{db_name}"));
    let daemon_db_url = parsed_db.to_string();

    let (kp, pem) = gen_ed25519();

    // 1. Mock upstream SiYuan HTTP service for built-in connector acceptance
    let siyuan_hits = Arc::new(AtomicUsize::new(0));
    let sh = Arc::clone(&siyuan_hits);
    let mock_siyuan = Router::new().route(
        "/api/notebook/lsNotebooks",
        post(move |headers: axum::http::HeaderMap| {
            let hits = Arc::clone(&sh);
            async move {
                assert_eq!(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Token accept-siyuan-tok-77")
                );
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "code": 0,
                    "msg": "",
                    "data": { "notebooks": [{ "id": "nb-acc-1", "name": "Enterprise Wiki", "closed": false }] }
                }))
            }
        }),
    );
    let siyuan_url = start_mock_http(mock_siyuan).await;

    // 2. Build Pathway 3 private stdio `.zip` package
    let inv_manifest = json!({
        "pluginKey": "corp-invoice-cli",
        "version": "1.0.0",
        "name": "Corp Invoice CLI",
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/invoice_mcp.py"]
        }]
    });
    let inv_zip = build_stored_zip_bytes(&[
        ("plugin.json", inv_manifest.to_string().as_bytes()),
        (
            "connector/invoice_mcp.py",
            ACCEPTANCE_STDIO_MCP_PY.as_bytes(),
        ),
    ]);
    let inv_sha = sha256_hex(&inv_zip);

    let inv_enabled = Arc::new(AtomicBool::new(true));
    let inv_enabled_c = Arc::clone(&inv_enabled);
    let inv_sha_c = inv_sha.clone();
    let inv_zip_c = inv_zip.clone();

    // 3. Local test Mock Hub implementing enterprise startup reconcile, catalog sync, policy, install-check & package download
    let mock_hub = Router::new()
        .route(
            "/api/v1/internal/handovers/reconcile-ownership",
            post(|| async { Json(json!({ "authoritativeBots": [] })) }),
        )
        .route(
            "/api/v1/internal/app-plugins/catalog-sync",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let enabled = Arc::clone(&inv_enabled_c);
                let sha = inv_sha_c.clone();
                async move {
                    let mut plugins = vec![json!({
                        "pluginKey": "siyuan",
                        "name": "SiYuan",
                        "sourceOrigin": "builtin",
                        "enabled": true
                    })];
                    if enabled.load(Ordering::SeqCst) {
                        plugins.push(json!({
                            "pluginKey": "corp-invoice-cli",
                            "name": "Corp Invoice CLI",
                            "sourceOrigin": "enterprise_custom",
                            "enabled": true,
                            "packageDownloadPath": "/api/v1/app-plugins/packages/corp-invoice-cli.zip",
                            "packageSha256": sha
                        }));
                    }
                    plugins.push(json!({
                        "pluginKey": "corp-bad-digest",
                        "name": "Corp Bad Digest",
                        "sourceOrigin": "enterprise_custom",
                        "enabled": true,
                        "packageDownloadPath": "/api/v1/app-plugins/packages/corp-invoice-cli.zip",
                        "packageSha256": "0".repeat(64)
                    }));
                    Json(json!({
                        "policyVersion": 1,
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
                    "siyuan" | "corp-invoice-cli" | "corp-bad-digest"
                ) {
                    Json(json!({ "decision": "ALLOW" }))
                } else {
                    Json(json!({ "decision": "DENY" }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-invoice-cli.zip",
            get(move || {
                let data = inv_zip_c.clone();
                async move { data }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    // 4. Spawn REAL `botseat-daemon` binary against the disposable PG17 database
    let daemon_port = pick_free_port();
    let daemon_base = format!("http://127.0.0.1:{daemon_port}");
    let tmp = TempDir::new().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role")
        .arg("server")
        .env("DATABASE_URL", &daemon_db_url)
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", daemon_port.to_string())
        .env("BOTSEAT_SERVER_KIND", "enterprise_employee_instance")
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "required")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_ENTERPRISE_ID", "ent-daemon-0112")
        .env("BOTSEAT_ENTERPRISE_NAME", "Acme Acceptance")
        .env("BOTSEAT_HUB_URL", &hub_url)
        .env("BOTSEAT_HUB_INSTANCE_TOKEN", "hub-accept-tok-0112")
        .env("BOTSEAT_HUB_PUBLIC_KEY_PEM", &pem)
        .env("BOTSEAT_INSTANCE_ID", "inst-daemon-0112")
        .env("BOTSEAT_ENTERPRISE_OWNER_USER_ID", "emp-daemon-0112")
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_PLUGIN_STATE_DIR", tmp.path().join("plugin-state"))
        .env("WHATSAPP_MEDIA_ROOT", tmp.path().join("plugin-media"))
        .env("BOTSEAT_AUTH_SECRET", "acceptance-auth-secret-32-bytes!!")
        .env("BOTSEAT_CONTROL_TOKEN", "acceptance-ctrl-tok")
        .env("BOTSEAT_TEST_DB_EPHEMERAL", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn real botseat-daemon");
    let _guard = ChildGuard(child);

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();

    // Wait for daemon HTTP health endpoint
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(r) = http.get(format!("{daemon_base}/api/health")).send().await
            && r.status().is_success()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(
        ready,
        "botseat-daemon failed to become healthy on {daemon_base}"
    );

    let (ctx_b64, sig_b64) = sign_hub_context(&kp, "ent-daemon-0112", "emp-daemon-0112");

    // Scenario A: Enterprise Built-in Native Connector (`siyuan`) over real HTTP
    let r_inst_sy = http
        .post(format!("{daemon_base}/api/plugins/siyuan/install"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_inst_sy.status(), StatusCode::CREATED);

    let r_conn_sy = http
        .post(format!("{daemon_base}/api/plugins/siyuan/connections"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({
            "accountLabel": "accept-siyuan",
            "values": { "SIYUAN_BASE_URL": siyuan_url },
            "secrets": { "SIYUAN_API_TOKEN": "accept-siyuan-tok-77" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_conn_sy.status(), StatusCode::CREATED);

    let r_inv_sy = http
        .post(format!("{daemon_base}/api/plugins/siyuan/invoke"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({
            "callId": "accept-call-siyuan-1",
            "toolName": "list_notebooks",
            "arguments": {}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_inv_sy.status(), StatusCode::OK);
    let sy_body: Value = r_inv_sy.json().await.unwrap();
    assert_eq!(sy_body["transport"], "builtin");
    assert_eq!(sy_body["result"]["notebooks"][0]["name"], "Enterprise Wiki");
    assert_eq!(siyuan_hits.load(Ordering::SeqCst), 1);

    // Scenario B: Pathway 3 Private `.zip` Stdio Package (`corp-invoice-cli`) over real HTTP
    let r_inst_pkg = http
        .post(format!(
            "{daemon_base}/api/plugins/corp-invoice-cli/install"
        ))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_inst_pkg.status(), StatusCode::CREATED);
    let inst_pkg_body: Value = r_inst_pkg.json().await.unwrap();
    assert_eq!(inst_pkg_body["installation"]["sha256"], inv_sha);

    let r_conn_pkg = http
        .post(format!(
            "{daemon_base}/api/plugins/corp-invoice-cli/connections"
        ))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({
            "accountLabel": "accept-inv",
            "secrets": { "CORP_INVOICE_KEY": "emp-inv-key-88" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_conn_pkg.status(), StatusCode::CREATED);

    let r_inv_pkg = http
        .post(format!("{daemon_base}/api/plugins/corp-invoice-cli/invoke"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({
            "callId": "accept-call-stdio-1",
            "toolName": "calc_invoice",
            "arguments": { "qty": 6, "unitPrice": 150 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_inv_pkg.status(), StatusCode::OK);
    let pkg_body: Value = r_inv_pkg.json().await.unwrap();
    assert_eq!(pkg_body["transport"], "stdio");
    assert_eq!(pkg_body["result"]["structured"]["invoiceTotal"], 900);
    assert_eq!(pkg_body["result"]["structured"]["tokenPresent"], true);

    // Scenario C: Tampered SHA-256 package fails closed at install time
    let r_bad_sha = http
        .post(format!("{daemon_base}/api/plugins/corp-bad-digest/install"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bad_sha.status(), StatusCode::BAD_REQUEST);
    let bad_sha_body: Value = r_bad_sha.json().await.unwrap();
    assert_eq!(
        bad_sha_body["error"]["code"],
        "plugin_package_sha256_mismatch"
    );

    // Scenario D: Hub revocation directive immediately blocks subsequent invocation with 403
    inv_enabled.store(false, Ordering::SeqCst);
    let r_dir = http
        .post(format!("{daemon_base}/api/internal/templates/directives"))
        .header(header::AUTHORIZATION, "Bearer acceptance-ctrl-tok")
        .json(&json!({
            "directives": [{
                "directiveId": "accept-dir-revoke-1",
                "policyType": "APP_PLUGIN_POLICY_CHANGED",
                "enforcement": "mandatory",
                "pluginKey": "corp-invoice-cli"
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_dir.status(), StatusCode::OK);

    let r_revoked = http
        .post(format!("{daemon_base}/api/plugins/corp-invoice-cli/invoke"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .json(&json!({
            "callId": "accept-call-revoked-1",
            "toolName": "calc_invoice",
            "arguments": { "qty": 1, "unitPrice": 1 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_revoked.status(), StatusCode::FORBIDDEN);
    let revoked_body: Value = r_revoked.json().await.unwrap();
    assert_eq!(revoked_body["error"]["code"], "enterprise_plugin_revoked");

    // Scenario E: Uninstall remains always allowed even after revocation
    let r_uninst = http
        .delete(format!("{daemon_base}/api/plugins/corp-invoice-cli"))
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
        .send()
        .await
        .unwrap();
    assert_eq!(r_uninst.status(), StatusCode::OK);
    let uninst_body: Value = r_uninst.json().await.unwrap();
    assert_eq!(uninst_body["uninstalled"], true);

    // Scenario F: Verify real PG17 `plugin_invocations` audit table rows
    let audit_pool = PgPoolFactory::connect_test(&daemon_db_url).await.unwrap();
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT call_id, status, error FROM plugin_invocations WHERE call_id IN ('accept-call-siyuan-1', 'accept-call-stdio-1') ORDER BY call_id",
    )
    .fetch_all(&audit_pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "accept-call-siyuan-1");
    assert_eq!(rows[0].1, "completed");
    assert!(rows[0].2.is_none());
    assert_eq!(rows[1].0, "accept-call-stdio-1");
    assert_eq!(rows[1].1, "completed");
    assert!(rows[1].2.is_none());
    audit_pool.close().await;
}
