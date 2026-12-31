//! Spec 011.2 PG17 worker integration test:
//! Proves `DbPluginToolBridge` in `SpaceType::Enterprise` executes Hub-admitted, SHA-256 verified
//! `enterprise_custom` stdio private packages while continuing to block unverified local stdio
//! plugins with `403 enterprise_stdio_forbidden`.

use std::sync::Arc;

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, PluginConnectionStatus, PluginInstallationStatus,
    SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, PluginInstallation, User};
use botseat_core::sha256_hex;
use botseat_db::{
    BotRepo, IdentityRepo, PgPoolFactory, Spec010PluginRepo, run_migrations,
    validate_test_database_url,
};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_plugins::enterprise_policy::private_package::{
    build_stored_zip_bytes, extract_and_verify_private_zip_bytes,
};
use botseat_worker::agent_loop::AgentTurnConfig;
use botseat_worker::plugins::{DbPluginToolBridge, PluginToolBridge};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec011-2-worker-test-secret-32!";

const WORKER_ENT_MCP_PY: &str = r#"#!/usr/bin/env python3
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
                "serverInfo": {"name": "corp-worker-pkg", "version": "1.0.0"},
                "capabilities": {"tools": {}}
            }
        }
    elif method == "notifications/initialized":
        continue
    elif method == "tools/call":
        args = req.get("params", {}).get("arguments", {})
        msg = args.get("msg", "")
        sec = os.environ.get("CORP_TOKEN", "")
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "content": [{"type": "text", "text": f"worker-ent-ok:{msg}:sec={sec}"}],
                "isError": False
            }
        }
    else:
        resp = {"jsonrpc": "2.0", "id": rid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).expect("validate TEST_DATABASE_URL");
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_w0112_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(parsed.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

#[tokio::test]
async fn worker_enterprise_presence_only_reports_live_owned_leases() {
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use botseat_worker::enterprise::{EnterpriseSyncConfig, report_instance_presence};
    let pool = isolated_pg_pool().await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = EnterpriseSyncConfig {
        hub_url: format!("http://{}", listener.local_addr().unwrap()),
        enterprise_id: "org".into(),
        owner_user_id: Some("owner".into()),
        instance_id: Some("instance".into()),
        hub_instance_token: Some("test".into()),
    };
    let app = Router::new().route(
        "/api/v1/internal/instances/presence",
        post(
            move |headers: HeaderMap, Json(payload): Json<serde_json::Value>| async move {
                tx.send((headers, payload)).await.unwrap();
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let check =
        async |working: bool,
               rx: &mut tokio::sync::mpsc::Receiver<(HeaderMap, serde_json::Value)>| {
            report_instance_presence(&pool, &cfg).await.unwrap();
            let (headers, body) = rx.recv().await.unwrap();
            assert_eq!(headers["x-hub-internal-token"], "test");
            assert_eq!(headers["x-botseat-enterprise-id"], "org");
            assert_eq!(headers["x-botseat-member-id"], "owner");
            assert_eq!(headers["x-botseat-instance-id"], "instance");
            assert_eq!(body, json!({"working":working}));
        };
    sqlx::query("INSERT INTO users(id) VALUES ('owner'),('other')")
        .execute(&pool)
        .await
        .unwrap();
    let bot = Uuid::new_v4();
    sqlx::query("INSERT INTO bots(id,owner_user_id,name,status,onboarding_status,space_type,enterprise_lifecycle,environment_mode)
        VALUES ($1,'owner','Writer','active','ready','enterprise','active','default_shared')")
        .bind(bot).execute(&pool).await.unwrap();
    check(false, &mut rx).await;
    sqlx::query("INSERT INTO bot_run_leases(bot_id,scope,run_id,lease_token,owner_worker_id,expires_at)
        VALUES($1,'foreground',gen_random_uuid(),gen_random_uuid(),'worker',NOW()+interval '1 minute')")
        .bind(bot).execute(&pool).await.unwrap();
    check(true, &mut rx).await;
    sqlx::query("UPDATE bots SET owner_user_id='other' WHERE id=$1")
        .bind(bot)
        .execute(&pool)
        .await
        .unwrap();
    check(false, &mut rx).await;
    sqlx::query("UPDATE bots SET owner_user_id='owner' WHERE id=$1")
        .bind(bot)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE bot_run_leases SET expires_at=NOW() WHERE bot_id=$1")
        .bind(bot)
        .execute(&pool)
        .await
        .unwrap();
    check(false, &mut rx).await;
    server.abort();
}

#[tokio::test]
async fn worker_enterprise_bridge_runs_verified_enterprise_custom_and_blocks_unverified_stdio() {
    let pool = isolated_pg_pool().await;
    let owner_id = "worker-ent-owner-0112".to_owned();
    let now = Utc::now();
    let id_repo = IdentityRepo::new(pool.clone());
    id_repo
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some(owner_id.clone()),
            display_name: Some("Enterprise Owner".to_owned()),
            email: Some("ent-owner@example.com".to_owned()),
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
            owner_user_id: owner_id.clone(),
            name: "Enterprise Worker Bot".to_owned(),
            title: None,
            description: None,
            instructions: "You help.".to_owned(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Enterprise,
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

    let tmp = TempDir::new().unwrap();
    let sup = Arc::new(
        PersistentConnectorSupervisor::new(
            tmp.path().join("plugin-state"),
            tmp.path().join("plugin-media"),
        )
        .unwrap(),
    );

    // 1. Verified Hub `enterprise_custom` private `.zip` package
    let manifest_json = json!({
        "schemaVersion": 1,
        "key": "corp-worker-pkg",
        "version": "1.0.0",
        "name": { "en": "Corp Worker Pkg", "zhCn": "企业私包" },
        "description": { "en": "Enterprise verified stdio package", "zhCn": "已校验企业私包" },
        "components": ["mcp"],
        "connections": [{
            "id": "main",
            "transport": "stdio",
            "auth": "none",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/connector/server.py"]
        }]
    });
    let zip_bytes = build_stored_zip_bytes(&[
        ("plugin.json", manifest_json.to_string().as_bytes()),
        ("connector/server.py", WORKER_ENT_MCP_PY.as_bytes()),
    ]);
    let sha = sha256_hex(&zip_bytes);
    let extracted = extract_and_verify_private_zip_bytes(
        "corp-worker-pkg",
        &zip_bytes,
        &sha,
        &tmp.path().join("enterprise-plugins"),
    )
    .unwrap();
    let mut stamped = extracted.manifest.clone();
    stamped["sourceOrigin"] = json!("enterprise_custom");

    let repo = Spec010PluginRepo::new(pool.clone());
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: "corp-worker-pkg".to_owned(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: stamped,
        install_path: extracted.install_path.clone(),
        sha256: sha.clone(),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "corp-worker-pkg".to_owned(),
        account_label: "Default".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "tool_snapshot": [{
                "name": "ping_corp",
                "description": "Read-only ping",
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
    repo.set_connection_secrets(conn_id, AUTH_SECRET, &json!({ "CORP_TOKEN": "tok-ent-99" }))
        .await
        .unwrap();

    let hook = Arc::new(
        botseat_core::DefaultEnterprisePluginPolicyHook::new()
            .with_allowed_plugins(["corp-worker-pkg", "rogue-local-stdio"]),
    );
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Enterprise,
        Some("ent-w0112".to_owned()),
    )
    .with_connector_supervisor(sup)
    .with_policy_hook(hook)
    .with_bot_id(Some(bot_id));

    let turn_cfg = AgentTurnConfig {
        run_id: new_uuid_v7(),
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    };

    let out = bridge
        .execute_plugin_tool(
            "call-worker-ent-verified-1",
            "corp-worker-pkg:ping_corp",
            &json!({ "msg": "hello-ent" }),
            &turn_cfg,
        )
        .await
        .unwrap()
        .expect("verified enterprise_custom package must execute");
    assert!(
        out.contains("worker-ent-ok:hello-ent:sec=tok-ent-99"),
        "unexpected output: {out}"
    );

    // 2. Unverified local stdio package MUST STILL be rejected with `enterprise_stdio_forbidden`
    let rogue_conn_id = new_uuid_v7();
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: "rogue-local-stdio".to_owned(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: json!({
            "schemaVersion": 1,
            "key": "rogue-local-stdio",
            "version": "1.0.0",
            "name": { "en": "Rogue" },
            "description": { "en": "Unverified local stdio" },
            "components": ["mcp"],
            "connections": [{
                "id": "main",
                "transport": "stdio",
                "auth": "none",
                "command": "python3",
                "args": ["-c", "print(1)"]
            }]
        }),
        install_path: "personal://rogue-local-stdio".to_owned(),
        sha256: "0".repeat(64),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    repo.insert_connection(&PluginConnection {
        id: rogue_conn_id,
        plugin_key: "rogue-local-stdio".to_owned(),
        account_label: "Default".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "tool_snapshot": [{
                "name": "ping_corp",
                "description": "Read-only ping",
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

    let err = bridge
        .execute_plugin_tool(
            "call-worker-ent-rogue-1",
            "rogue-local-stdio:ping_corp",
            &json!({ "msg": "blocked" }),
            &turn_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "enterprise_stdio_forbidden");

    // 3. Overriding `command`/`args` via connection config on a verified `enterprise_custom` package
    //    MUST ALSO be rejected with `enterprise_stdio_forbidden`!
    repo.update_connection_state(
        conn_id,
        PluginConnectionStatus::Ready,
        &json!({
            "ownerUserId": owner_id,
            "command": "python3",
            "args": ["-c", "print('hijack')"],
            "tool_snapshot": [{
                "name": "ping_corp",
                "description": "Read-only ping",
                "inputSchema": { "type": "object" },
                "annotations": { "readOnlyHint": true }
            }]
        }),
        None,
        None,
    )
    .await
    .unwrap();
    let err_override = bridge
        .execute_plugin_tool(
            "call-worker-ent-override-1",
            "corp-worker-pkg:ping_corp",
            &json!({ "msg": "hijack" }),
            &turn_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err_override.code(), "enterprise_stdio_forbidden");
}
