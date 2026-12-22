//! Stage 5.2 tests for `FP-099`: `T3 Code` personal-mode built-in integration
//! and default enterprise-mode block (`403 enterprise_plugin_not_authorized`).

use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::{
    DefaultEnterprisePluginPolicyHook, ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, SpaceType,
};
use botseat_plugins::connectors::{T3CodeClient, find_builtin_manifest};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_mock_t3_server() -> String {
    let app = Router::new()
        .route(
            "/api/tools",
            get(|| async {
                Json(json!({
                    "tools": [
                        {
                            "name": "list_projects",
                            "description": "List T3 projects",
                            "risk": "read",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": true}
                        },
                        {
                            "name": "run_task",
                            "description": "Run coding task",
                            "risk": "write",
                            "inputSchema": {"type": "object"}
                        },
                        {
                            "name": "_host_t3_poll",
                            "description": "Host poller",
                            "inputSchema": {"type": "object"},
                            "_meta": {"hostOnly": true}
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/tools/list_projects",
            post(|Json(_args): Json<Value>| async {
                Json(json!({"projects": [{"id": "p1", "name": "botseat-rs"}]}))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn t3_code_works_in_personal_mode_hides_host_tool_and_blocks_in_enterprise_by_default() {
    let manifest = find_builtin_manifest("t3-code").expect("t3-code must be in built-in catalog");
    assert!(manifest.personal_mode_only);

    let base = spawn_mock_t3_server().await;
    let client = T3CodeClient::new(&base, "t3-secret-token").unwrap();

    // 1. Tool discovery strips `_host_t3_poll`
    let visible = client.discover_bot_visible_tools().await.unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().all(|t| t.name != "_host_t3_poll"));

    // 2. Personal mode allows invocation
    let default_hook = DefaultEnterprisePluginPolicyHook::new();
    let res = client
        .invoke_tool(
            &default_hook,
            SpaceType::Personal,
            None,
            "owner-1",
            &visible,
            "list_projects",
            json!({}),
        )
        .await
        .unwrap();
    assert_eq!(res["projects"][0]["name"], "botseat-rs");

    // 3. Direct call to host-only tool rejected even in personal mode
    let host_err = client
        .invoke_tool(
            &default_hook,
            SpaceType::Personal,
            None,
            "owner-1",
            &visible,
            "_host_t3_poll",
            json!({}),
        )
        .await
        .unwrap_err();
    assert_eq!(host_err.http_status(), 404);
    assert_eq!(host_err.code(), "plugin_tool_not_found");

    // 4. Enterprise mode blocks `t3-code` by default with `403 enterprise_plugin_not_authorized`
    let ent_err = client
        .invoke_tool(
            &default_hook,
            SpaceType::Enterprise,
            Some("ent-01".into()),
            "emp-01",
            &visible,
            "list_projects",
            json!({}),
        )
        .await
        .unwrap_err();
    assert_eq!(ent_err.http_status(), 403);
    assert_eq!(ent_err.code(), ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);

    // 5. Explicit Hub authorization allows `t3-code` in enterprise mode
    let hub_allowed = DefaultEnterprisePluginPolicyHook::new().with_allowed_plugins(["t3-code"]);
    let ok_ent = client
        .invoke_tool(
            &hub_allowed,
            SpaceType::Enterprise,
            Some("ent-01".into()),
            "emp-01",
            &visible,
            "list_projects",
            json!({}),
        )
        .await
        .unwrap();
    assert_eq!(ok_ent["projects"][0]["id"], "p1");
}
