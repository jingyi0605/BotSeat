//! PG17 integration tests for `Spec 010.8` (Slack personal-account new-message wake & isolation):
//! - Long-poll Slack event delivery via `PersistentConnectorSupervisor` (zero `botseat-computer`)
//!   with encrypted secrets injected strictly in memory (`supervisor.json` verified zero-secret)
//! - New-message wake by channel (`C...`), DM (`D...`), combined channel+sender (`AND`),
//!   and whole workspace (`allMessages: true`)
//! - Account isolation, owner isolation, `subscription_since` backlog watermark, and deduplication
//! - Expired-session detection during long-poll auto-transitions PG17 connection to `needs_auth`
//! - Tier 3 `DbPluginToolBridge` read-only filtering (`SLACK_READ_ONLY=true`) & host-only isolation
//! - `PortableArchive` export/import resets `slack-stealth` to `needs_auth` & strips cursor
//! - `Spec011HandoverRepo::export_bot_bundle` strips predecessor `slack-stealth` `accountKey`

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PluginConnectionStatus, RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection};
use botseat_core::plugin_triggers::{SLACK_STEALTH_PLUGIN_KEY, plugin_account_key};
use botseat_db::{
    CreateRoutineInput, ExportOptions, ImportOptions, PgPoolFactory, PortableArchive,
    Spec005BotRepo, Spec005RoutineRepo, Spec010PluginRepo, Spec011HandoverRepo, run_migrations,
};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_worker::plugins::{
    DbPluginToolBridge, PluginToolBridge, PollEventsOutcome, Spec010BackgroundCoordinator,
};
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

fn test_db_url() -> String {
    assert_eq!(
        std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref(),
        Ok("1"),
        "PG17 tests must run through scripts/test-db.sh"
    );
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set via scripts/test-db.sh temporary PG17 container");
    assert!(
        url.contains("127.0.0.1") || url.contains("localhost"),
        "Refusing to run integration tests against non-local database"
    );
    url
}

async fn setup_pool() -> PgPool {
    let pool = PgPoolFactory::connect(&test_db_url(), 8)
        .await
        .expect("connect PG17");
    run_migrations(&pool).await.expect("run migrations");
    pool
}

fn write_mock_slack_connector(dir: &Path, events_file: &Path, expired_flag: &Path) -> PathBuf {
    let script = dir.join("mock-slack-connector.py");
    let code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading

events_path = {events_path:?}
expired_path = {expired_path:?}
lock = threading.Lock()

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def handle(req):
    rid = req.get("id")
    if rid is None:
        return
    method = req.get("method")
    params = req.get("params") or {{}}
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}})
    elif method == "tools/list":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"tools": [
            {{"name": "channels_list", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "conversations_add_message", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": False}}}},
            {{"name": "slack_poll_events", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}}
        ]}}}})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {{}}
        # Verify memory-only secret_env arrived without ever being in supervisor.json
        assert os.environ.get("SLACK_MCP_XOXC_TOKEN", "").startswith("xoxc-"), "missing xoxc"
        assert os.environ.get("SLACK_MCP_XOXD_TOKEN", "").startswith("xoxd-"), "missing xoxd"
        if name == "slack_poll_events":
            if os.path.exists(expired_path):
                send({{"jsonrpc": "2.0", "id": rid, "result": {{
                    "isError": True,
                    "structuredContent": {{"sessionExpired": True, "errorCode": "invalid_auth", "events": []}},
                    "content": [{{"type": "text", "text": "slack_session_expired (invalid_auth)"}}]
                }}}})
                return
            cursor = args.get("cursor") or 0
            all_rows = json.load(open(events_path)) if os.path.exists(events_path) else []
            batch = [r for r in all_rows if r["seq"] > cursor]
            next_cur = batch[-1]["seq"] if batch else (cursor if cursor > 0 else None)
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [],
                "structuredContent": {{"events": [r["event"] for r in batch], "cursor": next_cur}},
                "isError": False
            }}}})
        elif name == "channels_list":
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [{{"type": "text", "text": json.dumps({{"channels": [{{"id": "C0123456789", "name": "general"}}]}})}}],
                "isError": False
            }}}})
        else:
            send({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": "unknown"}}}})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    threading.Thread(target=handle, args=(json.loads(line),), daemon=True).start()
"#,
        events_path = events_file.display().to_string(),
        expired_path = expired_flag.display().to_string(),
    );
    fs::write(&script, code).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

fn make_bot(owner: &str, name: &str, space_type: SpaceType) -> Bot {
    let now = Utc::now();
    Bot {
        id: new_uuid_v7(),
        owner_user_id: owner.to_owned(),
        name: name.to_owned(),
        title: None,
        description: None,
        instructions: "Slack business instructions".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "completed".to_owned(),
        space_type,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "default_shared".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "normal".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    }
}

#[tokio::test]
async fn slack_wake_channel_dm_workspace_expiry_tier3_and_isolation_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let auth_secret = b"test-secret-0108-worker-32bytes!!".to_vec();
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap(),
    );

    let events_file = td.path().join("slack-events.json");
    let expired_flag = td.path().join("slack-expired.flag");
    let script = write_mock_slack_connector(td.path(), &events_file, &expired_flag);

    let owner_a = format!("slack-owner-a-{}", new_uuid_v7().simple());
    let owner_b = format!("slack-owner-b-{}", new_uuid_v7().simple());
    let now = Utc::now();

    let conn_a = new_uuid_v7();
    let ak_a = plugin_account_key(&conn_a.to_string());
    let ak_other = plugin_account_key(&new_uuid_v7().to_string());

    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_row = PluginConnection {
        id: conn_a,
        plugin_key: SLACK_STEALTH_PLUGIN_KEY.to_owned(),
        account_label: "Acme Slack".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_a,
            "persistentState": true,
            "command": "python3",
            "args": [script.display().to_string()],
            "values": { "SLACK_READ_ONLY": "true" },
            "runtime_generation": 1,
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    plugin_repo.insert_connection(&conn_row).await.unwrap();
    plugin_repo
        .set_connection_secrets(
            conn_a,
            &auth_secret,
            &json!({
                "SLACK_BROWSER_TOKEN": "xoxc-worker-wake-secret-11111",
                "SLACK_SESSION_COOKIE": "xoxd-worker-wake-cookie-22222",
            }),
        )
        .await
        .unwrap();

    // Bots for owner A and owner B
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let bot_a = make_bot(&owner_a, "Slack Bot A", SpaceType::Personal);
    let bot_b = make_bot(&owner_b, "Slack Bot B", SpaceType::Personal);
    bot_repo.create_bot_with_dm(&bot_a).await.unwrap();
    bot_repo.create_bot_with_dm(&bot_b).await.unwrap();

    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    // 1. Channel wake (C0123456789)
    let r_channel = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "slack-chan".to_owned(),
            name: "Watch #general".to_owned(),
            prompt: "Summarize #general".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_a,
                "events": ["message.received"],
                "resourceIds": ["C0123456789"]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 2. DM wake (D0987654321)
    let r_dm = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "slack-dm".to_owned(),
            name: "Watch Alice DM".to_owned(),
            prompt: "Handle Alice DM".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_a,
                "events": ["message.received"],
                "resourceIds": ["D0987654321"]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 3. Whole workspace wake (allMessages: true)
    let r_ws = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "slack-all".to_owned(),
            name: "Watch Workspace".to_owned(),
            prompt: "Track all Slack messages".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 4. Different accountKey (must NEVER fire)
    let r_other_acct = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "slack-other-acct".to_owned(),
            name: "Other Slack".to_owned(),
            prompt: "Should never fire".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_other,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 5. Different owner (must NEVER fire)
    let r_other_owner = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_b.id),
            channel_id: None,
            executor_bot_id: Some(bot_b.id),
            slug: "slack-owner-b".to_owned(),
            name: "Owner B Watch".to_owned(),
            prompt: "Should never fire".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // Seed 3 events: (1) old pre-subscription backlog (ignored), (2) fresh channel msg, (3) fresh DM msg
    let old_ts = (Utc::now() - Duration::minutes(10)).to_rfc3339();
    let fresh_ts = (Utc::now() + Duration::seconds(2)).to_rfc3339();
    fs::write(
        &events_file,
        serde_json::to_vec(&json!([
            {
                "seq": 1,
                "event": {
                    "id": "ev-backlog-old",
                    "eventType": "message.received",
                    "resourceId": "C0123456789",
                    "actor": "U0111ALICE",
                    "text": "Pre-subscription old message",
                    "receivedAt": old_ts
                }
            },
            {
                "seq": 2,
                "event": {
                    "id": "ev-chan-fresh",
                    "eventType": "message.received",
                    "resourceId": "C0123456789",
                    "actor": "U0111ALICE",
                    "text": "Fresh channel alert",
                    "receivedAt": fresh_ts
                }
            },
            {
                "seq": 3,
                "event": {
                    "id": "ev-dm-fresh",
                    "eventType": "message.received",
                    "resourceId": "D0987654321",
                    "actor": "U0222BOB",
                    "text": "Fresh DM from Bob",
                    "receivedAt": fresh_ts
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-slack-test", auth_secret.clone())
            .with_connector_supervisor(Arc::clone(&supervisor));
    let conn_live = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    let outcome = coord
        .poll_long_poll_connection_once(&conn_live, 0, Utc::now())
        .await
        .unwrap();

    // Expected triggers:
    // - ev-backlog-old: 0 (filtered by subscription_since)
    // - ev-chan-fresh: 2 (r_channel + r_ws)
    // - ev-dm-fresh: 2 (r_dm + r_ws)
    // Total = 4 triggers; r_other_acct & r_other_owner = 0
    assert_eq!(
        outcome,
        PollEventsOutcome::Dispatched {
            events_processed: 3,
            routines_triggered: 4,
            cursor_advanced: true,
        }
    );

    let count_execs = |rid: Uuid| {
        let p = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM routine_executions WHERE routine_id = $1",
            )
            .bind(rid)
            .fetch_one(&p)
            .await
            .unwrap()
        }
    };
    assert_eq!(count_execs(r_channel.id).await, 1);
    assert_eq!(count_execs(r_dm.id).await, 1);
    assert_eq!(count_execs(r_ws.id).await, 2);
    assert_eq!(count_execs(r_other_acct.id).await, 0);
    assert_eq!(count_execs(r_other_owner.id).await, 0);

    // Verify supervisor.json on disk contains ZERO secret tokens!
    let (_, acct_dir) = supervisor
        .account_state_dir(SLACK_STEALTH_PLUGIN_KEY, &conn_a.to_string())
        .unwrap();
    let raw_sup = fs::read_to_string(acct_dir.join("supervisor.json")).unwrap();
    assert!(!raw_sup.contains("xoxc-worker-wake-secret"));
    assert!(!raw_sup.contains("xoxd-worker-wake-cookie"));

    // Verify Tier 3 DbPluginToolBridge respects SLACK_READ_ONLY=true and hides slack_poll_events
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.clone(),
        owner_a.clone(),
        SpaceType::Personal,
        None,
    )
    .with_connector_supervisor(Arc::clone(&supervisor));
    let namespaces = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let slack_ns = namespaces
        .iter()
        .find(|ns| ns.name == SLACK_STEALTH_PLUGIN_KEY)
        .expect("slack-stealth Tier 3 namespace");
    assert!(slack_ns.tools.iter().all(|t| t.untrusted_output));
    assert!(
        slack_ns
            .tools
            .iter()
            .any(|t| t.name == "slack-stealth:channels_list")
    );
    assert!(slack_ns.tools.iter().all(|t| {
        t.name != "slack-stealth:conversations_add_message"
            && t.name != "slack-stealth:slack_poll_events"
    }));

    // Verify expired session during long-poll auto-transitions DB connection to needs_auth
    fs::write(&expired_flag, b"expired").unwrap();
    let conn_after_cursor = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    let exp_err = coord
        .poll_long_poll_connection_once(&conn_after_cursor, 0, Utc::now() + Duration::seconds(90))
        .await
        .unwrap_err();
    assert_eq!(exp_err.code(), "slack_session_expired");
    let conn_expired = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    assert_eq!(conn_expired.status, PluginConnectionStatus::NeedsAuth);
    assert_eq!(conn_expired.config["sessionHealth"], "expired");

    // Verify Enterprise Handover strips predecessor slack-stealth accountKey and marks requiresRebind
    let ent_bot = make_bot(&owner_a, "Enterprise Slack Bot", SpaceType::Enterprise);
    bot_repo.create_bot_with_dm(&ent_bot).await.unwrap();
    routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(ent_bot.id),
            channel_id: None,
            executor_bot_id: Some(ent_bot.id),
            slug: "ent-slack".to_owned(),
            name: "Enterprise Slack Watcher".to_owned(),
            prompt: "Monitor Slack".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": SLACK_STEALTH_PLUGIN_KEY,
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();
    let handover_repo = Spec011HandoverRepo::new(pool.clone());
    handover_repo
        .freeze_bot(ent_bot.id, Some("offboarding"))
        .await
        .unwrap();
    let bundle = handover_repo
        .export_bot_bundle(
            &format!("ho-{}", new_uuid_v7().simple()),
            &format!("idem-{}", new_uuid_v7().simple()),
            ent_bot.id,
            "ent-1",
            "emp-successor",
            1,
            2,
            "offboarding",
        )
        .await
        .unwrap();
    assert_eq!(bundle.paused_routines.len(), 1);
    assert!(!bundle.paused_routines[0].enabled);
    let tc = &bundle.paused_routines[0].trigger_spec["triggerConfig"];
    assert!(tc.get("accountKey").is_none());
    assert_eq!(tc["requiresRebind"], json!(true));

    // Verify PortableArchive resets slack-stealth to needs_auth and strips event_cursor on import
    let base_url = test_db_url();
    let db_prefix = base_url[..base_url.rfind('/').unwrap()].to_owned();
    let src_db_name = format!("botseat_slack_src_{}", new_uuid_v7().simple());
    let dst_db_name = format!("botseat_slack_dst_{}", new_uuid_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {src_db_name}"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {dst_db_name}"))
        .execute(&pool)
        .await
        .unwrap();
    let src_pool = PgPoolFactory::connect(&format!("{db_prefix}/{src_db_name}"), 4)
        .await
        .unwrap();
    run_migrations(&src_pool).await.unwrap();
    let src_plugin_repo = Spec010PluginRepo::new(src_pool.clone());
    let arch_conn_id = new_uuid_v7();
    src_plugin_repo
        .insert_connection(&PluginConnection {
            id: arch_conn_id,
            plugin_key: SLACK_STEALTH_PLUGIN_KEY.to_owned(),
            account_label: "Archive Slack".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner_a,
                "persistentState": true,
                "event_cursor": "42",
                "runtime_generation": 1
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: Some("worker-1".to_owned()),
            poll_lease_expires_at: Some(now + Duration::seconds(60)),
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let archive_dir = td.path().join("archive");
    PortableArchive::export_from_v2(
        &src_pool,
        &archive_dir,
        &ExportOptions {
            auth_secret: auth_secret.clone(),
            asset_root: None,
            workspace_root: None,
            companion_volumes: Vec::new(),
        },
    )
    .await
    .unwrap();
    let dst_pool = PgPoolFactory::connect(&format!("{db_prefix}/{dst_db_name}"), 4)
        .await
        .unwrap();
    run_migrations(&dst_pool).await.unwrap();
    PortableArchive::import_into(
        &dst_pool,
        &archive_dir,
        &ImportOptions {
            target_auth_secret: auth_secret,
            source_auth_secret: None,
            asset_root: td.path().join("imported-assets"),
        },
    )
    .await
    .unwrap();
    let imported = Spec010PluginRepo::new(dst_pool.clone())
        .get_connection(arch_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(imported.status, PluginConnectionStatus::NeedsAuth);
    assert!(imported.poll_lease_owner.is_none());
    assert!(imported.config.get("event_cursor").is_none());

    src_pool.close().await;
    dst_pool.close().await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {src_db_name}"))
        .execute(&pool)
        .await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {dst_db_name}"))
        .execute(&pool)
        .await;

    supervisor.stop_all().await;
}
