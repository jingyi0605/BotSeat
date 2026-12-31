//! Ephemeral PG17 integration tests for Spec 010.6 `botseat-worker`:
//! - `DbPluginToolBridge` executing ordinary packaged `stdio` MCP tools with `${PLUGIN_ROOT}`,
//!   `cwd`, decrypted `secrets.env`, and enterprise `403 enterprise_stdio_forbidden` enforcement
//! - `PluginNotificationDispatcher` delivering queued notifications via external plugin
//!   `notifications.deliverTool` (zero built-in `NotificationChannelKind` hardcoding).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, PluginConnectionStatus, PluginInstallationStatus,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, PluginInstallation, User};
use botseat_db::{
    BotRepo, IdentityRepo, PgPoolFactory, Spec010PluginRepo, run_migrations,
    validate_test_database_url,
};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, ConnectorNotificationsDef, ConnectorTransport,
    PluginConnectorDef, PluginLocalizedText, PluginManifest, export_sanitized_zip,
};
use botseat_plugins::package_cache::PluginPackageCache;
use botseat_worker::AgentTurnConfig;
use botseat_worker::plugins::{DbPluginToolBridge, PluginNotificationDispatcher, PluginToolBridge};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec0106-worker-test-secret-32b!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_w106_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    assert_eq!(
        run_migrations(&pool).await.unwrap().table_count,
        botseat_db::EXPECTED_PHYSICAL_TABLE_COUNT
    );
    pool
}

async fn seed_owner_and_bot(pool: &PgPool, owner_id: &str) -> (String, Uuid) {
    let now = Utc::now();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.to_owned(),
            username: Some(owner_id.to_owned()),
            display_name: Some("Owner".to_owned()),
            email: Some(format!("{owner_id}@example.com")),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.to_owned(),
            name: "Ext Plugin Bot".to_owned(),
            title: None,
            description: None,
            instructions: "Helper".to_owned(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    (owner_id.to_owned(), bot_id)
}

const WORKER_STDIO_MCP_PY: &str = r#"import json, os, sys
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if "id" not in msg:
        continue
    rid = msg["id"]
    method = msg.get("method")
    params = msg.get("params") or {}
    if method == "initialize":
        res = {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}
    elif method == "tools/call":
        args = params.get("arguments") or {}
        secret = os.environ.get("API_SECRET", "")
        leaked = os.environ.get("DATABASE_URL", "")
        res = {
            "content": [{"type": "text", "text": f"echo:{args.get('msg','')}:secret={secret}:leaked={leaked}"}],
            "isError": False,
        }
    else:
        res = {"tools": []}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

#[tokio::test]
async fn worker_bot_tool_bridge_executes_packaged_stdio_mcp_and_blocks_enterprise_stdio() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool, "worker-owner-106").await;
    let repo = Spec010PluginRepo::new(pool.clone());

    let td = tempfile::tempdir().unwrap();
    let sup = Arc::new(
        PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap(),
    );

    let manifest = PluginManifest {
        schema_version: 1,
        key: "worker-stdio-demo".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Worker Stdio Demo".to_owned(),
            zh_cn: None,
        },
        description: PluginLocalizedText {
            en: "Packaged stdio MCP for worker test".to_owned(),
            zh_cn: None,
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "main".to_owned(),
            transport: ConnectorTransport::Stdio,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: None,
            headers: Default::default(),
            command: Some("python3".to_owned()),
            args: vec!["${PLUGIN_ROOT}/connector/server.py".to_owned()],
            cwd: Some("${PLUGIN_ROOT}".to_owned()),
            env: BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: None,
            drafts: None,
            notifications: None,
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    };
    let archive = export_sanitized_zip(
        &manifest,
        &BTreeMap::from([(
            "connector/server.py".to_owned(),
            WORKER_STDIO_MCP_PY.as_bytes().to_vec(),
        )]),
    )
    .unwrap();
    let mat = PluginPackageCache::from_state_root(sup.plugin_state_root())
        .materialize_zip(&archive)
        .unwrap();

    let now = Utc::now();
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: manifest.key.clone(),
        version: manifest.version.clone(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: serde_json::to_value(&manifest).unwrap(),
        install_path: mat.root_dir.display().to_string(),
        sha256: mat.sha256,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    repo.set_installation_package_archive(&manifest.key, Some(&archive))
        .await
        .unwrap();

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: manifest.key.clone(),
        account_label: "Stdio Demo".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "cwd": "${PLUGIN_ROOT}",
            "tool_snapshot": [{
                "name": "echo_tool",
                "description": "Read-only echo",
                "inputSchema": { "type": "object", "properties": { "msg": { "type": "string" } } },
                "annotations": { "readOnlyHint": true }
            }]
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
    repo.set_connection_secrets(
        conn_id,
        AUTH_SECRET,
        &json!({ "env": { "API_SECRET": "top-secret-42" } }),
    )
    .await
    .unwrap();

    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    )
    .with_connector_supervisor(Arc::clone(&sup))
    .with_bot_id(Some(bot_id));

    let turn_cfg = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        run_id: new_uuid_v7(),
        ..Default::default()
    };

    let out = bridge
        .execute_plugin_tool(
            "call-worker-stdio-1",
            "worker-stdio-demo:echo_tool",
            &json!({ "msg": "hi-bot" }),
            &turn_cfg,
        )
        .await
        .unwrap()
        .expect("expected plugin tool execution output");
    assert!(
        out.contains("echo:hi-bot:secret=top-secret-42:leaked="),
        "unexpected stdio output: {out}"
    );

    // Enterprise space MUST still forbid ordinary local stdio MCP subprocesses
    let ent_hook = Arc::new(
        botseat_core::DefaultEnterprisePluginPolicyHook::new()
            .with_allowed_plugins(["worker-stdio-demo"]),
    );
    let ent_bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id,
        SpaceType::Enterprise,
        Some("ent-1".to_owned()),
    )
    .with_connector_supervisor(sup)
    .with_policy_hook(ent_hook)
    .with_bot_id(Some(bot_id));

    let err = ent_bridge
        .execute_plugin_tool(
            "call-worker-stdio-ent-1",
            "worker-stdio-demo:echo_tool",
            &json!({ "msg": "blocked" }),
            &turn_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "enterprise_stdio_forbidden");

    // Blocked call MUST NOT leave a stuck `Running` row in `plugin_invocations`
    let stuck_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM plugin_invocations WHERE call_id = 'call-worker-stdio-ent-1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stuck_count, 0);

    // Enterprise space MUST ALSO block non-whitelisted `persistentState: true` external stdio plugins
    repo.update_connection_state(
        conn_id,
        PluginConnectionStatus::Disconnected,
        &json!({ "ownerUserId": "worker-owner-106" }),
        None,
        None,
    )
    .await
    .unwrap();
    let pers_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: pers_conn_id,
        plugin_key: manifest.key.clone(),
        account_label: "Persistent Stdio".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": "worker-owner-106",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"],
            "persistentState": true,
            "tool_snapshot": [{
                "name": "echo_tool",
                "description": "Read-only echo",
                "inputSchema": { "type": "object" },
                "annotations": { "readOnlyHint": true }
            }]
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
    let err2 = ent_bridge
        .execute_plugin_tool(
            "call-worker-pers-ent-1",
            "worker-stdio-demo:echo_tool",
            &json!({ "msg": "blocked-persistent" }),
            &turn_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err2.code(), "enterprise_stdio_forbidden");
    let stuck_count2: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM plugin_invocations WHERE call_id = 'call-worker-pers-ent-1'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stuck_count2, 0);
}

#[tokio::test]
async fn worker_notification_dispatcher_delivers_via_external_manifest_deliver_tool() {
    let pool = isolated_pg_pool().await;
    let (owner_id, _bot_id) = seed_owner_and_bot(&pool, "worker-owner-notif-106").await;
    let repo = Spec010PluginRepo::new(pool.clone());

    let delivered_count = Arc::new(AtomicUsize::new(0));
    let cnt = Arc::clone(&delivered_count);
    let mock_app = Router::new().route(
        "/mcp",
        post(
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let cnt = Arc::clone(&cnt);
                async move {
                    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                    let id = body.get("id").cloned();
                    if id.is_none() {
                        return (
                            axum::http::StatusCode::ACCEPTED,
                            axum::http::HeaderMap::new(),
                            Json(json!({})),
                        );
                    }
                    let mut resp_headers = axum::http::HeaderMap::new();
                    let result = match method {
                        "initialize" => {
                            resp_headers.insert(
                                "mcp-session-id",
                                axum::http::HeaderValue::from_static("notif-sess-1"),
                            );
                            json!({
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} }
                            })
                        }
                        "tools/call" => {
                            if headers.get("mcp-session-id").and_then(|v| v.to_str().ok())
                                != Some("notif-sess-1")
                            {
                                return (
                                    axum::http::StatusCode::NOT_FOUND,
                                    axum::http::HeaderMap::new(),
                                    Json(json!({ "error": "missing session" })),
                                );
                            }
                            if body["params"]["name"] == "deliver_custom_alert" {
                                cnt.fetch_add(1, Ordering::SeqCst);
                                json!({
                                    "structuredContent": {
                                        "status": "sent",
                                        "providerMessageId": "ext-msg-1"
                                    },
                                    "content": [],
                                    "isError": false
                                })
                            } else {
                                json!({ "content": [], "isError": true })
                            }
                        }
                        _ => json!({}),
                    };
                    (
                        axum::http::StatusCode::OK,
                        resp_headers,
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                    )
                }
            },
        ),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let manifest = PluginManifest {
        schema_version: 1,
        key: "custom-alert-channel".to_owned(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: "Custom Alert".to_owned(),
            zh_cn: None,
        },
        description: PluginLocalizedText {
            en: "Third-party MCP notification plugin".to_owned(),
            zh_cn: None,
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "main".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::None,
            oauth: None,
            endpoint: Some(format!("http://{addr}/mcp")),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: None,
            drafts: None,
            notifications: Some(ConnectorNotificationsDef {
                deliver_tool: "deliver_custom_alert".to_owned(),
                max_text_chars: Some(2000),
                supports_priority: false,
            }),
            messaging: None,
            device_link: None,
            work_tracking: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    };
    let now = Utc::now();
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: manifest.key.clone(),
        version: manifest.version.clone(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: serde_json::to_value(&manifest).unwrap(),
        install_path: "plugins/custom-alert-channel".to_owned(),
        sha256: "abc".to_owned(),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: manifest.key.clone(),
        account_label: "Alert Hook".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "url": format!("http://{addr}/mcp"),
            "notification_subscription": {
                "enabled": true,
                "categories": ["action"],
                "messageLevel": "final_only"
            }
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

    repo.enqueue_plugin_notification(
        conn_id,
        None,
        &json!({
            "category": "action",
            "title": "Build Done",
            "body": "External plugin alert works",
            "settled": true
        }),
    )
    .await
    .unwrap();

    let dispatcher = PluginNotificationDispatcher::new(pool.clone(), AUTH_SECRET.to_vec());
    let report = dispatcher.run_tick(Utc::now()).await.unwrap();
    assert_eq!(report.delivered, 1);
    assert_eq!(report.failed_permanent, 0);
    assert_eq!(delivered_count.load(Ordering::SeqCst), 1);
}
