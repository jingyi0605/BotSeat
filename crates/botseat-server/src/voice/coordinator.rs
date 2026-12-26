//! Unified `LiveVoiceCoordinator` orchestrating `RealtimeVoiceBrain` (`GeminiLiveSession` or
//! `CascadedVoiceBrain`), `LiveVoiceScreen`, `VoiceMediaQueue`, `NON_BLOCKING` background tasks
//! (`disableHostScreen = true`), periodic + hangup `LiveVoiceDigestService`, and idempotent
//! `voice_turns` + `channel_messages` turn persistence (`FP-070`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::enums::JobQueueName;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, VoiceTurn};
use botseat_core::voice::{
    AudioStopReason, LiveVoiceSeedContext, ScreenControlStateKind, VoiceBackgroundTaskStatus,
    VoiceServerPayload, summarize_for_speech, voice_turn_client_id,
};
use botseat_db::{JobQueueRepo, Spec005ChatRepo, VoiceRepo};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::voice::brain::{BrainEvent, BrainToolResponse, RealtimeVoiceBrain};
use crate::voice::digest::LiveVoiceDigestService;
use crate::voice::live_screen::LiveVoiceScreen;
use crate::voice::media_queue::{OutboundWsItem, VoiceMediaQueue};

/// Pluggable non-blocking background worker dispatcher (`dispatch_background_task`, `FP-070`).
#[async_trait]
pub trait BackgroundTaskDispatcher: Send + Sync {
    /// Dispatch a background task with `disable_host_screen = true` and idempotent key
    /// `voice-task:<sessionId>:<taskId>`. Returns a receiver yielding the final result summary.
    async fn dispatch(
        &self,
        session_id: Uuid,
        task_id: String,
        goal: String,
        context_summary: String,
        disable_host_screen: bool,
    ) -> Result<oneshot::Receiver<Result<String, String>>, String>;

    /// Persist full background task result to chat when the voice call has already hung up.
    async fn deliver_to_chat_after_hangup(
        &self,
        session_id: Uuid,
        task_id: &str,
        full_result: &str,
    );
}

/// Production PG17-backed `BackgroundTaskDispatcher` enqueuing real `BotWake` jobs
/// (`kind = "voice_background_task"`, `disableHostScreen = true`) and delivering hangup fallbacks
/// into `channel_messages` (`P1-2`).
pub struct PgBackgroundTaskDispatcher {
    pool: PgPool,
    bot_id: Uuid,
    channel_id: Uuid,
    poll_interval: Duration,
}

impl PgBackgroundTaskDispatcher {
    pub fn new(pool: PgPool, bot_id: Uuid, channel_id: Uuid) -> Self {
        Self {
            pool,
            bot_id,
            channel_id,
            poll_interval: Duration::from_millis(250),
        }
    }

    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_millis(20));
        self
    }
}

#[async_trait]
impl BackgroundTaskDispatcher for PgBackgroundTaskDispatcher {
    async fn dispatch(
        &self,
        session_id: Uuid,
        task_id: String,
        goal: String,
        context_summary: String,
        disable_host_screen: bool,
    ) -> Result<oneshot::Receiver<Result<String, String>>, String> {
        let queue = JobQueueRepo::new(self.pool.clone());
        let dedupe_key = format!("voice-task:{session_id}:{task_id}");
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "voice_background_task",
                "botId": self.bot_id,
                "channelId": self.channel_id,
                "sessionId": session_id,
                "taskId": task_id,
                "goal": goal,
                "contextSummary": context_summary,
                "disableHostScreen": disable_host_screen,
            }),
        );
        job.dedupe_key = Some(dedupe_key);
        job.priority = 5;
        let enqueued = queue
            .enqueue(&job)
            .await
            .map_err(|e| format!("background_enqueue_failed:{e}"))?;

        let (tx, rx) = oneshot::channel();
        let pool = self.pool.clone();
        let job_id = enqueued.id;
        let poll_interval = self.poll_interval;
        let chan_id = self.channel_id;
        let bot_id = self.bot_id;

        tokio::spawn(async move {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(900) {
                let row = sqlx::query("SELECT status, last_error FROM job_queue WHERE id = $1")
                    .bind(job_id)
                    .fetch_optional(&pool)
                    .await;
                match row {
                    Ok(Some(r)) => {
                        let status: String = r.try_get("status").unwrap_or_default();
                        if status == "completed" {
                            // Retrieve latest completed run summary or assistant message
                            let summary: Option<String> = sqlx::query_scalar(
                                r#"
                                SELECT COALESCE(
                                    result_summary->>'text',
                                    result_summary->>'summary',
                                    CASE WHEN jsonb_typeof(result_summary) = 'string' THEN trim(both '"' from result_summary::text) ELSE NULL END
                                )
                                FROM runs
                                WHERE bot_id = $1 AND channel_id = $2 AND status = 'completed'
                                ORDER BY completed_at DESC NULLS LAST, created_at DESC
                                LIMIT 1
                                "#,
                            )
                            .bind(bot_id)
                            .bind(chan_id)
                            .fetch_optional(&pool)
                            .await
                            .ok()
                            .flatten()
                            .flatten();
                            let _ = tx
                                .send(Ok(summary.unwrap_or_else(|| "后台任务已完成。".to_owned())));
                            return;
                        }
                        if matches!(status.as_str(), "failed" | "dead_letter" | "cancelled") {
                            let err: String = r
                                .try_get::<Option<String>, _>("last_error")
                                .ok()
                                .flatten()
                                .unwrap_or_else(|| "background_task_failed".to_owned());
                            let _ = tx.send(Err(err));
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Err("background_job_missing".to_owned()));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("background_poll_error:{e}")));
                        return;
                    }
                }
                tokio::time::sleep(poll_interval).await;
            }
            let _ = tx.send(Err("background_task_timeout".to_owned()));
        });

        Ok(rx)
    }

    async fn deliver_to_chat_after_hangup(
        &self,
        session_id: Uuid,
        task_id: &str,
        full_result: &str,
    ) {
        let chat_repo = Spec005ChatRepo::new(self.pool.clone());
        let client_id = format!("voice-task-result:{session_id}:{task_id}");
        if let Err(err) = chat_repo
            .append_agent_message(
                self.channel_id,
                Some(self.bot_id),
                None,
                full_result,
                Some(&client_id),
                json!({
                    "voiceBackgroundTask": {
                        "sessionId": session_id,
                        "taskId": task_id,
                        "deliveredAfterHangup": true,
                    }
                }),
            )
            .await
        {
            tracing::warn!(
                session_id = %session_id,
                task_id = %task_id,
                reason_code = "bg_hangup_deliver_failed",
                error = %err,
                "Failed delivering completed background task to chat after hangup"
            );
        }
    }
}

/// Persistence sink for live/cascaded voice turns (`voice_turns` + `channel_messages`, `P1-5`).
#[async_trait]
pub trait LiveTurnPersistenceSink: Send + Sync {
    async fn persist_user_final(
        &self,
        session_id: Uuid,
        turn_id: &str,
        generation: u32,
        text: &str,
    ) -> Option<String>;

    async fn persist_assistant_turn_done(
        &self,
        session_id: Uuid,
        turn_id: &str,
        generation: u32,
        full_assistant_text: &str,
    ) -> Option<String>;
}

/// Production PG17 persistence sink for live/cascaded turns (`P1-5`).
pub struct PgLiveTurnPersistenceSink {
    pool: PgPool,
    bot_id: Uuid,
    channel_id: Uuid,
    engine: String,
}

impl PgLiveTurnPersistenceSink {
    pub fn new(pool: PgPool, bot_id: Uuid, channel_id: Uuid, engine: String) -> Self {
        Self {
            pool,
            bot_id,
            channel_id,
            engine,
        }
    }
}

#[async_trait]
impl LiveTurnPersistenceSink for PgLiveTurnPersistenceSink {
    async fn persist_user_final(
        &self,
        session_id: Uuid,
        turn_id: &str,
        generation: u32,
        text: &str,
    ) -> Option<String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let voice_repo = VoiceRepo::new(self.pool.clone());
        let turn_uuid = Uuid::parse_str(turn_id).unwrap_or_else(|_| new_uuid_v7());
        let seq = voice_repo.next_turn_sequence(session_id).await.unwrap_or(1);
        let _ = voice_repo
            .create_turn(&VoiceTurn {
                id: turn_uuid,
                session_id,
                sequence: seq,
                generation: generation as i64,
                speaker_bot_id: Some(self.bot_id),
                status: "processing".to_owned(),
                transcript_user: Some(trimmed.to_owned()),
                transcript_assistant: None,
                screen_control_meta: Some(json!({ "engine": self.engine })),
                started_at: Some(Utc::now()),
                completed_at: None,
                created_at: Utc::now(),
            })
            .await;

        let chat_repo = Spec005ChatRepo::new(self.pool.clone());
        let client_id = voice_turn_client_id(session_id, turn_id);
        match chat_repo
            .send_user_message_atomic(
                self.channel_id,
                trimmed,
                Some(&client_id),
                None,
                Some(json!({
                    "voice": {
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "engine": self.engine,
                    }
                })),
            )
            .await
        {
            Ok(sent) => {
                if sent.was_duplicate && sent.message.content.trim() != trimmed {
                    let _ = sqlx::query(
                        "UPDATE channel_messages SET content = $1, updated_at = now() WHERE id = $2",
                    )
                    .bind(trimmed)
                    .bind(sent.message.id)
                    .execute(&self.pool)
                    .await;
                    let _ =
                        sqlx::query("UPDATE voice_turns SET transcript_user = $1 WHERE id = $2")
                            .bind(trimmed)
                            .bind(turn_uuid)
                            .execute(&self.pool)
                            .await;
                }
                Some(sent.message.id.to_string())
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %session_id,
                    turn_id = %turn_id,
                    reason_code = "live_user_persist_failed",
                    error = %err,
                    "Failed persisting live voice user transcript"
                );
                None
            }
        }
    }

    async fn persist_assistant_turn_done(
        &self,
        session_id: Uuid,
        turn_id: &str,
        generation: u32,
        full_assistant_text: &str,
    ) -> Option<String> {
        let trimmed = full_assistant_text.trim();
        let voice_repo = VoiceRepo::new(self.pool.clone());
        let turn_uuid = Uuid::parse_str(turn_id).unwrap_or_else(|_| new_uuid_v7());
        let mut assistant_msg_id = None;

        if !trimmed.is_empty() {
            let chat_repo = Spec005ChatRepo::new(self.pool.clone());
            let client_id = format!("voice-reply:{session_id}:{turn_id}");
            match chat_repo
                .append_agent_message(
                    self.channel_id,
                    Some(self.bot_id),
                    None,
                    trimmed,
                    Some(&client_id),
                    json!({
                        "voice": {
                            "sessionId": session_id,
                            "turnId": turn_id,
                            "engine": self.engine,
                        }
                    }),
                )
                .await
            {
                Ok((msg, _)) => {
                    assistant_msg_id = Some(msg.id.to_string());
                }
                Err(err) => {
                    tracing::warn!(
                        session_id = %session_id,
                        turn_id = %turn_id,
                        reason_code = "live_assistant_persist_failed",
                        error = %err,
                        "Failed persisting live voice assistant reply"
                    );
                }
            }
        }

        let _ = voice_repo
            .update_turn(
                turn_uuid,
                "completed",
                Some(generation as i64),
                Some(self.bot_id),
                None,
                (!trimmed.is_empty()).then_some(trimmed),
                assistant_msg_id
                    .as_ref()
                    .map(|mid| json!({ "assistantMessageId": mid }))
                    .as_ref(),
                true,
            )
            .await;

        assistant_msg_id
    }
}

pub struct LiveVoiceCoordinator {
    session_id: Uuid,
    brain: Arc<dyn RealtimeVoiceBrain>,
    screen: Arc<LiveVoiceScreen>,
    media: VoiceMediaQueue,
    digest: Arc<LiveVoiceDigestService>,
    bg_dispatcher: Option<Arc<dyn BackgroundTaskDispatcher>>,
    turn_persistence: Option<Arc<dyn LiveTurnPersistenceSink>>,
    out_tx: mpsc::UnboundedSender<OutboundWsItem>,
    online: Arc<AtomicBool>,
    frame_pump_cancel: Arc<Mutex<Option<CancellationToken>>>,
    cancel: CancellationToken,
}

impl LiveVoiceCoordinator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: Uuid,
        brain: Arc<dyn RealtimeVoiceBrain>,
        screen: Arc<LiveVoiceScreen>,
        media: VoiceMediaQueue,
        digest: Arc<LiveVoiceDigestService>,
        bg_dispatcher: Option<Arc<dyn BackgroundTaskDispatcher>>,
        out_tx: mpsc::UnboundedSender<OutboundWsItem>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            session_id,
            brain,
            screen,
            media,
            digest,
            bg_dispatcher,
            turn_persistence: None,
            out_tx,
            online: Arc::new(AtomicBool::new(true)),
            frame_pump_cancel: Arc::new(Mutex::new(None)),
            cancel,
        }
    }

    pub fn with_turn_persistence(mut self, sink: Arc<dyn LiveTurnPersistenceSink>) -> Self {
        self.turn_persistence = Some(sink);
        self
    }

    pub fn engine_name(&self) -> &'static str {
        self.brain.engine_name()
    }

    pub fn screen(&self) -> &Arc<LiveVoiceScreen> {
        &self.screen
    }

    pub fn digest(&self) -> &Arc<LiveVoiceDigestService> {
        &self.digest
    }

    /// Connect the underlying `RealtimeVoiceBrain`, spawn the periodic digest timer (`P1-4`),
    /// and run the coordinator event loop.
    pub async fn start(&self, seed: LiveVoiceSeedContext) -> Result<(), String> {
        let mut ev_rx = self.brain.connect(seed).await?;

        // Periodic silent digest timer (default 600s via `VOICE_DIGEST_INTERVAL_SECS`, `P1-4`)
        {
            let digest_timer = Arc::clone(&self.digest);
            let timer_cancel = self.cancel.clone();
            let interval_dur = digest_timer.interval();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(interval_dur);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                // Consume immediate tick at t=0
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = timer_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let _ = digest_timer.flush().await;
                        }
                    }
                }
            });
        }

        // 3-second frame stall watchdog -> transitions active screen control to `degraded` (`FP-070`)
        {
            let stall_screen = Arc::clone(&self.screen);
            let stall_out = self.out_tx.clone();
            let stall_cancel = self.cancel.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = stall_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            if stall_screen.check_frame_stall().await {
                                let (_, _, mid) = stall_screen.current_state().await;
                                let _ = stall_out.send(OutboundWsItem::Control(
                                    VoiceServerPayload::ScreenControlState {
                                        enabled: true,
                                        state: ScreenControlStateKind::Degraded,
                                        machine_id: mid,
                                        reason_code: Some("screen_frame_stalled".to_owned()),
                                    },
                                ));
                            }
                        }
                    }
                }
            });
        }

        // Real-time host machine / grant revocation watcher (`Spec 009` <-> `Spec 013`)
        if let Some(mut rev_rx) = self.screen.subscribe_revocations() {
            let rev_screen = Arc::clone(&self.screen);
            let rev_brain = Arc::clone(&self.brain);
            let rev_media = self.media.clone();
            let rev_out = self.out_tx.clone();
            let rev_pump = Arc::clone(&self.frame_pump_cancel);
            let rev_cancel = self.cancel.clone();
            let rev_sid = self.session_id;
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rev_cancel.cancelled() => break,
                        res = rev_rx.recv() => {
                            match res {
                                Ok((revoked_mid, reason)) => {
                                    if let Some(mid_str) = rev_screen.handle_host_revoked(revoked_mid).await {
                                        if let Some(prev) = rev_pump.lock().await.take() {
                                            prev.cancel();
                                        }
                                        rev_brain.interrupt().await;
                                        let _ = rev_media.stop_generation(AudioStopReason::Stop, None).await;
                                        tracing::info!(
                                            session_id = %rev_sid,
                                            machine_id = %revoked_mid,
                                            reason_code = %reason,
                                            "Active voice screen control aborted due to host/grant revocation"
                                        );
                                        let _ = rev_out.send(OutboundWsItem::Control(
                                            VoiceServerPayload::ScreenControlState {
                                                enabled: false,
                                                state: ScreenControlStateKind::Off,
                                                machine_id: Some(mid_str),
                                                reason_code: Some(reason),
                                            },
                                        ));
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                    // P2-5: Re-verify bound machine eligibility after lag so a
                                    // missed revocation event can never leave screen control active!
                                    if let Some((mid_str, reason)) =
                                        rev_screen.verify_bound_machine_or_revoke().await
                                    {
                                        if let Some(prev) = rev_pump.lock().await.take() {
                                            prev.cancel();
                                        }
                                        rev_brain.interrupt().await;
                                        let _ = rev_media
                                            .stop_generation(AudioStopReason::Stop, None)
                                            .await;
                                        tracing::warn!(
                                            session_id = %rev_sid,
                                            machine_id = %mid_str,
                                            skipped,
                                            reason_code = %reason,
                                            "Active voice screen control aborted after lagged revocation re-check"
                                        );
                                        let _ = rev_out.send(OutboundWsItem::Control(
                                            VoiceServerPayload::ScreenControlState {
                                                enabled: false,
                                                state: ScreenControlStateKind::Off,
                                                machine_id: Some(mid_str),
                                                reason_code: Some(reason),
                                            },
                                        ));
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });
        }

        let session_id = self.session_id;
        let brain = Arc::clone(&self.brain);
        let screen = Arc::clone(&self.screen);
        let media = self.media.clone();
        let digest = Arc::clone(&self.digest);
        let bg_dispatcher = self.bg_dispatcher.clone();
        let turn_persistence = self.turn_persistence.clone();
        let out_tx = self.out_tx.clone();
        let online = Arc::clone(&self.online);
        let frame_pump_cancel = Arc::clone(&self.frame_pump_cancel);
        let cancel = self.cancel.clone();

        tokio::spawn(async move {
            // Track per-turn captured generation (P2), persisted user message ID, and full assistant text (P1-5)
            let mut turn_generations: HashMap<String, u32> = HashMap::new();
            let mut turn_user_msg_ids: HashMap<String, String> = HashMap::new();
            let mut turn_assistant_texts: HashMap<String, String> = HashMap::new();

            while let Some(ev) = tokio::select! {
                _ = cancel.cancelled() => None,
                item = ev_rx.recv() => item,
            } {
                match ev {
                    BrainEvent::UserPartial { turn_id, text } => {
                        if let Some(mid) = screen.mark_emergency_stop_if_matched(&text).await {
                            // P2-3: Immediately notify client + stop local audio + interrupt brain
                            // in parallel with dispatching host emergency stop!
                            let _ = out_tx.send(OutboundWsItem::Control(
                                VoiceServerPayload::ScreenControlState {
                                    enabled: true,
                                    state: ScreenControlStateKind::Stopped,
                                    machine_id: mid.clone(),
                                    reason_code: Some("user_stopped".to_owned()),
                                },
                            ));
                            let _ = tokio::join!(
                                brain.interrupt(),
                                media.stop_generation(AudioStopReason::Stop, None),
                                screen.dispatch_emergency_stop(mid.as_deref(), "user_stopped"),
                            );
                            tracing::info!(
                                session_id = %session_id,
                                reason_code = "user_stopped",
                                "Emergency stop triggered from partial transcript"
                            );
                        }
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::TranscriptPartial {
                                turn_id,
                                text,
                                is_final: false,
                            },
                        ));
                    }
                    BrainEvent::UserFinal { turn_id, text } => {
                        let gen_id = match turn_generations.get(&turn_id).copied() {
                            Some(g) => g,
                            None => {
                                let g = media.current_generation().await;
                                turn_generations.insert(turn_id.clone(), g);
                                g
                            }
                        };
                        let first_for_turn = !turn_user_msg_ids.contains_key(&turn_id);
                        if first_for_turn {
                            digest.record("user", &text).await;
                        }
                        if let Some(sink) = &turn_persistence
                            && let Some(uid) = sink
                                .persist_user_final(session_id, &turn_id, gen_id, &text)
                                .await
                        {
                            turn_user_msg_ids.insert(turn_id.clone(), uid);
                        }
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::TranscriptFinal {
                                turn_id,
                                text,
                                is_final: true,
                            },
                        ));
                    }
                    BrainEvent::AssistantText { turn_id, text } => {
                        let gen_id = match turn_generations.get(&turn_id).copied() {
                            Some(g) => g,
                            None => {
                                let g = media.current_generation().await;
                                turn_generations.insert(turn_id.clone(), g);
                                g
                            }
                        };
                        // Drop stale captions if emergency stop / barge-in already advanced generation!
                        if gen_id != media.current_generation().await {
                            continue;
                        }
                        let entry = turn_assistant_texts.entry(turn_id.clone()).or_default();
                        let had_prior = !entry.is_empty();
                        if had_prior {
                            let needs_space = entry
                                .chars()
                                .last()
                                .is_some_and(|c| c.is_ascii_alphanumeric())
                                && text
                                    .chars()
                                    .next()
                                    .is_some_and(|c| c.is_ascii_alphanumeric());
                            if needs_space {
                                entry.push(' ');
                            }
                        }
                        entry.push_str(&text);
                        let msg_id = format!("live-reply:{turn_id}");
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::ReplyMessage {
                                turn_id,
                                message_id: msg_id.clone(),
                                text: entry.clone(),
                                generation: gen_id,
                                speaker_bot_id: None,
                                replaces: had_prior.then_some(msg_id),
                            },
                        ));
                    }
                    BrainEvent::AssistantAudio24k { turn_id, pcm_24k } => {
                        // Use captured generation so in-flight TTS frames from a stopped turn NEVER
                        // leak onto the new generation (P2).
                        let gen_id = match turn_generations.get(&turn_id).copied() {
                            Some(g) => g,
                            None => {
                                let g = media.current_generation().await;
                                turn_generations.insert(turn_id.clone(), g);
                                g
                            }
                        };
                        let _ = media
                            .push_pcm24k_bytes(gen_id, &turn_id, None, &pcm_24k)
                            .await;
                    }
                    BrainEvent::ToolCall(call) => {
                        let t0 = Instant::now();
                        let resp = handle_tool_call(
                            session_id,
                            &call.call_id,
                            &call.tool,
                            &call.args,
                            &screen,
                            &brain,
                            &digest,
                            bg_dispatcher.as_ref(),
                            &out_tx,
                            &online,
                            &frame_pump_cancel,
                            &cancel,
                        )
                        .await;
                        let tool_dispatch_ms = t0.elapsed().as_millis() as u64;
                        tracing::info!(
                            session_id = %session_id,
                            tool = %call.tool,
                            tool_dispatch_ms,
                            reason_code = resp.terminal_status.as_deref().unwrap_or("ok"),
                            "Live voice tool call dispatched"
                        );
                        brain.submit_tool_response(resp).await;
                    }
                    BrainEvent::Interrupted => {
                        let _ = media.stop_generation(AudioStopReason::BargeIn, None).await;
                    }
                    BrainEvent::TurnDone { turn_id } => {
                        let gen_id = turn_generations
                            .remove(&turn_id)
                            .unwrap_or(media.current_generation().await);
                        let _ = media.flush_pcm_tail(gen_id, &turn_id, None).await;
                        let user_msg_id = turn_user_msg_ids.remove(&turn_id);
                        let assistant_text =
                            turn_assistant_texts.remove(&turn_id).unwrap_or_default();
                        if !assistant_text.trim().is_empty() {
                            digest.record("assistant", &assistant_text).await;
                        }
                        let mut assistant_message_ids = Vec::new();
                        if let Some(sink) = &turn_persistence
                            && let Some(aid) = sink
                                .persist_assistant_turn_done(
                                    session_id,
                                    &turn_id,
                                    gen_id,
                                    &assistant_text,
                                )
                                .await
                        {
                            assistant_message_ids.push(aid);
                        }
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::TurnCompleted {
                                turn_id,
                                user_message_id: user_msg_id,
                                run_id: None,
                                assistant_message_ids,
                                status: "completed".to_owned(),
                            },
                        ));
                    }
                    BrainEvent::Unavailable { reason } => {
                        tracing::warn!(
                            session_id = %session_id,
                            reason_code = %reason,
                            "Live voice brain became unavailable"
                        );
                        let (_, _, mid) = screen.set_enabled(false, None, None).await;
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::ScreenControlState {
                                enabled: false,
                                state: ScreenControlStateKind::Off,
                                machine_id: mid,
                                reason_code: Some(reason),
                            },
                        ));
                        break;
                    }
                }
            }
        });

        Ok(())
    }

    /// Model-free `<200ms` emergency stop hook called directly from `VoiceTurnController::on_partial`.
    pub async fn on_partial_transcript(&self, text: &str) -> bool {
        if let Some(mid) = self.screen.mark_emergency_stop_if_matched(text).await {
            // P2-3: Emit `Stopped`, stop audio, and interrupt brain immediately in parallel with
            // dispatching the host-side emergency stop so stop latency never waits on host RTT.
            let _ = self.out_tx.send(OutboundWsItem::Control(
                VoiceServerPayload::ScreenControlState {
                    enabled: true,
                    state: ScreenControlStateKind::Stopped,
                    machine_id: mid.clone(),
                    reason_code: Some("user_stopped".to_owned()),
                },
            ));
            let _ = tokio::join!(
                self.brain.interrupt(),
                self.media.stop_generation(AudioStopReason::Stop, None),
                self.screen
                    .dispatch_emergency_stop(mid.as_deref(), "user_stopped"),
            );
            tracing::info!(
                session_id = %self.session_id,
                reason_code = "user_stopped",
                "Emergency stop triggered from partial STT hook"
            );
            return true;
        }
        false
    }

    /// Try local instant screen command on final transcript before invoking LLM.
    pub async fn try_instant_screen_command(&self, turn_id: &str, text: &str) -> bool {
        if let Some(outcome) = self.screen.try_execute_instant_command(turn_id, text).await {
            self.digest
                .record("screen", format!("instant:{}", outcome.status))
                .await;
            return true;
        }
        false
    }

    pub async fn ingest_host_frame(&self, jpeg_bytes: &[u8]) {
        let (pushed, recovered) = self
            .screen
            .ingest_host_frame_with_recovery(jpeg_bytes)
            .await;
        if recovered {
            let (_, _, mid) = self.screen.current_state().await;
            let _ = self.out_tx.send(OutboundWsItem::Control(
                VoiceServerPayload::ScreenControlState {
                    enabled: true,
                    state: ScreenControlStateKind::Active,
                    machine_id: mid,
                    reason_code: None,
                },
            ));
        }
        if let Some((b64, ax)) = pushed {
            self.brain.update_screen_frame(b64, ax).await;
        }
    }

    pub async fn set_screen_control(
        &self,
        enabled: bool,
        machine_id: Option<String>,
        instant_commands: Option<bool>,
    ) {
        let (active, state, reason_code) = self
            .screen
            .set_enabled(enabled, machine_id.clone(), instant_commands)
            .await;
        let resolved_mid = self.screen.current_state().await.2.or(machine_id);
        if active {
            if let Ok((_ver, summary)) = self.screen.refresh_controls().await {
                self.brain.update_screen_frame(String::new(), summary).await;
            }
            spawn_screen_frame_pump(
                Arc::clone(&self.screen),
                Arc::clone(&self.brain),
                self.out_tx.clone(),
                Arc::clone(&self.frame_pump_cancel),
                self.cancel.clone(),
            )
            .await;
        } else if let Some(prev) = self.frame_pump_cancel.lock().await.take() {
            prev.cancel();
        }
        let _ = self.out_tx.send(OutboundWsItem::Control(
            VoiceServerPayload::ScreenControlState {
                enabled: active,
                state,
                machine_id: resolved_mid,
                reason_code,
            },
        ));
    }

    pub async fn interrupt(&self) {
        self.brain.interrupt().await;
    }

    /// Persist a cascaded user turn before running `CascadedVoiceBrain::handle_user_transcript` (`P1-5`).
    pub async fn record_cascaded_user_turn(&self, turn_id: &str, text: &str) {
        self.digest.record("user", text).await;
        if let Some(sink) = &self.turn_persistence {
            let gen_id = self.media.current_generation().await;
            let _ = sink
                .persist_user_final(self.session_id, turn_id, gen_id, text)
                .await;
        }
    }

    /// Close coordinator, mark offline (so finishing background tasks route to chat), and flush digest.
    pub async fn shutdown(&self) {
        self.online.store(false, Ordering::SeqCst);
        self.cancel.cancel();
        if let Some(prev) = self.frame_pump_cancel.lock().await.take() {
            prev.cancel();
        }
        let _ = self.screen.set_enabled(false, None, None).await;
        self.brain.close().await;
        let _ = self.digest.flush().await;
    }
}

/// Start (or replace) the background task forwarding in-memory frames from Spec 013
/// `ScreenFrameStreamService` into `LiveVoiceScreen::ingest_host_frame_with_recovery` and
/// `RealtimeVoiceBrain::update_screen_frame` (1fps throttled, zero disk persistence).
async fn spawn_screen_frame_pump(
    screen: Arc<LiveVoiceScreen>,
    brain: Arc<dyn RealtimeVoiceBrain>,
    out_tx: mpsc::UnboundedSender<OutboundWsItem>,
    pump_slot: Arc<Mutex<Option<CancellationToken>>>,
    parent_cancel: CancellationToken,
) {
    if let Some(prev) = pump_slot.lock().await.take() {
        prev.cancel();
    }
    let Some((machine_id, sub_id, mut rx)) = screen.subscribe_frames().await else {
        return;
    };
    let pump_cancel = parent_cancel.child_token();
    *pump_slot.lock().await = Some(pump_cancel.clone());

    tokio::spawn(async move {
        use base64::Engine as _;

        loop {
            let frame_opt = tokio::select! {
                _ = pump_cancel.cancelled() => None,
                item = rx.recv() => item,
            };
            let Some(frame) = frame_opt else { break };
            // P2-8: Ignore non-JPEG frames and strictly reject invalid base64 payloads.
            if !frame.mime_type.eq_ignore_ascii_case("image/jpeg") {
                continue;
            }
            let Ok(raw_bytes) =
                base64::engine::general_purpose::STANDARD.decode(frame.data.as_bytes())
            else {
                tracing::warn!(
                    machine_id = %machine_id,
                    seq = frame.seq,
                    "Dropping host screen frame with invalid base64 payload"
                );
                continue;
            };
            if raw_bytes.is_empty() {
                continue;
            }
            let (pushed, recovered) = screen.ingest_host_frame_with_recovery(&raw_bytes).await;
            if recovered {
                let (_, _, mid) = screen.current_state().await;
                let _ = out_tx.send(OutboundWsItem::Control(
                    VoiceServerPayload::ScreenControlState {
                        enabled: true,
                        state: ScreenControlStateKind::Active,
                        machine_id: mid,
                        reason_code: None,
                    },
                ));
            }
            if let Some((b64, ax)) = pushed {
                brain.update_screen_frame(b64, ax).await;
            }
        }
        screen.unsubscribe_frames(machine_id, sub_id).await;
    });
}

#[allow(clippy::too_many_arguments)]
async fn handle_tool_call(
    session_id: Uuid,
    call_id: &str,
    tool: &str,
    args: &Value,
    screen: &Arc<LiveVoiceScreen>,
    brain: &Arc<dyn RealtimeVoiceBrain>,
    digest: &Arc<LiveVoiceDigestService>,
    bg_dispatcher: Option<&Arc<dyn BackgroundTaskDispatcher>>,
    out_tx: &mpsc::UnboundedSender<OutboundWsItem>,
    online: &Arc<AtomicBool>,
    frame_pump_cancel: &Arc<Mutex<Option<CancellationToken>>>,
    parent_cancel: &CancellationToken,
) -> BrainToolResponse {
    match tool {
        "enable_screen_control" => {
            let mid = args
                .get("machineId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let (enabled, state, reason) = screen.set_enabled(true, mid.clone(), None).await;
            let resolved_mid = screen.current_state().await.2.or(mid);
            if enabled {
                if let Ok((_ver, summary)) = screen.refresh_controls().await {
                    brain.update_screen_frame(String::new(), summary).await;
                }
                spawn_screen_frame_pump(
                    Arc::clone(screen),
                    Arc::clone(brain),
                    out_tx.clone(),
                    Arc::clone(frame_pump_cancel),
                    parent_cancel.clone(),
                )
                .await;
            }
            let _ = out_tx.send(OutboundWsItem::Control(
                VoiceServerPayload::ScreenControlState {
                    enabled,
                    state,
                    machine_id: resolved_mid,
                    reason_code: reason.clone(),
                },
            ));
            BrainToolResponse {
                call_id: call_id.to_owned(),
                tool: tool.to_owned(),
                result: json!({ "ok": enabled, "reasonCode": reason }),
                terminal_status: (!enabled)
                    .then(|| reason.unwrap_or_else(|| "screen_off".to_owned())),
            }
        }
        "refresh_screen_controls" => match screen.refresh_controls().await {
            Ok((ver, summary)) => {
                brain.update_screen_frame(String::new(), summary).await;
                BrainToolResponse {
                    call_id: call_id.to_owned(),
                    tool: tool.to_owned(),
                    result: json!({ "ok": true, "controlVersion": ver }),
                    terminal_status: None,
                }
            }
            Err(code) => BrainToolResponse {
                call_id: call_id.to_owned(),
                tool: tool.to_owned(),
                result: json!({ "ok": false, "status": code }),
                terminal_status: Some(code),
            },
        },
        "host_screen" => {
            let outcome = screen.execute_host_screen_action(args).await;
            digest
                .record("screen", format!("action:{}", outcome.status))
                .await;
            let terminal = if !outcome.ok || outcome.status == "awaiting_user_confirmation_on_mac" {
                outcome
                    .reason_code
                    .clone()
                    .or_else(|| Some(outcome.status.clone()))
            } else {
                None
            };
            BrainToolResponse {
                call_id: call_id.to_owned(),
                tool: tool.to_owned(),
                result: json!({
                    "ok": outcome.ok,
                    "status": outcome.status,
                    "reasonCode": outcome.reason_code,
                    "message": outcome.message,
                }),
                terminal_status: terminal,
            }
        }
        "dispatch_background_task" => {
            let goal = args
                .get("goal")
                .and_then(Value::as_str)
                .unwrap_or("background task")
                .to_owned();
            let context_summary = args
                .get("contextSummary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let task_id = new_uuid_v7().to_string();

            let Some(dispatcher) = bg_dispatcher else {
                return BrainToolResponse {
                    call_id: call_id.to_owned(),
                    tool: tool.to_owned(),
                    result: json!({ "ok": false, "error": "background_dispatcher_unavailable" }),
                    terminal_status: None,
                };
            };

            let _ = out_tx.send(OutboundWsItem::Control(
                VoiceServerPayload::VoiceBackgroundTask {
                    task_id: task_id.clone(),
                    status: VoiceBackgroundTaskStatus::Running,
                    summary: None,
                },
            ));

            // NON_BLOCKING: explicitly sets `disable_host_screen = true` so background tasks never
            // fight over the desktop with live voice screen control!
            match dispatcher
                .dispatch(session_id, task_id.clone(), goal, context_summary, true)
                .await
            {
                Ok(rx) => {
                    let brain_bg = Arc::clone(brain);
                    let digest_bg = Arc::clone(digest);
                    let disp_bg = Arc::clone(dispatcher);
                    let out_bg = out_tx.clone();
                    let online_bg = Arc::clone(online);
                    let tid = task_id.clone();

                    tokio::spawn(async move {
                        let res =
                            tokio::time::timeout(std::time::Duration::from_secs(900), rx).await;
                        match res {
                            Ok(Ok(Ok(full_output))) => {
                                let spoken_summary = summarize_for_speech(&full_output, 400);
                                digest_bg.record("task", &spoken_summary).await;
                                if online_bg.load(Ordering::SeqCst) {
                                    let _ = out_bg.send(OutboundWsItem::Control(
                                        VoiceServerPayload::VoiceBackgroundTask {
                                            task_id: tid,
                                            status: VoiceBackgroundTaskStatus::Completed,
                                            summary: Some(spoken_summary.clone()),
                                        },
                                    ));
                                    brain_bg.announce_when_idle(spoken_summary).await;
                                } else {
                                    disp_bg
                                        .deliver_to_chat_after_hangup(
                                            session_id,
                                            &tid,
                                            &full_output,
                                        )
                                        .await;
                                }
                            }
                            _ => {
                                if online_bg.load(Ordering::SeqCst) {
                                    let _ = out_bg.send(OutboundWsItem::Control(
                                        VoiceServerPayload::VoiceBackgroundTask {
                                            task_id: tid,
                                            status: VoiceBackgroundTaskStatus::Failed,
                                            summary: None,
                                        },
                                    ));
                                }
                            }
                        }
                    });

                    BrainToolResponse {
                        call_id: call_id.to_owned(),
                        tool: tool.to_owned(),
                        result: json!({
                            "ok": true,
                            "taskId": task_id,
                            "nonBlocking": true,
                            "disableHostScreen": true,
                        }),
                        terminal_status: None,
                    }
                }
                Err(e) => BrainToolResponse {
                    call_id: call_id.to_owned(),
                    tool: tool.to_owned(),
                    result: json!({ "ok": false, "error": e }),
                    terminal_status: None,
                },
            }
        }
        _ => BrainToolResponse {
            call_id: call_id.to_owned(),
            tool: tool.to_owned(),
            result: json!({ "ok": false, "error": "unsupported_tool" }),
            terminal_status: None,
        },
    }
}
