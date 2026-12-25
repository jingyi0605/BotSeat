//! P0-3, P0-4, and P1-4 tests:
//! 1. `StdioMcpClient` `.env_clear()` strictly hides `BOTSEAT_AUTH_SECRET`, `DATABASE_URL`,
//!    and `BOTSEAT_CONTROL_TOKEN` from child stdio MCP processes while passing declared plugin env.
//! 2. `botseat-connector` binary executes real stdio JSON-RPC against local Mock T3 Code & Amap servers.
//! 3. `validate_ssrf_safe_url_with_dns` blocks domains resolving to private/loopback IPs.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_plugins::mcp_client::{McpTransport, StdioMcpClient};
use botseat_plugins::url_guard::validate_ssrf_safe_url_with_dns;
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn stdio_mcp_clears_server_secret_env_and_only_passes_declared_plugin_env() {
    let tmp = tempfile::tempdir().unwrap();
    let probe_script = tmp.path().join("env_probe_mcp.sh");
    std::fs::write(
        &probe_script,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"env-probe","version":"1.0"}}}\n'
      ;;
    *'"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"content":{"auth":"%s","db":"%s","ctrl":"%s","allowed":"%s"}}}\n' \
        "${BOTSEAT_AUTH_SECRET:-MISSING}" \
        "${DATABASE_URL:-MISSING}" \
        "${BOTSEAT_CONTROL_TOKEN:-MISSING}" \
        "${PLUGIN_CUSTOM_VAR:-MISSING}"
      ;;
  esac
done
"#,
    )
    .unwrap();

    // Inject fake server secrets into parent process env via `env` wrapper? No—better: test via
    // Rust std::env in this test process and verify StdioMcpClient strips them via `.env_clear()`.
    // Note: use unique names or standard names; we set them safely and assert child sees "MISSING".
    unsafe {
        std::env::set_var("BOTSEAT_AUTH_SECRET", "top-secret-server-auth-key");
        std::env::set_var("DATABASE_URL", "postgres://user:pass@localhost/prod");
        std::env::set_var("BOTSEAT_CONTROL_TOKEN", "top-secret-control-token");
    }

    let mut plugin_env = BTreeMap::new();
    plugin_env.insert(
        "PLUGIN_CUSTOM_VAR".to_owned(),
        "visible-to-plugin".to_owned(),
    );

    let client = StdioMcpClient::new(
        "sh",
        vec![probe_script.to_string_lossy().to_string()],
        plugin_env,
        Duration::from_secs(5),
    );
    let res = client.call_tool("probe", json!({})).await.unwrap();
    assert_eq!(res.content["auth"], "MISSING");
    assert_eq!(res.content["db"], "MISSING");
    assert_eq!(res.content["ctrl"], "MISSING");
    assert_eq!(res.content["allowed"], "visible-to-plugin");
}

#[tokio::test]
async fn botseat_connector_binary_executes_real_stdio_mcp_against_mock_t3_code_and_amap() {
    let bin = env!("CARGO_BIN_EXE_botseat-connector");

    let app = Router::new()
        .route(
            "/api/tools",
            get(|| async {
                Json(json!({
                    "tools": [{
                        "name": "list_projects",
                        "description": "List T3 projects",
                        "risk": "read",
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": true}
                    }]
                }))
            }),
        )
        .route(
            "/api/tools/list_projects",
            post(|Json(_args): Json<Value>| async {
                Json(json!({"projects": [{"id": "proj-t3", "name": "botseat-rs"}]}))
            }),
        )
        .route(
            "/v5/place/text",
            get(|| async {
                Json(json!({
                    "status": "1",
                    "pois": [{"id": "B023B08Q11", "name": "West Lake", "location": "120.1487,30.2429"}]
                }))
            }),
        );
    let base = spawn_mock(app).await;

    // 1. Real subprocess `botseat-connector t3-code`
    let mut t3_env = BTreeMap::new();
    t3_env.insert("T3_CODE_BASE_URL".into(), base.clone());
    t3_env.insert("T3_CODE_ACCESS_TOKEN".into(), "t3-live-token".into());
    let t3_client =
        StdioMcpClient::new(bin, vec!["t3-code".into()], t3_env, Duration::from_secs(10));
    let init = t3_client.initialize().await.unwrap();
    assert_eq!(
        init.server_name.as_deref(),
        Some("botseat-connector:t3-code")
    );
    let t3_res = t3_client
        .call_tool("list_projects", json!({}))
        .await
        .unwrap();
    assert_eq!(t3_res.content["projects"][0]["id"], "proj-t3");

    // 2. Real subprocess `botseat-connector amap`
    let mut amap_env = BTreeMap::new();
    amap_env.insert("AMAP_API_BASE".into(), base);
    amap_env.insert("AMAP_API_KEY".into(), "amap-key-123".into());
    amap_env.insert("acceptAmapTerms".into(), "true".into());
    let amap_client =
        StdioMcpClient::new(bin, vec!["amap".into()], amap_env, Duration::from_secs(10));
    let amap_res = amap_client
        .call_tool("SearchPlaces", json!({"query": "West Lake"}))
        .await
        .unwrap();
    assert_eq!(
        amap_res.content["places"][0]["place"]["id"],
        "amap:B023B08Q11"
    );
    assert!(amap_res.content["places"][0]["place"]["latitude"].is_f64());

    // 3. Unconfigured connector honestly returns error instead of fake success
    let unconf = StdioMcpClient::new(
        bin,
        vec!["t3-code".into()],
        BTreeMap::new(),
        Duration::from_secs(10),
    );
    let err = unconf
        .call_tool("list_projects", json!({}))
        .await
        .unwrap_err();
    assert!(
        err.to_core_error()
            .message()
            .contains("connector_runtime_unavailable")
    );
}

#[tokio::test]
async fn ssrf_dns_guard_blocks_loopback_and_private_resolutions() {
    let err_local = validate_ssrf_safe_url_with_dns("https://localhost/secret", false)
        .await
        .unwrap_err();
    assert_eq!(err_local.code(), "ssrf_private_endpoint_blocked");

    let err_meta = validate_ssrf_safe_url_with_dns("https://169.254.169.254/latest", false)
        .await
        .unwrap_err();
    assert_eq!(err_meta.code(), "ssrf_private_endpoint_blocked");

    // When allow_private_endpoint == true, localhost DNS resolves cleanly
    let (u, addrs) = validate_ssrf_safe_url_with_dns("http://localhost:8080/ok", true)
        .await
        .unwrap();
    assert_eq!(u.host_str(), Some("localhost"));
    assert!(!addrs.is_empty());
}
