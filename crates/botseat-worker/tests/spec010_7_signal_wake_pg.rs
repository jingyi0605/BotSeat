//! PG17 integration tests for `Spec 010.7` (Signal new-message wake + state boundaries):
//! - Long-poll Signal event delivery hosted in `botseat-worker` (ZERO `botseat-computer` dependency)
//!   waking contact (`actors`), group (`resourceIds`), combined `AND`, and whole-account (`allMessages`)
//!   routines
//! - Strict account isolation (account B never wakes account A's routine) and cross-user isolation
//! - Pre-subscription backlog watermark (`receivedAt < RoutineRevision.created_at` ignored)
//! - Event deduplication & cursor commit semantics across crash/replay
//! - Tier 3 `DbPluginToolBridge` exposes `signal` namespace with `untrusted_output: true` and
//!   zero host-only tools
//! - `PortableArchive` export/import resets Signal connection to `needs_auth` & strips cursor
//!   while never embedding `/data/plugin-state/signal/**`
//! - `Spec011HandoverRepo::export_bot_bundle` never leaks personal Signal connections/accountKey

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PluginConnectionStatus, RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection};
use botseat_core::plugin_triggers::plugin_account_key;
use botseat_core::{
    ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, EnterprisePluginPolicyHook, PluginPolicyAction,
    PluginPolicyRequest,
};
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

fn write_mock_signal_event_connector(dir: &Path, events_file: &Path) -> PathBuf {
    let script = dir.join("mock-signal-events.py");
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
            {{"name": "connection_status", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "list_contacts", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "list_groups", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "list_messages", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "send_message", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": False}}}},
            {{"name": "read_attachment", "inputSchema": {{"type": "object"}}, "annotations": {{"readOnlyHint": True}}}},
            {{"name": "signal_status", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
            {{"name": "start_link", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
            {{"name": "finish_link", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
            {{"name": "cancel_link", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
            {{"name": "remove_account", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}},
            {{"name": "signal_poll_events", "inputSchema": {{"type": "object"}}, "_meta": {{"hostOnly": True, "botseat/hostOnly": True}}}}
        ]}}}})
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {{}}
        if name == "signal_poll_events":
            cursor = args.get("cursor") or 0
            all_rows = json.load(open(events_path)) if os.path.exists(events_path) else []
            batch = [r for r in all_rows if r["seq"] > cursor]
            next_cur = batch[-1]["seq"] if batch else (cursor if cursor > 0 else None)
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [],
                "structuredContent": {{"events": [r["event"] for r in batch], "cursor": next_cur}},
                "isError": False,
            }}}})
        elif name == "list_messages":
            send({{"jsonrpc": "2.0", "id": rid, "result": {{
                "content": [{{"type": "text", "text": json.dumps({{"messages": [], "nextCursor": None}})}}],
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
async fn signal_long_poll_wake_by_contact_group_and_account_watermark_dedupe_tier3_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let auth_secret = b"test-secret-0107-worker-32bytes!!".to_vec();
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(
            td.path().join("plugin-state"),
            td.path().join("plugin-media"),
        )
        .unwrap(),
    );

    let events_file = td.path().join("events.json");
    let script = write_mock_signal_event_connector(td.path(), &events_file);

    let owner_a = format!("sig-owner-a-{}", new_uuid_v7().simple());
    let owner_b = format!("sig-owner-b-{}", new_uuid_v7().simple());
    let now = Utc::now();

    let conn_a = new_uuid_v7();
    let ak_a = plugin_account_key(&conn_a.to_string());
    let ak_other = plugin_account_key(&new_uuid_v7().to_string());

    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_row = PluginConnection {
        id: conn_a,
        plugin_key: "signal".to_owned(),
        account_label: "Personal Signal".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_a,
            "persistentState": true,
            "command": "python3",
            "args": [script.display().to_string()],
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

    let bot_repo = Spec005BotRepo::new(pool.clone());
    let bot_a = make_bot(&owner_a, "Signal Bot A", SpaceType::Personal);
    let bot_b = make_bot(&owner_b, "Signal Bot B", SpaceType::Personal);
    bot_repo.create_bot_with_dm(&bot_a).await.unwrap();
    bot_repo.create_bot_with_dm(&bot_b).await.unwrap();

    let routine_repo = Spec005RoutineRepo::new(pool.clone());
    let alice_aci = "11111111-2222-3333-4444-555555555555";
    let alice_phone = "+15551234567";
    let bob_aci = "22222222-3333-4444-5555-666666666666";
    let group_chat = "group:teamGroupId==";

    // 1. By contact ACI (`actors`)
    let r_contact = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-alice".to_owned(),
            name: "Watch Signal Alice".to_owned(),
            prompt: "Handle Alice".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "actors": [alice_aci]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 1b. By contact E.164 phone number (`actors` matching `actorAliases`)
    let r_phone = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-alice-phone".to_owned(),
            name: "Watch Alice Phone".to_owned(),
            prompt: "Handle Alice Phone".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "actors": [alice_phone]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 1c. Combined resourceIds + actors AND (positive: teamGroupId + Alice; negative: teamGroupId + Bob)
    let r_and_alice = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-and-alice".to_owned(),
            name: "Watch Alice in Team Group".to_owned(),
            prompt: "Handle Alice in Group".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "resourceIds": [group_chat],
                "actors": [alice_aci]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    let r_and_bob = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-and-bob".to_owned(),
            name: "Watch Bob in Team Group".to_owned(),
            prompt: "Should NOT wake on Alice".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "resourceIds": [group_chat],
                "actors": [bob_aci]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 2. By group (`resourceIds`)
    let r_group = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-group".to_owned(),
            name: "Watch Signal Team Group".to_owned(),
            prompt: "Handle Team Group".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "resourceIds": [group_chat]
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 3. Whole account (`allMessages: true`)
    let r_all = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-all".to_owned(),
            name: "Watch All Signal".to_owned(),
            prompt: "Handle All".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 4. Different Signal accountKey -> must NEVER wake
    let _r_other_acct = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_a.id),
            channel_id: None,
            executor_bot_id: Some(bot_a.id),
            slug: "sig-other-acct".to_owned(),
            name: "Other Signal Account".to_owned(),
            prompt: "Never".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_other,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    // 5. Cross-user routine with same accountKey -> must NEVER wake
    let _r_other_owner = routine_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_b.id),
            channel_id: None,
            executor_bot_id: Some(bot_b.id),
            slug: "sig-other-owner".to_owned(),
            name: "Other User Signal".to_owned(),
            prompt: "Never".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak_a,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    let old_ts = (Utc::now() - Duration::hours(1)).to_rfc3339();
    let fresh_ts = (Utc::now() + Duration::seconds(5)).to_rfc3339();
    fs::write(
        &events_file,
        serde_json::to_vec(&json!([
            {
                "seq": 1,
                "event": {
                    "id": "sig-old-backlog-1",
                    "kind": "message.received",
                    "resourceId": group_chat,
                    "actor": alice_aci,
                    "messageId": "sig-old-backlog-1",
                    "text": "Pre-subscription backlog",
                    "occurredAt": old_ts,
                    "receivedAt": old_ts
                }
            },
            {
                "seq": 2,
                "event": {
                    "id": "sig-live-group-alice-2",
                    "kind": "message.received",
                    "resourceId": group_chat,
                    "actor": alice_aci,
                    "actorAliases": [alice_phone],
                    "messageId": "sig-live-group-alice-2",
                    "text": "Urgent update <alert>",
                    "occurredAt": fresh_ts,
                    "receivedAt": fresh_ts
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let coord = Spec010BackgroundCoordinator::new(pool.clone(), "worker-0107", auth_secret.clone())
        .with_connector_supervisor(Arc::clone(&supervisor));
    let outcome = coord
        .poll_long_poll_connection_once(&conn_row, 0, Utc::now())
        .await
        .expect("long poll cycle");
    assert_eq!(
        outcome,
        PollEventsOutcome::Dispatched {
            events_processed: 2,
            routines_triggered: 5, // r_contact + r_phone + r_and_alice + r_group + r_all (NOT r_and_bob!)
            cursor_advanced: true,
        }
    );

    let refreshed = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    assert_eq!(refreshed.config["event_cursor"], json!("2"));

    let queued: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, payload FROM job_queue WHERE queue_name = 'automation' AND payload->>'kind' = 'plugin_event_routine' AND payload->'eventPayload'->>'plugin' = 'signal'",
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
    assert!(triggered_ids.contains(&r_phone.id.to_string()));
    assert!(triggered_ids.contains(&r_and_alice.id.to_string()));
    assert!(triggered_ids.contains(&r_group.id.to_string()));
    assert!(triggered_ids.contains(&r_all.id.to_string()));
    assert!(
        !triggered_ids.contains(&r_and_bob.id.to_string()),
        "AND trigger with mismatched actor must NOT wake"
    );
    assert_eq!(triggered_ids.len(), 5);
    for (_, payload) in &queued {
        let block = payload["promptBlock"].as_str().unwrap();
        assert!(block.contains("<plugin_event>"));
        assert!(block.contains("\\u003calert>"));
        assert_eq!(payload["eventPayload"]["accountKey"], json!(ak_a));
    }

    // Replaying cursor=0 triggers ZERO duplicate executions (dedupe key idempotency)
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

    // Tier 3 DbPluginToolBridge exposes all 6 Bot-visible tools with untrusted_output=true and ZERO of the 6 advertised host tools
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.clone(),
        owner_a.clone(),
        SpaceType::Personal,
        None,
    )
    .with_connector_supervisor(Arc::clone(&supervisor));
    let ns_list = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let sig_ns = ns_list
        .iter()
        .find(|ns| ns.name == "signal")
        .expect("signal namespace in Tier 3");
    assert_eq!(sig_ns.tools.len(), 6);
    assert!(sig_ns.tools.iter().all(|t| t.untrusted_output));
    assert!(sig_ns.tools.iter().any(|t| t.name == "signal:send_message"));
    for forbidden in [
        "signal_status",
        "start_link",
        "finish_link",
        "cancel_link",
        "remove_account",
        "signal_poll_events",
    ] {
        assert!(
            !sig_ns.tools.iter().any(|t| t.name.ends_with(forbidden)),
            "host-only tool {forbidden} leaked into Tier 3"
        );
    }

    // Worker-side FP-082 enterprise policy denial on BOTH long-poll and DbPluginToolBridge
    struct DenySignalWorkerPolicy;
    impl EnterprisePluginPolicyHook for DenySignalWorkerPolicy {
        fn authorize(&self, req: &PluginPolicyRequest) -> Result<(), botseat_core::CoreError> {
            if req.space_type == SpaceType::Enterprise
                && req.plugin_key.as_deref() == Some("signal")
                && matches!(req.action, PluginPolicyAction::InvokeTool)
            {
                return Err(botseat_core::CoreError::forbidden(
                    ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                    "Signal blocked by enterprise policy",
                ));
            }
            Ok(())
        }
    }

    let ent_coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-ent-0107", auth_secret.clone())
            .with_connector_supervisor(Arc::clone(&supervisor))
            .with_enterprise_policy(
                Some("ent-0107".to_owned()),
                Arc::new(DenySignalWorkerPolicy),
            );
    let deny_poll = ent_coord
        .poll_long_poll_connection_once(&conn_row, 0, Utc::now())
        .await
        .expect_err("enterprise policy must deny worker long-poll for disabled Signal plugin");
    assert_eq!(deny_poll.code(), ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);

    let ent_bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.clone(),
        owner_a.clone(),
        SpaceType::Enterprise,
        Some("ent-0107".to_owned()),
    )
    .with_connector_supervisor(Arc::clone(&supervisor))
    .with_policy_hook(Arc::new(DenySignalWorkerPolicy));
    let ent_ns = ent_bridge.dynamic_plugin_namespaces("").await.unwrap();
    assert!(
        ent_ns.iter().all(|ns| ns.name != "signal"),
        "enterprise policy must hide Signal namespace from Tier 3 bridge"
    );
    let ent_turn_cfg = botseat_worker::AgentTurnConfig {
        bot_id: bot_a.id.to_string(),
        run_id: new_uuid_v7(),
        ..Default::default()
    };
    let deny_exec = ent_bridge
        .execute_plugin_tool(
            "call-signal-ent-deny-1",
            "signal:list_contacts",
            &json!({}),
            &ent_turn_cfg,
        )
        .await
        .expect_err("enterprise policy must deny Signal tool execution in DbPluginToolBridge");
    assert_eq!(deny_exec.code(), ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);
}

#[tokio::test]
async fn portable_archive_resets_signal_to_needs_auth_and_handover_strips_personal_signal_pg() {
    let admin_pool = setup_pool().await;
    let base_url = test_db_url();
    let db_prefix = match base_url.rfind('/') {
        Some(idx) => base_url[..idx].to_owned(),
        None => panic!("unexpected TEST_DATABASE_URL format"),
    };
    let src_db_name = format!("botseat_sig_archive_src_{}", new_uuid_v7().simple());
    let dst_db_name = format!("botseat_sig_archive_dst_{}", new_uuid_v7().simple());
    sqlx::query(&format!("CREATE DATABASE {src_db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {dst_db_name}"))
        .execute(&admin_pool)
        .await
        .unwrap();

    let src_pool = PgPoolFactory::connect(&format!("{db_prefix}/{src_db_name}"), 4)
        .await
        .unwrap();
    let dst_pool = PgPoolFactory::connect(&format!("{db_prefix}/{dst_db_name}"), 4)
        .await
        .unwrap();
    run_migrations(&src_pool).await.unwrap();
    run_migrations(&dst_pool).await.unwrap();

    let td = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let sig_id = new_uuid_v7();
    let ak = plugin_account_key(&sig_id.to_string());

    // Place private Signal state outside asset_root so Portable Archive never captures it
    let asset_root = td.path().join("assets");
    let private_state = td.path().join("plugin-state").join("signal").join(&ak);
    fs::create_dir_all(&asset_root).unwrap();
    fs::create_dir_all(&private_state).unwrap();
    fs::write(private_state.join("store.json"), b"{\"secret\":true}").unwrap();

    Spec010PluginRepo::new(src_pool.clone())
        .insert_connection(&PluginConnection {
            id: sig_id,
            plugin_key: "signal".to_owned(),
            account_label: "My Signal".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": "emp-leaving",
                "persistentState": true,
                "event_cursor": "42"
            }),
            secrets_enc: None,
            device_link_state: Some(json!({ "sessionId": "stale-sig-sess" })),
            poll_lease_owner: Some("worker-1".to_owned()),
            poll_lease_expires_at: Some(now + Duration::seconds(60)),
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Enterprise bot with Signal wake routine -> handover export MUST strip accountKey
    let ent_bot = make_bot(
        "emp-leaving",
        "Enterprise Signal Bot",
        SpaceType::Enterprise,
    );
    Spec005BotRepo::new(src_pool.clone())
        .create_bot_with_dm(&ent_bot)
        .await
        .unwrap();
    Spec005RoutineRepo::new(src_pool.clone())
        .create_routine(&CreateRoutineInput {
            bot_id: Some(ent_bot.id),
            channel_id: None,
            executor_bot_id: Some(ent_bot.id),
            slug: "ent-sig".to_owned(),
            name: "Signal Watcher".to_owned(),
            prompt: "Watch Signal".to_owned(),
            schedule_kind: RoutineScheduleKind::Event,
            cron_expression: None,
            interval_seconds: None,
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({
                "type": "plugin",
                "plugin": "signal",
                "accountKey": ak,
                "events": ["message.received"],
                "allMessages": true
            }),
            enabled: true,
            next_run_at: None,
        })
        .await
        .unwrap();

    let ho_repo = Spec011HandoverRepo::new(src_pool.clone());
    ho_repo
        .freeze_bot(ent_bot.id, Some("offboarding"))
        .await
        .unwrap();
    let bundle = ho_repo
        .export_bot_bundle(
            &format!("ho-sig-{}", new_uuid_v7().simple()),
            &format!("idem-sig-{}", new_uuid_v7().simple()),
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
    assert!(trig.get("accountKey").is_none());
    assert_eq!(trig["requiresRebind"], json!(true));
    let bundle_json = serde_json::to_string(&bundle).unwrap();
    assert!(
        !bundle_json.contains(&ak),
        "Handover bundle must never contain predecessor Signal accountKey"
    );

    // Portable Archive export & import:
    // - Archive does NOT contain private_state files
    // - Imported Signal connection is reset to needs_auth with cleared cursor/device_link/lease
    let auth_secret = b"archive-secret-0107-32bytes-key!".to_vec();
    let archive_dir = td.path().join("archive");
    PortableArchive::export_from_v2(
        &src_pool,
        &archive_dir,
        &ExportOptions {
            auth_secret: auth_secret.clone(),
            control_token: None,
            asset_root: Some(asset_root.clone()),
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: None,
            companion_volumes: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert!(!archive_dir.join("assets").join("store.json").exists());

    let dst_assets = td.path().join("dst-assets");
    fs::create_dir_all(&dst_assets).unwrap();
    PortableArchive::import_into(
        &dst_pool,
        &archive_dir,
        &ImportOptions {
            target_auth_secret: auth_secret,
            source_auth_secret: None,
            asset_root: dst_assets,
        },
    )
    .await
    .unwrap();

    let imported = Spec010PluginRepo::new(dst_pool.clone())
        .get_connection(sig_id)
        .await
        .unwrap()
        .expect("imported signal connection");
    assert_eq!(imported.status, PluginConnectionStatus::NeedsAuth);
    assert!(imported.device_link_state.is_none());
    assert!(imported.poll_lease_owner.is_none());
    assert!(imported.poll_lease_expires_at.is_none());
    assert!(imported.config.get("event_cursor").is_none());

    dst_pool.close().await;
    src_pool.close().await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {dst_db_name}"))
        .execute(&admin_pool)
        .await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {src_db_name}"))
        .execute(&admin_pool)
        .await;
}
