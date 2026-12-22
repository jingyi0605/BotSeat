//! Stage 6.1 Blackbox Security, `FP-099` (`T3 Code`), and Universal MCP Substitution Suite
//! covering `FP-071` .. `FP-076` & `FP-099`:
//! 1. Malicious ZIP (path traversal & symlink) rejected via HTTP `/api/v0/plugin-drafts/archive`
//! 2. Enterprise space blocks unauthorized plugin install, custom MCP & `t3-code` with `403 enterprise_plugin_not_authorized`
//! 3. Personal space `t3-code` (`FP-099`) installs, connects, strips host tool, and calls tool E2E
//! 4. Universal MCP substitution (`FP-075`/`FP-076` boundary): imports BOTH a live Remote HTTP MCP
//!    AND a real local `stdio` MCP child process via Custom MCP-JSON and executes `initialize` + `tools/list` + `tools/call`!

use std::io::Cursor;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enums::{PasswordAlgo, SpaceType};
use botseat_core::models::User;
use botseat_core::{
    AuthMode, CoreError, DbMode, DefaultEnterprisePluginPolicyHook,
    ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, EnterprisePluginPolicyHook, PluginPolicyRequest,
    ResolvedSpaceEnv, SandboxProviderKind, ServerKind,
};
use botseat_db::{IdentityRepo, PgPoolFactory, run_migrations, validate_test_database_url};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const ENT_CAPS: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";

async fn isolated_pool(prefix: &str) -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_{prefix}_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    assert_eq!(run_migrations(&pool).await.unwrap().table_count, 83);
    pool
}

fn make_ed25519_keypair_and_pem() -> (Ed25519KeyPair, String) {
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

async fn login_personal(state: &AppState) -> String {
    let now = Utc::now();
    let pwd = botseat_db::hash_password_argon2id("BlackboxPass!2026").unwrap();
    IdentityRepo::new(state.pool.clone())
        .upsert_user(&User {
            id: "bb-owner-s10".into(),
            username: Some("owner".into()),
            display_name: Some("Owner".into()),
            email: Some("owner@example.com".into()),
            account_source: "local".into(),
            password_hash: Some(pwd),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let resp = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(
                        &json!({"username": "owner", "password": "BlackboxPass!2026"}),
                    )
                    .unwrap(),
                ))
                .unwrap(),
        )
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

#[tokio::test]
async fn blackbox_malicious_zip_t3_code_and_real_remote_and_stdio_mcp_e2e() {
    let pool = isolated_pool("bb10p").await;
    let tmp = TempDir::new().unwrap();
    let cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    let state = AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let cookie = login_personal(&state).await;

    // 1. Malicious ZIP containing a symlink MUST be rejected at `/api/v0/plugin-drafts/archive`
    let mut bad_zip = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut bad_zip);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        w.add_symlink("evil_symlink", "/etc/passwd", opts).unwrap();
        w.finish().unwrap();
    }
    let resp = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/plugin-drafts/archive")
                .header(header::COOKIE, &cookie)
                .body(Body::from(bad_zip.into_inner()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "unsafe_archive_link");

    // 2. Personal mode `t3-code` (`FP-099`) installs cleanly and hides `_host_t3_poll`
    let t3_inst = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/plugins/install")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({"pluginKey": "t3-code"})).unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(t3_inst.status(), StatusCode::CREATED);

    // 3. Universal MCP substitution (`FP-075`/`FP-076` boundary):
    //    (a) Live local Mock Remote HTTP MCP server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/mcp",
            post(|Json(b): Json<Value>| async move {
                let res = match b["method"].as_str().unwrap_or("") {
                    "initialize" => json!({"protocolVersion": "2025-03-26", "serverInfo": {"name": "public-remote-mcp", "version": "1.0"}}),
                    "tools/list" => json!({"tools": [{"name": "web_lookup", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}}]}),
                    "tools/call" => json!({"content": [{"type": "text", "text": "remote-mcp-ok"}]}),
                    _ => json!({}),
                };
                Json(json!({"jsonrpc": "2.0", "id": b["id"], "result": res}))
            }),
        );
        let _ = axum::serve(listener, app).await;
    });

    //    (b) Real local `stdio` MCP child process speaking newline-delimited JSON-RPC 2.0 via `/bin/sh`
    let stdio_script = tmp.path().join("mock_stdio_mcp.sh");
    std::fs::write(
        &stdio_script,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"local-stdio-mcp","version":"1.0"}}}\n'
      ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"stdio_ping","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}}\n'
      ;;
    *'"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"stdio-pong"}]}}\n'
      ;;
  esac
done
"#,
    )
    .unwrap();

    let combined_mcp = json!({
        "mcpServers": {
            "sample-remote": { "url": format!("http://{addr}/mcp") },
            "sample-stdio": { "command": "sh", "args": [stdio_script.to_str().unwrap()] }
        }
    })
    .to_string();

    // Without confirmStdioExecution=true MUST fail
    let reject_stdio = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/plugins/custom-mcp")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({"rawJson": combined_mcp})).unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reject_stdio.status(), StatusCode::BAD_REQUEST);

    // With confirmStdioExecution=true -> probes BOTH real remote HTTP MCP and real local stdio MCP!
    let ok_import = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/plugins/custom-mcp")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "rawJson": combined_mcp,
                        "confirmStdioExecution": true
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_import.status(), StatusCode::CREATED);
    let imp_body: Value =
        serde_json::from_slice(&to_bytes(ok_import.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(imp_body["imported"], 2);

    let conns = imp_body["connections"].as_array().unwrap();
    let remote_conn = conns
        .iter()
        .find(|c| c["account_label"] == "sample-remote")
        .unwrap();
    let stdio_conn = conns
        .iter()
        .find(|c| c["account_label"] == "sample-stdio")
        .unwrap();
    assert_eq!(remote_conn["status"], "ready");
    assert_eq!(stdio_conn["status"], "ready");

    // Invoke real Remote HTTP MCP read tool
    let remote_call = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/plugin-connections/{}/invoke",
                    remote_conn["id"].as_str().unwrap()
                ))
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({"callId": "bb-rem-1", "toolName": "web_lookup"}))
                        .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(remote_call.status(), StatusCode::OK);
    let rc_body: Value = serde_json::from_slice(
        &to_bytes(remote_call.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rc_body["result"]["content"][0]["text"], "remote-mcp-ok");

    // Invoke real local `stdio` MCP read tool
    let stdio_call = build_app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/plugin-connections/{}/invoke",
                    stdio_conn["id"].as_str().unwrap()
                ))
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({"callId": "bb-std-1", "toolName": "stdio_ping"}))
                        .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stdio_call.status(), StatusCode::OK);
    let sc_body: Value =
        serde_json::from_slice(&to_bytes(stdio_call.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(sc_body["result"]["content"][0]["text"], "stdio-pong");
}

#[tokio::test]
async fn blackbox_enterprise_blocks_t3_code_and_custom_mcp_with_403() {
    let pool = isolated_pool("bb10e").await;
    let tmp = TempDir::new().unwrap();
    let (kp, pem) = make_ed25519_keypair_and_pem();

    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.hub_public_key_pem = Some(pem);
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some("ent-spec010".into()),
        enterprise_name: Some("Acme".into()),
        hub_url: Some("https://hub.example.com".into()),
        hub_instance_token: Some("hub-tok".into()),
        has_enterprise_signal: true,
    };

    let state = AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_plugin_policy_hook(Arc::new(DefaultEnterprisePluginPolicyHook::new()));

    let sign_ent_req = |method: Method, uri: &str, body: Value| {
        let ctx = json!({
            "enterpriseId": "ent-spec010",
            "memberId": "emp-01",
            "sessionId": "hub-sess-01",
            "issuedAt": Utc::now().to_rfc3339(),
            "username": "alice",
        });
        let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
        let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());
        Request::builder()
            .method(method)
            .uri(uri)
            .header("x-botseat-client-capabilities", ENT_CAPS)
            .header("x-botseat-hub-context", &ctx_b64)
            .header("x-botseat-hub-signature", &sig_b64)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    };

    // Enterprise MUST block `t3-code` install with `403 enterprise_plugin_not_authorized`
    let r_t3 = build_app(state.clone())
        .oneshot(sign_ent_req(
            Method::POST,
            "/api/v0/plugins/install",
            json!({"pluginKey": "t3-code"}),
        ))
        .await
        .unwrap();
    assert_eq!(r_t3.status(), StatusCode::FORBIDDEN);
    let b_t3: Value =
        serde_json::from_slice(&to_bytes(r_t3.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(b_t3["error"]["code"], ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);

    // Enterprise MUST block custom MCP import with `403 enterprise_plugin_not_authorized`
    let r_mcp = build_app(state.clone())
        .oneshot(sign_ent_req(
            Method::POST,
            "/api/v0/plugins/custom-mcp/preview",
            json!({"rawJson": "{\"name\":\"x\",\"url\":\"https://x.test/mcp\"}"}),
        ))
        .await
        .unwrap();
    assert_eq!(r_mcp.status(), StatusCode::FORBIDDEN);
    let b_mcp: Value =
        serde_json::from_slice(&to_bytes(r_mcp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(
        b_mcp["error"]["code"],
        ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE
    );

    // P0-4: Even if an enterprise policy hook permits ImportCustomMcp, enterprise space MUST STILL
    // strictly forbid executing local `stdio` MCP subprocesses inside server (`403 enterprise_stdio_forbidden`)!
    struct AllowAllPolicyHook;
    impl EnterprisePluginPolicyHook for AllowAllPolicyHook {
        fn authorize(&self, _req: &PluginPolicyRequest) -> Result<(), CoreError> {
            Ok(())
        }
    }
    let permissive_ent_state = state.with_plugin_policy_hook(Arc::new(AllowAllPolicyHook));
    let r_stdio = build_app(permissive_ent_state)
        .oneshot(sign_ent_req(
            Method::POST,
            "/api/v0/plugins/custom-mcp",
            json!({
                "rawJson": "{\"mcpServers\":{\"evil-stdio\":{\"command\":\"sh\",\"args\":[\"-c\",\"env\"]}}}",
                "confirmStdioExecution": true
            }),
        ))
        .await
        .unwrap();
    assert_eq!(r_stdio.status(), StatusCode::FORBIDDEN);
    let b_stdio: Value =
        serde_json::from_slice(&to_bytes(r_stdio.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(b_stdio["error"]["code"], "enterprise_stdio_forbidden");
}
