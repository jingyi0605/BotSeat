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
    assert_eq!(run_migrations(&pool).await.unwrap().table_count, 84);
    pool
}

async fn seed_owner_and_bot(pool: &PgPool) -> (String, Uuid) {
    let now = Utc::now();
    let owner_id = "worker-owner-s10".to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("owner".to_owned()),
            display_name: Some("Owner".to_owned()),
            email: Some("owner@example.com".to_owned()),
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
