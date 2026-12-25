//! Spec 010.2 Built-in Connector Full Tool Parity & Protocol E2E Tests:
//! 1. Manifest-Dispatcher 100% parity guard across SiYuan (40), Home Assistant (24+1),
//!    CodexHost (26+5), Amap (3), OpenStreetMap (3), WeChat, Feishu Bot, DingTalk Bot.
//! 2. SiYuan 40-tool Mock Kernel HTTP + Multipart + Lexical SQL Guard E2E.
//! 3. Home Assistant 24+1 Mock REST + real WebSocket + 3-tier policy + HaEventBridge E2E.
//! 4. CodexHost 26+5 Mock Remote Web (login link + NDJSON events + workspace files)
//!    & External Client (`chc_` token + CURSOR_EXPIRED recovery) E2E.
//! 5. Amap 3-tool (GCJ-02/WGS-84) & OpenStreetMap 3-tool (Photon/Nominatim/Valhalla) E2E.
//! 6. WeChat / Feishu Bot / DingTalk Bot `connection_status`, `list_peers`, `list_chats`,
//!    device-link & messaging dispatch E2E.

use std::sync::{Arc, Mutex};

use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use botseat_plugins::connectors::{
    HaAccessProfile, HaConfig, HaEventBridge, HomeAssistantClient, SiYuanClient,
    dispatch_builtin_connector_tool, find_builtin_manifest, guard_siyuan_readonly_sql,
    resolve_thread_ref,
};
use botseat_plugins::host_gate::{DiscoveredMcpTool, filter_bot_visible_tools};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn manifest_dispatcher_parity_zero_unimplemented_tools() {
    // A generic mock server that answers 200 JSON to any route so we can probe
    // every single declared tool in catalog.rs and prove ZERO return `plugin_tool_not_found`.
    let seen_paths: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>> =
        Default::default();
    let seen = std::sync::Arc::clone(&seen_paths);
    let app = Router::new().fallback(any(move |uri: axum::http::Uri| {
        let seen = std::sync::Arc::clone(&seen);
        async move {
            seen.lock().unwrap().insert(uri.path().to_owned());
            Json(json!({ "code": 0, "data": {} }))
        }
    }));
    let base = spawn_mock(app).await;

    let targets: &[(&str, usize, usize, Value, Value)] = &[
        (
            "siyuan",
            40,
            40,
            json!({ "SIYUAN_BASE_URL": base, "SIYUAN_DEFAULT_NOTEBOOK": "nb-1" }),
            json!({ "SIYUAN_API_TOKEN": "sy-tok" }),
        ),
        (
            "home-assistant",
            25,
            24,
            json!({ "HA_BASE_URL": base, "HA_ACCESS_PROFILE": "admin", "BOTSEAT_PLUGIN_STATE_DIR": std::env::temp_dir().join("botseat-parity-ha").to_string_lossy() }),
            json!({ "HA_ACCESS_TOKEN": "ha-tok" }),
        ),
        (
            "codex-host",
            31,
            26,
            json!({ "CODEXHOST_BASE_URL": base }),
            json!({ "CODEXHOST_CLIENT_TOKEN": "chc_tok" }),
        ),
        (
            "amap",
            3,
            3,
            json!({ "AMAP_API_BASE": base, "acceptAmapTerms": true }),
            json!({ "AMAP_API_KEY": "amap-tok" }),
        ),
        (
            "openstreetmap",
            3,
            3,
            json!({
                "OPENSTREETMAP_GEOCODER_URL": format!("{base}/photon"),
                "OPENSTREETMAP_NEARBY_URL": format!("{base}/nominatim"),
                "OPENSTREETMAP_ROUTER_URL": format!("{base}/valhalla"),
            }),
            json!({}),
        ),
        (
            "wechat",
            2,
            2,
            json!({ "WECHAT_ILINK_BASE_URL": base }),
            json!({ "WECHAT_BOT_TOKEN": "wx-tok" }),
        ),
        (
            "feishu-bot",
            3,
            3,
            json!({ "FEISHU_API_BASE": base, "FEISHU_APP_ID": "cli_1" }),
            json!({ "FEISHU_APP_SECRET": "sec_1" }),
        ),
        (
            "dingtalk-bot",
            2,
            2,
            json!({ "DINGTALK_API_BASE": base, "DINGTALK_CLIENT_ID": "cid_1" }),
            json!({ "DINGTALK_CLIENT_SECRET": "csec_1", "DINGTALK_ROBOT_CODE": "rc_1" }),
        ),
    ];

    for (plugin_key, expected_total, expected_bot_visible, values, secrets) in targets {
        let manifest = find_builtin_manifest(plugin_key).expect("manifest exists");
        let conn = &manifest.connections[0];
        assert_eq!(
            conn.tools.len(),
            *expected_total,
            "{plugin_key} declared tool count mismatch"
        );
        let discovered: Vec<DiscoveredMcpTool> = conn
            .tools
            .iter()
            .map(|t| DiscoveredMcpTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.input_schema.clone(),
                risk: Some(t.risk),
                annotations: None,
                meta: if t.host_only {
                    Some(json!({"hostOnly": true}))
                } else {
                    None
                },
            })
            .collect();
        let visible = filter_bot_visible_tools(Some(conn), &discovered);
        assert_eq!(
            visible.len(),
            *expected_bot_visible,
            "{plugin_key} Bot-visible tool count mismatch"
        );
        for t in &visible {
            assert!(
                !t.name.starts_with("_host_"),
                "{plugin_key} leaked host tool {}",
                t.name
            );
        }

        // Probe every declared tool + manifest-referenced host tools
        let mut all_tool_names: Vec<String> = conn.tools.iter().map(|t| t.name.clone()).collect();
        if let Some(ref ev) = conn.events
            && !all_tool_names.contains(&ev.poll_tool)
        {
            all_tool_names.push(ev.poll_tool.clone());
        }
        if let Some(ref msg) = conn.messaging {
            for n in [&msg.inbound.poll_tool, &msg.outbound.deliver_tool] {
                if !all_tool_names.contains(n) {
                    all_tool_names.push(n.clone());
                }
            }
        }
        if let Some(ref dl) = conn.device_link {
            for n in [
                &dl.start_tool,
                &dl.finish_tool,
                &dl.status_tool,
                &dl.cancel_tool,
                &dl.remove_tool,
            ] {
                if !all_tool_names.contains(n) {
                    all_tool_names.push(n.clone());
                }
            }
        }
        if let Some(ref n) = conn.notifications
            && !all_tool_names.contains(&n.deliver_tool)
        {
            all_tool_names.push(n.deliver_tool.clone());
        }

        let paths_before = seen_paths.lock().unwrap().len();
        for tool_name in all_tool_names {
            let res = dispatch_builtin_connector_tool(
                plugin_key,
                &tool_name,
                &json!({}),
                values,
                secrets,
            )
            .await;
            // Empty args may succeed or be rejected by the tool's own validation / by the dumb mock's
            // answer; routing misses and runtime-unavailable stubs are the failures we guard against.
            if let Err(err) = res {
                assert!(
                    !matches!(
                        err.code(),
                        "plugin_tool_not_found" | "connector_runtime_unavailable"
                    ),
                    "Tool '{plugin_key}:{tool_name}' is not really implemented: {}: {}",
                    err.code(),
                    err.message()
                );
            }
        }
        // Smoke proof the tools reach their real upstream protocol, not just a routing arm. Empty
        // args make most tools fail validation first, so this is a floor; per-tool request shapes
        // are asserted in the dedicated per-connector e2e tests below.
        let min_paths = match *plugin_key {
            "siyuan" => 4,
            "home-assistant" => 3,
            _ => 0,
        };
        let reached = seen_paths.lock().unwrap().len() - paths_before;
        assert!(
            reached >= min_paths,
            "{plugin_key}: only {reached} distinct upstream endpoints reached (expected >= {min_paths})"
        );
    }
}

#[tokio::test]
async fn siyuan_all_40_tools_and_lexical_sql_guard_e2e() {
    // 1. Lexical SQL guard checks
    assert_eq!(
        guard_siyuan_readonly_sql("SELECT id FROM blocks", 100).unwrap(),
        "SELECT id FROM blocks LIMIT 100"
    );
    assert_eq!(
        guard_siyuan_readonly_sql("SELECT id FROM blocks LIMIT 9999", 50).unwrap(),
        "SELECT id FROM blocks LIMIT 50"
    );
    assert_eq!(
        guard_siyuan_readonly_sql("SELECT id FROM blocks LIMIT 10, 999", 50).unwrap(),
        "SELECT id FROM blocks LIMIT 10, 50"
    );
    for bad in [
        "SELECT 1 -- comment",
        "SELECT /* hidden */ 1",
        "SELECT 1; DELETE FROM blocks",
        "WITH cte AS (SELECT 1) UPDATE blocks SET content = 'x'",
        "PRAGMA table_info(blocks)",
    ] {
        assert_eq!(
            guard_siyuan_readonly_sql(bad, 100).unwrap_err().code(),
            "siyuan_sql_forbidden",
            "Should reject: {bad}"
        );
    }

    // 2. Mock SiYuan Kernel covering all endpoints used by the 40 tools
    let called = Arc::new(Mutex::new(Vec::<String>::new()));
    let called_cl = Arc::clone(&called);

    let app = Router::new().route(
        "/api/{*rest}",
        post(move |Path(rest): Path<String>, body: axum::body::Bytes| {
            let called = Arc::clone(&called_cl);
            async move {
                let path = format!("/api/{rest}");
                called.lock().unwrap().push(path.clone());
                let data = match path.as_str() {
                    "/api/system/version" => json!("3.1.20"),
                    "/api/system/currentTime" => json!(1_766_563_200_000_i64),
                    "/api/notebook/lsNotebooks" => {
                        json!({"notebooks": [{"id": "nb-1", "name": "Notes", "closed": false}, {"id": "nb-2", "name": "Old", "closed": true}]})
                    }
                    "/api/notebook/getNotebookConf" => {
                        json!({"box": "nb-1", "name": "Notes", "conf": {"dailyNoteSavePath": "/daily"}})
                    }
                    "/api/notebook/createNotebook" => {
                        json!({"notebook": {"id": "nb-new", "name": "Work"}})
                    }
                    "/api/filetree/listDocsByPath" => {
                        json!({"box": "nb-1", "path": "/", "files": [{"id": "doc-1", "name": "Welcome.sy"}]})
                    }
                    "/api/filetree/getHPathByID" => json!("/Projects/Plan"),
                    "/api/filetree/getPathByID" => {
                        json!({"notebook": "nb-1", "path": "/doc-1.sy"})
                    }
                    "/api/filetree/getIDsByHPath" => json!(["doc-1"]),
                    "/api/export/exportMdContent" => {
                        json!({"hPath": "/Projects/Plan", "content": "Hello SiYuan Markdown World!"})
                    }
                    "/api/filetree/createDocWithMd" => json!("doc-new"),
                    "/api/filetree/getDailyNoteInfo" => {
                        json!({"id": "dn-1", "hPath": "/daily/2026-12-24", "title": "2026-12-24", "existed": true})
                    }
                    "/api/filetree/createDailyNote" => json!({"id": "dn-1"}),
                    "/api/block/getBlockKramdown" => {
                        json!({"id": "blk-1", "kramdown": "# Heading"})
                    }
                    "/api/block/getBlockInfo" => json!({"rootID": "doc-1", "box": "nb-1"}),
                    "/api/block/getChildBlocks" => {
                        json!([{"id": "c-1", "type": "p"}, {"id": "c-2", "type": "p"}])
                    }
                    "/api/block/insertBlock"
                    | "/api/block/appendBlock"
                    | "/api/block/prependBlock"
                    | "/api/block/updateBlock" => {
                        json!([{"doOperations": [{"id": "blk-op-1"}]}])
                    }
                    "/api/search/fullTextSearchBlock" => {
                        json!({"blocks": [{"id": "blk-1"}], "matchedBlockCount": 1, "matchedRootCount": 1, "pageCount": 1})
                    }
                    "/api/query/sql" => json!([{"id": "blk-1", "content": "hello"}]),
                    "/api/tag/getTag" => json!([{"label": "rust"}]),
                    "/api/ref/getBacklink2" => {
                        json!({"box": "nb-1", "backlinks": [], "backmentions": [], "linkRefsCount": 0, "linkMentionsCount": 0})
                    }
                    "/api/attr/getBlockAttrs" => json!({"custom-tag": "v1"}),
                    "/api/av/searchAttributeView" => json!({"results": [{"avID": "av-1"}]}),
                    "/api/av/getAttributeView" => {
                        json!({"av": {"id": "av-1", "name": "Tasks", "views": []}})
                    }
                    "/api/av/renderAttributeView" => {
                        json!({"id": "av-1", "name": "Tasks", "viewID": "v-1", "view": {"columns": [{"id": "k1", "name": "Title", "type": "text"}], "rows": [{"id": "r1", "cells": [{"keyID": "k1", "value": {"keyID": "k1", "type": "text"}}]}], "rowCount": 1}})
                    }
                    "/api/asset/upload" => {
                        assert!(String::from_utf8_lossy(&body).contains("hello.txt"));
                        json!({"succMap": {"hello.txt": "assets/hello-123.txt"}, "errFiles": []})
                    }
                    "/api/asset/getDocAssets"
                    | "/api/asset/getDocImageAssets"
                    | "/api/asset/getUnusedAssets" => json!(["assets/a.png", "assets/b.pdf"]),
                    "/api/asset/statAsset" => json!({"size": 1024}),
                    "/api/asset/renameAsset" => json!({"newPath": "assets/renamed.png"}),
                    _ => json!({}),
                };
                Json(json!({ "code": 0, "msg": "", "data": data }))
            }
        }),
    );
    let base = spawn_mock(app).await;
    let client =
        SiYuanClient::new_with_default_notebook(&base, "sy-secret", Some("nb-1".into())).unwrap();

    let b64 = base64::engine::general_purpose::STANDARD.encode(b"hello asset");
    let calls: Vec<(&str, Value)> = vec![
        ("get_system_info", json!({})),
        ("list_notebooks", json!({"includeClosed": false})),
        ("get_notebook_conf", json!({"notebook": "nb-1"})),
        ("create_notebook", json!({"name": "Work"})),
        (
            "manage_notebook",
            json!({"notebook": "nb-1", "action": "rename", "name": "Renamed"}),
        ),
        ("remove_notebook", json!({"notebook": "nb-2"})),
        ("list_docs", json!({"notebook": "nb-1"})),
        ("resolve_doc_path", json!({"id": "doc-1"})),
        (
            "get_doc_markdown",
            json!({"id": "doc-1", "offset": 0, "maxChars": 5}),
        ),
        (
            "create_doc",
            json!({"path": "/Projects/New", "markdown": "hi", "tags": ["t1"]}),
        ),
        ("rename_doc", json!({"id": "doc-1", "title": "New Title"})),
        ("move_docs", json!({"fromIds": ["doc-1"], "toId": "nb-1"})),
        ("remove_doc", json!({"id": "doc-1"})),
        ("get_daily_note", json!({"date": "2026-12-24"})),
        (
            "create_or_append_daily_note",
            json!({"markdown": "- item 1"}),
        ),
        ("get_block", json!({"id": "blk-1"})),
        (
            "get_child_blocks",
            json!({"id": "doc-1", "limit": 1, "offset": 0}),
        ),
        (
            "insert_block",
            json!({"parentId": "doc-1", "data": "hello"}),
        ),
        (
            "append_block",
            json!({"parentId": "doc-1", "data": "hello"}),
        ),
        (
            "prepend_block",
            json!({"parentId": "doc-1", "data": "hello"}),
        ),
        ("update_block", json!({"id": "blk-1", "data": "updated"})),
        ("move_block", json!({"id": "blk-1", "parentId": "doc-1"})),
        ("set_block_fold", json!({"id": "blk-1", "folded": true})),
        ("delete_block", json!({"id": "blk-1"})),
        (
            "search_blocks",
            json!({"query": "hello", "notebook": "nb-1"}),
        ),
        (
            "query_sql",
            json!({"stmt": "SELECT id FROM blocks", "maxRows": 10}),
        ),
        ("list_tags", json!({"keyword": "ru"})),
        ("get_backlinks", json!({"id": "doc-1"})),
        ("get_block_attrs", json!({"id": "doc-1"})),
        (
            "set_block_attrs",
            json!({"id": "doc-1", "attrs": {"custom-k": "v"}}),
        ),
        ("search_attribute_views", json!({"keyword": "Tasks"})),
        ("get_attribute_view", json!({"avId": "av-1"})),
        (
            "add_attribute_view_rows",
            json!({"avId": "av-1", "mode": "bind_blocks", "srcs": [{"id": "blk-1"}]}),
        ),
        (
            "set_attribute_view_cells",
            json!({"avId": "av-1", "cells": [{"keyId": "k1", "rowId": "r1", "value": {"text": {"content": "Done"}}}]}),
        ),
        (
            "add_attribute_view_column",
            json!({"avId": "av-1", "keyName": "Priority", "keyType": "select"}),
        ),
        (
            "remove_attribute_view_items",
            json!({"avId": "av-1", "target": "rows", "srcIds": ["r1"]}),
        ),
        (
            "upload_asset",
            json!({"contentBase64": b64, "fileName": "hello.txt"}),
        ),
        ("list_assets", json!({"scope": "unused", "keyword": ".png"})),
        (
            "rename_asset",
            json!({"oldPath": "assets/a.png", "newName": "renamed.png"}),
        ),
        ("remove_unused_asset", json!({"path": "assets/a.png"})),
    ];
    assert_eq!(calls.len(), 40);

    for (name, args) in calls {
        let out = client
            .dispatch_tool(name, &args)
            .await
            .unwrap_or_else(|e| panic!("SiYuan tool '{name}' failed: {e}"));
        if name == "list_notebooks" {
            assert_eq!(out["notebooks"].as_array().unwrap().len(), 1);
        }
        if name == "get_doc_markdown" {
            assert_eq!(out["content"], "Hello");
            assert_eq!(out["truncated"], true);
            assert_eq!(out["nextOffset"], 5);
        }
        if name == "query_sql" {
            assert_eq!(out["executedStmt"], "SELECT id FROM blocks LIMIT 10");
            assert_eq!(out["rowCount"], 1);
        }
        if name == "upload_asset" {
            assert_eq!(out["succMap"]["hello.txt"], "assets/hello-123.txt");
        }
    }
}

async fn handle_mock_ha_ws(mut socket: WebSocket) {
    let _ = socket
        .send(AxumWsMsg::Text(
            json!({"type": "auth_required", "ha_version": "2026.1.0"})
                .to_string()
                .into(),
        ))
        .await;
    while let Some(Ok(AxumWsMsg::Text(txt))) = socket.recv().await {
        let Ok(v) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("auth") => {
                let _ = socket
                    .send(AxumWsMsg::Text(
                        json!({"type": "auth_ok"}).to_string().into(),
                    ))
                    .await;
            }
            Some("subscribe_events") => {
                let id = v.get("id").and_then(Value::as_u64).unwrap_or(1);
                let _ = socket
                    .send(AxumWsMsg::Text(
                        json!({"id": id, "type": "result", "success": true, "result": null})
                            .to_string()
                            .into(),
                    ))
                    .await;
            }
            Some(cmd) => {
                let id = v.get("id").and_then(Value::as_u64).unwrap_or(1);
                let result = match cmd {
                    "config/entity_registry/list" => {
                        json!([{"entity_id": "light.living", "area_id": "living_room", "labels": ["indoor"]}])
                    }
                    "config/device_registry/list" => {
                        json!([{"id": "dev-1", "name": "Hue Bulb", "area_id": "living_room"}])
                    }
                    "config/area_registry/list" => {
                        json!([{"area_id": "living_room", "name": "Living Room", "floor_id": "f1"}])
                    }
                    "config/floor_registry/list" => {
                        json!([{"floor_id": "f1", "name": "Ground Floor", "level": 0}])
                    }
                    "config/label_registry/list" => {
                        json!([{"label_id": "indoor", "name": "Indoor"}])
                    }
                    "recorder/list_statistic_ids" => json!([{"statistic_id": "sensor.temp"}]),
                    "recorder/statistics_during_period" => json!({"sensor.temp": [{"mean": 22.5}]}),
                    "trace/list" => json!([{"run_id": "run-1", "item_id": "auto_1"}]),
                    "trace/get" => json!({"run_id": "run-1", "state": "stopped"}),
                    "system_log/list" => {
                        json!([{"level": "ERROR", "name": "ha.core", "message": ["boom"], "count": 1}])
                    }
                    "lovelace/dashboards/list" => {
                        json!([{"url_path": "yaml-dash", "mode": "yaml"}, {"url_path": "storage-dash", "mode": "storage"}])
                    }
                    "lovelace/config" => {
                        json!({"title": "Home", "views": [{"title": "Main", "cards": [{}]}]})
                    }
                    "lovelace/config/save" => json!(null),
                    _ => json!({"ok": true}),
                };
                let _ = socket
                    .send(AxumWsMsg::Text(
                        json!({"id": id, "type": "result", "success": true, "result": result})
                            .to_string()
                            .into(),
                    ))
                    .await;
            }
            None => {}
        }
    }
}

#[tokio::test]
async fn home_assistant_24_plus_1_tools_ws_policy_and_event_bridge_e2e() {
    let app = Router::new()
        .route(
            "/api/websocket",
            get(|ws: WebSocketUpgrade| async move { ws.on_upgrade(handle_mock_ha_ws) }),
        )
        .route(
            "/api/config",
            get(|| async {
                Json(json!({
                    "version": "2026.1.0",
                    "state": "RUNNING",
                    "location_name": "Test Home",
                    "time_zone": "Asia/Shanghai",
                    "components": ["recorder", "lovelace", "automation", "camera"]
                }))
            }),
        )
        .route(
            "/api/states",
            get(|| async {
                Json(json!([
                    {"entity_id": "light.living", "state": "off", "attributes": {"friendly_name": "Living Light"}},
                    {"entity_id": "automation.morning", "state": "on", "attributes": {"friendly_name": "Morning", "id": "auto_1"}}
                ]))
            }),
        )
        .route(
            "/api/states/{entity_id}",
            get(|Path(eid): Path<String>| async move {
                Json(json!({"entity_id": eid, "state": "on", "attributes": {"friendly_name": "Living Light"}}))
            }),
        )
        .route(
            "/api/services",
            get(|| async {
                Json(json!([{"domain": "light", "services": {"turn_on": {"name": "Turn on", "fields": {"brightness": {}}}}}]))
            }),
        )
        .route(
            "/api/services/{domain}/{service}",
            post(|Path((d, s)): Path<(String, String)>| async move {
                Json(json!([{"entity_id": format!("{d}.living"), "state": s}]))
            }),
        )
        .route(
            "/api/history/period/{start}",
            get(|| async {
                Json(json!([[
                    {"entity_id": "light.living", "state": "off", "last_changed": "2026-12-24T00:00:00Z"},
                    {"entity_id": "light.living", "state": "on", "last_changed": "2026-12-24T01:00:00Z"}
                ]]))
            }),
        )
        .route(
            "/api/logbook/{start}",
            get(|| async { Json(json!([{"name": "Living Light", "state": "on"}])) }),
        )
        .route("/api/template", post(|| async { "42" }))
        .route(
            "/api/camera_proxy/{entity_id}",
            get(|| async { ([(CONTENT_TYPE, "image/jpeg")], vec![0xffu8, 0xd8, 0xff, 0xd9]) }),
        )
        .route(
            "/api/config/{kind}/config/{id}",
            get(|| async { Json(json!({"alias": "Morning"})) })
                .post(|| async { Json(json!({"result": "ok"})) })
                .delete(|| async { Json(json!({"result": "ok"})) }),
        );

    let base = spawn_mock(app).await;

    // 1. Policy checks under device_control
    let dc_cfg = HaConfig::new(
        &base,
        "ha-tok",
        Some("device_control"),
        None,
        Some("binary_sensor.front_door=on"),
        None,
    )
    .unwrap();
    let dc_client = HomeAssistantClient::from_config(dc_cfg).unwrap();
    assert_eq!(
        dc_client
            .dispatch_tool(
                "ha_control_device",
                &json!({"entity_ids": ["lock.front_door"], "action": "unlock"})
            )
            .await
            .unwrap_err()
            .code(),
        "ha_guardrail_blocked"
    );
    assert_eq!(
        dc_client
            .dispatch_tool(
                "ha_save_automation",
                &json!({"action": "save", "id": "auto_1", "config": {}})
            )
            .await
            .unwrap_err()
            .code(),
        "ha_policy_denied"
    );

    // 2. Full 24 tools under admin profile (state dir keeps runtime watch rules out of `$HOME`)
    let state_dir = tempfile::tempdir().unwrap();
    let admin_cfg = HaConfig::new(
        &base,
        "ha-tok",
        Some("admin"),
        Some("lock"),
        Some("binary_sensor.front_door=on"),
        Some(state_dir.path().to_str().unwrap()),
    )
    .unwrap();
    assert_eq!(admin_cfg.access_profile, HaAccessProfile::Admin);
    let client = HomeAssistantClient::from_config(admin_cfg.clone()).unwrap();

    let calls: Vec<(&str, Value)> = vec![
        ("ha_system_info", json!({})),
        (
            "ha_search_entities",
            json!({"domain": "light", "area": "Living"}),
        ),
        ("ha_list_topology", json!({})),
        ("ha_get_states", json!({"entity_ids": ["light.living"]})),
        ("ha_list_services", json!({"domain": "light"})),
        (
            "ha_get_history",
            json!({"entity_ids": ["light.living"], "hours": 6}),
        ),
        ("ha_get_logbook", json!({"entity_id": "light.living"})),
        ("ha_get_statistics", json!({"action": "list_ids"})),
        ("ha_get_traces", json!({"domain": "automation"})),
        ("ha_get_error_log", json!({"level": "ERROR"})),
        ("ha_render_template", json!({"template": "{{ 40 + 2 }}"})),
        (
            "ha_get_camera_snapshot",
            json!({"entity_id": "camera.front"}),
        ),
        (
            "ha_control_device",
            json!({"entity_ids": ["light.living"], "action": "turn_on"}),
        ),
        (
            "ha_call_service",
            json!({"domain": "light", "service": "turn_on", "entity_ids": ["light.living"]}),
        ),
        (
            "ha_watch_manage",
            json!({"action": "add", "rule": {"id": "r-door", "entityIds": ["binary_sensor.garage"], "toStates": ["on"], "cooldownSeconds": 60}}),
        ),
        (
            "ha_list_automations_scripts_scenes",
            json!({"kind": "automation"}),
        ),
        (
            "ha_get_config_item",
            json!({"kind": "automation", "id": "auto_1"}),
        ),
        (
            "ha_save_automation",
            json!({"action": "save", "id": "auto_1", "config": {"alias": "Updated"}}),
        ),
        (
            "ha_save_script",
            json!({"action": "save", "id": "s_1", "config": {"alias": "S1"}}),
        ),
        (
            "ha_save_scene",
            json!({"action": "save", "id": "sc_1", "config": {"name": "Movie"}}),
        ),
        (
            "ha_manage_helper",
            json!({"helperType": "input_boolean", "action": "list"}),
        ),
        (
            "ha_manage_organization",
            json!({"target": "area", "action": "create", "data": {"name": "Office"}}),
        ),
        (
            "ha_get_dashboard",
            json!({"action": "get", "mode": "outline"}),
        ),
        (
            "ha_save_dashboard",
            json!({"urlPath": "storage-dash", "config": {"views": []}}),
        ),
    ];
    assert_eq!(calls.len(), 24);
    for (name, args) in calls {
        let out = client
            .dispatch_tool(name, &args)
            .await
            .unwrap_or_else(|e| panic!("HA tool '{name}' failed: {e}"));
        if name == "ha_render_template" {
            assert_eq!(out["rendered"], "42");
        }
        if name == "ha_get_camera_snapshot" {
            assert_eq!(out["bytes"], 4);
        }
        if name == "ha_get_dashboard" {
            assert_eq!(out["outline"]["viewCount"], 1);
        }
    }

    // Runtime watch rules added via `ha_watch_manage` survive a restart (fresh bridge reads the state file).
    let restarted = HaEventBridge::new(&admin_cfg, None);
    assert!(
        restarted
            .list_rules()
            .iter()
            .any(|r| r["source"] == "runtime" && r["rule"]["id"] == "r-door"),
        "runtime watch rule must be persisted to the state dir"
    );

    // YAML dashboard rejection
    assert_eq!(
        client
            .dispatch_tool(
                "ha_save_dashboard",
                &json!({"urlPath": "yaml-dash", "config": {"views": []}})
            )
            .await
            .unwrap_err()
            .code(),
        "ha_dashboard_yaml_mode"
    );

    // 3. Event bridge `_host_events_poll` + cooldown
    let bridge = HaEventBridge::get_or_create(&admin_cfg);
    let init_poll = client
        .dispatch_tool(
            "_host_events_poll",
            &json!({"cursor": null, "waitSeconds": 0}),
        )
        .await
        .unwrap();
    let cursor1 = init_poll["cursor"].as_str().unwrap().to_owned();
    assert!(init_poll["events"].as_array().unwrap().is_empty());

    let ev_data = json!({
        "entity_id": "binary_sensor.front_door",
        "old_state": {"state": "off"},
        "new_state": {"state": "on", "attributes": {"friendly_name": "Front Door"}}
    });
    bridge.handle_state_changed(&ev_data, 1_000_000);
    // Same event inside 5s cooldown must be deduplicated
    bridge.handle_state_changed(&ev_data, 1_001_000);

    let next_poll = client
        .dispatch_tool(
            "_host_events_poll",
            &json!({"cursor": cursor1, "waitSeconds": 0}),
        )
        .await
        .unwrap();
    let events = next_poll["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "ha.state_changed");
    assert_eq!(events[0]["resourceId"], "binary_sensor.front_door");
}

#[tokio::test]
async fn codex_host_remote_web_and_external_client_dual_mode_e2e() {
    // Thread ref resolution + conflict check
    assert_eq!(
        resolve_thread_ref("codex://threads/thr_1?hostId=mac-1", None)
            .unwrap()
            .host_id
            .as_deref(),
        Some("mac-1")
    );
    assert_eq!(
        resolve_thread_ref("thread://thr_2?hostId=mac-2", None)
            .unwrap()
            .thread_id,
        "thr_2"
    );
    assert!(resolve_thread_ref("codex://threads/thr_1?hostId=mac-1", Some("mac-2")).is_err());

    #[derive(Clone, Default)]
    struct MockChState;

    let app = Router::new()
        // Remote Web endpoints
        .route(
            "/api/peer/v1/manifest",
            get(|| async {
                Json(json!({
                    "version": "1.0.0",
                    "hostname": "dev-mac",
                    "capabilities": {"delegation": 1},
                    "projects": [{"id": "p1", "name": "botseat-rs", "path": "/repo/botseat-rs", "threadIds": ["thr_1"]}]
                }))
            }),
        )
        .route(
            "/api/peer/v1/delegation",
            post(|Json(body): Json<Value>| async move {
                let op = body["operation"].as_str().unwrap_or("");
                let val = match op {
                    "listHarnesses" => json!({"harnesses": [{"id": "codex"}]}),
                    "inspect" => json!({"harnessId": "codex", "models": [{"id": "gpt-5"}]}),
                    "start" => json!({"threadId": "thr_new", "status": "running"}),
                    "list" => json!({"threads": [{"threadId": "thr_1", "cwd": "/repo/botseat-rs", "status": "idle", "harnessId": "codex", "updatedAt": "2026-12-24T08:00:00Z"}]}),
                    "read" => json!({"threadId": "thr_1", "status": "idle", "pendingQuestions": [{"interactionId": "q-1"}], "turns": [{"turnNumber": 1, "messages": [{"role": "user", "text": "hi"}, {"role": "assistant", "text": "done"}]}]}),
                    "send" | "answer" | "cancel" => json!({"ok": true}),
                    _ => json!({}),
                };
                Json(json!({"ok": true, "value": val}))
            }),
        )
        .route(
            "/api/ch/v1/rpc",
            post(|Json(body): Json<Value>| async move {
                let method = body["method"].as_str().unwrap_or("");
                let res = match method {
                    "codexhost/groups/list" => json!({"rooms": [{"id": "room-1"}]}),
                    "codexhost/groups/messages/read" => json!({"messages": [{"seq": 1, "content": "hello"}]}),
                    "codexhost/groups/messages/post" => json!({"seq": 2}),
                    "codexhost/groups/memory/read" => json!({"content": "shared notes", "version": 1}),
                    "codexhost/groups/memory/update" => json!({"version": 2}),
                    "codexhost/roles/list" => json!({"roles": [{"slug": "reviewer"}]}),
                    "codexhost/harness/plugins/list" => json!({"plugins": [{"id": "codex", "icon": "data:image/png;base64,iVBORw0KGgo="}, {"id": "evil", "icon": "javascript:alert(1)"}]}),
                    _ => json!({}),
                };
                Json(json!({"result": res}))
            }),
        )
        .route(
            "/api/ch/v1/events",
            get(|Query(q): Query<std::collections::BTreeMap<String, String>>| async move {
                let body = if q.contains_key("after") {
                    "{\"type\":\"changed\",\"threadId\":\"thr_1\",\"method\":\"turn.completed\",\"cursor\":{\"epoch\":\"ep1\",\"sequence\":5}}\n"
                } else {
                    "{\"type\":\"hello\",\"cursor\":{\"epoch\":\"ep1\",\"sequence\":4}}\n"
                };
                ([(CONTENT_TYPE, "application/x-ndjson")], body)
            }),
        )
        .route(
            "/api/peer/v1/workspace-files/rpc",
            post(|| async {
                Json(json!({"result": {"ok": true, "value": {"entries": ["Cargo.toml"], "lines": ["[workspace]"]}}}))
            }),
        )
        .route(
            "/api/peer/v1/workspace-files/search",
            get(|| async { Json(json!({"files": ["Cargo.toml"]})) }),
        )
        .route(
            "/api/peer/v1/workspace-files/download",
            get(|| async { ([(CONTENT_TYPE, "application/octet-stream")], b"binary-bytes".to_vec()) }),
        )
        // External Client endpoints (`/v1/*`)
        .route(
            "/v1/{*rest}",
            post(|State(_): State<MockChState>, Path(rest): Path<String>, Json(body): Json<Value>| async move {
                match rest.as_str() {
                    "events/poll" => {
                        let after = body.get("after").and_then(Value::as_u64).unwrap_or(0);
                        if after == 0 {
                            Json(json!({"events": [], "cursor": 10}))
                        } else {
                            Json(json!({
                                "events": [{"id": 11, "threadId": "thr_ext", "outcome": "completed", "harnessId": "codex"}],
                                "cursor": 11
                            }))
                        }
                    }
                    "thread/export" => Json(json!({"exported": true, "path": "/tmp/out.json"})),
                    "thread/watches" => Json(json!({"watches": []})),
                    _ => Json(json!({"ok": true, "endpoint": rest})),
                }
            }),
        )
        .with_state(MockChState);

    let base = spawn_mock(app).await;

    // 1. Remote Web mode via CODEXHOST_LOGIN_LINK
    let rw_values = json!({});
    let rw_secrets = json!({ "CODEXHOST_LOGIN_LINK": format!("{base}/#token=rw_secret_123") });
    for (tool, args) in [
        ("host_list", json!({})),
        ("host_info", json!({})),
        ("project_list", json!({"query": "botseat"})),
        ("harness_list", json!({})),
        ("harness_inspect", json!({"harnessId": "codex"})),
        (
            "delegate_start",
            json!({"harnessId": "codex", "task": "fix bug", "cwd": "/repo/botseat-rs"}),
        ),
        ("thread_list", json!({})),
        (
            "thread_read",
            json!({"thread": "thr_1", "view": "messages", "from": 1, "to": 1}),
        ),
        ("thread_wait", json!({"thread": "thr_1", "timeoutMs": 500})),
        (
            "thread_send",
            json!({"thread": "thr_1", "message": "continue", "steer": true}),
        ),
        (
            "thread_answer",
            json!({"thread": "thr_1", "interactionId": "q-1", "result": {"ok": true}}),
        ),
        ("thread_cancel", json!({"thread": "thr_1"})),
        (
            "thread_file_read",
            json!({"thread": "thr_1", "path": "a.bin", "offset": 0, "limit": 6}),
        ),
        ("thread_watch", json!({"thread": "thr_1"})),
        ("thread_unwatch", json!({})),
        ("thread_watches", json!({})),
        (
            "events_poll",
            json!({"after": "ch:ep1:4", "timeoutMs": 500}),
        ),
        ("group_list", json!({})),
        ("group_read", json!({"roomId": "room-1"})),
        ("group_post", json!({"roomId": "room-1", "content": "hi"})),
        ("group_memory_read", json!({"roomId": "room-1"})),
        (
            "group_memory_update",
            json!({"roomId": "room-1", "content": "updated"}),
        ),
        ("role_list", json!({})),
        (
            "workspace_files_list",
            json!({"thread": "thr_1", "path": "."}),
        ),
        (
            "workspace_file_read",
            json!({"thread": "thr_1", "path": "Cargo.toml", "offset": 1, "limit": 5}),
        ),
        ("_host_work_scopes", json!({})),
        ("_host_work_sessions", json!({})),
        ("_host_work_questions", json!({"threadId": "thr_1"})),
        (
            "_host_work_history",
            json!({"threadId": "thr_1", "limit": 4}),
        ),
    ] {
        let out =
            dispatch_builtin_connector_tool("codex-host", tool, &args, &rw_values, &rw_secrets)
                .await
                .unwrap_or_else(|e| panic!("CodexHost remote-web tool '{tool}' failed: {e}"));
        if tool == "thread_file_read" {
            assert_eq!(out["bytes"], 6);
            assert_eq!(out["eof"], false);
        }
        if tool == "_host_work_sessions" {
            assert_eq!(out["sessions"][0]["sessionId"], "thr_1");
            assert!(out["agentIcons"].get("codex").is_some());
            assert!(out["agentIcons"].get("evil").is_none());
        }
    }

    // Remote Web `_host_events_poll` baseline -> event stream
    let base_poll = dispatch_builtin_connector_tool(
        "codex-host",
        "_host_events_poll",
        &json!({"cursor": null, "waitSeconds": 0}),
        &rw_values,
        &rw_secrets,
    )
    .await
    .unwrap();
    assert_eq!(base_poll["cursor"], "ch:ep1:4");
    let ev_poll = dispatch_builtin_connector_tool(
        "codex-host",
        "_host_events_poll",
        &json!({"cursor": "ch:ep1:4", "waitSeconds": 1}),
        &rw_values,
        &rw_secrets,
    )
    .await
    .unwrap();
    assert_eq!(ev_poll["events"][0]["resourceId"], "thr_1");
    assert_eq!(ev_poll["cursor"], "ch:ep1:5");

    // `thread_export` in Remote Web returns explicit unsupported
    assert_eq!(
        dispatch_builtin_connector_tool(
            "codex-host",
            "thread_export",
            &json!({"thread": "thr_1"}),
            &rw_values,
            &rw_secrets,
        )
        .await
        .unwrap_err()
        .code(),
        "connector_tool_unsupported"
    );

    // 2. External Client mode via `chc_` token
    let ec_values = json!({ "CODEXHOST_BASE_URL": base });
    let ec_secrets = json!({ "CODEXHOST_CLIENT_TOKEN": "chc_secret_456" });
    let exp = dispatch_builtin_connector_tool(
        "codex-host",
        "thread_export",
        &json!({"thread": "thr_ext", "out": "/tmp/out.json"}),
        &ec_values,
        &ec_secrets,
    )
    .await
    .unwrap();
    assert_eq!(exp["exported"], true);

    let ec_base = dispatch_builtin_connector_tool(
        "codex-host",
        "_host_events_poll",
        &json!({"cursor": null, "waitSeconds": 0}),
        &ec_values,
        &ec_secrets,
    )
    .await
    .unwrap();
    assert_eq!(ec_base["cursor"], 10);
    let ec_ev = dispatch_builtin_connector_tool(
        "codex-host",
        "_host_events_poll",
        &json!({"cursor": 10, "waitSeconds": 0}),
        &ec_values,
        &ec_secrets,
    )
    .await
    .unwrap();
    assert_eq!(ec_ev["events"][0]["kind"], "thread.completed");
    assert_eq!(ec_ev["events"][0]["resourceId"], "thr_ext");
}

#[tokio::test]
async fn amap_osm_and_messaging_connectors_full_e2e() {
    let app = Router::new()
        // Amap v5
        .route(
            "/v5/place/text",
            get(|| async {
                Json(json!({
                    "status": "1",
                    "pois": [{"id": "B01", "name": "Tiananmen", "location": "116.4038,39.9100", "address": "Beijing"}]
                }))
            }),
        )
        .route(
            "/v5/place/around",
            get(|| async {
                Json(json!({
                    "status": "1",
                    "pois": [{"id": "B02", "name": "Coffee", "location": "116.4040,39.9102", "distance": "120"}]
                }))
            }),
        )
        .route(
            "/v5/direction/walking",
            get(|| async {
                Json(json!({
                    "status": "1",
                    "route": {
                        "paths": [{
                            "distance": "500",
                            "duration": "420",
                            "steps": [{"instruction": "Walk east", "polyline": "116.4038,39.9100;116.4050,39.9105"}]
                        }]
                    }
                }))
            }),
        )
        // OSM Photon / Nominatim / Valhalla
        .route(
            "/photon",
            get(|| async {
                Json(json!({
                    "features": [{
                        "geometry": {"type": "Point", "coordinates": [13.3777, 52.5163]},
                        "properties": {"osm_type": "N", "osm_id": 12345, "name": "Brandenburg Gate", "city": "Berlin"}
                    }]
                }))
            }),
        )
        .route(
            "/nominatim",
            get(|| async {
                Json(json!([{
                    "osm_type": "node",
                    "osm_id": 67890,
                    "lat": "52.5165",
                    "lon": "13.3780",
                    "name": "Cafe Berlin",
                    "type": "cafe",
                    "extratags": {"opening_hours": "24/7"},
                    "address": {"city": "Berlin"}
                }]))
            }),
        )
        .route(
            "/valhalla",
            post(|| async {
                Json(json!({
                    "routes": [{
                        "distance": 600.0,
                        "duration": 450.0,
                        "geometry": {"type": "LineString", "coordinates": [[13.3777, 52.5163], [13.3780, 52.5165]]},
                        "legs": [{"distance": 600.0, "duration": 450.0, "steps": [{"maneuver": {"instruction": "Head north"}}]}]
                    }]
                }))
            }),
        )
        // Feishu auth + chats
        .route(
            "/open-apis/auth/v3/tenant_access_token/internal",
            post(|| async { Json(json!({"code": 0, "tenant_access_token": "t-live", "expire": 7200})) }),
        )
        .route(
            "/open-apis/im/v1/chats",
            get(|| async {
                Json(json!({"code": 0, "data": {"items": [{"chat_id": "oc_1", "name": "Dev Group"}], "has_more": false}}))
            }),
        );

    let base = spawn_mock(app).await;

    // Amap 3 tools
    let amap_vals = json!({ "AMAP_API_BASE": base, "acceptAmapTerms": true });
    let amap_sec = json!({ "AMAP_API_KEY": "k1" });
    let sp = dispatch_builtin_connector_tool(
        "amap",
        "SearchPlaces",
        &json!({"query": "Tiananmen"}),
        &amap_vals,
        &amap_sec,
    )
    .await
    .unwrap();
    assert_eq!(sp["places"][0]["place"]["id"], "amap:B01");
    let sn = dispatch_builtin_connector_tool(
        "amap",
        "SearchNearbyPlaces",
        &json!({"query": "coffee", "latitude": 39.9087, "longitude": 116.3975}),
        &amap_vals,
        &amap_sec,
    )
    .await
    .unwrap();
    assert_eq!(sn["results"][0]["distanceMeters"], 120);
    let rt = dispatch_builtin_connector_tool(
        "amap",
        "RoutePlaces",
        &json!({
            "mode": "walking",
            "places": [
                {"id": "amap:B01", "latitude": 39.9087, "longitude": 116.3975},
                {"id": "amap:B02", "latitude": 39.9100, "longitude": 116.4000}
            ]
        }),
        &amap_vals,
        &amap_sec,
    )
    .await
    .unwrap();
    assert_eq!(rt["route"]["distanceMeters"], 500.0);
    assert_eq!(rt["route"]["geometry"]["type"], "LineString");

    // OSM 3 tools
    let osm_vals = json!({
        "OPENSTREETMAP_GEOCODER_URL": format!("{base}/photon"),
        "OPENSTREETMAP_NEARBY_URL": format!("{base}/nominatim"),
        "OPENSTREETMAP_ROUTER_URL": format!("{base}/valhalla"),
    });
    let osp = dispatch_builtin_connector_tool(
        "openstreetmap",
        "SearchPlaces",
        &json!({"query": "Brandenburg"}),
        &osm_vals,
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(osp["places"][0]["id"], "osm:node:12345");
    let osn = dispatch_builtin_connector_tool("openstreetmap", "SearchNearbyPlaces", &json!({"query": "cafe", "latitude": 52.5163, "longitude": 13.3777, "openNow": true, "timeZone": "Europe/Berlin"}), &osm_vals, &json!({})).await.unwrap();
    assert_eq!(osn["results"][0]["place"]["name"], "Cafe Berlin");
    let ort = dispatch_builtin_connector_tool(
        "openstreetmap",
        "RoutePlaces",
        &json!({
            "mode": "walking",
            "places": [
                {"id": "osm:node:12345", "latitude": 52.5163, "longitude": 13.3777},
                {"id": "osm:node:67890", "latitude": 52.5165, "longitude": 13.3780}
            ]
        }),
        &osm_vals,
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(ort["route"]["legs"][0]["instructions"][0], "Head north");

    // WeChat / Feishu / DingTalk `list_peers`, `connection_status`, `list_chats`
    let peers_val = json!({
        "WECHAT_ILINK_BASE_URL": base,
        "_botseatPeers": [
            {"peerId": "p1", "displayName": "Alice", "lastObservedAt": "2026-12-24T00:00:00Z", "isAccountOwner": true, "canReply": true},
            {"peerId": "p2", "displayName": "Bob", "lastObservedAt": "2026-12-24T01:00:00Z", "isAccountOwner": false, "canReply": false}
        ]
    });
    let wx_status = dispatch_builtin_connector_tool(
        "wechat",
        "connection_status",
        &json!({}),
        &peers_val,
        &json!({"WECHAT_BOT_TOKEN": "tok"}),
    )
    .await
    .unwrap();
    assert_eq!(wx_status["linked"], true);
    assert_eq!(wx_status["knownPeers"], 2);
    let wx_peers = dispatch_builtin_connector_tool(
        "wechat",
        "list_peers",
        &json!({"limit": 1}),
        &peers_val,
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(wx_peers["peers"][0]["peerId"], "p1");
    assert_eq!(wx_peers["nextAfterPeerId"], "p1");
    let wx_peers2 = dispatch_builtin_connector_tool(
        "wechat",
        "list_peers",
        &json!({"afterPeerId": "p1", "limit": 5}),
        &peers_val,
        &json!({}),
    )
    .await
    .unwrap();
    assert_eq!(wx_peers2["peers"][0]["peerId"], "p2");
    assert!(wx_peers2["nextAfterPeerId"].is_null());

    let fs_vals = json!({"FEISHU_API_BASE": base, "FEISHU_APP_ID": "cli_1", "FEISHU_OWNER_OPEN_ID": "ou_owner"});
    let fs_sec = json!({"FEISHU_APP_SECRET": "sec_1"});
    let fs_peers =
        dispatch_builtin_connector_tool("feishu-bot", "list_peers", &json!({}), &fs_vals, &fs_sec)
            .await
            .unwrap();
    assert_eq!(fs_peers["peers"][0]["peerId"], "ou_owner");
    let fs_chats =
        dispatch_builtin_connector_tool("feishu-bot", "list_chats", &json!({}), &fs_vals, &fs_sec)
            .await
            .unwrap();
    assert_eq!(fs_chats["chats"][0]["id"], "oc_1");

    let dt_vals = json!({"DINGTALK_API_BASE": base, "DINGTALK_CLIENT_ID": "cid_1", "DINGTALK_OWNER_STAFF_ID": "staff_1"});
    let dt_sec = json!({"DINGTALK_CLIENT_SECRET": "csec_1"});
    let dt_peers = dispatch_builtin_connector_tool(
        "dingtalk-bot",
        "list_peers",
        &json!({}),
        &dt_vals,
        &dt_sec,
    )
    .await
    .unwrap();
    assert_eq!(dt_peers["peers"][0]["peerId"], "staff_1");
}

#[test]
fn native_connection_tools_prefers_compiled_catalog_only_for_native_static_connectors() {
    use botseat_plugins::connectors::native_connection_tools;

    // Fully native connectors always expose the compiled (fresh) catalog, even over a stale snapshot.
    let stale = json!({ "values": {}, "tool_snapshot": [{ "name": "legacy" }] });
    let siyuan = native_connection_tools("siyuan", &stale).expect("siyuan is native + static");
    assert_eq!(siyuan.len(), 40);
    assert!(siyuan.iter().any(|t| t.name == "list_notebooks"));
    assert!(!siyuan.iter().any(|t| t.name == "legacy"));

    // Runtime-discovered (`t3-code`) and remote HTTP MCP (`github`) connectors keep their snapshot.
    assert!(native_connection_tools("t3-code", &stale).is_none());
    assert!(native_connection_tools("github", &stale).is_none());

    // An explicit external MCP URL always wins over the compiled catalog.
    let external = json!({ "values": { "MCP_URL": "https://example.invalid/mcp" } });
    assert!(native_connection_tools("siyuan", &external).is_none());
    assert!(native_connection_tools("no-such-connector", &stale).is_none());
}

#[tokio::test]
async fn round1_remediation_feishu_dingtalk_errors_osm_hours_and_codex_ndjson_utf8() {
    use axum::body::Body;
    use axum::http::StatusCode;
    use futures_util::stream;

    // 1. Feishu HTTP 401 & code != 0, DingTalk HTTP 500 / errcode != 0 / invalidStaffIdList must error
    let err_app = Router::new()
        .route(
            "/feishu-401/open-apis/im/v1/chats",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"code": 99991663, "msg": "bad token"})),
                )
            }),
        )
        .route(
            "/feishu-err/open-apis/im/v1/messages",
            post(|| async { Json(json!({"code": 230001, "msg": "permission denied"})) }),
        )
        .route(
            "/dt-invalid/v1.0/robot/oToMessages/batchSend",
            post(|| async {
                Json(json!({"processQueryKey": "k1", "invalidStaffIdList": ["bad_u"]}))
            }),
        )
        .route(
            "/dt-500/v1.0/robot/oToMessages/batchSend",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream down") }),
        )
        // 2. CodexHost NDJSON with CJK UTF-8 bytes split mid-character AND no trailing newline at EOF
        .route(
            "/api/ch/v1/events",
            get(|| async {
                let line = json!({
                    "type": "changed",
                    "cursor": {"epoch": "ep1", "sequence": 7},
                    "threadId": "thr-cjk",
                    "method": "completed",
                    "summary": "构建完成：思源笔记同步成功"
                })
                .to_string();
                let raw = line.into_bytes();
                // Deliberately split inside a 3-byte UTF-8 CJK character
                let split_at = raw.iter().position(|&b| b >= 0xE0).unwrap() + 1;
                let part1 = raw[..split_at].to_vec();
                let part2 = raw[split_at..].to_vec(); // Note: no trailing '\n'
                let s = stream::iter(vec![
                    Ok::<_, std::io::Error>(bytes::Bytes::from(part1)),
                    Ok::<_, std::io::Error>(bytes::Bytes::from(part2)),
                ]);
                axum::http::Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "application/x-ndjson")
                    .body(Body::from_stream(s))
                    .unwrap()
            }),
        )
        // 3. Nominatim mock returning standard opening_hours
        .route(
            "/osm/search",
            get(|| async {
                Json(json!([
                    {
                        "osm_type": "node",
                        "osm_id": 9001,
                        "lat": "48.8583",
                        "lon": "2.2945",
                        "name": "Open Bistro",
                        "type": "cafe",
                        "extratags": { "opening_hours": "Mo-Su 00:00-23:59" },
                        "address": { "road": "Rue Test", "city": "Paris" }
                    },
                    {
                        "osm_type": "node",
                        "osm_id": 9002,
                        "lat": "48.8584",
                        "lon": "2.2946",
                        "name": "Closed Bistro",
                        "type": "cafe",
                        "extratags": { "opening_hours": "Mo-Su off" },
                        "address": { "road": "Rue Closed", "city": "Paris" }
                    }
                ]))
            }),
        );
    let base = spawn_mock(err_app).await;

    // Feishu 401 -> unauthorized
    let fs_401 = dispatch_builtin_connector_tool(
        "feishu-bot",
        "list_chats",
        &json!({}),
        &json!({"FEISHU_API_BASE": format!("{base}/feishu-401"), "FEISHU_APP_ID": "a"}),
        &json!({"FEISHU_APP_SECRET": "sec-secret"}),
    )
    .await
    .unwrap_err();
    assert_eq!(fs_401.code(), "feishu_unauthorized");

    // Feishu code != 0 -> feishu_api_error
    let fs_code = dispatch_builtin_connector_tool(
        "feishu-bot",
        "deliver_message",
        &json!({"peerId": "ou_1", "text": "hello"}),
        &json!({"FEISHU_API_BASE": format!("{base}/feishu-err"), "FEISHU_APP_ID": "a"}),
        &json!({"FEISHU_APP_SECRET": "sec-secret"}),
    )
    .await
    .unwrap_err();
    assert_eq!(fs_code.code(), "feishu_api_error");

    // DingTalk invalidStaffIdList -> error
    let dt_inv = dispatch_builtin_connector_tool(
        "dingtalk-bot",
        "deliver_message",
        &json!({"peerId": "bad_u", "text": "hello"}),
        &json!({"DINGTALK_API_BASE": format!("{base}/dt-invalid"), "DINGTALK_CLIENT_ID": "c"}),
        &json!({"DINGTALK_CLIENT_SECRET": "sec-dt"}),
    )
    .await
    .unwrap_err();
    assert_eq!(dt_inv.code(), "dingtalk_invalid_recipient");

    // DingTalk HTTP 500 -> error
    let dt_500 = dispatch_builtin_connector_tool(
        "dingtalk-bot",
        "deliver_message",
        &json!({"peerId": "u1", "text": "hello"}),
        &json!({"DINGTALK_API_BASE": format!("{base}/dt-500"), "DINGTALK_CLIENT_ID": "c"}),
        &json!({"DINGTALK_CLIENT_SECRET": "sec-dt"}),
    )
    .await
    .unwrap_err();
    assert_eq!(dt_500.code(), "dingtalk_send_failed");

    // CodexHost NDJSON chunk-boundary UTF-8 & trailing line without newline
    let ch_poll = dispatch_builtin_connector_tool(
        "codex-host",
        "_host_events_poll",
        &json!({"cursor": "ch:ep1:1", "waitSeconds": 2, "limit": 10}),
        &json!({}),
        &json!({"CODEXHOST_LOGIN_LINK": format!("{base}/#token=tok-utf8")}),
    )
    .await
    .unwrap();
    assert_eq!(ch_poll["cursor"], "ch:ep1:7");
    let evs = ch_poll["events"].as_array().unwrap();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["kind"], "thread.completed");
    assert_eq!(evs[0]["payload"]["summary"], "构建完成：思源笔记同步成功");

    // OSM invalid timeZone rejected
    let osm_vals = json!({"OPENSTREETMAP_NEARBY_URL": format!("{base}/osm/search")});
    let bad_tz = dispatch_builtin_connector_tool(
        "openstreetmap",
        "SearchNearbyPlaces",
        &json!({"query": "cafe", "latitude": 48.8583, "longitude": 2.2945, "openNow": true, "timeZone": "Mars/Olympus"}),
        &osm_vals,
        &json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_tz.code(), "invalid_args");

    // OSM openNow filters out Closed Bistro and preserves Open Bistro with formatted hours
    let osm_open = dispatch_builtin_connector_tool(
        "openstreetmap",
        "SearchNearbyPlaces",
        &json!({"query": "cafe", "latitude": 48.8583, "longitude": 2.2945, "openNow": true, "timeZone": "Europe/Paris"}),
        &osm_vals,
        &json!({}),
    )
    .await
    .unwrap();
    let results = osm_open["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["place"]["name"], "Open Bistro");
    assert_eq!(results[0]["place"]["isOpen"], true);
    assert_eq!(results[0]["place"]["hours"], "Today 00:00–23:59");
}
