//! End-to-end integration tests for `LiveVoiceCoordinator`, `LiveVoiceScreen` (password field
//! redaction, `<200ms` model-free emergency stop, high-risk confirmation prompt + stop loop,
//! `NON_BLOCKING` background task delegation online `WHEN_IDLE` vs hangup chat delivery),
//! and `LiveVoiceDigestService` (idempotent cursor key, 3x retry, 32-entry bounded DLQ)
//! (`Spec 009`, Task 4.4 & 4.5 / `FP-070` + Requirement 5).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, LiveVoiceSeedContext,
    VoiceBackgroundTaskStatus, VoiceProviderKind, VoiceServerPayload,
};
use botseat_messaging::voice::{
    StreamingTtsSession, TtsAudioSender, TtsCapabilities, VoiceStageError, VoiceTtsFactory,
};
use botseat_server::voice::brain::StreamInferClient;
use botseat_server::voice::cascaded_brain::CascadedVoiceBrain;
use botseat_server::voice::coordinator::{BackgroundTaskDispatcher, LiveVoiceCoordinator};
use botseat_server::voice::digest::{
    LiveVoiceDigestService, VOICE_DIGEST_DLQ_MAX_ENTRIES, VoiceDigestQueueSink, VoiceTimelineEntry,
};
use botseat_server::voice::live_screen::{
    LiveScreenBridge, LiveVoiceScreen, RawAxControl, ScreenActionOutcome, sanitize_ax_controls,
};
use botseat_server::voice::media_queue::{OutboundWsItem, VoiceMediaQueue};
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct MockScreenBridge {
    emergency_stopped: AtomicBool,
    actions_executed: Mutex<Vec<Value>>,
    require_confirmation: AtomicBool,
}

impl Default for MockScreenBridge {
    fn default() -> Self {
        Self {
            emergency_stopped: AtomicBool::new(false),
            actions_executed: Mutex::new(Vec::new()),
            require_confirmation: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl LiveScreenBridge for MockScreenBridge {
    async fn set_voice_session(
        &self,
        _machine_id: Option<&str>,
        _session_id: &str,
        _enabled: bool,
    ) -> ScreenActionOutcome {
        ScreenActionOutcome {
            ok: true,
            status: "active".to_owned(),
            reason_code: None,
            message: None,
        }
    }

    async fn fetch_ax_controls(
        &self,
        _machine_id: Option<&str>,
    ) -> Result<Vec<RawAxControl>, String> {
        Ok(vec![
            RawAxControl {
                idx: 1,
                role: "AXButton".to_owned(),
                title: "Submit".to_owned(),
                value: None,
                x: 500,
                y: 300,
                secure: false,
            },
            RawAxControl {
                idx: 2,
                role: "AXSecureTextField".to_owned(),
                title: "Password".to_owned(),
                value: Some("SuperSecretPassword!2026".to_owned()),
                x: 400,
                y: 200,
                secure: true,
            },
        ])
    }

    async fn execute_action(
        &self,
        _machine_id: Option<&str>,
        action: &Value,
    ) -> ScreenActionOutcome {
        self.actions_executed.lock().await.push(action.clone());
        if self.require_confirmation.load(Ordering::SeqCst) {
            return ScreenActionOutcome {
                ok: false,
                status: "awaiting_user_confirmation_on_mac".to_owned(),
                reason_code: Some("awaiting_user_confirmation_on_mac".to_owned()),
                message: Some("High-risk action requires macOS user confirmation".to_owned()),
            };
        }
        ScreenActionOutcome {
            ok: true,
            status: "ok".to_owned(),
            reason_code: None,
            message: None,
        }
    }

    async fn emergency_stop(&self, _machine_id: Option<&str>, _reason: &str) {
        self.emergency_stopped.store(true, Ordering::SeqCst);
    }
}

struct MockStreamInfer {
    calls: AtomicUsize,
    script: Mutex<Vec<String>>,
}

#[async_trait]
impl StreamInferClient for MockStreamInfer {
    async fn stream_infer(
        &self,
        _req: ComputerStreamInferenceRequest,
        _cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        let next = self.script.lock().await.remove(0);
        let _ = tx.send(ComputerStreamInferenceEvent::Delta { text: next.clone() });
        let _ = tx.send(ComputerStreamInferenceEvent::Done {
            text: next,
            provider_id: Some("mock".to_owned()),
            model_id: Some("mock".to_owned()),
            usage: None,
        });
        rx
    }
}

struct MockTts;
struct MockTtsSess(Mutex<Option<TtsAudioSender>>);
#[async_trait]
impl StreamingTtsSession for MockTtsSess {
    async fn send_text(&self, _text: &str) -> Result<(), VoiceStageError> {
        if let Some(tx) = self.0.lock().await.as_ref() {
            let _ = tx.send(Ok(vec![0x10u8; 960]));
        }
        Ok(())
    }
    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.0.lock().await.take();
        Ok(())
    }
    async fn abort(&self) {
        let _ = self.0.lock().await.take();
    }
}
#[async_trait]
impl VoiceTtsFactory for MockTts {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Volcengine
    }
    fn capabilities(&self) -> TtsCapabilities {
        TtsCapabilities {
            warmable: false,
            format: "pcm".to_owned(),
        }
    }
    fn default_voice(&self) -> &str {
        "default"
    }
    async fn open_session(
        &self,
        _voice: Option<&str>,
        _cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingTtsSession>,
            mpsc::UnboundedReceiver<Result<Vec<u8>, VoiceStageError>>,
        ),
        VoiceStageError,
    > {
        let (tx, rx) = mpsc::unbounded_channel();
        Ok((Arc::new(MockTtsSess(Mutex::new(Some(tx)))), rx))
    }
}

struct MockBgDispatcher {
    disable_host_screen_seen: Mutex<Vec<bool>>,
    pending_resolvers: Mutex<Vec<oneshot::Sender<Result<String, String>>>>,
    chat_fallbacks: Mutex<Vec<(String, String)>>,
}

impl Default for MockBgDispatcher {
    fn default() -> Self {
        Self {
            disable_host_screen_seen: Mutex::new(Vec::new()),
            pending_resolvers: Mutex::new(Vec::new()),
            chat_fallbacks: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl BackgroundTaskDispatcher for MockBgDispatcher {
    async fn dispatch(
        &self,
        _session_id: Uuid,
        _task_id: String,
        _goal: String,
        _context_summary: String,
        disable_host_screen: bool,
    ) -> Result<oneshot::Receiver<Result<String, String>>, String> {
        self.disable_host_screen_seen
            .lock()
            .await
            .push(disable_host_screen);
        let (tx, rx) = oneshot::channel();
        self.pending_resolvers.lock().await.push(tx);
        Ok(rx)
    }

    async fn deliver_to_chat_after_hangup(
        &self,
        _session_id: Uuid,
        task_id: &str,
        full_result: &str,
    ) {
        self.chat_fallbacks
            .lock()
            .await
            .push((task_id.to_owned(), full_result.to_owned()));
    }
}

struct RecordingDigestSink {
    fail_mode: AtomicBool,
    enqueued_keys: Mutex<Vec<String>>,
}

#[async_trait]
impl VoiceDigestQueueSink for RecordingDigestSink {
    async fn enqueue_digest(
        &self,
        idempotency_key: &str,
        _bot_id: Uuid,
        _channel_id: Uuid,
        _session_id: Uuid,
        _entries: &[VoiceTimelineEntry],
    ) -> Result<(), String> {
        if self.fail_mode.load(Ordering::SeqCst) {
            return Err("simulated_queue_down".to_owned());
        }
        self.enqueued_keys
            .lock()
            .await
            .push(idempotency_key.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn live_screen_emergency_stop_password_redaction_confirmation_bg_tasks_and_digest_dlq() {
    // 1. Password box sanitization check: zero plaintext password ever leaves `sanitize_ax_controls`
    let sanitized = sanitize_ax_controls(&[
        RawAxControl {
            idx: 1,
            role: "AXButton".to_owned(),
            title: "OK".to_owned(),
            value: None,
            x: 1200,
            y: -10,
            secure: false,
        },
        RawAxControl {
            idx: 2,
            role: "AXSecureTextField".to_owned(),
            title: "Password".to_owned(),
            value: Some("TopSecretPass999!".to_owned()),
            x: 400,
            y: 300,
            secure: true,
        },
    ]);
    let ax_json = serde_json::to_string(&sanitized).unwrap();
    assert!(!ax_json.contains("TopSecretPass999!"));
    assert_eq!(sanitized[0].x, Some(1000));
    assert_eq!(sanitized[0].y, Some(0));
    assert!(sanitized[1].secure);
    assert!(sanitized[1].value.is_none());
    assert!(sanitized[1].title.is_none());

    // 2. Wire `LiveVoiceCoordinator` + `CascadedVoiceBrain` + `LiveVoiceScreen` + `MockBgDispatcher`
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let media = VoiceMediaQueue::new(out_tx.clone()).unwrap();
    let bridge = Arc::new(MockScreenBridge::default());
    let infer = Arc::new(MockStreamInfer {
        calls: AtomicUsize::new(0),
        script: Mutex::new(vec![
            // High-risk action turn -> triggers confirmation prompt & stops loop
            "SAY: 准备删除文件。\nACT: {\"tool\":\"host_screen\",\"action\":\"click\",\"controlIdx\":1}\n".to_owned(),
            // Background task delegation turn (`NON_BLOCKING`)
            "SAY: 我交给后台帮你跑。\nACT: {\"tool\":\"dispatch_background_task\",\"goal\":\"run tests\",\"contextSummary\":\"repo\"}\nDONE\n".to_owned(),
            // Second background task that finishes AFTER hangup
            "SAY: 第二个任务也交给后台。\nACT: {\"tool\":\"dispatch_background_task\",\"goal\":\"build release\",\"contextSummary\":\"repo\"}\nDONE\n".to_owned(),
        ]),
    });
    let brain = Arc::new(CascadedVoiceBrain::new(
        infer.clone(),
        Arc::new(MockTts),
        Some(6),
    ));
    let session_id = new_uuid_v7();
    let bot_id = new_uuid_v7();
    let chan_id = new_uuid_v7();
    let screen = Arc::new(LiveVoiceScreen::new(
        session_id.to_string(),
        false,
        bridge.clone(),
    ));
    let digest_sink = Arc::new(RecordingDigestSink {
        fail_mode: AtomicBool::new(false),
        enqueued_keys: Mutex::new(Vec::new()),
    });
    let digest = Arc::new(
        LiveVoiceDigestService::new(bot_id, chan_id, session_id, digest_sink.clone())
            .with_base_retry_delay_ms(5),
    );
    let bg = Arc::new(MockBgDispatcher::default());

    let coord = LiveVoiceCoordinator::new(
        session_id,
        brain.clone(),
        screen.clone(),
        media,
        digest.clone(),
        Some(bg.clone()),
        out_tx,
        CancellationToken::new(),
    );
    coord
        .start(LiveVoiceSeedContext {
            system_instruction: "控屏助手".to_owned(),
            turns: Vec::new(),
        })
        .await
        .unwrap();

    // Enable screen control -> verifies password stripped from refreshed AX summary
    coord
        .set_screen_control(true, Some("mac-1".to_owned()), Some(true))
        .await;
    let ax_summary = screen.current_ax_summary().await;
    assert!(!ax_summary.contains("SuperSecretPassword!2026"));

    // 3. Model-free `<200ms` emergency stop on `partial` transcript (ZERO LLM calls!)
    let t0 = Instant::now();
    let stopped = coord.on_partial_transcript("停一下").await;
    let elapsed = t0.elapsed();
    assert!(stopped);
    assert!(elapsed < Duration::from_millis(200));
    assert!(bridge.emergency_stopped.load(Ordering::SeqCst));
    assert_eq!(infer.calls.load(Ordering::SeqCst), 0);

    // Re-enable screen control & test local instant command ("往上滑") without calling LLM
    coord
        .set_screen_control(true, Some("mac-1".to_owned()), Some(true))
        .await;
    assert!(coord.try_instant_screen_command("t-inst", "往上滑").await);
    assert_eq!(infer.calls.load(Ordering::SeqCst), 0);

    // 4. High-risk confirmation dialog -> speaks "请在屏幕上确认或取消。" and stops autonomous loop (1 LLM call, NOT 6!)
    bridge.require_confirmation.store(true, Ordering::SeqCst);
    brain
        .handle_user_transcript("t-confirm".to_owned(), "点击删除按钮".to_owned())
        .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(infer.calls.load(Ordering::SeqCst), 1);

    let mut saw_confirm_prompt = false;
    while let Ok(item) = out_rx.try_recv() {
        if let OutboundWsItem::Control(VoiceServerPayload::ReplyMessage { text, .. }) = item
            && text.contains("请在屏幕上确认或取消")
        {
            saw_confirm_prompt = true;
        }
    }
    assert!(saw_confirm_prompt);

    // 5. NON_BLOCKING background task delegation (`disableHostScreen = true`):
    //    - Task 1 completes while ONLINE -> emits `VoiceBackgroundTask(Completed)` + spoken summary <= 400 chars
    //    - Task 2 completes AFTER hangup (`coord.shutdown()`) -> delivers full output to chat fallback!
    bridge.require_confirmation.store(false, Ordering::SeqCst);
    brain
        .handle_user_transcript("t-bg-1".to_owned(), "帮我跑全套测试".to_owned())
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*bg.disable_host_screen_seen.lock().await, vec![true]);

    let resolver1 = bg.pending_resolvers.lock().await.remove(0);
    let _ = resolver1.send(Ok("全部 42 个测试通过。".to_owned()));
    tokio::time::sleep(Duration::from_millis(80)).await;

    let mut saw_bg_completed = false;
    while let Ok(item) = out_rx.try_recv() {
        if let OutboundWsItem::Control(VoiceServerPayload::VoiceBackgroundTask {
            status: VoiceBackgroundTaskStatus::Completed,
            summary: Some(s),
            ..
        }) = item
            && s.contains("42 个测试通过")
        {
            saw_bg_completed = true;
        }
    }
    assert!(saw_bg_completed);

    // Dispatch task 2, then hang up (`shutdown()`), THEN resolve task 2 -> must deliver to chat!
    brain
        .handle_user_transcript("t-bg-2".to_owned(), "后台构建发布包".to_owned())
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let resolver2 = bg.pending_resolvers.lock().await.remove(0);

    coord.shutdown().await;
    // Shutdown flushed `voice-digest-silent` cursor batch
    assert!(!digest_sink.enqueued_keys.lock().await.is_empty());
    assert!(digest_sink.enqueued_keys.lock().await[0].starts_with("voice-digest:"));

    let _ = resolver2.send(Ok("构建完成：产物位于 dist/botseat".to_owned()));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let fallbacks = bg.chat_fallbacks.lock().await.clone();
    assert_eq!(fallbacks.len(), 1);
    assert!(fallbacks[0].1.contains("dist/botseat"));

    // 6. Digest DLQ boundedness (32 entries cap on persistent failure)
    digest_sink.fail_mode.store(true, Ordering::SeqCst);
    for i in 0..(VOICE_DIGEST_DLQ_MAX_ENTRIES + 5) {
        digest.record("user", format!("msg-{i}")).await;
        assert!(!digest.flush().await);
    }
    assert_eq!(digest.dlq_len().await, VOICE_DIGEST_DLQ_MAX_ENTRIES);
}

#[tokio::test]
async fn live_voice_periodic_digest_pg_turn_persistence_pg_bg_dispatcher_and_debounce() {
    use botseat_core::enums::VoiceSessionStatus;
    use botseat_core::models::VoiceSession;
    use botseat_db::{VoiceRepo, run_migrations};
    use botseat_server::voice::coordinator::{
        PgBackgroundTaskDispatcher, PgLiveTurnPersistenceSink,
    };
    use chrono::Utc;
    use sqlx::Row;

    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    let owner = format!("live-owner-{}", new_uuid_v7());
    sqlx::query("INSERT INTO users (id, username) VALUES ($1, $2)")
        .bind(&owner)
        .bind(&owner)
        .execute(&pool)
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, $2, 'LiveBot', 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
    )
    .bind(bot_id)
    .bind(&owner)
    .execute(&pool)
    .await
    .unwrap();
    let chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'LiveDM', $2, now(), now())",
    )
    .bind(chan_id)
    .bind(serde_json::json!({ "ownerUserId": owner, "botId": bot_id }))
    .execute(&pool)
    .await
    .unwrap();
    let session_id = new_uuid_v7();
    let now = Utc::now();
    VoiceRepo::new(pool.clone())
        .create_session(&VoiceSession {
            id: session_id,
            owner_user_id: owner,
            channel_id: chan_id,
            bot_id: Some(bot_id),
            participant_bot_ids: serde_json::json!([bot_id]),
            mode: "cascaded".to_owned(),
            provider_id: "volcengine".to_owned(),
            provider_metadata: serde_json::json!({}),
            status: VoiceSessionStatus::Active,
            started_at: Some(now),
            ended_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // 1. P2: Emergency stop debounce suppresses duplicate partials within debounce window
    let stop_count = Arc::new(AtomicUsize::new(0));
    struct CountingStopBridge(Arc<AtomicUsize>);
    #[async_trait]
    impl LiveScreenBridge for CountingStopBridge {
        async fn set_voice_session(
            &self,
            _: Option<&str>,
            _: &str,
            _: bool,
        ) -> ScreenActionOutcome {
            ScreenActionOutcome {
                ok: true,
                status: "active".to_owned(),
                reason_code: None,
                message: None,
            }
        }
        async fn fetch_ax_controls(&self, _: Option<&str>) -> Result<Vec<RawAxControl>, String> {
            Ok(Vec::new())
        }
        async fn execute_action(&self, _: Option<&str>, _: &Value) -> ScreenActionOutcome {
            ScreenActionOutcome {
                ok: true,
                status: "ok".to_owned(),
                reason_code: None,
                message: None,
            }
        }
        async fn emergency_stop(&self, _: Option<&str>, _: &str) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let screen = Arc::new(
        LiveVoiceScreen::new(
            session_id.to_string(),
            false,
            Arc::new(CountingStopBridge(Arc::clone(&stop_count))),
        )
        .with_emergency_stop_debounce_ms(500),
    );
    let (ok, _, _) = screen
        .set_enabled(true, Some("mac-1".to_owned()), None)
        .await;
    assert!(ok);
    assert!(screen.hear_emergency_stop("停一下").await);
    // Second immediate partial within 500ms MUST be debounced!
    assert!(!screen.hear_emergency_stop("停一下").await);
    assert_eq!(stop_count.load(Ordering::SeqCst), 1);

    // 2. P1-4 + P1-5 + P1-2: Periodic digest timer, PG17 turn persistence (`voice_turns` + `channel_messages`),
    //    and real `PgBackgroundTaskDispatcher`!
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let media = VoiceMediaQueue::new(out_tx.clone()).unwrap();
    let infer = Arc::new(MockStreamInfer {
        calls: AtomicUsize::new(0),
        script: Mutex::new(vec![
            "SAY: 收到，我已为你记录。\nACT: {\"tool\":\"dispatch_background_task\",\"goal\":\"sync docs\",\"contextSummary\":\"voice\"}\nDONE\n".to_owned(),
        ]),
    });
    let brain = Arc::new(CascadedVoiceBrain::new(infer, Arc::new(MockTts), Some(6)));
    let digest_sink = Arc::new(RecordingDigestSink {
        fail_mode: AtomicBool::new(false),
        enqueued_keys: Mutex::new(Vec::new()),
    });
    // Short 60ms periodic interval to verify automatic periodic flush BEFORE shutdown (`P1-4`)!
    let digest = Arc::new(
        LiveVoiceDigestService::new(bot_id, chan_id, session_id, digest_sink.clone())
            .with_interval(Duration::from_millis(60)),
    );
    let pg_bg = Arc::new(
        PgBackgroundTaskDispatcher::new(pool.clone(), bot_id, chan_id)
            .with_poll_interval(Duration::from_millis(25)),
    );
    let pg_persist = Arc::new(PgLiveTurnPersistenceSink::new(
        pool.clone(),
        bot_id,
        chan_id,
        "cascaded".to_owned(),
    ));

    let coord = LiveVoiceCoordinator::new(
        session_id,
        brain.clone(),
        screen,
        media,
        digest.clone(),
        Some(pg_bg.clone()),
        out_tx,
        CancellationToken::new(),
    )
    .with_turn_persistence(pg_persist);

    coord
        .start(LiveVoiceSeedContext {
            system_instruction: "助手".to_owned(),
            turns: Vec::new(),
        })
        .await
        .unwrap();

    let turn_id = new_uuid_v7().to_string();
    coord
        .record_cascaded_user_turn(&turn_id, "帮我同步文档")
        .await;
    brain
        .handle_user_transcript(turn_id.clone(), "帮我同步文档".to_owned())
        .await;

    // Wait > 120ms so periodic digest timer fires automatically WITHOUT calling shutdown (`P1-4`)!
    tokio::time::sleep(Duration::from_millis(140)).await;
    assert!(
        !digest_sink.enqueued_keys.lock().await.is_empty(),
        "Periodic digest timer MUST flush entries automatically while call is still active"
    );

    // Verify `turn.completed` emitted with persisted assistantMessageIds (`P1-5`)
    let mut saw_turn_done = false;
    let turn_done_deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(turn_done_deadline);
    loop {
        tokio::select! {
            _ = &mut turn_done_deadline => break,
            item = out_rx.recv() => {
                let Some(item) = item else { break };
                if let OutboundWsItem::Control(VoiceServerPayload::TurnCompleted {
                    turn_id: tid,
                    assistant_message_ids,
                    ..
                }) = item
                    && tid == turn_id
                {
                    assert!(!assistant_message_ids.is_empty());
                    saw_turn_done = true;
                    break;
                }
            }
        }
    }
    assert!(saw_turn_done);

    // Verify `voice_turns` & `channel_messages` persisted in PG17 (`P1-5`)
    let turns = VoiceRepo::new(pool.clone())
        .list_turns(session_id)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].transcript_user.as_deref(), Some("帮我同步文档"));
    assert!(
        turns[0]
            .transcript_assistant
            .as_deref()
            .unwrap_or_default()
            .contains("收到，我已为你记录")
    );

    let msg_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1")
            .bind(chan_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        msg_count >= 2,
        "Both user & assistant messages must be persisted in channel_messages"
    );

    // Verify real `PgBackgroundTaskDispatcher` enqueued a `voice_background_task` job in `job_queue` (`P1-2`)
    let bg_row = sqlx::query(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'voice_background_task' AND payload->>'sessionId' = $1",
    )
    .bind(session_id.to_string())
    .fetch_one(&pool)
    .await
    .expect("PgBackgroundTaskDispatcher must enqueue real PG17 job");
    let bg_payload: Value = bg_row.try_get("payload").unwrap();
    assert_eq!(bg_payload["disableHostScreen"], true);
    assert_eq!(bg_payload["goal"], "sync docs");

    // Verify hangup fallback persists full result into `channel_messages`
    pg_bg
        .deliver_to_chat_after_hangup(
            session_id,
            "task-hangup-1",
            "后台文档同步已完成，共 12 份。",
        )
        .await;
    let hangup_msg: String = sqlx::query_scalar(
        "SELECT content FROM channel_messages WHERE channel_id = $1 AND client_id = $2",
    )
    .bind(chan_id)
    .bind(format!("voice-task-result:{session_id}:task-hangup-1"))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(hangup_msg.contains("共 12 份"));

    coord.shutdown().await;
}
