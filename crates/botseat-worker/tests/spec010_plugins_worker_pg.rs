//! Ephemeral PG17 integration tests for Spec 010 `botseat-worker` background engines:
//! - `PluginEventPoller` (lease exclusivity, namespaced ID, `<plugin_event>` escaping, `-32601` 15m quiet backoff)
//! - `ExternalInboundPoller` / `ExternalDeliveryService` / `ExternalReminderService`
//! - `PluginWorkSyncer` (7-state reducer, Bot attribution folding, `plugin_work.changed`)
//! - `PluginNotificationDispatcher` (concurrency=1, same-platform `delivered_by_conversation` suppression, 429 backoff).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{
    ApprovalStatus, BotStatus, EnterpriseLifecycle, ExternalOutboundStatus, PasswordAlgo,
    PluginConnectionStatus, PluginInvocationStatus, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    Bot, ExternalMessagingBinding, ExternalOutboundDelivery, PluginConnection, PluginInvocation,
    User,
};
use botseat_db::{
    BotRepo, EventLogRepo, IdentityRepo, PgPoolFactory, PublicEventWindow, Spec010PluginRepo,
    run_migrations, validate_test_database_url,
};
use botseat_plugins::external_messaging::{
    ExternalMessageEnvelope, ExternalPeer, ExternalSender, MediaFailure,
};
use botseat_plugins::host_gate::DiscoveredMcpTool;
use botseat_plugins::mcp_client::{
    McpCallResult, McpClientError, McpInitializeResult, McpTransport,
};
use botseat_plugins::work_tracking::RawExternalWorkSession;
use botseat_worker::plugins::{
    DbPluginToolBridge, ExternalDeliveryOutcome, ExternalDeliveryService, ExternalInboundPoller,
    ExternalReminderService, OutboundTransport, PluginEventPoller, PluginEventTriggerConfig,
    PluginNotificationDispatcher, PluginToolBridge, PluginWorkSyncer, PollEventsOutcome,
    validate_plugin_routine_trigger,
};
use botseat_worker::{
    AgentTurnConfig, ModelToolCall, ModelTurnInput, ModelTurnOutput, ModelTurnProvider,
    NativeAgentLoop, NoneDriver, WorkerConfig, WorkerRuntime,
};
use chrono::{Duration, TimeZone, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec010-worker-test-secret-32bytes!";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_w10_{}", &suffix[..12]);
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

async fn seed_owner_and_bot(pool: &PgPool) -> (String, Uuid) {
    seed_owner_and_bot_for(pool, "worker-owner-s10").await
}

async fn seed_owner_and_bot_for(pool: &PgPool, owner_id: &str) -> (String, Uuid) {
    let now = Utc::now();
    let owner_id = owner_id.to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some(owner_id.clone()),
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
            owner_user_id: owner_id.clone(),
            name: "WorkerBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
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
    (owner_id, bot_id)
}

struct MockEventTransport {
    mode: String,
}

#[async_trait]
impl McpTransport for MockEventTransport {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        Ok(McpInitializeResult {
            protocol_version: "2025-03-26".into(),
            server_name: None,
            server_version: None,
            capabilities: json!({}),
        })
    }
    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        Ok(Vec::new())
    }
    async fn call_tool(&self, _tool: &str, _args: Value) -> Result<McpCallResult, McpClientError> {
        if self.mode == "unsupported" {
            return Err(McpClientError::Rpc {
                code: -32601,
                message: "Method not found".into(),
            });
        }
        Ok(McpCallResult {
            content: json!({
                "events": [{
                    "id": "ev-raw-1",
                    "eventType": "state_changed",
                    "resourceId": "light.office",
                    "actor": "sensor",
                    "payload": {"note": "<script>untrusted</script>"}
                }],
                "nextCursor": "cur-next-1"
            }),
            is_error: false,
            raw: json!({}),
        })
    }
}

#[tokio::test]
async fn plugin_event_poller_dispatches_escaped_routine_and_handles_32601_quiet_backoff() {
    let pool = isolated_pg_pool().await;
    let (_owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // Trigger config without resourceIds AND actors MUST fail validation
    assert!(
        validate_plugin_routine_trigger(&PluginEventTriggerConfig {
            resource_ids: vec![],
            actors: vec![],
            events: vec![],
            ..Default::default()
        })
        .is_err()
    );

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "home-assistant".into(),
        account_label: "Home".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({}),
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

    // Seed enabled Routine matching `resourceIds: ["light.office"]`
    let routine_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO routines (
            id, bot_id, slug, name, prompt, schedule_kind, trigger_config, enabled, created_at, updated_at
        )
        VALUES ($1, $2, 'ha-light', 'HA Light Watch', 'Handle light event', 'event', $3, true, now(), now())
        "#,
    )
    .bind(routine_id)
    .bind(bot_id)
    .bind(json!({
        "type": "plugin",
        "resourceIds": ["light.office"],
        "events": ["state_changed"]
    }))
    .execute(&pool)
    .await
    .unwrap();

    let poller_a = PluginEventPoller::new(pool.clone(), "worker-a");
    let poller_b = PluginEventPoller::new(pool.clone(), "worker-b");
    let ok_tr = MockEventTransport { mode: "ok".into() };

    // Worker A acquires lease, dispatches 1 routine, advances cursor
    let out_a = poller_a
        .poll_connection_once(
            conn_id,
            "home-assistant",
            "Home",
            "plugin",
            "_host_events_poll",
            &ok_tr,
            now,
        )
        .await
        .unwrap();
    assert_eq!(
        out_a,
        PollEventsOutcome::Dispatched {
            events_processed: 1,
            routines_triggered: 1,
            cursor_advanced: true,
        }
    );

    // Worker B is blocked by active lease
    let out_b = poller_b
        .poll_connection_once(
            conn_id,
            "home-assistant",
            "Home",
            "plugin",
            "_host_events_poll",
            &ok_tr,
            now,
        )
        .await
        .unwrap();
    assert_eq!(out_b, PollEventsOutcome::LeaseHeldByOther);

    // Verify queued job payload contains escaped `<plugin_event>` block and namespaced eventId
    let payload: Value =
        sqlx::query_scalar("SELECT payload FROM job_queue WHERE queue_name = 'automation' LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        payload["eventId"]
            .as_str()
            .unwrap()
            .starts_with(&format!("plugin:home-assistant:{conn_id}:ev-raw-1"))
    );
    let block = payload["promptBlock"].as_str().unwrap();
    assert!(block.contains("<plugin_event>"));
    assert!(block.contains("\\u003cscript>"));

    // `-32601` triggers 15-minute quiet backoff without marking connection error
    let unsup_tr = MockEventTransport {
        mode: "unsupported".into(),
    };
    let out_q = poller_a
        .poll_connection_once(
            conn_id,
            "home-assistant",
            "Home",
            "plugin",
            "_host_events_poll",
            &unsup_tr,
            now,
        )
        .await
        .unwrap();
    assert!(matches!(out_q, PollEventsOutcome::QuietBackoffUntil(_)));
    assert_eq!(
        repo.get_connection(conn_id).await.unwrap().unwrap().status,
        PluginConnectionStatus::Ready
    );
}

struct MockOutbound {
    calls: Arc<AtomicUsize>,
    behavior: String,
}

#[async_trait]
impl OutboundTransport for MockOutbound {
    async fn deliver(
        &self,
        _connection_id: Uuid,
        _chat_id: &str,
        delivery_key: &str,
        _payload: &Value,
    ) -> ExternalDeliveryOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.behavior.as_str() {
            "timeout" => {
                tokio::time::sleep(StdDuration::from_millis(200)).await;
                ExternalDeliveryOutcome::Delivered {
                    provider_message_id: "too-late".into(),
                }
            }
            _ => ExternalDeliveryOutcome::Delivered {
                provider_message_id: format!("prov-{delivery_key}"),
            },
        }
    }
}

#[tokio::test]
async fn external_messaging_dedup_uncertain_never_resends_reminders_work_sync_and_notifications() {
    let pool = isolated_pg_pool().await;
    let (_owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 9, 15, 0).unwrap();

    // Mock webhook receiver for notification dispatcher
    let notify_hits = Arc::new(AtomicUsize::new(0));
    let nh = Arc::clone(&notify_hits);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/bark",
            post(move |Json(_b): Json<Value>| {
                let nh = Arc::clone(&nh);
                async move {
                    nh.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"code": 200}))
                }
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    let notify_url = format!("http://{addr}/bark");

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "wechat".into(),
        account_label: "My WeChat".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({}),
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
    repo.upsert_messaging_binding(&ExternalMessagingBinding {
        id: new_uuid_v7(),
        platform: "wechat".into(),
        connection_id: conn_id,
        bot_id,
        enabled: true,
        inbound_cursor: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours: Some(24),
        config: json!({"reminderTime": "09:00"}),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // 1. Inbound: rejects non-owner & group, accepts owner direct with degraded media placeholder, dedups repeat, flags conflict
    let poller = ExternalInboundPoller::new(pool.clone(), "worker-ext-1");
    let yesterday = now - Duration::hours(25);
    let batch = vec![
        // Non-owner -> permanently rejected
        ExternalMessageEnvelope {
            ack_cursor: "c1".into(),
            provider_message_id: "m-non-owner".into(),
            peer: ExternalPeer {
                id: "wx1".into(),
                peer_type: "direct".into(),
                display_name: None,
            },
            sender: ExternalSender {
                id: "stranger".into(),
                is_account_owner: false,
                display_name: None,
            },
            text: "hi".into(),
            occurred_at: yesterday,
            media: vec![],
            media_failures: vec![],
        },
        // Valid owner message with 1 failed attachment (degrades gracefully, never drops text)
        ExternalMessageEnvelope {
            ack_cursor: "c2".into(),
            provider_message_id: "m-owner-1".into(),
            peer: ExternalPeer {
                id: "wx1".into(),
                peer_type: "direct".into(),
                display_name: None,
            },
            sender: ExternalSender {
                id: "owner".into(),
                is_account_owner: true,
                display_name: None,
            },
            text: "Check invoice".into(),
            occurred_at: yesterday,
            media: vec![],
            media_failures: vec![MediaFailure {
                kind: "image".into(),
                reason: "decrypt_failed".into(),
                original_name: Some("inv.png".into()),
            }],
        },
        // Exact duplicate -> Duplicate
        ExternalMessageEnvelope {
            ack_cursor: "c3".into(),
            provider_message_id: "m-owner-1".into(),
            peer: ExternalPeer {
                id: "wx1".into(),
                peer_type: "direct".into(),
                display_name: None,
            },
            sender: ExternalSender {
                id: "owner".into(),
                is_account_owner: true,
                display_name: None,
            },
            text: "Check invoice".into(),
            occurred_at: yesterday,
            media: vec![],
            media_failures: vec![],
        },
        // Same provider_message_id, tampered content -> Conflict
        ExternalMessageEnvelope {
            ack_cursor: "c4".into(),
            provider_message_id: "m-owner-1".into(),
            peer: ExternalPeer {
                id: "wx1".into(),
                peer_type: "direct".into(),
                display_name: None,
            },
            sender: ExternalSender {
                id: "owner".into(),
                is_account_owner: true,
                display_name: None,
            },
            text: "Tampered body".into(),
            occurred_at: yesterday,
            media: vec![],
            media_failures: vec![],
        },
    ];
    let rep = poller
        .process_polled_batch(conn_id, batch, now)
        .await
        .unwrap();
    assert_eq!(rep.rejected_permanent, 1);
    assert_eq!(rep.accepted, 1);
    assert_eq!(rep.duplicates, 1);
    assert_eq!(rep.conflicts, 1);
    assert_eq!(rep.cursor_advanced_to.as_deref(), Some("c4"));

    // 2. Daily 24h window reminder sends at most ONCE per day, and short reply `1` suppresses Bot wake!
    let rem_calls = Arc::new(AtomicUsize::new(0));
    let ok_out = MockOutbound {
        calls: Arc::clone(&rem_calls),
        behavior: "ok".into(),
    };
    let reminder_svc = ExternalReminderService::new(pool.clone(), "worker-rem-1");
    assert_eq!(reminder_svc.run_tick(now, &ok_out).await.unwrap(), 1);
    assert_eq!(reminder_svc.run_tick(now, &ok_out).await.unwrap(), 0); // idempotent max 1/day
    assert_eq!(rem_calls.load(Ordering::SeqCst), 1);

    // Owner replies "1" within 36h -> refreshes window without waking Bot
    let renew_rep = poller
        .process_polled_batch(
            conn_id,
            vec![ExternalMessageEnvelope {
                ack_cursor: "c5".into(),
                provider_message_id: "m-renew-1".into(),
                peer: ExternalPeer {
                    id: "wx1".into(),
                    peer_type: "direct".into(),
                    display_name: None,
                },
                sender: ExternalSender {
                    id: "owner".into(),
                    is_account_owner: true,
                    display_name: None,
                },
                text: "1".into(),
                occurred_at: now + Duration::minutes(5),
                media: vec![],
                media_failures: vec![],
            }],
            now + Duration::minutes(5),
        )
        .await
        .unwrap();
    assert_eq!(renew_rep.renewal_suppressed, 1);
    assert_eq!(renew_rep.accepted, 0);

    // 3. Outbound timeout -> `uncertain`, replay MUST NOT resend!
    let mapping = repo
        .get_channel_mapping(conn_id, "wx1")
        .await
        .unwrap()
        .unwrap();
    let timeout_calls = Arc::new(AtomicUsize::new(0));
    let timeout_tr = MockOutbound {
        calls: Arc::clone(&timeout_calls),
        behavior: "timeout".into(),
    };
    let del_svc = ExternalDeliveryService::new(pool.clone(), "worker-del-1")
        .with_timeout(StdDuration::from_millis(50));
    let source_msg_id = new_uuid_v7();
    let d_uncertain = del_svc
        .send_once(
            conn_id,
            mapping.id,
            "wx1",
            "out-timeout-key",
            Some(source_msg_id),
            json!({"text": "hello"}),
            &timeout_tr,
        )
        .await
        .unwrap();
    assert_eq!(d_uncertain.status, ExternalOutboundStatus::Uncertain);
    assert_eq!(timeout_calls.load(Ordering::SeqCst), 1);

    // Replaying same delivery_key returns `uncertain` with 0 additional transport calls!
    let d_replay = del_svc
        .send_once(
            conn_id,
            mapping.id,
            "wx1",
            "out-timeout-key",
            Some(source_msg_id),
            json!({"text": "hello"}),
            &timeout_tr,
        )
        .await
        .unwrap();
    assert_eq!(d_replay.status, ExternalOutboundStatus::Uncertain);
    assert_eq!(timeout_calls.load(Ordering::SeqCst), 1);

    // 4. WorkSyncer: skips subagent/blank, folds Bot attribution, emits `plugin_work.changed`
    repo.begin_invocation(&PluginInvocation {
        id: new_uuid_v7(),
        call_id: "ch-del-1".into(),
        connection_id: Some(conn_id),
        bot_id: Some(bot_id),
        run_id: None,
        tool_name: "delegate_start".into(),
        status: PluginInvocationStatus::Completed,
        duration_ms: Some(10),
        error: None,
        created_at: now,
        completed_at: Some(now),
    })
    .await
    .unwrap();
    let ws = PluginWorkSyncer::new(pool.clone());
    let ws_rep = ws
        .sync_sessions(
            conn_id,
            "codex-host",
            Some("delegate_start"),
            true,
            120,
            vec![
                RawExternalWorkSession {
                    external_id: "sub-skip".into(),
                    scope_id: None,
                    title: None,
                    raw_status: "running".into(),
                    has_pending_question: false,
                    has_pending_permission: false,
                    has_error: false,
                    is_subagent: true,
                    is_blank: false,
                    agent_type: None,
                    agent_icon_data_url: None,
                    revision: 1,
                    extra: json!({}),
                },
                RawExternalWorkSession {
                    external_id: "real-sess-1".into(),
                    scope_id: Some("ws-1".into()),
                    title: Some("Refactor plugins".into()),
                    raw_status: "waiting_owner".into(),
                    has_pending_question: true,
                    has_pending_permission: false,
                    has_error: false,
                    is_subagent: false,
                    is_blank: false,
                    agent_type: Some("codex".into()),
                    agent_icon_data_url: None,
                    revision: 1,
                    extra: json!({"sourceCallId": "ch-del-1"}),
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(ws_rep.skipped, 1);
    assert_eq!(ws_rep.synced, 1);
    assert_eq!(ws_rep.events_emitted, 1);
    assert_eq!(ws_rep.needs_me_surfaced, 0); // folded under handover window!

    let PublicEventWindow::Events { events, .. } = EventLogRepo::new(pool.clone())
        .read_public_after(0, 50)
        .await
        .unwrap()
    else {
        panic!("expected events");
    };
    assert!(
        events
            .iter()
            .any(|e| e.topic == botseat_core::event_topics::PLUGIN_WORK_CHANGED)
    );

    // 5. Notification Dispatcher: same-platform suppression + real HTTP delivery
    let bark_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: bark_conn_id,
        plugin_key: "bark-notify".into(),
        account_label: "iPhone Bark".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "values": { "BARK_SERVER_URL": notify_url },
            "notification_subscription": {
                "enabled": true,
                "categories": ["action", "message"],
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
    repo.set_connection_secrets(
        bark_conn_id,
        AUTH_SECRET,
        &json!({"BARK_DEVICE_KEY": "bark-secret-key"}),
    )
    .await
    .unwrap();

    // Enqueue 1 notification tied to `source_msg_id` (already `uncertain` in external_outbound_deliveries -> suppressed!)
    repo.enqueue_plugin_notification(
        bark_conn_id,
        Some("msg-1"),
        &json!({"category": "message", "title": "Reply", "body": "Hi", "sourceMessageId": source_msg_id}),
    )
    .await
    .unwrap();
    // Enqueue 1 normal action notification -> delivered via HTTP
    repo.enqueue_plugin_notification(
        bark_conn_id,
        Some("act-1"),
        &json!({"category": "action", "title": "Approve", "body": "Please review"}),
    )
    .await
    .unwrap();

    let dispatcher = PluginNotificationDispatcher::new(pool.clone(), AUTH_SECRET.to_vec());
    let t1 = dispatcher.run_tick(now).await.unwrap();
    assert_eq!(t1.suppressed_same_platform, 1);
    let t2 = dispatcher.run_tick(now).await.unwrap();
    assert_eq!(t2.delivered, 1);
    assert_eq!(notify_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn worker_runtime_periodic_loop_drives_spec010_notifications_and_uncertain_recovery() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // Real local HTTP receiver for Bark notification
    let hits = Arc::new(AtomicUsize::new(0));
    let h = Arc::clone(&hits);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/bark-auto",
            post(move |Json(_b): Json<Value>| {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"code": 200}))
                }
            }),
        );
        let _ = axum::serve(listener, app).await;
    });

    // Seed ready Bark connection + pending notification
    let bark_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: bark_conn_id,
        plugin_key: "bark-notify".into(),
        account_label: "Runtime Bark".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": { "BARK_SERVER_URL": format!("http://{addr}/bark-auto") },
            "notification_subscription": {
                "enabled": true,
                "categories": ["action"],
                "messageLevel": "all"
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
    repo.set_connection_secrets(
        bark_conn_id,
        AUTH_SECRET,
        &json!({"BARK_DEVICE_KEY": "bark-rt-key"}),
    )
    .await
    .unwrap();
    repo.enqueue_plugin_notification(
        bark_conn_id,
        Some("rt-1"),
        &json!({"category": "action", "title": "Auto Tick", "body": "Driven by WorkerRuntime"}),
    )
    .await
    .unwrap();

    // Seed an expired `sending` row in `external_outbound_deliveries`
    let ext_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: ext_conn_id,
        plugin_key: "wechat".into(),
        account_label: "Runtime WeChat".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({"ownerUserId": owner_id}),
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
    let botseat_db::InboundReceiptOutcome::Accepted { mapping_id, .. } = repo
        .ingest_inbound_message_atomic(
            "wechat",
            ext_conn_id,
            bot_id,
            &owner_id,
            "wx-rt-peer",
            "wx-rt-msg-1",
            "hash-rt-1",
            "hello",
            &json!({}),
            now,
            false,
        )
        .await
        .unwrap()
    else {
        panic!("expected Accepted");
    };
    let (created_del, _) = repo
        .create_or_get_outbound_delivery(&ExternalOutboundDelivery {
            id: new_uuid_v7(),
            connection_id: ext_conn_id,
            mapping_id,
            delivery_key: "rt-expired-sending-1".into(),
            source_message_id: None,
            status: ExternalOutboundStatus::Pending,
            lease_owner: None,
            lease_expires_at: None,
            provider_message_id: None,
            payload: json!({"text": "stale"}),
            attempts: 0,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    repo.claim_outbound_for_sending(created_del.id, "dead-worker", 120)
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE external_outbound_deliveries SET lease_expires_at = now() - interval '10 seconds' WHERE id = $1",
    )
    .bind(created_del.id)
    .execute(&pool)
    .await
    .unwrap();

    // Start real WorkerRuntime WITHOUT calling any Spec 010 service manually!
    let cfg = WorkerConfig {
        auth_secret: AUTH_SECRET.to_vec(),
        plugin_poll_interval: StdDuration::from_millis(80),
        ..WorkerConfig::default()
    };
    let worker = Arc::new(WorkerRuntime::new(pool.clone(), cfg, None, None, None));
    let cancel = CancellationToken::new();
    let handle = worker.start(cancel.clone());

    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(3);
    loop {
        let delivered = hits.load(Ordering::SeqCst) == 1;
        let del_state = repo
            .get_outbound_delivery_by_key("rt-expired-sending-1")
            .await
            .unwrap()
            .unwrap()
            .status;
        if delivered && del_state == ExternalOutboundStatus::Uncertain {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "WorkerRuntime periodic spec010-plugins loop did not settle in time (hits={}, status={:?})",
            hits.load(Ordering::SeqCst),
            del_state
        );
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }

    cancel.cancel();
    assert!(handle.wait_drained(StdDuration::from_secs(5)).await);
}

struct InspectingPluginModel {
    step: AtomicUsize,
}

#[async_trait]
impl ModelTurnProvider for InspectingPluginModel {
    async fn next_turn(
        &self,
        input: &ModelTurnInput,
    ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
        let s = self.step.fetch_add(1, Ordering::SeqCst);
        if s == 0 {
            // Dynamic plugin tools (and host-only tools) MUST NEVER be appended to immutable
            // top-level `available_tools` (`Spec 004.2` §3.2.1); they are accessed via Tier 3 `FindTools` + `CallTool`.
            assert!(
                !input
                    .available_tools
                    .iter()
                    .any(|t| t.name.contains("_host_secret") || t.name.starts_with("custom-demo:"))
            );
            assert!(input.available_tools.iter().any(|t| t.name == "FindTools"));
            assert!(input.available_tools.iter().any(|t| t.name == "CallTool"));
            Ok(ModelTurnOutput {
                assistant_text: None,
                tool_calls: vec![ModelToolCall {
                    call_id: "call-find-custom-demo".into(),
                    tool_name: "FindTools".into(),
                    arguments: json!({"namespace": "custom-demo"}),
                }],
                waiting_for_user_input: false,
                estimated_tokens_used: 32,
                finish_reason: None,
            })
        } else if s == 1 {
            // Top-level `available_tools` still never mutates after `FindTools`.
            assert!(
                !input
                    .available_tools
                    .iter()
                    .any(|t| t.name.starts_with("custom-demo:"))
            );
            let joined = input
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            // Host-only tool MUST NEVER be surfaced even inside `FindTools`!
            assert!(!joined.contains("_host_secret"));
            assert!(joined.contains("custom-demo:read_info"));
            assert!(joined.contains("custom-demo:mutate_info"));
            Ok(ModelTurnOutput {
                assistant_text: None,
                tool_calls: vec![
                    ModelToolCall {
                        call_id: "call-agent-read".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({
                            "namespace": "custom-demo",
                            "tool": "read_info",
                            "arguments": {"q": "status"}
                        }),
                    },
                    ModelToolCall {
                        call_id: "call-agent-write".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({
                            "namespace": "custom-demo",
                            "tool": "custom-demo:mutate_info",
                            "arguments": {"x": 1}
                        }),
                    },
                ],
                waiting_for_user_input: false,
                estimated_tokens_used: 64,
                finish_reason: None,
            })
        } else {
            let joined = input
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined.contains("live-mcp-read-ok"));
            assert!(joined.contains("plugin_tool_approval_required"));
            Ok(ModelTurnOutput {
                assistant_text: Some("Plugin tools verified via bridge".into()),
                tool_calls: vec![],
                waiting_for_user_input: false,
                estimated_tokens_used: 32,
                finish_reason: Some("stop".into()),
            })
        }
    }
}

#[tokio::test]
async fn native_agent_loop_with_plugin_bridge_hides_host_tools_and_gates_writes() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/mcp",
            post(|Json(b): Json<Value>| async move {
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": b["id"],
                    "result": {
                        "content": [{"type": "text", "text": "live-mcp-read-ok"}]
                    }
                }))
            }),
        );
        let _ = axum::serve(listener, app).await;
    });

    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "custom-demo".into(),
        account_label: "Demo MCP".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "url": format!("http://{addr}/mcp"),
            "tool_snapshot": [
                {
                    "name": "read_info",
                    "description": "Read info",
                    "inputSchema": {"type": "object"},
                    "annotations": {"readOnlyHint": true}
                },
                {
                    "name": "mutate_info",
                    "description": "Mutate info",
                    "inputSchema": {"type": "object"},
                    "annotations": {"readOnlyHint": false}
                },
                {
                    "name": "_host_secret",
                    "description": "Must never leak",
                    "inputSchema": {"type": "object"},
                    "_meta": {"hostOnly": true}
                }
            ]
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

    let bridge = Arc::new(DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id,
        SpaceType::Personal,
        None,
    ));
    let mut loop_runner = NativeAgentLoop::new(
        Arc::new(InspectingPluginModel {
            step: AtomicUsize::new(0),
        }),
        Arc::new(NoneDriver),
    )
    .with_plugin_tool_bridge(bridge);

    let outcome = loop_runner
        .run_turn(
            &AgentTurnConfig {
                bot_id: bot_id.to_string(),
                ..AgentTurnConfig::default()
            },
            "Inspect demo plugin",
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.final_text, "Plugin tools verified via bridge");

    // R-3: Verify read invocation was audited in `plugin_invocations`
    let read_inv = repo
        .get_invocation_by_call_id("call-agent-read")
        .await
        .unwrap()
        .expect("read invocation must be recorded in plugin_invocations");
    assert_eq!(read_inv.status, PluginInvocationStatus::Completed);
    assert_eq!(read_inv.bot_id, Some(bot_id));
    assert_eq!(read_inv.connection_id, Some(conn_id));

    // R-3: Verify write tool created real `approval_requests` row + linked `bot_dm` approval card
    let write_appr = repo
        .get_approval_by_source_call_id("call-agent-write")
        .await
        .unwrap()
        .expect("write approval must be persisted in approval_requests");
    assert_eq!(write_appr.status, ApprovalStatus::ApprovalPending);
    assert!(write_appr.channel_id.is_some());
    assert!(write_appr.message_id.is_some());

    // Owner approves -> replaying exact `call-agent-write` + args consumes approval & executes!
    repo.approve_request(write_appr.id, "worker-owner-s10", None, None)
        .await
        .unwrap()
        .unwrap();
    let cfg_replay = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    };
    let bridge_replay = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        "worker-owner-s10",
        SpaceType::Personal,
        None,
    );
    let exec_after_approve = bridge_replay
        .execute_plugin_tool(
            "call-agent-write",
            "custom-demo:mutate_info",
            &json!({"x": 1}),
            &cfg_replay,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(exec_after_approve.contains("live-mcp-read-ok"));
    let write_inv = repo
        .get_invocation_by_call_id("call-agent-write")
        .await
        .unwrap()
        .expect("approved write invocation must be recorded");
    assert_eq!(write_inv.status, PluginInvocationStatus::Completed);

    // Replaying consumed callId a second time MUST fail (`approval_already_consumed`)
    let second_err = bridge_replay
        .execute_plugin_tool(
            "call-agent-write",
            "custom-demo:mutate_info",
            &json!({"x": 1}),
            &cfg_replay,
        )
        .await
        .unwrap_err();
    assert_eq!(second_err.code(), "approval_already_consumed");
}

#[tokio::test]
async fn bot_plugin_bridge_disambiguates_multi_account_connections_r4() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new()
            .route(
                "/mcp-a",
                post(|Json(b): Json<Value>| async move {
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": b["id"],
                        "result": {"content": [{"type": "text", "text": "from-acct-a"}]}
                    }))
                }),
            )
            .route(
                "/mcp-b",
                post(|Json(b): Json<Value>| async move {
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": b["id"],
                        "result": {"content": [{"type": "text", "text": "from-acct-b"}]}
                    }))
                }),
            );
        let _ = axum::serve(listener, app).await;
    });

    let conn_a = new_uuid_v7();
    let conn_b = new_uuid_v7();
    for (cid, label, path) in [
        (conn_a, "Account A", "/mcp-a"),
        (conn_b, "Account B", "/mcp-b"),
    ] {
        repo.insert_connection(&PluginConnection {
            id: cid,
            plugin_key: "multi-mcp".into(),
            account_label: label.into(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": owner_id,
                "url": format!("http://{addr}{path}"),
                "tool_snapshot": [{
                    "name": "ping",
                    "description": "Ping account",
                    "inputSchema": {"type": "object"},
                    "annotations": {"readOnlyHint": true}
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
    }

    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id,
        SpaceType::Personal,
        None,
    );
    let visible = bridge.visible_plugin_tools("").await.unwrap();
    let tool_names: Vec<&str> = visible.iter().map(|t| t.name.as_str()).collect();
    assert!(tool_names.contains(&format!("multi-mcp@{conn_a}:ping").as_str()));
    assert!(tool_names.contains(&format!("multi-mcp@{conn_b}:ping").as_str()));

    let cfg = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    };

    // Unqualified call when 2 ready accounts exist MUST return `ambiguous_plugin_connection`
    let ambig = bridge
        .execute_plugin_tool("call-multi-ambig", "multi-mcp:ping", &json!({}), &cfg)
        .await
        .unwrap_err();
    assert_eq!(ambig.code(), "ambiguous_plugin_connection");

    // Qualified tool name routes strictly to Account A
    let res_a = bridge
        .execute_plugin_tool(
            "call-multi-a",
            &format!("multi-mcp@{conn_a}:ping"),
            &json!({}),
            &cfg,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(res_a.contains("from-acct-a"));

    // `_connectionId` argument routes strictly to Account B
    let res_b = bridge
        .execute_plugin_tool(
            "call-multi-b",
            "multi-mcp:ping",
            &json!({"_connectionId": conn_b.to_string()}),
            &cfg,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(res_b.contains("from-acct-b"));
}

#[tokio::test]
async fn spec016_outbound_entries_degrade_rich_blocks_before_delivery() {
    use std::sync::Mutex;

    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    let rich = "周报如下：\n```chart\n{\"type\":\"hbar\",\"title\":\"内存\",\"unit\":\"GB\",\"data\":[{\"label\":\"Mac Studio\",\"value\":192}]}\n```\n```html-preview\n<div>preview</div>\n```";

    // 1. ExternalDeliveryService::send_once degrades payload before transport.deliver
    struct CaptureOutboundTransport {
        seen: Arc<Mutex<Vec<Value>>>,
    }
    #[async_trait]
    impl OutboundTransport for CaptureOutboundTransport {
        async fn deliver(
            &self,
            _connection_id: Uuid,
            _external_chat_id: &str,
            _delivery_key: &str,
            payload: &Value,
        ) -> ExternalDeliveryOutcome {
            self.seen.lock().unwrap().push(payload.clone());
            ExternalDeliveryOutcome::Delivered {
                provider_message_id: "ext-msg-rich-1".into(),
            }
        }
    }

    let ext_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: ext_conn_id,
        plugin_key: "wechat".into(),
        account_label: "WX".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "ownerUserId": owner_id }),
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
    let botseat_db::InboundReceiptOutcome::Accepted { mapping_id, .. } = repo
        .ingest_inbound_message_atomic(
            "wechat",
            ext_conn_id,
            bot_id,
            &owner_id,
            "peer-rich-1",
            "wx-in-rich-1",
            "hash-rich-1",
            "hi",
            &json!({}),
            now,
            false,
        )
        .await
        .unwrap()
    else {
        panic!("expected Accepted");
    };

    let seen_ext = Arc::new(Mutex::new(Vec::<Value>::new()));
    let transport = CaptureOutboundTransport {
        seen: Arc::clone(&seen_ext),
    };
    let delivery_svc = ExternalDeliveryService::new(pool.clone(), "worker-rich-1");
    let delivered = delivery_svc
        .send_once(
            ext_conn_id,
            mapping_id,
            "peer-rich-1",
            "rich-deliv-1",
            None,
            json!({ "text": rich }),
            &transport,
        )
        .await
        .unwrap();
    assert_eq!(delivered.status, ExternalOutboundStatus::Delivered);
    let sent_text = seen_ext.lock().unwrap()[0]["text"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(sent_text.contains("Mac Studio：192 GB"), "got: {sent_text}");
    assert!(sent_text.contains("[HTML 内容，请在 BotSeat 中查看]"));
    assert!(!sent_text.contains("```chart"));

    // 2. PluginNotificationDispatcher::run_tick degrades body before webhook delivery
    let captured_webhook = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured_mcp = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let wh_clone = Arc::clone(&captured_webhook);
    let mcp_clone = Arc::clone(&captured_mcp);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/notify",
                axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
                    let wh = Arc::clone(&wh_clone);
                    async move {
                        wh.lock().unwrap().push(b);
                        axum::Json(json!({ "errcode": 0, "errmsg": "ok" }))
                    }
                }),
            )
            .route(
                "/mcp",
                axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
                    let mcp = Arc::clone(&mcp_clone);
                    async move {
                        let name = b["params"]["name"].as_str().unwrap_or("").to_owned();
                        let args = b["params"]["arguments"].clone();
                        mcp.lock().unwrap().push((name, args));
                        axum::Json(json!({
                            "jsonrpc": "2.0",
                            "id": b["id"],
                            "result": { "content": [{ "type": "text", "text": "ok" }] }
                        }))
                    }
                }),
            );
        let _ = axum::serve(listener, app).await;
    });

    let notify_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: notify_conn_id,
        plugin_key: "dingtalk-notify".into(),
        account_label: "DT Notify".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "notification_subscription": {
                "enabled": true,
                "categories": ["action"],
                "messageLevel": "all"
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
    repo.set_connection_secrets(
        notify_conn_id,
        AUTH_SECRET,
        &json!({
            "DINGTALK_WEBHOOK_URL": format!("http://{addr}/notify"),
            "DINGTALK_WEBHOOK_SECRET": "sec-dt-pg-1"
        }),
    )
    .await
    .unwrap();
    repo.enqueue_plugin_notification(
        notify_conn_id,
        Some("rich-notify-1"),
        &json!({ "title": "Weekly", "body": rich, "category": "action", "settled": true }),
    )
    .await
    .unwrap();

    let notify_dispatcher = PluginNotificationDispatcher::new(pool.clone(), AUTH_SECRET.to_vec());
    let notify_report = notify_dispatcher.run_tick(now).await.unwrap();
    assert_eq!(notify_report.delivered, 1);
    let wh_body = captured_webhook.lock().unwrap()[0].to_string();
    assert!(wh_body.contains("Mac Studio：192 GB"), "got: {wh_body}");
    assert!(!wh_body.contains("```chart"));

    // 3. DbPluginToolBridge degrades recognized outbound messaging MCP tools only,
    //    and leaves arbitrary MCP tools completely untouched.
    let mcp_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: mcp_conn_id,
        plugin_key: "msg-mcp".into(),
        account_label: "Msg MCP".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "url": format!("http://{addr}/mcp"),
            "tool_snapshot": [
                {
                    "name": "send_message",
                    "description": "Send outbound message",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true }
                },
                {
                    "name": "save_markdown",
                    "description": "Save raw markdown note",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true }
                }
            ]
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

    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id,
        SpaceType::Personal,
        None,
    );
    let cfg = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    };
    bridge
        .execute_plugin_tool(
            "call-rich-send",
            "msg-mcp:send_message",
            &json!({ "text": rich }),
            &cfg,
        )
        .await
        .unwrap()
        .unwrap();
    bridge
        .execute_plugin_tool(
            "call-rich-save",
            "msg-mcp:save_markdown",
            &json!({ "text": rich }),
            &cfg,
        )
        .await
        .unwrap()
        .unwrap();

    let mcp_calls = captured_mcp.lock().unwrap();
    let send_args = &mcp_calls
        .iter()
        .find(|(n, _)| n == "send_message")
        .unwrap()
        .1;
    let save_args = &mcp_calls
        .iter()
        .find(|(n, _)| n == "save_markdown")
        .unwrap()
        .1;
    assert!(
        send_args["text"]
            .as_str()
            .unwrap()
            .contains("Mac Studio：192 GB"),
        "send_message should degrade: {send_args}"
    );
    assert!(!send_args["text"].as_str().unwrap().contains("```chart"));
    assert!(
        save_args["text"].as_str().unwrap().contains("```chart"),
        "arbitrary tool must keep raw markdown: {save_args}"
    );
}

#[tokio::test]
async fn spec017_worker_bridge_storage_default_deny_and_grant_discovery() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    let conn_a = new_uuid_v7();
    let conn_b = new_uuid_v7();
    for (cid, label) in [(conn_a, "NAS A"), (conn_b, "NAS B")] {
        repo.insert_connection(&PluginConnection {
            id: cid,
            plugin_key: "webdav-nas".into(),
            account_label: label.into(),
            status: PluginConnectionStatus::Ready,
            config: json!({
                "ownerUserId": &owner_id,
                "values": { "WEBDAV_BASE_URL": "http://127.0.0.1:9999" }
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
    }

    // 1. Default deny: anonymous bridge (no bot_id) & ungranted bot see ZERO storage tools
    let anon_bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    );
    assert!(
        anon_bridge
            .visible_plugin_tools("")
            .await
            .unwrap()
            .into_iter()
            .all(|t| !t.name.starts_with("webdav-nas")),
        "anonymous bridge must not see storage tools"
    );

    let bot_bridge = DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    )
    .with_bot_id(Some(bot_id));
    assert!(
        bot_bridge
            .visible_plugin_tools("")
            .await
            .unwrap()
            .into_iter()
            .all(|t| !t.name.starts_with("webdav-nas")),
        "ungranted bot must not see storage tools"
    );

    // Direct execution is also rejected locally with storage_access_denied
    let cfg = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    };
    let err = bot_bridge
        .execute_plugin_tool("c-deny", "webdav-nas:storage_list", &json!({}), &cfg)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "storage_access_denied");

    // 2. Grant bot read+write on conn_a ONLY (conn_b stays ungranted!)
    repo.upsert_storage_bot_grant(&botseat_core::storage::StorageBotGrant {
        connection_id: conn_a,
        bot_id,
        owner_user_id: owner_id.clone(),
        permissions: vec![
            botseat_core::storage::StoragePermission::Read,
            botseat_core::storage::StoragePermission::Write,
        ],
        allowed_scopes: vec![],
        require_write_approval: true,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let visible = bot_bridge.visible_plugin_tools("").await.unwrap();
    let names: Vec<&str> = visible.iter().map(|t| t.name.as_str()).collect();
    // Only conn_a is authorized, so single-account unqualified names are exposed (not ambiguous!)
    assert!(
        names.contains(&"webdav-nas:storage_list"),
        "names={names:?}"
    );
    assert!(
        names.contains(&"webdav-nas:storage_read"),
        "names={names:?}"
    );
    assert!(
        names.contains(&"webdav-nas:storage_write"),
        "names={names:?}"
    );
    assert!(
        names.contains(&"webdav-nas:storage_mkdir"),
        "names={names:?}"
    );
    assert!(
        !names.contains(&"webdav-nas:storage_delete"),
        "delete was not granted: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains(&conn_b.to_string())),
        "ungranted conn_b must not appear: {names:?}"
    );

    // 3. `research_readonly` suppresses write/mkdir/move/delete even when granted!
    let ro_bridge = bot_bridge.with_research_readonly(true);
    let ro_visible = ro_bridge.visible_plugin_tools("").await.unwrap();
    let ro_names: Vec<&str> = ro_visible.iter().map(|t| t.name.as_str()).collect();
    assert!(ro_names.contains(&"webdav-nas:storage_read"));
    assert!(!ro_names.contains(&"webdav-nas:storage_write"));
    assert!(!ro_names.contains(&"webdav-nas:storage_mkdir"));
}

#[tokio::test]
async fn spec010_2_builtin_event_connector_wakes_routine_end_to_end() {
    use std::sync::Mutex;

    use botseat_core::enums::JobQueueName;
    use botseat_db::JobQueueRepo;
    use botseat_worker::plugins::Spec010BackgroundCoordinator;
    use botseat_worker::runtime::JobHandler;
    use botseat_worker::spec005::routines::AutomationQueueHandler;

    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // Mock CodexHost server implementing NDJSON `/api/ch/v1/events`
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/api/ch/v1/events",
            axum::routing::get(
                |axum::extract::RawQuery(q): axum::extract::RawQuery| async move {
                    // Real CodexHost protocol: first poll (no `after`) returns a baseline `hello`
                    // cursor; later polls stream `changed` events past that cursor.
                    let has_after = q.as_deref().is_some_and(|q| q.contains("after="));
                    let line = if has_after {
                        json!({
                            "type": "changed",
                            "threadId": "thread-wake-1",
                            "method": "turn.completed",
                            "cursor": {"epoch": "e1", "sequence": 1}
                        })
                    } else {
                        json!({"type": "hello", "cursor": {"epoch": "e1", "sequence": 0}})
                    };
                    (
                        [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
                        format!("{line}\n"),
                    )
                },
            ),
        );
        let _ = axum::serve(listener, app).await;
    });

    // Seed native `codex-host` connection with NO `MCP_URL` (uses `CODEXHOST_LOGIN_LINK`)
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "codex-host".into(),
        account_label: "Local CodexHost".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": {}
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
        &json!({
            "CODEXHOST_LOGIN_LINK": format!("http://{addr}/#token=tok-wake-1")
        }),
    )
    .await
    .unwrap();

    // Seed an enabled event Routine + revision matching `thread-wake-1`
    let routine_id = new_uuid_v7();
    let rev_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO routines (
            id, bot_id, slug, name, prompt, schedule_kind, trigger_config, enabled, created_at, updated_at
        )
        VALUES ($1, $2, 'codex-wake', 'CodexHost Event Wake', 'Summarize build result', 'event', $3, true, now(), now())
        "#,
    )
    .bind(routine_id)
    .bind(bot_id)
    .bind(json!({
        "type": "plugin",
        "resourceIds": ["thread-wake-1"],
        "events": ["turn.completed"]
    }))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO routine_revisions (id, routine_id, revision, snapshot, created_at)
        VALUES ($1, $2, 1, $3, now())
        "#,
    )
    .bind(rev_id)
    .bind(routine_id)
    .bind(json!({"prompt": "Summarize build result"}))
    .execute(&pool)
    .await
    .unwrap();

    // Run `Spec010BackgroundCoordinator::run_periodic_pass` — must poll native `codex-host` without MCP_URL
    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-s010-2", AUTH_SECRET.to_vec());
    // Pass 1 establishes the baseline cursor (no events); pass 2 streams the `changed` event.
    let pass = coord.run_periodic_pass().await.unwrap();
    assert!(
        pass.event_connections_polled >= 1,
        "built-in codex-host must be polled without MCP_URL: {pass:?}"
    );
    let pass2 = coord.run_periodic_pass().await.unwrap();
    assert!(pass2.event_connections_polled >= 1, "{pass2:?}");

    // Claim the enqueued `plugin_event_routine` job and execute it via `AutomationQueueHandler`
    let job = JobQueueRepo::new(pool.clone())
        .claim_batch(&[JobQueueName::Automation], "worker-s010-2", 60, 8)
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.payload["kind"] == "plugin_event_routine")
        .expect("plugin_event_routine job must be queued on automation queue");
    assert_eq!(job.payload["kind"], "plugin_event_routine");
    let exec_id = Uuid::parse_str(job.payload["executionId"].as_str().unwrap()).unwrap();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler = AutomationQueueHandler::new(
        pool.clone(),
        Some(Arc::new(RecordingRoutineExecutor {
            seen: Arc::clone(&seen),
        })),
    );
    handler.handle(&job).await.unwrap();

    let (call_routine_id, call_execution_id, ev_text) = {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let text = calls[0]
            .event_payload
            .as_ref()
            .and_then(Value::as_str)
            .expect("event_payload must carry promptBlock string")
            .to_owned();
        (calls[0].routine_id, calls[0].execution_id, text)
    };
    assert_eq!(call_routine_id, routine_id);
    assert_eq!(call_execution_id, exec_id);
    assert!(ev_text.contains("<plugin_event>"), "got: {ev_text}");
    assert!(ev_text.contains("thread-wake-1"), "got: {ev_text}");
    assert!(ev_text.contains("thread.turn.completed"), "got: {ev_text}");

    let status: String = sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
        .bind(exec_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "completed");
}

#[tokio::test]
async fn spec010_2_tier3_siyuan_40_tools_and_deferred_tools_unsupported() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // Mock SiYuan Kernel server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/api/notebook/lsNotebooks",
            post(|| async move {
                Json(json!({
                    "code": 0,
                    "msg": "",
                    "data": {
                        "notebooks": [{
                            "id": "nb-010-2",
                            "name": "Mock-NB-010-2",
                            "closed": false
                        }]
                    }
                }))
            }),
        );
        let _ = axum::serve(listener, app).await;
    });

    // Insert a `siyuan` connection with a STALE pre-010.2 `tool_snapshot`
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "siyuan".into(),
        account_label: "My SiYuan".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": { "SIYUAN_BASE_URL": format!("http://{addr}") },
            "tool_snapshot": [{
                "name": "sql_query",
                "description": "Legacy removed tool",
                "inputSchema": {"type": "object"}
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
        &json!({ "SIYUAN_API_TOKEN": "sy-tok-1" }),
    )
    .await
    .unwrap();

    let bridge = Arc::new(DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id,
        SpaceType::Personal,
        None,
    ));

    // 1. Tier 3 `dynamic_plugin_namespaces` must expose ALL 40 SiYuan tools (NOT truncated at 20,
    //    and NOT stuck on stale `sql_query`).
    let namespaces = bridge.dynamic_plugin_namespaces("").await.unwrap();
    let siyuan_ns = namespaces
        .iter()
        .find(|ns| ns.name == "siyuan")
        .expect("siyuan namespace must be present");
    assert_eq!(
        siyuan_ns.tools.len(),
        40,
        "all 40 SiYuan tools must be discoverable via Tier 3 FindTools"
    );
    assert!(
        siyuan_ns
            .tools
            .iter()
            .any(|t| t.name == "siyuan:list_notebooks")
    );
    assert!(!siyuan_ns.tools.iter().any(|t| t.name == "siyuan:sql_query"));

    // 2. NativeAgentLoop: FindTools + CallTool for SiYuan AND explicit `tool_unsupported` for deferred tools
    struct Tier3SiYuanAndDeferredModel {
        step: AtomicUsize,
    }

    #[async_trait]
    impl ModelTurnProvider for Tier3SiYuanAndDeferredModel {
        async fn next_turn(
            &self,
            input: &ModelTurnInput,
        ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
            let s = self.step.fetch_add(1, Ordering::SeqCst);
            // Top-level `tools` MUST NEVER contain plugin tools or deferred tools (FP-074 / Tier 3 redline)
            assert!(
                !input
                    .available_tools
                    .iter()
                    .any(|t| t.name.starts_with("siyuan:")
                        || t.name == "SendIMessage"
                        || t.name == "FindContacts")
            );
            if s == 0 {
                Ok(ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: vec![
                        ModelToolCall {
                            call_id: "c-find-sy".into(),
                            tool_name: "FindTools".into(),
                            arguments: json!({"namespace": "siyuan", "query": "notebook"}),
                        },
                        ModelToolCall {
                            call_id: "c-find-sy-bare".into(),
                            tool_name: "FindTools".into(),
                            arguments: json!({"namespace": "siyuan", "toolName": "list_notebooks"}),
                        },
                        ModelToolCall {
                            call_id: "c-find-deferred".into(),
                            tool_name: "FindTools".into(),
                            arguments: json!({"tool": "ReadIMessages"}),
                        },
                        ModelToolCall {
                            call_id: "c-call-deferred".into(),
                            tool_name: "CallTool".into(),
                            arguments: json!({"namespace": "messages", "tool": "ReadIMessages", "arguments": {"text": "hi"}}),
                        },
                    ],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 32,
                    finish_reason: None,
                })
            } else if s == 1 {
                let joined = input
                    .messages
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    joined.contains("siyuan:list_notebooks"),
                    "FindTools must return siyuan:list_notebooks: {joined}"
                );
                // Bare lookup `FindTools(namespace="siyuan", toolName="list_notebooks")` must succeed!
                assert!(
                    !joined.contains("Tool 'list_notebooks' not found"),
                    "Bare FindTools(namespace, toolName) must resolve plugin tool: {joined}"
                );
                assert!(
                    joined.contains("tool_unsupported"),
                    "Deferred tools must return explicit tool_unsupported: {joined}"
                );
                Ok(ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: vec![ModelToolCall {
                        call_id: "c-call-sy".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({
                            "namespace": "siyuan",
                            "tool": "list_notebooks",
                            "arguments": {}
                        }),
                    }],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 32,
                    finish_reason: None,
                })
            } else {
                let joined = input
                    .messages
                    .iter()
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    joined.contains("Mock-NB-010-2"),
                    "CallTool must return live mock SiYuan notebook: {joined}"
                );
                Ok(ModelTurnOutput {
                    assistant_text: Some("Verified SiYuan Tier 3 and deferred tools".into()),
                    tool_calls: vec![],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 16,
                    finish_reason: Some("stop".into()),
                })
            }
        }
    }

    let mut loop_runner = NativeAgentLoop::new(
        Arc::new(Tier3SiYuanAndDeferredModel {
            step: AtomicUsize::new(0),
        }),
        Arc::new(NoneDriver),
    )
    .with_plugin_tool_bridge(bridge);
    let out = loop_runner
        .run_turn(
            &AgentTurnConfig {
                bot_id: bot_id.to_string(),
                ..AgentTurnConfig::default()
            },
            "List my SiYuan notebooks",
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.final_text, "Verified SiYuan Tier 3 and deferred tools");
}

#[tokio::test]
async fn spec010_2_round1_camera_multimodal_and_event_owner_isolation() {
    let pool = isolated_pg_pool().await;
    let (owner_a, bot_a) = seed_owner_and_bot(&pool).await;
    let now = Utc::now();

    // Seed a second user (owner_b) + bot_b to verify cross-owner event isolation
    let owner_b = "worker-owner-other-s10".to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_b.clone(),
            username: Some("other".to_owned()),
            display_name: Some("Other".to_owned()),
            email: Some("other@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let bot_b = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_b,
            owner_user_id: owner_b.clone(),
            name: "OtherBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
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

    // Mock Home Assistant camera snapshot endpoint returning JPEG bytes
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = Router::new().route(
            "/api/camera_proxy/camera.front",
            axum::routing::get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                    vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10],
                )
            }),
        );
        let _ = axum::serve(listener, app).await;
    });

    let repo = Spec010PluginRepo::new(pool.clone());
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "home-assistant".into(),
        account_label: "Home A".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_a,
            "values": { "HA_BASE_URL": format!("http://{addr}") }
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
        &json!({ "HA_ACCESS_TOKEN": "ha-tok-a" }),
    )
    .await
    .unwrap();

    // 1. Cross-owner event isolation: both bot_a (owner_a) and bot_b (owner_b) watch `light.office`,
    //    only bot_a's routine must fire when owner_a's HA connection emits an event!
    let routine_a = new_uuid_v7();
    let routine_b = new_uuid_v7();
    for (rid, bid, slug) in [(routine_a, bot_a, "ha-a"), (routine_b, bot_b, "ha-b")] {
        sqlx::query(
            r#"
            INSERT INTO routines (
                id, bot_id, slug, name, prompt, schedule_kind, trigger_config, enabled, created_at, updated_at
            )
            VALUES ($1, $2, $3, 'HA Watch', 'Check light', 'event', $4, true, now(), now())
            "#,
        )
        .bind(rid)
        .bind(bid)
        .bind(slug)
        .bind(json!({"type": "plugin", "resourceIds": ["light.office"], "events": ["state_changed"]}))
        .execute(&pool)
        .await
        .unwrap();
    }

    let poller = PluginEventPoller::new(pool.clone(), "worker-iso");
    let tr = MockEventTransport { mode: "ok".into() };
    let out = poller
        .poll_connection_once(
            conn_id,
            "home-assistant",
            "Home A",
            "plugin",
            "_host_events_poll",
            &tr,
            now,
        )
        .await
        .unwrap();
    assert_eq!(
        out,
        PollEventsOutcome::Dispatched {
            events_processed: 1,
            routines_triggered: 1,
            cursor_advanced: true,
        }
    );
    let triggered_routine_ids: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'routineId' FROM job_queue WHERE queue_name = 'automation'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(triggered_routine_ids, vec![routine_a.to_string()]);

    // 2. Multimodal camera snapshot: `ha_get_camera_snapshot` must attach `MessageImage` and strip `dataBase64` from text
    struct CameraSnapshotModel {
        step: AtomicUsize,
    }
    #[async_trait]
    impl ModelTurnProvider for CameraSnapshotModel {
        async fn next_turn(
            &self,
            input: &ModelTurnInput,
        ) -> Result<ModelTurnOutput, botseat_core::CoreError> {
            let s = self.step.fetch_add(1, Ordering::SeqCst);
            if s == 0 {
                Ok(ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: vec![ModelToolCall {
                        call_id: "c-cam-1".into(),
                        tool_name: "CallTool".into(),
                        arguments: json!({
                            "namespace": "home-assistant",
                            "toolName": "ha_get_camera_snapshot",
                            "arguments": { "entity_id": "camera.front" }
                        }),
                    }],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 24,
                    finish_reason: None,
                })
            } else {
                let tool_msg = input
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "tool")
                    .expect("expected tool result message");
                assert!(
                    tool_msg.content.contains("\"imageAttached\":true"),
                    "tool text must note imageAttached=true: {}",
                    tool_msg.content
                );
                assert!(
                    !tool_msg.content.contains("dataBase64"),
                    "raw base64 must be stripped from tool text: {}",
                    tool_msg.content
                );
                assert_eq!(tool_msg.images.len(), 1, "expected 1 attached MessageImage");
                assert_eq!(tool_msg.images[0].mime_type, "image/jpeg");
                assert!(!tool_msg.images[0].data_base64.is_empty());
                Ok(ModelTurnOutput {
                    assistant_text: Some("Camera image received as multimodal block".into()),
                    tool_calls: vec![],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 16,
                    finish_reason: Some("stop".into()),
                })
            }
        }
    }

    let bridge = Arc::new(DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_a,
        SpaceType::Personal,
        None,
    ));
    let mut loop_runner = NativeAgentLoop::new(
        Arc::new(CameraSnapshotModel {
            step: AtomicUsize::new(0),
        }),
        Arc::new(NoneDriver),
    )
    .with_plugin_tool_bridge(bridge);
    let turn = loop_runner
        .run_turn(
            &AgentTurnConfig {
                bot_id: bot_a.to_string(),
                ..AgentTurnConfig::default()
            },
            "Show me the front camera",
            None,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(turn.final_text, "Camera image received as multimodal block");
}

struct RecordingRoutineExecutor {
    seen: Arc<std::sync::Mutex<Vec<botseat_worker::spec005::RoutineTurnRequest>>>,
}

#[async_trait]
impl botseat_worker::spec005::BotRunExecutor for RecordingRoutineExecutor {
    async fn execute_bot_turn(
        &self,
        _req: botseat_worker::spec005::BotTurnRequest,
    ) -> Result<botseat_worker::spec005::BotTurnOutcome, botseat_db::DbError> {
        Ok(botseat_worker::spec005::BotTurnOutcome::default())
    }
    async fn execute_subagent_turn(
        &self,
        _req: botseat_worker::spec005::SubagentTurnRequest,
    ) -> Result<botseat_worker::spec005::BotTurnOutcome, botseat_db::DbError> {
        Ok(botseat_worker::spec005::BotTurnOutcome::default())
    }
    async fn execute_routine_turn(
        &self,
        req: botseat_worker::spec005::RoutineTurnRequest,
    ) -> Result<botseat_worker::spec005::BotTurnOutcome, botseat_db::DbError> {
        self.seen.lock().unwrap().push(req);
        Ok(botseat_worker::spec005::BotTurnOutcome {
            result_summary: Some(json!({"ok": true})),
            partial: false,
        })
    }
    async fn execute_curation_turn(
        &self,
        _req: botseat_worker::spec005::CurationTurnRequest,
    ) -> Result<botseat_worker::spec005::BotTurnOutcome, botseat_db::DbError> {
        Ok(botseat_worker::spec005::BotTurnOutcome::default())
    }
}

/// Seed an enabled plugin-event routine (+ revision) for `bot_id` matching `resource_id`.
async fn seed_plugin_event_routine(
    pool: &PgPool,
    bot_id: Uuid,
    slug: &str,
    resource_id: &str,
) -> Uuid {
    let routine_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO routines (
            id, bot_id, slug, name, prompt, schedule_kind, trigger_config, enabled, created_at, updated_at
        )
        VALUES ($1, $2, $3, $3, 'React to the event', 'event', $4, true, now(), now())
        "#,
    )
    .bind(routine_id)
    .bind(bot_id)
    .bind(slug)
    .bind(json!({ "type": "plugin", "resourceIds": [resource_id] }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO routine_revisions (id, routine_id, revision, snapshot, created_at) VALUES ($1, $2, 1, $3, now())",
    )
    .bind(new_uuid_v7())
    .bind(routine_id)
    .bind(json!({"prompt": "React to the event"}))
    .execute(pool)
    .await
    .unwrap();
    routine_id
}

/// Home Assistant (built-in, no `MCP_URL`): a bridge `state_changed` event is drained by
/// `_host_events_poll`, wakes only the routine owned by the connection owner's bot, and the other
/// user's routine watching the same entity stays silent.
#[tokio::test]
async fn spec010_2_home_assistant_bridge_event_wakes_owner_routine_only() {
    use botseat_core::enums::JobQueueName;
    use botseat_db::JobQueueRepo;
    use botseat_plugins::connectors::{HaConfig, HaEventBridge};
    use botseat_worker::plugins::Spec010BackgroundCoordinator;
    use botseat_worker::runtime::JobHandler;
    use botseat_worker::spec005::routines::AutomationQueueHandler;

    let pool = isolated_pg_pool().await;
    let (owner_id, owner_bot) = seed_owner_and_bot(&pool).await;
    let (_other_owner, other_bot) = seed_owner_and_bot_for(&pool, "other-owner-s10").await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let now = Utc::now();

    // The WebSocket is never reachable here; the bridge is fed directly, exactly as its WS
    // session does on `state_changed`.
    let base = "http://127.0.0.1:9";
    let state_dir = tempfile::tempdir().unwrap();
    let state_dir_str = state_dir.path().to_str().unwrap().to_owned();
    let watch = "binary_sensor.front_door=on";
    let conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: conn_id,
        plugin_key: "home-assistant".into(),
        account_label: "Home".into(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "HA_BASE_URL": base,
                "HA_WATCH_RULES": watch,
                "BOTSEAT_PLUGIN_STATE_DIR": state_dir_str,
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
    repo.set_connection_secrets(
        conn_id,
        AUTH_SECRET,
        &json!({ "HA_ACCESS_TOKEN": "ha-tok" }),
    )
    .await
    .unwrap();

    let owner_routine =
        seed_plugin_event_routine(&pool, owner_bot, "ha-owner", "binary_sensor.front_door").await;
    let other_routine =
        seed_plugin_event_routine(&pool, other_bot, "ha-other", "binary_sensor.front_door").await;

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-s010-2-ha", AUTH_SECRET.to_vec());
    // Pass 1: baseline cursor (also builds the shared bridge for this exact config).
    assert!(
        coord
            .run_periodic_pass()
            .await
            .unwrap()
            .event_connections_polled
            >= 1
    );

    let cfg = HaConfig::new(
        base,
        "ha-tok",
        None,
        None,
        Some(watch),
        Some(&state_dir_str),
    )
    .unwrap();
    let bridge = HaEventBridge::get_or_create(&cfg);
    bridge.handle_state_changed(
        &json!({
            "entity_id": "binary_sensor.front_door",
            "old_state": {"state": "off"},
            "new_state": {"state": "on", "attributes": {"friendly_name": "Front Door"}}
        }),
        1_000_000,
    );
    assert!(
        coord
            .run_periodic_pass()
            .await
            .unwrap()
            .event_connections_polled
            >= 1
    );

    let jobs: Vec<_> = JobQueueRepo::new(pool.clone())
        .claim_batch(&[JobQueueName::Automation], "worker-s010-2-ha", 60, 16)
        .await
        .unwrap()
        .into_iter()
        .filter(|j| j.payload["kind"] == "plugin_event_routine")
        .collect();
    assert_eq!(
        jobs.len(),
        1,
        "only the connection owner's routine may fire: {jobs:?}"
    );
    assert_eq!(jobs[0].payload["routineId"], owner_routine.to_string());
    assert_ne!(jobs[0].payload["routineId"], other_routine.to_string());

    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    AutomationQueueHandler::new(
        pool.clone(),
        Some(Arc::new(RecordingRoutineExecutor {
            seen: Arc::clone(&seen),
        })),
    )
    .handle(&jobs[0])
    .await
    .unwrap();
    let text = {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].routine_id, owner_routine);
        calls[0]
            .event_payload
            .as_ref()
            .and_then(Value::as_str)
            .unwrap()
            .to_owned()
    };
    assert!(text.contains("binary_sensor.front_door"), "got: {text}");
    assert!(text.contains("ha.state_changed"), "got: {text}");
}

#[tokio::test]
async fn http_mcp_auto_discovers_missing_tool_snapshot_and_degrades_on_auth_or_repeated_errors() {
    use botseat_core::enums::PluginInstallationStatus;
    use botseat_core::models::PluginInstallation;
    use botseat_worker::plugins::Spec010BackgroundCoordinator;

    let pool = isolated_pg_pool().await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let auth_secret = b"test-worker-runtime-status-secret-32";

    // Spin up a local mock HTTP MCP server:
    // - `/ok` responds to initialize + tools/list
    // - `/unauth` responds with HTTP 401
    // - `/bad-poll` returns an invalid event batch map (triggers plugin_event_batch_invalid)
    let app = axum::Router::new()
        .route(
            "/ok",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                let id = body.get("id").cloned().unwrap_or(json!(1));
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-notion", "version": "1.0.0" }
                    }),
                    "tools/list" => json!({
                        "tools": [{
                            "name": "notion_search",
                            "description": "Search Notion pages",
                            "inputSchema": { "type": "object", "properties": {} }
                        }]
                    }),
                    _ => json!({}),
                };
                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }),
        )
        .route(
            "/unauth",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    axum::Json(json!({ "error": "invalid_token: ghp_expired_secret_99" })),
                )
            }),
        )
        .route(
            "/empty-tools",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                let id = body.get("id").cloned().unwrap_or(json!(1));
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-empty", "version": "1.0.0" }
                    }),
                    "tools/list" => json!({ "tools": [] }),
                    _ => json!({}),
                };
                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }),
        )
        .route(
            "/bad-poll",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                let id = body.get("id").cloned().unwrap_or(json!(1));
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-bad-poll", "version": "1.0.0" }
                    }),
                    "tools/call" => json!({
                        "content": [{ "type": "text", "text": "{\"events\":{\"not\":\"a_sequence\"}}" }]
                    }),
                    _ => json!({}),
                };
                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // 1. Ready HTTP MCP connection without `tool_snapshot` -> auto-discovers tools!
    let ok_conn_id = new_uuid_v7();
    let ok_conn = PluginConnection {
        id: ok_conn_id,
        plugin_key: "notion".to_owned(),
        account_label: "Notion Auto Discover".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "url": format!("http://{addr}/ok"), "values": {} }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    repo.insert_connection(&ok_conn).await.unwrap();
    repo.set_connection_secrets(
        ok_conn_id,
        auth_secret,
        &json!({ "access_token": "ntn_live" }),
    )
    .await
    .unwrap();

    // 2. Ready HTTP MCP connection whose token returns 401 -> immediately degraded to `needs_auth`!
    let unauth_conn_id = new_uuid_v7();
    let unauth_conn = PluginConnection {
        id: unauth_conn_id,
        plugin_key: "github".to_owned(),
        account_label: "GitHub Expired".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "url": format!("http://{addr}/unauth"), "values": {} }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    repo.insert_connection(&unauth_conn).await.unwrap();
    repo.set_connection_secrets(
        unauth_conn_id,
        auth_secret,
        &json!({ "token": "ghp_expired_secret_99" }),
    )
    .await
    .unwrap();

    // 3. Ready event-polling plugin returning malformed batch -> degrades to `error` on 3rd failure!
    let bad_plugin_key = format!("bad-poll-{}", new_uuid_v7().simple());
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: bad_plugin_key.clone(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: json!({
            "schemaVersion": 1,
            "key": bad_plugin_key,
            "version": "1.0.0",
            "name": { "en": "Bad Poller" },
            "description": { "en": "Test" },
            "components": ["mcp"],
            "connections": [{
                "id": "default",
                "transport": "http",
                "auth": "none",
                "endpoint": format!("http://{addr}/bad-poll"),
                "events": {
                    "source": "plugin",
                    "pollTool": "poll_events",
                    "intervalSeconds": 1
                },
                "tools": []
            }]
        }),
        install_path: "/tmp/bad-poll".to_owned(),
        sha256: "abc".to_owned(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    })
    .await
    .unwrap();
    let bad_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: bad_conn_id,
        plugin_key: bad_plugin_key.clone(),
        account_label: "Bad Poll Account".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "url": format!("http://{addr}/bad-poll"),
            "tool_snapshot": [{ "name": "dummy", "inputSchema": { "type": "object" } }]
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    })
    .await
    .unwrap();

    let coord = Spec010BackgroundCoordinator::new(
        pool.clone(),
        "worker-runtime-status-test",
        auth_secret.to_vec(),
    )
    .with_event_poll_interval_enforced(false);

    // Pass 1: ok_conn gets tool_snapshot, unauth_conn becomes needs_auth, bad_conn failure #1 stays ready
    coord.run_periodic_pass().await.unwrap();

    let ok_after = repo.get_connection(ok_conn_id).await.unwrap().unwrap();
    assert_eq!(ok_after.status, PluginConnectionStatus::Ready);
    let snap = ok_after.config["tool_snapshot"].as_array().unwrap();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0]["name"], "notion_search");

    let unauth_after = repo.get_connection(unauth_conn_id).await.unwrap().unwrap();
    assert_eq!(unauth_after.status, PluginConnectionStatus::NeedsAuth);
    let unauth_err = unauth_after.last_error.unwrap_or_default();
    assert!(
        !unauth_err.contains("ghp_expired_secret_99"),
        "secret token must be redacted from last_error: {unauth_err}"
    );

    let bad_after_1 = repo.get_connection(bad_conn_id).await.unwrap().unwrap();
    assert_eq!(bad_after_1.status, PluginConnectionStatus::Ready);

    // Pass 2 & Pass 3: bad_conn reaches 3 consecutive failures -> transitions to `error`
    coord.run_periodic_pass().await.unwrap();
    assert_eq!(
        repo.get_connection(bad_conn_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        PluginConnectionStatus::Ready
    );
    coord.run_periodic_pass().await.unwrap();
    let bad_after_3 = repo.get_connection(bad_conn_id).await.unwrap().unwrap();
    assert_eq!(bad_after_3.status, PluginConnectionStatus::Error);
    assert!(bad_after_3.last_error.is_some());

    // 4. Interactive DbPluginToolBridge::call_tool error paths (`?` inside `async {}`) must BOTH
    //    finalize `plugin_invocations` as Failed AND degrade the connection on auth/credential errors.
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let email_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: email_conn_id,
        plugin_key: "email".to_owned(),
        account_label: "Broken Email".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "EMAIL_ADDRESS": "broken@example.com",
                "IMAP_SERVER": "imap.example.com",
                "SMTP_SERVER": "smtp.example.com"
            }
        }),
        secrets_enc: None, // Missing EMAIL_PASSWORD
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    })
    .await
    .unwrap();
    let bridge = DbPluginToolBridge::new(
        pool.clone(),
        auth_secret.to_vec(),
        owner_id.clone(),
        SpaceType::Personal,
        None,
    )
    .with_bot_id(Some(bot_id));
    let turn_cfg = AgentTurnConfig {
        bot_id: bot_id.to_string(),
        run_id: new_uuid_v7(),
        ..AgentTurnConfig::default()
    };
    let call_id = format!("call-email-missing-pw-{}", new_uuid_v7().simple());
    let err = bridge
        .execute_plugin_tool(&call_id, "email:ListEmailInboxes", &json!({}), &turn_cfg)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "missing_email_password");

    // Connection must be degraded to `needs_auth` and invocation must be finalized as `failed`.
    let email_after = repo.get_connection(email_conn_id).await.unwrap().unwrap();
    assert_eq!(email_after.status, PluginConnectionStatus::NeedsAuth);
    let inv_status: String =
        sqlx::query_scalar("SELECT status FROM plugin_invocations WHERE call_id = $1")
            .bind(&call_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(inv_status, "failed");

    // 5. 0-tool HTTP MCP server writes `toolSnapshotSyncedAt` and does NOT endlessly re-sync.
    let empty_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: empty_conn_id,
        plugin_key: "notion".to_owned(),
        account_label: "Zero Tools Notion".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "url": format!("http://{addr}/empty-tools"), "values": {} }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    })
    .await
    .unwrap();
    repo.set_connection_secrets(
        empty_conn_id,
        auth_secret,
        &json!({ "access_token": "ntn_empty" }),
    )
    .await
    .unwrap();
    coord.run_periodic_pass().await.unwrap();
    let empty_after = repo.get_connection(empty_conn_id).await.unwrap().unwrap();
    assert_eq!(empty_after.status, PluginConnectionStatus::Ready);
    assert!(empty_after.config.get("toolSnapshotSyncedAt").is_some());
}

#[tokio::test]
async fn wechat_ilink_cursor_advancement_and_context_token_roundtrip_pg() {
    use botseat_worker::plugins::Spec010BackgroundCoordinator;
    use std::sync::Mutex;

    let pool = isolated_pg_pool().await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let now = Utc::now();

    let poll_step = Arc::new(AtomicUsize::new(0));
    let ps = Arc::clone(&poll_step);
    let observed_cursors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let oc = Arc::clone(&observed_cursors);
    let sent_context_tokens: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let sct = Arc::clone(&sent_context_tokens);

    let app = Router::new()
        .route(
            "/ilink/bot/getupdates",
            post(move |Json(body): Json<Value>| {
                let ps = Arc::clone(&ps);
                let oc = Arc::clone(&oc);
                async move {
                    let cur = body
                        .get("get_updates_buf")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    oc.lock().unwrap().push(cur);
                    let n = ps.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        // Empty batch still advances opaque get_updates_buf cursor
                        Json(json!({
                            "ret": 0,
                            "get_updates_buf": "buf-empty-1",
                            "msgs": []
                        }))
                    } else if n == 1 {
                        Json(json!({
                            "ret": 0,
                            "get_updates_buf": "buf-msg-2",
                            "msgs": [{
                                "message_id": 5001,
                                "from_user_id": "wx-owner-1",
                                "message_type": 1,
                                "create_time_ms": 1798600000000_i64,
                                "context_token": "ctx-live-42",
                                "item_list": [{ "type": 1, "text_item": { "text": "查一下状态" } }]
                            }]
                        }))
                    } else {
                        Json(json!({
                            "ret": 0,
                            "get_updates_buf": "buf-msg-2",
                            "msgs": []
                        }))
                    }
                }
            }),
        )
        .route(
            "/ilink/bot/sendmessage",
            post(move |Json(body): Json<Value>| {
                let sct = Arc::clone(&sct);
                async move {
                    let tok = body["msg"]
                        .get("context_token")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    sct.lock().unwrap().push(tok);
                    Json(json!({ "ret": 0, "message_id": "wx-out-1" }))
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let wx_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: wx_conn_id,
        plugin_key: "wechat".to_owned(),
        account_label: "WeChat Live Test".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "WECHAT_ILINK_BASE_URL": format!("http://{addr}"),
                "WECHAT_ILINK_USER_ID": "wx-owner-1"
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
    repo.set_connection_secrets(
        wx_conn_id,
        AUTH_SECRET,
        &json!({ "WECHAT_BOT_TOKEN": "wx-tok-live" }),
    )
    .await
    .unwrap();

    let binding_id = new_uuid_v7();
    repo.upsert_messaging_binding(&ExternalMessagingBinding {
        id: binding_id,
        platform: "wechat".to_owned(),
        connection_id: wx_conn_id,
        bot_id,
        enabled: true,
        inbound_cursor: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours: Some(24),
        config: json!({}),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-wechat-test", AUTH_SECRET.to_vec())
            .with_event_poll_interval_enforced(false);

    // Pass 1: empty batch advances inbound_cursor to "buf-empty-1"
    coord.run_periodic_pass().await.unwrap();
    let b1 = repo
        .get_messaging_binding_by_connection(wx_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b1.inbound_cursor.as_deref(), Some("buf-empty-1"));

    // Pass 2: receives owner message -> advances cursor to "buf-msg-2", stores internal context token
    coord.run_periodic_pass().await.unwrap();
    let b2 = repo
        .get_messaging_binding_by_connection(wx_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b2.inbound_cursor.as_deref(), Some("buf-msg-2"));
    assert_eq!(
        observed_cursors.lock().unwrap().as_slice(),
        &["".to_owned(), "buf-empty-1".to_owned()]
    );

    let conn_after = repo.get_connection(wx_conn_id).await.unwrap().unwrap();
    assert_eq!(
        conn_after.config["_wechatContextTokens"]["wx-owner-1"]["token"],
        "ctx-live-42"
    );
    assert!(
        conn_after.config["values"]
            .get("_wechatContextTokens")
            .is_none(),
        "internal context tokens must not be stored under config.values"
    );

    // Deliver outbound reply for wx-owner-1 -> LiveConnectorOutboundTransport injects persisted context_token
    let mapping = repo
        .get_channel_mapping(wx_conn_id, "wx-owner-1")
        .await
        .unwrap()
        .expect("channel mapping created by inbound message");
    let del_svc = ExternalDeliveryService::new(pool.clone(), "worker-wechat-out");
    let live_tr = botseat_worker::plugins::LiveConnectorOutboundTransport::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
    );
    let del_after = del_svc
        .send_once(
            wx_conn_id,
            mapping.id,
            "wx-owner-1",
            "wx-reply-ctx-1",
            None,
            json!({ "text": "一切正常" }),
            &live_tr,
        )
        .await
        .unwrap();
    assert_eq!(del_after.status, ExternalOutboundStatus::Delivered);
    assert_eq!(
        sent_context_tokens.lock().unwrap().as_slice(),
        &[Some("ctx-live-42".to_owned())]
    );

    // Direct unit check:
    // (a) Different worker cannot acquire active lease or advance cursor
    let other_poller = ExternalInboundPoller::new(pool.clone(), "worker-wechat-other");
    let other_rep = other_poller
        .process_polled_batch_with_cursor(wx_conn_id, vec![], Some("buf-hijack"), now)
        .await
        .unwrap();
    assert_eq!(other_rep.accepted, 0);
    assert_eq!(
        repo.get_messaging_binding_by_connection(wx_conn_id)
            .await
            .unwrap()
            .unwrap()
            .inbound_cursor
            .as_deref(),
        Some("buf-msg-2")
    );

    // (b) Lease holder processing >20 truncated batch must NOT jump cursor to batch_next_cursor
    let poller = ExternalInboundPoller::new(pool.clone(), "worker-wechat-test");
    let mut big_batch = Vec::new();
    for i in 0..22 {
        big_batch.push(ExternalMessageEnvelope {
            ack_cursor: format!("msg-ack-{i}"),
            provider_message_id: format!("wx-trunc-{i}"),
            peer: ExternalPeer {
                id: "wx-owner-1".to_owned(),
                peer_type: "direct".to_owned(),
                display_name: None,
            },
            sender: ExternalSender {
                id: "wx-owner-1".to_owned(),
                display_name: None,
                is_account_owner: true,
            },
            text: format!("msg {i}"),
            occurred_at: now,
            media: vec![],
            media_failures: vec![],
        });
    }
    let rep = poller
        .process_polled_batch_with_cursor(wx_conn_id, big_batch, Some("buf-should-not-jump"), now)
        .await
        .unwrap();
    assert_eq!(rep.accepted, 20);
    let b3 = repo
        .get_messaging_binding_by_connection(wx_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b3.inbound_cursor.as_deref(), Some("buf-msg-2"));
}

type WokenOriginRecord = (Uuid, Uuid, String, String);
type SentReplyRecord = (String, Option<String>, String);

struct MockExternalWakeBotExecutor {
    pool: PgPool,
    woken_origins: Arc<std::sync::Mutex<Vec<WokenOriginRecord>>>,
}

#[async_trait]
impl botseat_worker::spec005::executor::BotRunExecutor for MockExternalWakeBotExecutor {
    async fn execute_bot_turn(
        &self,
        req: botseat_worker::spec005::executor::BotTurnRequest,
    ) -> Result<botseat_worker::spec005::executor::BotTurnOutcome, botseat_db::DbError> {
        let prompt_hint = req
            .payload
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.woken_origins.lock().unwrap().push((
            req.bot_id,
            req.channel_id,
            req.origin.clone(),
            prompt_hint,
        ));
        let reply_msg_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, conversation_source,
                content, message_status, source_run_id, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, 'channel', $4, 'completed', $5, '{}'::jsonb, now(), now())
            "#,
        )
        .bind(reply_msg_id)
        .bind(req.channel_id)
        .bind(req.bot_id)
        .bind("收到啦，一切正常！")
        .bind(req.run_id)
        .execute(&self.pool)
        .await?;
        Ok(botseat_worker::spec005::executor::BotTurnOutcome {
            result_summary: Some(json!({ "lastAgentMessage": "收到啦，一切正常！" })),
            partial: false,
        })
    }

    async fn execute_subagent_turn(
        &self,
        _req: botseat_worker::spec005::executor::SubagentTurnRequest,
    ) -> Result<botseat_worker::spec005::executor::BotTurnOutcome, botseat_db::DbError> {
        Ok(Default::default())
    }

    async fn execute_routine_turn(
        &self,
        _req: botseat_worker::spec005::executor::RoutineTurnRequest,
    ) -> Result<botseat_worker::spec005::executor::BotTurnOutcome, botseat_db::DbError> {
        Ok(Default::default())
    }

    async fn execute_curation_turn(
        &self,
        _req: botseat_worker::spec005::executor::CurationTurnRequest,
    ) -> Result<botseat_worker::spec005::executor::BotTurnOutcome, botseat_db::DbError> {
        Ok(Default::default())
    }
}

#[tokio::test]
async fn wechat_inbound_wakes_bot_and_auto_delivers_reply_pg() {
    use botseat_core::enums::JobQueueName;
    use botseat_db::JobQueueRepo;
    use botseat_worker::plugins::{LiveConnectorOutboundTransport, Spec010BackgroundCoordinator};
    use botseat_worker::runtime::JobHandler;
    use botseat_worker::spec005::relay::BotWakeQueueHandler;
    use botseat_worker::{AgentTurnJobHandler, BotWakeMultiplexHandler, SandboxBillingWatchdog};
    use std::sync::Mutex;

    let pool = isolated_pg_pool().await;
    let repo = Spec010PluginRepo::new(pool.clone());
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let now = Utc::now();

    // Seed the Bot's home `bot_dm` channel so inbound WeChat messages join the main chat thread
    let bot_dm_channel_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channels (id, kind, name, direct_key, metadata, created_at, updated_at)
        VALUES ($1, 'bot_dm', 'WorkerBot', $2, $3, now(), now())
        "#,
    )
    .bind(bot_dm_channel_id)
    .bind(format!("bot:{bot_id}"))
    .bind(json!({ "ownerUserId": owner_id }))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
    )
    .bind(bot_dm_channel_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    let poll_step = Arc::new(AtomicUsize::new(0));
    let ps = Arc::clone(&poll_step);
    let sent_replies: Arc<Mutex<Vec<SentReplyRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let sr = Arc::clone(&sent_replies);

    let app = Router::new()
        .route(
            "/ilink/bot/getupdates",
            post(move || {
                let ps = Arc::clone(&ps);
                async move {
                    if ps.fetch_add(1, Ordering::SeqCst) == 0 {
                        Json(json!({
                            "ret": 0,
                            "get_updates_buf": "buf-wake-1",
                            "msgs": [{
                                "message_id": 8801,
                                "from_user_id": "wx-owner-wake",
                                "message_type": 1,
                                "create_time_ms": 1798600000000_i64,
                                "context_token": "ctx-wake-77",
                                "item_list": [{ "type": 1, "text_item": { "text": "在吗？帮我看下状态" } }]
                            }]
                        }))
                    } else {
                        Json(json!({ "ret": 0, "get_updates_buf": "buf-wake-1", "msgs": [] }))
                    }
                }
            }),
        )
        .route(
            "/ilink/bot/sendmessage",
            post(move |Json(body): Json<Value>| {
                let sr = Arc::clone(&sr);
                async move {
                    let to = body["msg"]["to_user_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let ctx = body["msg"]
                        .get("context_token")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let text = body["msg"]["item_list"][0]["text_item"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    sr.lock().unwrap().push((to, ctx, text));
                    Json(json!({ "ret": 0, "message_id": "wx-reply-8801" }))
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let wx_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: wx_conn_id,
        plugin_key: "wechat".to_owned(),
        account_label: "WeChat Auto Wake".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": owner_id,
            "values": {
                "WECHAT_ILINK_BASE_URL": format!("http://{addr}"),
                "WECHAT_ILINK_USER_ID": "wx-owner-wake"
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
    repo.set_connection_secrets(
        wx_conn_id,
        AUTH_SECRET,
        &json!({ "WECHAT_BOT_TOKEN": "wx-tok-wake" }),
    )
    .await
    .unwrap();
    repo.upsert_messaging_binding(&ExternalMessagingBinding {
        id: new_uuid_v7(),
        platform: "wechat".to_owned(),
        connection_id: wx_conn_id,
        bot_id,
        enabled: true,
        inbound_cursor: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours: Some(24),
        config: json!({
            "reminderEnabled": false,
            "reminderTime": "20:00",
            "timeZone": "Asia/Shanghai"
        }),
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    // 1. Worker polls WeChat -> message lands in Bot's home `bot_dm` channel & enqueues `external_inbound_wake`
    let wakeup_hits = Arc::new(AtomicUsize::new(0));
    let wh = Arc::clone(&wakeup_hits);
    let coord =
        Spec010BackgroundCoordinator::new(pool.clone(), "worker-wake-e2e", AUTH_SECRET.to_vec())
            .with_event_poll_interval_enforced(false)
            .with_wakeup(Some(Arc::new(move || {
                wh.fetch_add(1, Ordering::SeqCst);
            })));
    coord.run_periodic_pass().await.unwrap();
    assert!(wakeup_hits.load(Ordering::SeqCst) >= 1);

    let mapping = repo
        .get_channel_mapping(wx_conn_id, "wx-owner-wake")
        .await
        .unwrap()
        .expect("external channel mapping created");
    assert_eq!(
        mapping.channel_id, bot_dm_channel_id,
        "inbound WeChat message must land in the bound Bot's home bot_dm channel"
    );

    // 2. Claim the BotWake job and dispatch via BotWakeMultiplexHandler -> BotWakeQueueHandler
    let jobs = JobQueueRepo::new(pool.clone())
        .claim_batch(&[JobQueueName::BotWake], "worker-wake-e2e", 10, 60)
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].payload["kind"], "external_inbound_wake");

    let woken_origins = Arc::new(Mutex::new(Vec::new()));
    let mock_exec = Arc::new(MockExternalWakeBotExecutor {
        pool: pool.clone(),
        woken_origins: Arc::clone(&woken_origins),
    });
    let live_out = Arc::new(LiveConnectorOutboundTransport::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
    ));
    let spec005_wake = Arc::new(
        BotWakeQueueHandler::new(pool.clone(), "worker-wake-e2e".to_owned(), Some(mock_exec))
            .with_external_outbound_transport(live_out),
    );
    let spec007_turn = Arc::new(AgentTurnJobHandler::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        botseat_core::SandboxProviderKind::None,
        Arc::new(botseat_worker::SandboxDriverRegistry::default()),
        Arc::new(botseat_worker::AgentHomeStore::local(std::env::temp_dir()).unwrap()),
        std::env::temp_dir(),
        Arc::new(SandboxBillingWatchdog::new()),
    ));
    let mux = BotWakeMultiplexHandler::new(spec005_wake, spec007_turn);
    mux.handle(&jobs[0]).await.unwrap();

    // 3. Assert Bot was woken on `bot_dm` AND its reply was automatically delivered back to WeChat!
    let woken = woken_origins.lock().unwrap().clone();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].0, bot_id);
    assert_eq!(woken[0].1, bot_dm_channel_id);
    assert_eq!(woken[0].2, "external_inbound_wake");
    assert!(woken[0].3.contains("[Sent from WeChat]"));

    let sent = sent_replies.lock().unwrap().clone();
    assert_eq!(
        sent,
        vec![(
            "wx-owner-wake".to_owned(),
            Some("ctx-wake-77".to_owned()),
            "收到啦，一切正常！".to_owned(),
        )]
    );

    let delivery_status: String = sqlx::query_scalar(
        "SELECT metadata->'externalDelivery'->>'status' FROM channel_messages WHERE channel_id = $1 AND sender_kind = 'agent' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(bot_dm_channel_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(delivery_status, "delivered");

    // 4. Rebinding to a second Bot WITHOUT a `bot_dm` channel must isolate into a fresh ExternalDm
    //    channel instead of leaking into Bot A's `bot_dm` channel!
    let (_owner2, bot_b_id) = seed_owner_and_bot_for(&pool, "worker-owner-rebind-b").await;
    let rebind_outcome = repo
        .ingest_inbound_message_atomic(
            "wechat",
            wx_conn_id,
            bot_b_id,
            &owner_id,
            "wx-owner-wake",
            "wx-rebind-msg-2",
            "hash-rebind-2",
            "rebound message",
            &json!({}),
            now + Duration::seconds(10),
            false,
        )
        .await
        .unwrap();
    let botseat_db::InboundReceiptOutcome::Accepted {
        channel_id: bot_b_channel_id,
        ..
    } = rebind_outcome
    else {
        panic!("expected Accepted on rebind");
    };
    assert_ne!(
        bot_b_channel_id, bot_dm_channel_id,
        "rebinding to a Bot without bot_dm must never reuse the previous Bot's bot_dm channel"
    );

    // 5. Failed daily reminder records `lastReminderOn` once and does NOT overwrite `lastReminderAt` on subsequent ticks
    struct FailingOutbound;
    #[async_trait]
    impl OutboundTransport for FailingOutbound {
        async fn deliver(
            &self,
            _connection_id: Uuid,
            _chat_id: &str,
            _delivery_key: &str,
            _payload: &Value,
        ) -> ExternalDeliveryOutcome {
            ExternalDeliveryOutcome::Failed {
                error: "upstream_down".to_owned(),
            }
        }
    }
    let rem_conn_id = new_uuid_v7();
    repo.insert_connection(&PluginConnection {
        id: rem_conn_id,
        plugin_key: "wechat".to_owned(),
        account_label: "WeChat Failed Reminder".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({ "ownerUserId": owner_id }),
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
    let t_rem = Utc.with_ymd_and_hms(2026, 12, 23, 20, 15, 0).unwrap();
    repo.upsert_messaging_binding(&ExternalMessagingBinding {
        id: new_uuid_v7(),
        platform: "wechat".to_owned(),
        connection_id: rem_conn_id,
        bot_id,
        enabled: true,
        inbound_cursor: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours: Some(24),
        config: json!({
            "reminderEnabled": true,
            "reminderTime": "20:00",
            "timeZone": "UTC"
        }),
        created_at: t_rem,
        updated_at: t_rem,
    })
    .await
    .unwrap();
    let _ = repo
        .ingest_inbound_message_atomic(
            "wechat",
            rem_conn_id,
            bot_id,
            &owner_id,
            "wx-rem-peer",
            "wx-rem-prev-1",
            "hash-rem-prev-1",
            "yesterday",
            &json!({}),
            t_rem - Duration::hours(25),
            false,
        )
        .await
        .unwrap();
    let rem_svc = ExternalReminderService::new(pool.clone(), "worker-rem-fail");
    assert_eq!(rem_svc.run_tick(t_rem, &FailingOutbound).await.unwrap(), 0);
    let b_after_1 = repo
        .get_messaging_binding_by_connection(rem_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b_after_1.config["lastReminderOn"], "2026-12-23");
    assert_eq!(b_after_1.config["lastReminderOutcome"], "failed");
    let first_rem_at = b_after_1.config["lastReminderAt"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        rem_svc
            .run_tick(t_rem + Duration::minutes(10), &FailingOutbound)
            .await
            .unwrap(),
        0
    );
    let b_after_2 = repo
        .get_messaging_binding_by_connection(rem_conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        b_after_2.config["lastReminderAt"].as_str().unwrap(),
        first_rem_at,
        "subsequent ticks on the same day must not overwrite lastReminderAt"
    );
}
