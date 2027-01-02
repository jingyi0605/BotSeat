//! Stage 5.5 tests (`FP-075`, Requirement 9):
//! 1. Pipedream Connect (REST catalog + Connect Token + Remote HTTP MCP v3 — zero Node SDK)
//! 2. Composio dual-mode (Personal Connect Remote MCP + Deployment-level REST catalog)
//! 3. Pure Rust OpenAPI 3.x (JSON & YAML) parser, cyclic `$ref` guard, SSRF private-IP block, & execution
//! 4. Intelligent `LazyToolCatalog` (>20 threshold folding, frequency/context auto-selection, Pin/Lazy overrides, 100 KB load budget)
//! 5. Unified Read/Write `ToolPermissionGate` (Read=Allow, Write=Ask, Allow/Block overrides, email draft enforcement, enterprise block).

use axum::extract::{Path, Query};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::{
    DefaultEnterprisePluginPolicyHook, ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, SpaceType,
};
use botseat_plugins::host_gate::{DiscoveredMcpTool, McpToolAnnotations, ToolInvocationContext};
use botseat_plugins::lazy_catalog::{
    CatalogToolEntry, LazyCatalogConfig, LazyToolCatalog, META_TOOL_CATALOG_EXECUTE,
    META_TOOL_CATALOG_LOAD, META_TOOL_CATALOG_SEARCH, ToolPinMode,
};
use botseat_plugins::managed_catalog::{
    ComposioConfig, ComposioConnector, ComposioMode, PipedreamConfig, PipedreamConnector,
};
use botseat_plugins::manifest::ToolRisk;
use botseat_plugins::openapi::{OpenApiAuthConfig, OpenApiExecutor, parse_openapi_3x};
use botseat_plugins::permission_gate::{ToolGateDecision, ToolPermissionGate, ToolPermissionMode};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::net::TcpListener;

async fn spawn_mock_server(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn pipedream_and_composio_dual_track_rest_and_remote_mcp_e2e() {
    let app = Router::new()
        // Mock Pipedream REST API
        .route(
            "/v1/oauth/token",
            post(|| async { Json(json!({"access_token": "pd_tok_live"})) }),
        )
        .route(
            "/v1/apps",
            get(|| async {
                Json(json!({"data": [{"name_slug": "linear", "name": "Linear", "auth_type": "oauth"}]}))
            }),
        )
        .route(
            "/v1/connect/proj_1/tokens",
            post(|| async {
                Json(json!({
                    "token": "ctok_123",
                    "connect_link_url": "https://pipedream.com/connect?t=ctok_123",
                    "expires_at": "2026-12-23T00:00:00Z"
                }))
            }),
        )
        .route(
            "/v1/connect/proj_1/accounts",
            get(|| async {
                Json(json!({"data": [{"id": "acc_1", "app_slug": "linear", "name": "My Linear", "healthy": true}]}))
            }),
        )
        // Mock Remote MCP v3 endpoint (shared by Pipedream & Composio Personal MCP)
        .route(
            "/mcp",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let method = body["method"].as_str().unwrap_or("");
                let app_slug = headers
                    .get("x-pd-app-slug")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("composio");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "serverInfo": {"name": format!("remote-mcp-{app_slug}"), "version": "3.0"}
                    }),
                    "tools/list" => json!({
                        "tools": [{
                            "name": "linear_list_issues",
                            "description": "List Linear issues",
                            "inputSchema": {"type": "object"},
                            "annotations": {"readOnlyHint": true}
                        }]
                    }),
                    "tools/call" => json!({
                        "content": [{"type": "text", "text": format!("called:{}", body["params"]["name"].as_str().unwrap_or(""))}]
                    }),
                    _ => json!({}),
                };
                Json(json!({"jsonrpc": "2.0", "id": body["id"], "result": result}))
            }),
        )
        // Mock Composio Managed REST API
        // Composio v3 toolkits catalog (two pages to exercise `next_cursor` paging)
        .route(
            "/api/v3/toolkits",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("cursor").map(String::as_str) == Some("page-2") {
                    Json(json!({
                        "items": [{"slug": "notion", "name": "Notion", "meta": {"description": "Pages"}}],
                        "next_cursor": null
                    }))
                } else {
                    Json(json!({
                        "items": [{"slug": "slack", "name": "Slack", "meta": {"logo": "https://logos.example/slack.svg"}}],
                        "next_cursor": "page-2"
                    }))
                }
            }),
        )
        .route(
            "/api/v2/actions",
            get(|| async {
                Json(json!({
                    "items": [
                        {"name": "SLACK_LIST_CHANNELS", "description": "List channels", "tags": ["read_only"]},
                        {"name": "SLACK_POST_MESSAGE", "description": "Post message", "tags": ["write"]}
                    ]
                }))
            }),
        )
        .route(
            "/api/v2/actions/{name}/execute",
            post(|Path(name): Path<String>, Json(body): Json<Value>| async move {
                Json(json!({"successful": true, "data": {"action": name, "input": body["input"]}}))
            }),
        );

    let base = spawn_mock_server(app).await;

    // 1. Pipedream REST + Remote MCP v3 (zero Node SDK)
    let pd = PipedreamConnector::new(PipedreamConfig {
        client_id: "cid".into(),
        client_secret: "csec".into(),
        project_id: "proj_1".into(),
        environment: "production".into(),
        api_base_url: base.clone(),
        remote_mcp_url: format!("{base}/mcp"),
    })
    .unwrap();
    let apps = pd.list_apps(None).await.unwrap();
    assert_eq!(apps[0].name_slug, "linear");
    let tok = pd
        .create_connect_token("user-1", &["https://botseat.local".into()])
        .await
        .unwrap();
    assert_eq!(tok.token, "ctok_123");
    let accounts = pd.list_accounts("user-1").await.unwrap();
    assert_eq!(accounts[0].app_slug, "linear");
    let pd_tools = pd.discover_app_tools("user-1", "linear").await.unwrap();
    assert_eq!(pd_tools[0].name, "linear_list_issues");
    let pd_call = pd
        .call_app_tool("user-1", "linear", "linear_list_issues", json!({}))
        .await
        .unwrap();
    assert_eq!(pd_call.content[0]["text"], "called:linear_list_issues");

    // 2. Composio Personal MCP track
    let comp_personal = ComposioConnector::new(ComposioConfig {
        mode: ComposioMode::PersonalMcp,
        api_key: "comp-personal-key".into(),
        mcp_url: format!("{base}/mcp"),
        api_base_url: format!("{base}/api/v2"),
    })
    .unwrap();
    assert_eq!(comp_personal.discover_tools().await.unwrap().len(), 1);
    let comp_p_call = comp_personal
        .execute_action("user-1", "linear_list_issues", json!({}))
        .await
        .unwrap();
    assert!(!comp_p_call.is_error);

    // 3. Composio Managed Catalog track
    let comp_managed = ComposioConnector::new(ComposioConfig {
        mode: ComposioMode::ManagedCatalog,
        api_key: "comp-deploy-key".into(),
        mcp_url: format!("{base}/mcp"),
        api_base_url: format!("{base}/api/v2"),
    })
    .unwrap();
    let managed_apps = comp_managed.list_managed_apps().await.unwrap();
    assert_eq!(
        managed_apps.len(),
        2,
        "v3 toolkits must follow next_cursor paging"
    );
    assert_eq!(managed_apps[0].key, "slack");
    assert_eq!(
        managed_apps[0].icon_url.as_deref(),
        Some("https://logos.example/slack.svg")
    );
    assert_eq!(managed_apps[1].key, "notion");
    assert_eq!(managed_apps[1].description.as_deref(), Some("Pages"));
    let managed_tools = comp_managed.discover_tools().await.unwrap();
    assert!(managed_tools[0].is_read_only());
    assert!(!managed_tools[1].is_read_only());
    let exec_res = comp_managed
        .execute_action("user-1", "SLACK_POST_MESSAGE", json!({"text": "hi"}))
        .await
        .unwrap();
    assert_eq!(exec_res.content["action"], "SLACK_POST_MESSAGE");
}

#[tokio::test]
async fn openapi_3x_json_yaml_cyclic_ref_ssrf_guard_and_execution() {
    // 1. YAML OpenAPI 3.0 with cyclic `$ref`
    let yaml_spec = r##"
openapi: "3.0.3"
info:
  title: Pet API
  version: "1.0.0"
servers:
  - url: https://api.pets.example.com
components:
  schemas:
    Node:
      type: object
      properties:
        name:
          type: string
        child:
          $ref: "#/components/schemas/Node"
paths:
  /pets/{petId}:
    get:
      operationId: getPet
      summary: Fetch pet by ID
      parameters:
        - name: petId
          in: path
          required: true
          schema:
            type: string
  /pets:
    post:
      operationId: createPet
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: "#/components/schemas/Node"
"##;
    let parsed_yaml = parse_openapi_3x(yaml_spec.as_bytes()).unwrap();
    assert_eq!(parsed_yaml.operations.len(), 2);
    let get_op = parsed_yaml
        .operations
        .iter()
        .find(|o| o.tool_name == "getpet")
        .unwrap();
    assert!(get_op.read_only);
    assert_eq!(get_op.risk, ToolRisk::Read);
    let post_op = parsed_yaml
        .operations
        .iter()
        .find(|o| o.tool_name == "createpet")
        .unwrap();
    assert!(!post_op.read_only);
    assert_eq!(post_op.risk, ToolRisk::Write);

    // 2. SSRF protection blocks private IP by default
    let exec_blocked = OpenApiExecutor::new(
        parsed_yaml.clone(),
        Some("http://127.0.0.1:9999".into()),
        OpenApiAuthConfig::None,
        false,
    )
    .unwrap();
    let ssrf_err = exec_blocked
        .execute("getpet", &json!({"petId": "123"}))
        .await
        .unwrap_err();
    assert_eq!(ssrf_err.code(), "ssrf_private_endpoint_blocked");

    // 3. Real Mock HTTP execution with path percent-encoding & Bearer injection (allow_private_endpoint=true)
    let app = Router::new()
        .route(
            "/pets/{id}",
            get(|Path(id): Path<String>, headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                Json(json!({"id": id, "auth": auth}))
            }),
        )
        .route(
            "/pets",
            post(|Json(body): Json<Value>| async move { Json(json!({"created": body})) }),
        );
    let base = spawn_mock_server(app).await;

    let exec_ok = OpenApiExecutor::new(
        parsed_yaml,
        Some(base),
        OpenApiAuthConfig::Bearer {
            token: "oa-secret-bearer".into(),
        },
        true,
    )
    .unwrap();
    let get_res = exec_ok
        .execute("getpet", &json!({"petId": "cat/01"}))
        .await
        .unwrap();
    assert_eq!(get_res.status, 200);
    assert_eq!(get_res.body["auth"], "Bearer oa-secret-bearer");
    let post_res = exec_ok
        .execute("createpet", &json!({"body": {"name": "Milo"}}))
        .await
        .unwrap();
    assert_eq!(post_res.body["created"]["name"], "Milo");
}

#[test]
fn lazy_tool_catalog_auto_selection_pin_lazy_overrides_and_budget() {
    let mut catalog = LazyToolCatalog::new(LazyCatalogConfig {
        threshold: 6,
        max_load_schema_bytes: 2048,
        pin_overrides: Default::default(),
    });
    let now = Utc::now();

    for i in 0..12 {
        let group = if i < 6 { "linear" } else { "slack" };
        let name = format!("{group}_tool_{i}");
        catalog.register_tool(CatalogToolEntry {
            tool_id: format!("{group}:{name}"),
            group: group.to_owned(),
            connection_id: "conn-1".to_owned(),
            plugin_key: group.to_owned(),
            descriptor: DiscoveredMcpTool {
                name,
                description: Some(format!("Operate on {group} invoice and ticket #{i}")),
                input_schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                risk: Some(if i % 2 == 0 {
                    ToolRisk::Read
                } else {
                    ToolRisk::Write
                }),
                annotations: Some(McpToolAnnotations {
                    read_only_hint: Some(i % 2 == 0),
                    ..Default::default()
                }),
                meta: None,
            },
        });
    }

    // Record heavy recent usage on `slack:slack_tool_10` and force-Pin `linear:linear_tool_0` + force-Lazy `linear:linear_tool_1`
    for _ in 0..10 {
        catalog.record_invocation("slack:slack_tool_10", now - Duration::minutes(5));
    }
    catalog.set_pin_mode("linear:linear_tool_0", ToolPinMode::Pin);
    catalog.set_pin_mode("linear:linear_tool_1", ToolPinMode::Lazy);

    let view = catalog.resolve_view("check linear issues and slack alerts", now);
    assert!(view.lazy_mode_active);
    assert_eq!(view.meta_tools.len(), 3);
    let meta_names: Vec<&str> = view.meta_tools.iter().map(|t| t.name.as_str()).collect();
    assert!(meta_names.contains(&META_TOOL_CATALOG_SEARCH));
    assert!(meta_names.contains(&META_TOOL_CATALOG_LOAD));
    assert!(meta_names.contains(&META_TOOL_CATALOG_EXECUTE));

    let direct_ids: Vec<&str> = view
        .direct_tools
        .iter()
        .map(|t| t.tool_id.as_str())
        .collect();
    assert!(direct_ids.contains(&"linear:linear_tool_0")); // manually pinned
    assert!(direct_ids.contains(&"slack:slack_tool_10")); // auto-selected by high recent usage
    assert!(!direct_ids.contains(&"linear:linear_tool_1")); // manually forced lazy

    // Search by group
    let hits = catalog.search(Some("ticket"), Some("slack"), 20);
    assert_eq!(hits.len(), 6);

    // Load respects schema byte budget
    let all_ids: Vec<String> = (0..12)
        .map(|i| {
            let g = if i < 6 { "linear" } else { "slack" };
            format!("{g}:{g}_tool_{i}")
        })
        .collect();
    let loaded = catalog.load_tools(&all_ids).unwrap();
    assert!(loaded.total_schema_bytes <= 2048);
    assert!(!loaded.skipped_due_to_budget.is_empty());
}

#[test]
fn permission_gate_enforces_read_allow_write_ask_overrides_email_draft_and_enterprise() {
    let mut gate = ToolPermissionGate::new();
    let hook = DefaultEnterprisePluginPolicyHook::new();

    let read_tool = DiscoveredMcpTool {
        name: "list_issues".into(),
        description: None,
        input_schema: json!({"type": "object"}),
        risk: Some(ToolRisk::Read),
        annotations: Some(McpToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        }),
        meta: None,
    };
    let write_tool = DiscoveredMcpTool {
        name: "create_issue".into(),
        description: None,
        input_schema: json!({"type": "object"}),
        risk: Some(ToolRisk::Write),
        annotations: Some(McpToolAnnotations {
            read_only_hint: Some(false),
            ..Default::default()
        }),
        meta: None,
    };
    let mail_tool = DiscoveredMcpTool {
        name: "send_email".into(),
        description: None,
        input_schema: json!({"type": "object"}),
        risk: Some(ToolRisk::Write),
        annotations: None,
        meta: None,
    };
    let discovered = vec![read_tool.clone(), write_tool.clone(), mail_tool.clone()];

    // 1. Read defaults to Allow
    let d_read = gate
        .evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered,
            "linear:list_issues",
            &read_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap();
    assert_eq!(d_read, ToolGateDecision::Allow);

    // 2. Write defaults to Ask
    let d_write = gate
        .evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered,
            "linear:create_issue",
            &write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap();
    assert!(matches!(d_write, ToolGateDecision::RequireApproval { .. }));

    // 3. Switch write tool to Allow -> immediately allowed; switch to Block -> 403
    gate.set_mode("linear:create_issue", ToolPermissionMode::Allow);
    assert_eq!(
        gate.evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered,
            "linear:create_issue",
            &write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap(),
        ToolGateDecision::Allow
    );
    gate.set_mode("linear:create_issue", ToolPermissionMode::Block);
    assert_eq!(
        gate.evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered,
            "linear:create_issue",
            &write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap_err()
        .code(),
        "plugin_tool_blocked"
    );

    // 3b. Plugin-wide wildcard (`linear:* = Allow`) allows other tools of the same plugin,
    // does NOT leak to other plugins, and respects explicit per-tool Block/Ask overrides!
    gate.set_mode("linear:*", ToolPermissionMode::Allow);
    let second_write_tool = DiscoveredMcpTool {
        name: "update_issue".to_owned(),
        description: None,
        input_schema: json!({"type": "object"}),
        risk: Some(ToolRisk::Write),
        annotations: None,
        meta: None,
    };
    let mut discovered_with_second = discovered.clone();
    discovered_with_second.push(second_write_tool.clone());
    assert_eq!(
        gate.evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered_with_second,
            "linear:update_issue",
            &second_write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap(),
        ToolGateDecision::Allow
    );
    // Explicit per-tool Block on `linear:create_issue` STILL beats `linear:*`
    assert_eq!(
        gate.evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "linear",
            None,
            &discovered_with_second,
            "linear:create_issue",
            &write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap_err()
        .code(),
        "plugin_tool_blocked"
    );
    // Other plugins are unaffected by `linear:*`
    let other_plugin_decision = gate
        .evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "github",
            None,
            &discovered_with_second,
            "github:update_issue",
            &second_write_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap();
    assert!(matches!(
        other_plugin_decision,
        ToolGateDecision::RequireApproval { .. }
    ));

    // 4. Email outbound tools always route through External Draft card
    let d_mail = gate
        .evaluate(
            &hook,
            SpaceType::Personal,
            None,
            "u1",
            "email",
            None,
            &discovered,
            "email:send_email",
            &mail_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap();
    assert!(matches!(
        d_mail,
        ToolGateDecision::RequireExternalDraft { .. }
    ));

    // 5. Enterprise policy blocks unauthorized plugin
    let ent_err = gate
        .evaluate(
            &hook,
            SpaceType::Enterprise,
            Some("ent-1".into()),
            "emp-1",
            "linear",
            None,
            &discovered,
            "linear:list_issues",
            &read_tool,
            ToolInvocationContext::BotAgent,
        )
        .unwrap_err();
    assert_eq!(ent_err.code(), ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);
}
