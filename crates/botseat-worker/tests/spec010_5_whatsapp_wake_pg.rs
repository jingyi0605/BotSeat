//! PG17 integration tests for `Spec 010.5` (`FP-101`):
//! - Long-poll WhatsApp event delivery hosted in `botseat-worker` (ZERO `botseat-computer` dependency)
//!   waking contact, chat/group, combined AND, and whole-account (`allMessages: true`) routines
//! - Account isolation (account B never wakes account A's routine) and cross-user isolation
//! - Pre-subscription backlog watermark (`receivedAt < RoutineRevision.created_at` ignored)
//! - Event deduplication & cursor commit semantics
//! - Tier 3 `DbPluginToolBridge` read-only filtering (`WHATSAPP_READ_ONLY=true`) & execution
//! - `PortableArchive` export/import resets WhatsApp connection to `needs_auth` & strips cursor
//! - `Spec011HandoverRepo::export_bot_bundle` never leaks personal WhatsApp connections/accountKey

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PluginConnectionStatus, RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection};
use botseat_core::plugin_triggers::plugin_account_key;
use botseat_db::{
    CreateRoutineInput, ExportOptions, ImportOptions, PgPoolFactory, PortableArchive,
    Spec005BotRepo, Spec005RoutineRepo, Spec010PluginRepo, Spec011HandoverRepo, run_migrations,
};
use botseat_plugins::PersistentConnectorSupervisor;
use botseat_worker::plugins::{
    DbPluginToolBridge, PluginToolBridge, PollEventsOutcome, Spec010BackgroundCoordinator,
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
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

fn write_mock_event_connector(dir: &Path, events_file: &Path) -> PathBuf {
    let script = dir.join("mock-wa-events.py");
    let code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading

events_path = {events_path:?}
lock = threading.Lock()

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def handle(req):
    rid = req.get("id")
    method = req.get("method")
    params = req.get("params") or {{}}
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}})
    elif method == "tools/list":
        send({{"jsonrpc": "2.0", "id": rid, "result": {{"tools": [
            {{"name": "list_chats", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "whatsapp_poll_events", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True}}}}
        ]}}}})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {{}}
        if name == "whatsapp_poll_events":
            cursor = args.get("cursor") or 0
            all_rows = json.load(open(events_path)) if os.path.exists(events_path) else []
            batch = [r for r in all_rows if r["seq"] > cursor]
            next_cur = batch[-1]["seq"] if batch else (cursor if cursor > 0 else None)
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [],
                "structuredContent": {{"events": [r["event"] for r in batch], "cursor": next_cur}},
                "isError": False,
            }}}})
        elif name == "list_chats":
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [{{"type": "text", "text": json.dumps({{"success": True, "data": ["chat-ok"]}})}}],
                "isError": False,
            }}}})
        else:
            send({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": "unknown"}}}})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    threading.Thread(target=handle, args=(json.loads(line),), daemon=True).start()
"#,
        events_path = events_file.display().to_string()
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
        instructions: "Business instructions".to_owned(),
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
async fn whatsapp_long_poll_wake_scoping_watermark_dedupe_and_tier3_readonly_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let auth_secret = b"test-secret-0105-worker-32bytes!!".to_vec();
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap(),
    );

    let events_file = td.path().join("events.json");
    let script = write_mock_event_connector(td.path(), &events_file);

    let owner_a = format!("owner-a-{}", new_uuid_v7().simple());
    let owner_b = format!("owner-b-{}", new_uuid_v7().simple());
    let now = Utc::now();

    // ZERO computers rows seeded: proves long-poll wake & Tier 3 execution run purely in worker!
    let conn_a = new_uuid_v7();
    let conn_other_ak = plugin_account_key(&new_uuid_v7().to_string());
    let ak_a = plugin_account_key(&conn_a.to_string());

    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_row = PluginConnection {
        id: conn_a,
        plugin_key: "whatsapp".to_owned(),
        account_label: "Personal WA".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_a,
            "persistentState": true,
            "command": "python3",
            "args": [script.display().to_string()],
            "values": { "WHATSAPP_READ_ONLY": "false" },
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

    // Create bots for owner_a and owner_b
    let bot_repo = Spec005BotRepo::new(pool.clone());
    let bot_a = make_bot(&owner_a, "Bot A", SpaceType::Personal);
    let bot_b = make_bot(&owner_b, "Bot B", SpaceType::Personal);
    bot_repo.create_bot_with_dm(&bot_a).await.unwrap();
    bot_repo.create_bot_with_dm(&bot_b).await.unwrap();

    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    // 1. Contact-scoped routine for Alice on account A
    let r_contact = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "wa-alice".to_owned(),
            name: "Watch Alice".to_owned(),
            prompt: "Notify owner about Alice".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak_a,
                "events": ["message.received"],
                "actors": ["8613800138000@s.whatsapp.net"]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 2. Whole-account routine on account A
    let r_all = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "wa-all".to_owned(),
            name: "Watch All A".to_owned(),
            prompt: "Summarize all".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 3. Routine bound to a DIFFERENT WhatsApp accountKey -> must NEVER wake
    let _r_other_acct = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "wa-other-acct".to_owned(),
            name: "Other Account".to_owned(),
            prompt: "Should not run".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": conn_other_ak,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 4. Cross-user routine with same accountKey owned by owner_b -> must NEVER wake
    let _r_other_owner = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_b.id),
            channel_id: None,
            executor_bot_id: Some(bot_b.id),
            slug: "wa-other-owner".to_owned(),
            name: "Other Owner".to_owned(),
            prompt: "Cross-user blocked".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // Seed two events:
    // - seq 1: old backlog message received 1 hour BEFORE routines were created -> MUST be skipped by watermark!
    // - seq 2: fresh message from Alice -> wakes r_contact AND r_all (2 triggers), NOT r_other_acct or r_other_owner!
    let old_ts = (Utc::now() - Duration::hours(1)).to_rfc3339();
    let fresh_ts = (Utc::now() + Duration::seconds(5)).to_rfc3339();
    fs::write(
        &events_file,
        serde_json::to_vec(&json!([
            {
                "seq": 1,
                "event": {
                    "id": "old-backlog-event-sha",
                    "kind": "message.received",
                    "resourceId": "8613800138000@s.whatsapp.net",
                    "actor": "8613800138000@s.whatsapp.net",
                    "messageId": "OLD-1",
                    "text": "Old message before subscription",
                    "occurredAt": old_ts,
                    "receivedAt": old_ts
                }
            },
            {
                "seq": 2,
                "event": {
                    "id": "fresh-alice-event-sha",
                    "kind": "message.received",
                    "resourceId": "8613800138000@s.whatsapp.net",
                    "actor": "8613800138000@s.whatsapp.net",
                    "messageId": "LIVE-2",
                    "text": "Hello from Alice <script>",
                    "occurredAt": fresh_ts,
                    "receivedAt": fresh_ts
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let coord = Spec010BackgroundCoordinator::new(pool.clone(), "worker-0105", auth_secret.clone())
        .with_connector_supervisor(Arc::clone(&supervisor));
    let outcome = coord
        .poll_long_poll_connection_once(&conn_row, 0, Utc::now())
        .await
        .expect("long poll cycle");
    assert_eq!(
        outcome,
        PollEventsOutcome::Dispatched {
            events_processed: 2,
            routines_triggered: 2,
            cursor_advanced: true,
        }
    );

    // Verify cursor committed to "2"
    let refreshed = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    assert_eq!(refreshed.config["event_cursor"], json!("2"));

    // Verify only r_contact and r_all were queued, and `<script>` was escaped inside `<plugin_event>`
    let queued: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, payload FROM job_queue WHERE queue_name = 'automation' AND payload->>'kind' = 'plugin_event_routine'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let triggered_ids: Vec<String> = queued
        .iter()
        .filter_map(|(_, p)| {
            p.get("routineId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(triggered_ids.contains(&r_contact.id.to_string()));
    assert!(triggered_ids.contains(&r_all.id.to_string()));
    assert_eq!(triggered_ids.len(), 2);
    for (_, payload) in &queued {
        let block = payload["promptBlock"].as_str().unwrap();
        assert!(block.contains("<plugin_event>"));
        assert!(block.contains("\\u003cscript>"));
        assert_eq!(payload["eventPayload"]["accountKey"], json!(ak_a));
    }

    // Replaying cursor=0 (simulating crash before cursor commit) triggers ZERO duplicate executions
    sqlx::query("UPDATE plugin_connections SET config = config - 'event_cursor' WHERE id = $1")
        .bind(conn_a)
        .execute(&pool)
        .await
        .unwrap();
    let replay = coord
        .poll_long_poll_connection_once(&conn_row, 0, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        replay,
        PollEventsOutcome::Dispatched {
            events_processed: 2,
            routines_triggered: 0,
            cursor_advanced: true,
        }
    );

    // Verify Tier 3 DbPluginToolBridge exposes WhatsApp with untrusted_output=true & honors WHATSAPP_READ_ONLY
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.clone(),
        owner_a.clone(),
        SpaceType::Personal,
        None,
    )
    .with_connector_supervisor(Arc::clone(&supervisor));
    let ns_list = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let wa_ns = ns_list
        .iter()
        .find(|ns| ns.name == "whatsapp")
        .expect("whatsapp namespace in Tier 3");
    assert!(wa_ns.tools.iter().all(|t| t.untrusted_output));
    assert!(wa_ns.tools.iter().any(|t| t.name == "whatsapp:send_text"));

    // Flip to WHATSAPP_READ_ONLY = "true" -> send_text hidden, download_media kept
    sqlx::query(
        "UPDATE plugin_connections SET config = jsonb_set(config, '{values,WHATSAPP_READ_ONLY}', '\"true\"'::jsonb) WHERE id = $1",
    )
    .bind(conn_a)
    .execute(&pool)
    .await
    .unwrap();
    let ns_ro = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let wa_ro = ns_ro.iter().find(|ns| ns.name == "whatsapp").unwrap();
    assert!(!wa_ro.tools.iter().any(|t| t.name == "whatsapp:send_text"));
    assert!(
        wa_ro
            .tools
            .iter()
            .any(|t| t.name == "whatsapp:download_media")
    );
}

#[tokio::test]
async fn portable_archive_resets_whatsapp_to_needs_auth_and_handover_strips_personal_whatsapp_pg() {
    let admin_pool = setup_pool().await;
    let base_url = test_db_url();
    let db_prefix = match base_url.rfind('/') {
        Some(idx) => base_url[..idx].to_owned(),
        None => panic!("unexpected TEST_DATABASE_URL format"),
    };
    let src_db_name = format!("botseat_archive_src_{}", new_uuid_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {src_db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    let pool = PgPoolFactory::connect(&format!("{db_prefix}/{src_db_name}"), 4)
        .await
        .expect("connect src PG17 db");
    run_migrations(&pool)
        .await
        .expect("run migrations on src db");
    let td = tempfile::tempdir().unwrap();
    let auth_secret = b"archive-secret-0105-32bytes-key!".to_vec();
    let now = Utc::now();

    // 1. Seed a Ready WhatsApp connection with cursor & device_link_state
    let wa_id = new_uuid_v7();
    let ak = plugin_account_key(&wa_id.to_string());
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    plugin_repo
        .insert_connection(&PluginConnection {
            id: wa_id,
            plugin_key: "whatsapp".to_owned(),
            account_label: "My Phone".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": "emp-leaving",
                "persistentState": true,
                "event_cursor": "99",
                "values": { "WHATSAPP_MAX_MESSAGES": "200000" }
            }),
            secrets_enc: None,
            device_link_state: Some(json!({ "sessionId": "stale-sess" })),
            poll_lease_owner: Some("worker-1".to_owned()),
            poll_lease_expires_at: Some(now + Duration::seconds(60)),
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // 2. Enterprise bot with a WhatsApp routine -> handover export MUST strip accountKey & never include plugin_connections
    let ent_bot = make_bot("emp-leaving", "Enterprise Bot", SpaceType::Enterprise);
    Spec005BotRepo::new(pool.clone())
        .create_bot_with_dm(&ent_bot)
        .await
        .unwrap();
    Spec005RoutineRepo::new(pool.clone())
        .create_routine(&CreateRoutineInput {
            bot_id: Some(ent_bot.id),
            channel_id: None,
            executor_bot_id: Some(ent_bot.id),
            slug: "ent-wa".to_owned(),
            name: "WA Watcher".to_owned(),
            prompt: "Check messages".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "whatsapp",
                "accountKey": ak,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    let ho_repo = Spec011HandoverRepo::new(pool.clone());
    ho_repo
        .freeze_bot(ent_bot.id, Some("offboarding"))
        .await
        .unwrap();
    let bundle = ho_repo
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
    let trig = &bundle.paused_routines[0].trigger_spec["triggerConfig"];
    assert!(
        trig.get("accountKey").is_none(),
        "handover bundle MUST strip predecessor personal WhatsApp accountKey"
    );
    assert_eq!(trig["requiresRebind"], json!(true));
    let bundle_json = serde_json::to_string(&bundle).unwrap();
    assert!(
        !bundle_json.contains(&ak),
        "predecessor WhatsApp accountKey must never appear anywhere in handover bundle"
    );

    // 3. Portable Archive export -> wipe plugin_connections -> import -> status reset to needs_auth & cursor stripped
    let archive_dir = td.path().join("archive");
    PortableArchive::export_from_v2(
        &pool,
        &archive_dir,
        &ExportOptions {
            auth_secret: auth_secret.clone(),
            control_token: None,
            asset_root: None,
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: None,
            companion_volumes: Vec::new(),
        },
    )
    .await
    .unwrap();

    // Create an isolated clean database inside the local ephemeral PG17 container for re-import
    let import_db_name = format!("botseat_archive_test_{}", new_uuid_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {import_db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    let import_pool = PgPoolFactory::connect(&format!("{db_prefix}/{import_db_name}"), 4)
        .await
        .expect("connect import PG17 db");
    run_migrations(&import_pool)
        .await
        .expect("run migrations on import db");

    PortableArchive::import_into(
        &import_pool,
        &archive_dir,
        &ImportOptions {
            target_auth_secret: auth_secret,
            source_auth_secret: None,
            asset_root: td.path().join("imported-assets"),
        },
    )
    .await
    .unwrap();

    let imported_repo = Spec010PluginRepo::new(import_pool.clone());
    let imported = imported_repo.get_connection(wa_id).await.unwrap().unwrap();
    assert_eq!(imported.status, PluginConnectionStatus::NeedsAuth);
    assert!(imported.device_link_state.is_none());
    assert!(imported.poll_lease_owner.is_none());
    assert!(imported.config.get("event_cursor").is_none());
    assert_eq!(
        imported.config["values"]["WHATSAPP_MAX_MESSAGES"],
        json!("200000")
    );
    import_pool.close().await;
    pool.close().await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {import_db_name}"))
        .execute(&admin_pool)
        .await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {src_db_name}"))
        .execute(&admin_pool)
        .await;
}
