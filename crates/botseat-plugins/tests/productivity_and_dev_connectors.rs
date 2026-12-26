//! Stage 5.2 tests: Built-in catalog validation (all 27 manifests) + Mock HTTP E2E for
//! NAS/WebDAV, SiYuan Note (read-only SQL guard), HomeAssistant, CodexHost (18+5 host tools),
//! Amap (terms + GCJ-02/WGS-84) & OSM.

use axum::routing::{any, get, post};
use axum::{Json, Router};
use botseat_plugins::connectors::{
    ALL_BUILTIN_PLUGIN_KEYS, AmapClient, CodexHostClient, HomeAssistantClient, OsmClient,
    SiYuanClient, WebDavClient, find_builtin_manifest, gcj02_to_wgs84, validate_builtin_catalog,
    validate_siyuan_readonly_sql, wgs84_to_gcj02,
};
use botseat_plugins::host_gate::{DiscoveredMcpTool, filter_bot_visible_tools};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_mock_server(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[test]
fn every_builtin_plugin_is_authored_by_botseat() {
    let catalog = botseat_plugins::connectors::builtin_plugin_catalog();
    assert!(!catalog.is_empty());
    for manifest in catalog {
        assert_eq!(
            manifest.author.as_deref(),
            Some("BotSeat"),
            "built-in plugin '{}' must declare author BotSeat",
            manifest.key
        );
    }
}

#[test]
fn builtin_catalog_validates_all_14_core_families_plus_t3_code() {
    let count = validate_builtin_catalog().expect("entire built-in catalog must pass validation");
    assert_eq!(count, ALL_BUILTIN_PLUGIN_KEYS.len());
    assert!(count >= 44);

    // Verify Signal exposes 6 Bot-visible tools and hides all 6 host-only tools (`Spec 010.7`)
    let sig = find_builtin_manifest("signal").expect("signal manifest must exist");
    let sig_conn = &sig.connections[0];
    assert!(sig_conn.persistent_state);
    assert!(sig_conn.events.as_ref().is_some_and(|e| e.long_poll));
    assert!(sig_conn.device_link.is_some());
    assert_eq!(sig.runtime_assets.len(), 3);
    let sig_discovered: Vec<DiscoveredMcpTool> = sig_conn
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
    let sig_visible = filter_bot_visible_tools(Some(sig_conn), &sig_discovered);
    assert_eq!(sig_visible.len(), 6);
    for host_tool in [
        "signal_status",
        "start_link",
        "finish_link",
        "cancel_link",
        "remove_account",
        "signal_poll_events",
    ] {
        assert!(sig_visible.iter().all(|t| t.name != host_tool));
    }

    // Verify WhatsApp exposes 19 Bot-visible tools (18 core + read_result) and hides all 6 host-only tools
    let wa = find_builtin_manifest("whatsapp").expect("whatsapp manifest must exist");
    let wa_conn = &wa.connections[0];
    assert!(wa_conn.persistent_state);
    assert!(wa_conn.events.as_ref().is_some_and(|e| e.long_poll));
    assert!(wa_conn.device_link.is_some());
    let wa_discovered: Vec<DiscoveredMcpTool> = wa_conn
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
    let wa_visible = filter_bot_visible_tools(Some(wa_conn), &wa_discovered);
    assert_eq!(wa_visible.len(), 19);
    for host_tool in [
        "whatsapp_start_link",
        "whatsapp_finish_link",
        "whatsapp_link_status",
        "whatsapp_cancel_link",
        "whatsapp_remove_account",
        "whatsapp_poll_events",
    ] {
        assert!(wa_visible.iter().all(|t| t.name != host_tool));
    }

    // Verify CodexHost exposes exactly 26 Bot-visible tools and hides all 5 `_host_*` tools
    let codex = find_builtin_manifest("codex-host").unwrap();
    let conn = &codex.connections[0];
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
    assert_eq!(visible.len(), 26);
    assert!(visible.iter().all(|t| !t.name.starts_with("_host_")));

    // Verify SiYuan read-only SQL strictly rejects writes and multi-statements
    assert!(validate_siyuan_readonly_sql("SELECT * FROM blocks LIMIT 10").is_ok());
    assert!(
        validate_siyuan_readonly_sql("WITH cte AS (SELECT id FROM blocks) SELECT * FROM cte")
            .is_ok()
    );
    for bad_sql in [
        "INSERT INTO blocks VALUES (1)",
        "UPDATE blocks SET content = 'x'",
        "DELETE FROM blocks",
        "DROP TABLE blocks",
        "SELECT 1; DROP TABLE blocks",
        "PRAGMA table_info(blocks)",
    ] {
        assert_eq!(
            validate_siyuan_readonly_sql(bad_sql).unwrap_err().code(),
            "siyuan_sql_forbidden",
            "SQL '{bad_sql}' should be rejected"
        );
    }

    // Verify GCJ-02 <-> WGS-84 coordinate conversion accuracy in China (Beijing)
    let (w_lat, w_lng) = (39.9087, 116.3975);
    let (g_lat, g_lng) = wgs84_to_gcj02(w_lat, w_lng);
    assert!((g_lat - w_lat).abs() > 0.0005);
    let (back_lat, back_lng) = gcj02_to_wgs84(g_lat, g_lng);
    assert!((back_lat - w_lat).abs() < 0.0001);
    assert!((back_lng - w_lng).abs() < 0.0001);
}

#[tokio::test]
async fn webdav_siyuan_ha_codexhost_amap_and_osm_mock_e2e() {
    let app = Router::new()
        .route(
            "/dav/docs/hello.txt",
            any(|| async { "webdav-file-content" }),
        )
        .route(
            "/api/notebook/lsNotebooks",
            post(|| async { Json(json!({"code": 0, "data": {"notebooks": [{"id": "nb1"}]}})) }),
        )
        .route(
            "/api/query/sql",
            post(|Json(b): Json<Value>| async move {
                Json(json!({"code": 0, "stmt": b["stmt"], "data": []}))
            }),
        )
        .route(
            "/api/states",
            get(|| async { Json(json!([{"entity_id": "light.desk", "state": "on"}])) }),
        )
        .route(
            "/api/services/light/turn_on",
            post(|| async { Json(json!([{"entity_id": "light.desk", "state": "on"}])) }),
        )
        .route(
            "/api/v1/work/sessions",
            get(|| async {
                Json(json!({
                    "sessions": [{"externalId": "s1", "rawStatus": "running"}],
                    "agentIcons": {
                        "codex": "data:image/png;base64,iVBORw0KGgo=",
                        "evil": "javascript:alert(1)"
                    }
                }))
            }),
        )
        .route(
            "/v3/place/text",
            get(|| async {
                Json(json!({
                    "status": "1",
                    "pois": [{"name": "Tiananmen", "location": "116.4038,39.9100"}]
                }))
            }),
        )
        .route(
            "/search",
            get(|| async { Json(json!([{"display_name": "Berlin, Germany"}])) }),
        );
    let base = spawn_mock_server(app).await;

    // WebDAV/NAS (public HTTP rejected; LAN HTTP accepted; traversal rejected)
    assert!(WebDavClient::new("http://public-nas.example.com/dav", "u", "p").is_err());
    let dav = WebDavClient::new(&format!("{base}/dav"), "user", "secret-pass").unwrap();
    assert_eq!(
        dav.get_file("../etc/passwd").await.unwrap_err().code(),
        "storage_path_invalid"
    );
    assert_eq!(
        dav.get_file("docs/hello.txt").await.unwrap(),
        b"webdav-file-content"
    );

    // SiYuan Note
    let sy = SiYuanClient::new(&base, "sy-secret-tok").unwrap();
    assert_eq!(
        sy.list_notebooks().await.unwrap()["data"]["notebooks"][0]["id"],
        "nb1"
    );
    assert!(sy.query_sql("SELECT id FROM blocks").await.is_ok());
    assert!(sy.query_sql("DELETE FROM blocks").await.is_err());

    // HomeAssistant + guardrail
    let ha = HomeAssistantClient::new(&base, "ha-long-token").unwrap();
    assert_eq!(
        ha.list_states().await.unwrap()[0]["entity_id"],
        "light.desk"
    );
    assert!(ha.call_service("light", "turn_on", json!({})).await.is_ok());
    assert_eq!(
        ha.call_service("homeassistant", "stop", json!({}))
            .await
            .unwrap_err()
            .code(),
        "ha_guardrail_blocked"
    );

    // CodexHost dynamic agentIcons sanitization
    let ch = CodexHostClient::new(&base, "ch-token").unwrap();
    let sessions = ch.list_work_sessions().await.unwrap();
    assert!(sessions["agentIcons"].get("codex").is_some());
    assert!(sessions["agentIcons"].get("evil").is_none());

    // Amap terms gate + GCJ-02->WGS-84 conversion
    assert_eq!(
        AmapClient::new(&base, "amap-key", false)
            .unwrap_err()
            .code(),
        "amap_terms_not_accepted"
    );
    let amap = AmapClient::new(&base, "amap-key", true).unwrap();
    let res = amap.search_places("Tiananmen").await.unwrap();
    assert!(res["pois"][0].get("wgs84Location").is_some());

    // OSM zero-key search
    let osm = OsmClient::new(&base).unwrap();
    let osm_res = osm.search_places("Berlin").await.unwrap();
    assert_eq!(osm_res[0]["display_name"], "Berlin, Germany");
}
