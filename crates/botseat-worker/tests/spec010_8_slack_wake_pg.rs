//! PG17 integration tests for `Spec 010.8` (Slack personal-account new-message wake & isolation):
//! - Long-poll Slack event delivery via `PersistentConnectorSupervisor` (zero `botseat-computer`)
//!   with encrypted secrets injected strictly over the private stdio `initialize` pipe (NEVER in
//!   child `os.environ` or `supervisor.json`)
//! - New-message wake by channel (`C...`), DM (`D...`), and whole workspace (`allMessages: true`)
//! - Account isolation, owner isolation, `subscription_since` backlog watermark, and deduplication
//! - Expired-session detection during long-poll auto-transitions PG17 connection to `needs_auth`,
//!   stores raw error code (`"invalid_auth"`), and invokes `WakeupCallback` immediately
//! - Daemon-restart restore: `restore_persisted()` skips `slack-stealth` (`autoStart: false`) and
//!   `spawn_long_poll_supervisor` recovers from PG17 automatically; FP-082-denied connections are
//!   skipped without retry storms
//! - Tier 3 `DbPluginToolBridge` read-only filtering (`SLACK_READ_ONLY=true`) & host-only isolation
//! - `PortableArchive` strips `secrets_enc` & Slack session metadata on BOTH export AND import
//! - `Spec011HandoverRepo::export_bot_bundle` contains ZERO secrets and strips predecessor `accountKey`

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PluginConnectionStatus, RoutineScheduleKind, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection};
use botseat_core::plugin_triggers::{SLACK_STEALTH_PLUGIN_KEY, plugin_account_key};
use botseat_core::{CoreError, EnterprisePluginPolicyHook, PluginPolicyRequest};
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
use tokio_util::sync::CancellationToken;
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

fn write_mock_slack_connector(
    dir: &Path,
    events_file: &Path,
    expired_flag: &Path,
    poll_count_file: Option<&Path>,
) -> PathBuf {
    let script = dir.join(format!(
        "mock-slack-connector-{}.py",
        new_uuid_v7().simple()
    ));
    let poll_count_str = poll_count_file
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let code = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading

events_path = {events_path:?}
expired_path = {expired_path:?}
poll_count_path = {poll_count_path:?}
lock = threading.Lock()
private_secrets = {{}}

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
        # Secrets MUST arrive via private stdio pipe, NEVER via child os.environ!
        assert "SLACK_MCP_XOXC_TOKEN" not in os.environ, "xoxc leaked to env"
        assert "SLACK_MCP_XOXD_TOKEN" not in os.environ, "xoxd leaked to env"
        sec = params.get("_botseatPrivateSecrets") or {{}}
        private_secrets.update(sec)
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
        assert private_secrets.get("SLACK_MCP_XOXC_TOKEN", "").startswith("xoxc-"), "missing private xoxc"
        assert private_secrets.get("SLACK_MCP_XOXD_TOKEN", "").startswith("xoxd-"), "missing private xoxd"
        if name == "slack_poll_events":
            if poll_count_path:
                with lock:
                    n = int(open(poll_count_path).read().strip()) if os.path.exists(poll_count_path) else 0
                    open(poll_count_path, "w").write(str(n + 1))
            if os.path.exists(expired_path):
                send({{"jsonrpc": "2.0", "id": rid, "result": {{
                    "isError": True,
                    "structuredContent": {{"sessionExpired": True, "errorCode": "invalid_auth", "events": []}},
                    "content": [{{"type": "text", "text": "slack_session_expired (invalid_auth)"}}]
                }}}})
                return
            prio = args.get("priorityChannels")
            prio_out = os.path.join(os.path.dirname(events_path), "seen-priority-channels.json")
            open(prio_out, "w").write(json.dumps(prio))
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
    req = json.loads(line)
    if req.get("method") == "initialize":
        handle(req)
    else:
        threading.Thread(target=handle, args=(req,), daemon=True).start()
"#,
        events_path = events_file.display().to_string(),
        expired_path = expired_flag.display().to_string(),
        poll_count_path = poll_count_str,
    );
    fs::write(&script, code).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

struct DenySlackEnterprisePolicyHook;

impl EnterprisePluginPolicyHook for DenySlackEnterprisePolicyHook {
    fn authorize(&self, request: &PluginPolicyRequest) -> Result<(), CoreError> {
        if request.plugin_key.as_deref() == Some(SLACK_STEALTH_PLUGIN_KEY) {
            return Err(CoreError::forbidden(
                "enterprise_plugin_disabled",
                "Slack personal connector disabled by enterprise policy",
            ));
        }
        Ok(())
    }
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
async fn slack_wake_channel_dm_workspace_expiry_restore_fp082_archive_and_handover_pg() {
    let pool = setup_pool().await;
    let td = tempfile::tempdir().unwrap();
    let auth_secret = b"test-secret-0108-worker-32bytes!!".to_vec();
    let state_root = td.path().join("plugin-state");
    let media_root = td.path().join("plugin-media");
    let supervisor = Arc::new(
        PersistentConnectorSupervisor::new(state_root.clone(), media_root.clone()).unwrap(),
    );

    let events_file = td.path().join("slack-events.json");
    let expired_flag = td.path().join("slack-expired.flag");
    let script = write_mock_slack_connector(td.path(), &events_file, &expired_flag, None);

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

    let wakeup_hits = Arc::new(AtomicUsize::new(0));
    let wakeup_cb: botseat_worker::runtime::WakeupCallback = {
        let hits = Arc::clone(&wakeup_hits);
        Arc::new(move || {
            hits.fetch_add(1, Ordering::SeqCst);
        })
    };

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-slack-test", auth_secret.clone())
            .with_connector_supervisor(Arc::clone(&supervisor))
            .with_wakeup(Some(wakeup_cb.clone()));
    let conn_live = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    let outcome = coord
        .poll_long_poll_connection_once(&conn_live, 0, Utc::now())
        .await
        .unwrap();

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

    // Verify worker forwarded routine-watched channel/DM IDs as `priorityChannels` to slack_poll_events
    let seen_prio: Vec<String> = serde_json::from_str(
        &fs::read_to_string(td.path().join("seen-priority-channels.json")).unwrap(),
    )
    .unwrap();
    assert!(seen_prio.contains(&"C0123456789".to_owned()));
    assert!(seen_prio.contains(&"D0987654321".to_owned()));

    // Verify supervisor.json on disk contains ZERO secret tokens and `autoStart: false`!
    let (_, acct_dir) = supervisor
        .account_state_dir(SLACK_STEALTH_PLUGIN_KEY, &conn_a.to_string())
        .unwrap();
    let raw_sup = fs::read_to_string(acct_dir.join("supervisor.json")).unwrap();
    assert!(!raw_sup.contains("xoxc-worker-wake-secret"));
    assert!(!raw_sup.contains("xoxd-worker-wake-cookie"));
    let sup_val: Value = serde_json::from_str(&raw_sup).unwrap();
    assert_eq!(sup_val["autoStart"], json!(false));

    // Daemon-restart restore test (Finding #12):
    // 1. Stop current supervisor, spin up a brand new supervisor pointing at the same state_root
    // 2. Call `restore_persisted()` -> skips slack-stealth (autoStart=false, restored == 0)
    // 3. Push event #4 and start `spawn_long_poll_supervisor` -> recovers from PG17 automatically!
    supervisor.stop_all().await;
    let restarted_sup = Arc::new(
        PersistentConnectorSupervisor::new(state_root.clone(), media_root.clone()).unwrap(),
    );
    let restored_from_disk = restarted_sup.restore_persisted().await;
    assert_eq!(
        restored_from_disk, 0,
        "slack-stealth must not auto-start blindly from supervisor.json without PG17 secrets"
    );

    let post_restart_ts = (Utc::now() + Duration::seconds(5)).to_rfc3339();
    fs::write(
        &events_file,
        serde_json::to_vec(&json!([
            {
                "seq": 4,
                "event": {
                    "id": "ev-after-restart",
                    "eventType": "message.received",
                    "resourceId": "C0123456789",
                    "actor": "U0111ALICE",
                    "text": "Delivered after daemon restart recovery",
                    "receivedAt": post_restart_ts
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    // Clear poll lease so the restarted worker acquires it immediately
    sqlx::query("UPDATE plugin_connections SET poll_lease_owner = NULL, poll_lease_expires_at = NULL WHERE id = $1")
        .bind(conn_a)
        .execute(&pool)
        .await
        .unwrap();

    let restarted_coord = Arc::new(
        Spec010BackgroundCoordinator::new(
            pool.clone(),
            "worker-slack-restarted",
            auth_secret.clone(),
        )
        .with_connector_supervisor(Arc::clone(&restarted_sup))
        .with_wakeup(Some(wakeup_cb)),
    );
    let lp_cancel = CancellationToken::new();
    let lp_handle = Arc::clone(&restarted_coord)
        .spawn_long_poll_supervisor(lp_cancel.clone(), Arc::new(|| true));

    let mut recovered = false;
    for _ in 0..40 {
        if count_execs(r_channel.id).await >= 2 {
            recovered = true;
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(200)).await;
    }
    lp_cancel.cancel();
    let _ = lp_handle.await;
    assert!(
        recovered,
        "spawn_long_poll_supervisor must recover ready Slack connection from PG17 after daemon restart"
    );

    // Disable channel/DM routines and verify worker explicitly sends `"priorityChannels": []`
    // so the connector clears previously pinned priority channels (MINOR-2).
    sqlx::query("UPDATE routines SET enabled = false WHERE id IN ($1, $2)")
        .bind(r_channel.id)
        .bind(r_dm.id)
        .execute(&pool)
        .await
        .unwrap();
    let conn_before_clear = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    let _ = restarted_coord
        .poll_long_poll_connection_once(&conn_before_clear, 0, Utc::now() + Duration::seconds(45))
        .await
        .unwrap();
    let cleared_prio: Vec<String> = serde_json::from_str(
        &fs::read_to_string(td.path().join("seen-priority-channels.json")).unwrap(),
    )
    .expect("priorityChannels must be explicitly sent as [] (not omitted/null) when empty");
    assert!(
        cleared_prio.is_empty(),
        "expected empty priorityChannels after disabling channel/DM routines, got {cleared_prio:?}"
    );

    // FP-082 skip test (Finding #12): an enterprise-denied Slack connection must be skipped
    // without spawning a retry loop!
    let fp082_poll_count = td.path().join("fp082-polls.txt");
    let fp082_script = write_mock_slack_connector(
        td.path(),
        &events_file,
        &expired_flag,
        Some(&fp082_poll_count),
    );
    let owner_ent = format!("slack-owner-ent-{}", new_uuid_v7().simple());
    let conn_denied = new_uuid_v7();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: conn_denied,
            plugin_key: SLACK_STEALTH_PLUGIN_KEY.to_owned(),
            account_label: "Denied Enterprise Slack".to_owned(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner_ent,
                "persistentState": true,
                "command": "python3",
                "args": [fp082_script.display().to_string()],
                "runtime_generation": 1,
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
    plugin_repo
        .set_connection_secrets(
            conn_denied,
            &auth_secret,
            &json!({
                "SLACK_BROWSER_TOKEN": "xoxc-denied-secret-11111",
                "SLACK_SESSION_COOKIE": "xoxd-denied-cookie-22222",
            }),
        )
        .await
        .unwrap();

    let denied_coord = Arc::new(
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-fp082-test", auth_secret.clone())
            .with_connector_supervisor(Arc::clone(&restarted_sup))
            .with_enterprise_policy(
                Some("ent-test".to_owned()),
                Arc::new(DenySlackEnterprisePolicyHook),
            ),
    );
    let fp_cancel = CancellationToken::new();
    let fp_handle =
        Arc::clone(&denied_coord).spawn_long_poll_supervisor(fp_cancel.clone(), Arc::new(|| true));
    tokio::time::sleep(StdDuration::from_millis(600)).await;
    fp_cancel.cancel();
    let _ = fp_handle.await;
    assert!(
        !fp082_poll_count.exists(),
        "FP-082 denied Slack connection must be skipped and never polled"
    );

    // Verify Tier 3 DbPluginToolBridge respects SLACK_READ_ONLY=true and hides slack_poll_events
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.clone(),
        owner_a.clone(),
        SpaceType::Personal,
        None,
    )
    .with_connector_supervisor(Arc::clone(&restarted_sup));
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

    // Verify expired session during long-poll auto-transitions DB connection to needs_auth,
    // stores the RAW error code ("invalid_auth"), and invokes WakeupCallback immediately!
    let hits_before = wakeup_hits.load(Ordering::SeqCst);
    fs::write(&expired_flag, b"expired").unwrap();
    let conn_after_cursor = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    let exp_err = restarted_coord
        .poll_long_poll_connection_once(&conn_after_cursor, 0, Utc::now() + Duration::seconds(90))
        .await
        .unwrap_err();
    assert_eq!(exp_err.code(), "slack_session_expired");
    assert!(
        wakeup_hits.load(Ordering::SeqCst) > hits_before,
        "mark_worker_slack_connection_expired must invoke WakeupCallback immediately"
    );
    let conn_expired = plugin_repo.get_connection(conn_a).await.unwrap().unwrap();
    assert_eq!(conn_expired.status, PluginConnectionStatus::NeedsAuth);
    assert_eq!(conn_expired.config["sessionHealth"], "expired");
    assert_eq!(
        conn_expired.config["sessionExpiredReason"], "invalid_auth",
        "sessionExpiredReason must record the raw error code, not a formatted sentence"
    );
    let event_err_code: String = sqlx::query_scalar(
        "SELECT payload->>'errorCode' FROM events WHERE entity_id = $1 AND topic = $2 ORDER BY sequence DESC LIMIT 1",
    )
    .bind(conn_a.to_string())
    .bind(botseat_core::event_topics::PLUGIN_CONNECTION_DISCONNECTED)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event_err_code, "invalid_auth");

    // Verify Enterprise Handover strips predecessor slack-stealth accountKey, marks requiresRebind,
    // and contains ZERO Slack secrets anywhere in the exported bundle!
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
    let bundle_json = serde_json::to_string(&bundle).unwrap();
    assert!(!bundle_json.contains("xoxc-"));
    assert!(!bundle_json.contains("xoxd-"));
    assert!(!bundle_json.contains("secrets_enc"));
    assert!(!bundle_json.contains(&ak_a));

    // Verify PortableArchive strips REAL encrypted `secrets_enc` + Slack session metadata on
    // BOTH export AND import (Blocker #1)!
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
                "sessionHealth": "valid",
                "teamId": "T01234567",
                "workspaceName": "Secret Corp",
                "userId": "U000OWNER1",
                "userName": "jackson",
                "lastVerifiedAt": now.to_rfc3339(),
                "authMethod": "chrome_bridge",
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
    // Seed REAL encrypted Slack credentials before export!
    src_plugin_repo
        .set_connection_secrets(
            arch_conn_id,
            &auth_secret,
            &json!({
                "SLACK_BROWSER_TOKEN": "xoxc-archive-must-be-stripped-99999",
                "SLACK_SESSION_COOKIE": "xoxd-archive-must-be-stripped-88888",
            }),
        )
        .await
        .unwrap();
    let seeded_src = src_plugin_repo
        .get_connection(arch_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert!(seeded_src.secrets_enc.is_some());

    let archive_dir = td.path().join("archive");
    PortableArchive::export_from_v2(
        &src_pool,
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

    // Assert exported archive JSONL contains ZERO secrets_enc payload & ZERO session metadata!
    let exported_jsonl =
        fs::read_to_string(archive_dir.join("data/plugin_connections.jsonl")).unwrap();
    assert!(!exported_jsonl.contains("xoxc-"));
    assert!(!exported_jsonl.contains("xoxd-"));
    let exported_row: Value = serde_json::from_str(exported_jsonl.trim()).unwrap();
    assert!(
        exported_row["secrets_enc"].is_null(),
        "exported archive must strip secrets_enc for slack-stealth"
    );
    assert_eq!(exported_row["status"], "needs_auth");
    for stripped_key in [
        "event_cursor",
        "sessionHealth",
        "teamId",
        "workspaceName",
        "userId",
        "userName",
        "lastVerifiedAt",
        "authMethod",
    ] {
        assert!(
            exported_row["config"].get(stripped_key).is_none(),
            "exported archive config must strip {stripped_key}"
        );
    }

    // Also test import-side defense independently of export: inject a non-null un-decryptable
    // `secrets_enc` payload (plus session metadata) directly into `data/plugin_connections.jsonl`
    // and update its manifest checksum; `import_into` MUST strip `secrets_enc` BEFORE
    // `process_encrypted_column` (otherwise decryption of the bogus ciphertext would fail!).
    let mut tampered_row = exported_row.clone();
    tampered_row["secrets_enc"] = json!("\\xdeadbeef0102030405060708");
    tampered_row["status"] = json!("ready");
    tampered_row["config"]["teamId"] = json!("T_TAMPERED");
    let tampered_bytes =
        format!("{}\n", serde_json::to_string(&tampered_row).unwrap()).into_bytes();
    fs::write(
        archive_dir.join("data/plugin_connections.jsonl"),
        &tampered_bytes,
    )
    .unwrap();
    let manifest_path = archive_dir.join("manifest.json");
    let mut manifest_val: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    for key in ["jsonlFiles", "jsonl_files"] {
        if let Some(tables) = manifest_val.get_mut(key).and_then(Value::as_array_mut) {
            for entry in tables {
                if entry.get("table").and_then(Value::as_str) == Some("plugin_connections") {
                    entry["sha256"] = json!(botseat_core::sha256_hex(&tampered_bytes));
                }
            }
        }
    }
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest_val).unwrap(),
    )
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
    assert!(
        imported.secrets_enc.is_none(),
        "imported slack-stealth connection must have secrets_enc = None"
    );
    assert!(imported.poll_lease_owner.is_none());
    for stripped_key in [
        "event_cursor",
        "sessionHealth",
        "teamId",
        "workspaceName",
        "userId",
        "userName",
        "lastVerifiedAt",
        "authMethod",
    ] {
        assert!(
            imported.config.get(stripped_key).is_none(),
            "imported config must clear {stripped_key}"
        );
    }

    src_pool.close().await;
    dst_pool.close().await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {src_db_name}"))
        .execute(&pool)
        .await;
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {dst_db_name}"))
        .execute(&pool)
        .await;

    restarted_sup.stop_all().await;
}
