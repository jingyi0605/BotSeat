//! Cascaded realtime voice + default LLM streaming screen-control brain (`CascadedVoiceBrain`, `FP-070`):
//! - Streams default LLM via `botseat-computer` `POST /v1/infer/stream` (`reasoning = off`)
//! - Incrementally parses `SAY:` / `ACT:` / `DONE` via `CascadedStreamParser`
//! - Immediate per-sentence TTS synthesis via `WarmTtsPool`
//! - Bounded Observe-Plan-Act loop (default max 6 steps)
//! - Single-frame visual boundedness invariant: strictly 0 images in history, <= 1 latest frame in
//!   the active observation message
//! - Automatic `vision_unsupported` downgrade to AX-only mode with single in-place retry
//! - Instant cancellation of in-flight stream & pending tool wait on `interrupt()` / emergency stop.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::ids::new_uuid_v7;
use botseat_core::inference::ReasoningLevel;
use botseat_core::voice::{
    CascadedParseEvent, CascadedStreamParser, ComputerStreamInferenceEvent,
    ComputerStreamInferenceRequest, LiveVoiceSeedContext, StreamInferenceImage,
    StreamInferenceMessage,
};
use botseat_messaging::voice::{VoiceTtsFactory, WarmTtsPool};
use tokio::sync::{Mutex, Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::voice::brain::{
    BrainEvent, BrainToolCall, BrainToolResponse, RealtimeVoiceBrain, StreamInferClient,
};

pub const CASCADED_DEFAULT_MAX_STEPS: usize = 6;
pub const CASCADED_HISTORY_MAX_MESSAGES: usize = 16;
pub const CASCADED_HISTORY_MAX_CHARS: usize = 12_000;
const CASCADED_STEP_SETTLE_MS: u64 = 120;

/// Terminal tool statuses that immediately stop autonomous continuation (`design.md` §2.3.4).
const TERMINAL_TOOL_STATUSES: &[&str] = &[
    "awaiting_user_confirmation_on_mac",
    "user_stopped",
    "user_took_over",
    "screen_off",
    "permission_missing",
    "screen_space_unsupported",
    "already_handled",
    "cancelled",
];

#[derive(Debug, Clone, Default)]
struct LatestScreenObs {
    jpeg_base64: Option<String>,
    ax_summary: String,
    version: u64,
}

struct BrainRuntimeState {
    seed: LiveVoiceSeedContext,
    history: Vec<StreamInferenceMessage>,
    screen: LatestScreenObs,
    pending_tool_waiters: HashMap<String, oneshot::Sender<BrainToolResponse>>,
    pending_announcements: Vec<String>,
    active_turn_cancel: Option<CancellationToken>,
}

pub struct CascadedVoiceBrain {
    infer_client: Arc<dyn StreamInferClient>,
    tts_pool: Arc<WarmTtsPool>,
    max_steps: usize,
    vision_disabled: Arc<AtomicBool>,
    state: Arc<Mutex<BrainRuntimeState>>,
    ev_tx: Mutex<Option<mpsc::UnboundedSender<BrainEvent>>>,
    frame_notify: Arc<Notify>,
    session_cancel: CancellationToken,
    /// Serializes user turns so steps never interleave.
    turn_lock: Arc<Mutex<()>>,
}

impl CascadedVoiceBrain {
    pub fn new(
        infer_client: Arc<dyn StreamInferClient>,
        tts_factory: Arc<dyn VoiceTtsFactory>,
        max_steps: Option<usize>,
    ) -> Self {
        Self {
            infer_client,
            tts_pool: Arc::new(WarmTtsPool::new(tts_factory)),
            max_steps: max_steps.unwrap_or(CASCADED_DEFAULT_MAX_STEPS).clamp(1, 12),
            vision_disabled: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(BrainRuntimeState {
                seed: LiveVoiceSeedContext {
                    system_instruction: String::new(),
                    turns: Vec::new(),
                },
                history: Vec::new(),
                screen: LatestScreenObs::default(),
                pending_tool_waiters: HashMap::new(),
                pending_announcements: Vec::new(),
                active_turn_cancel: None,
            })),
            ev_tx: Mutex::new(None),
            frame_notify: Arc::new(Notify::new()),
            session_cancel: CancellationToken::new(),
            turn_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn is_vision_disabled(&self) -> bool {
        self.vision_disabled.load(Ordering::SeqCst)
    }

    /// Trigger a full cascaded Observe-Plan-Act turn from a committed user transcript.
    pub async fn handle_user_transcript(&self, turn_id: String, text: String) {
        let _turn_guard = self.turn_lock.lock().await;
        if self.session_cancel.is_cancelled() {
            return;
        }

        let turn_cancel = self.session_cancel.child_token();
        {
            let mut st = self.state.lock().await;
            if let Some(prev) = st.active_turn_cancel.replace(turn_cancel.clone()) {
                prev.cancel();
            }
        }

        let ev_tx = match self.ev_tx.lock().await.clone() {
            Some(tx) => tx,
            None => return,
        };

        let mut step_user_text = text.clone();

        for step_idx in 1..=self.max_steps {
            if turn_cancel.is_cancelled() {
                break;
            }

            let (mut req, has_image) = self.build_step_request(&step_user_text).await;
            let mut retried_ax_only = false;

            let step_outcome = loop {
                if turn_cancel.is_cancelled() {
                    break StepOutcome::Cancelled;
                }

                let out = self
                    .run_single_stream_step(&turn_id, req.clone(), &ev_tx, turn_cancel.clone())
                    .await;

                match out {
                    StepOutcome::VisionUnsupported if has_image && !retried_ax_only => {
                        // Automatically disable vision for the remainder of the session & retry in-place once!
                        self.vision_disabled.store(true, Ordering::SeqCst);
                        retried_ax_only = true;
                        let (retry_req, _) = self.build_step_request(&step_user_text).await;
                        req = retry_req;
                        continue;
                    }
                    other => break other,
                }
            };

            match step_outcome {
                StepOutcome::Cancelled => break,
                StepOutcome::ModelUnconfigured => {
                    let msg = "当前未配置默认大模型，请在设置中配置模型后再试。".to_owned();
                    let _ = ev_tx.send(BrainEvent::AssistantText {
                        turn_id: turn_id.clone(),
                        text: msg.clone(),
                    });
                    self.speak_sentence(&turn_id, &msg, &ev_tx, turn_cancel.clone())
                        .await;
                    break;
                }
                StepOutcome::Unavailable(reason) => {
                    let _ = ev_tx.send(BrainEvent::Unavailable { reason });
                    break;
                }
                StepOutcome::VisionUnsupported => {
                    // Already retried without image and still failed
                    let _ = ev_tx.send(BrainEvent::Unavailable {
                        reason: "vision_unsupported".to_owned(),
                    });
                    break;
                }
                StepOutcome::Completed {
                    assistant_text,
                    sync_tool_waiters,
                    saw_done,
                } => {
                    // Append user & assistant text to sliding history (STRICTLY ZERO images stored!)
                    self.append_history(&step_user_text, &assistant_text).await;

                    if sync_tool_waiters.is_empty() || saw_done || step_idx >= self.max_steps {
                        break;
                    }

                    // Await all synchronous tool receipts for this step
                    let mut tool_results = Vec::with_capacity(sync_tool_waiters.len());
                    let mut hit_terminal: Option<String> = None;

                    for (call_id, tool, rx) in sync_tool_waiters {
                        let resp = tokio::select! {
                            _ = turn_cancel.cancelled() => {
                                hit_terminal = Some("cancelled".to_owned());
                                break;
                            }
                            res = tokio::time::timeout(Duration::from_secs(15), rx) => {
                                match res {
                                    Ok(Ok(r)) => r,
                                    _ => BrainToolResponse {
                                        call_id: call_id.clone(),
                                        tool: tool.clone(),
                                        result: serde_json::json!({ "ok": false, "status": "timeout" }),
                                        terminal_status: Some("timeout".to_owned()),
                                    },
                                }
                            }
                        };
                        if let Some(ts) = resp.terminal_status.as_deref()
                            && TERMINAL_TOOL_STATUSES.contains(&ts)
                        {
                            hit_terminal = Some(ts.to_owned());
                        }
                        tool_results.push(resp);
                    }

                    if let Some(term) = hit_terminal {
                        if term == "awaiting_user_confirmation_on_mac" {
                            let prompt = "请在屏幕上确认或取消。".to_owned();
                            let _ = ev_tx.send(BrainEvent::AssistantText {
                                turn_id: turn_id.clone(),
                                text: prompt.clone(),
                            });
                            self.speak_sentence(&turn_id, &prompt, &ev_tx, turn_cancel.clone())
                                .await;
                        }
                        break;
                    }

                    // Wait for a fresh screen frame or 120ms settle window before next Observe-Plan-Act step
                    let prev_ver = self.state.lock().await.screen.version;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(CASCADED_STEP_SETTLE_MS),
                        async {
                            loop {
                                if self.state.lock().await.screen.version > prev_ver {
                                    break;
                                }
                                self.frame_notify.notified().await;
                            }
                        },
                    )
                    .await;

                    let compact_summary: Vec<String> = tool_results
                        .iter()
                        .map(|r| format!("[tool:{}] {}", r.tool, r.result))
                        .collect();
                    step_user_text = format!(
                        "[Tool receipts step {step_idx}]\n{}\nContinue if more steps are needed, or emit DONE.",
                        compact_summary.join("\n")
                    );
                }
            }
        }

        let _ = ev_tx.send(BrainEvent::TurnDone { turn_id });

        // Drain any idle background task announcements queued while speaking
        let announcements: Vec<String> = {
            let mut st = self.state.lock().await;
            std::mem::take(&mut st.pending_announcements)
        };
        for ann in announcements {
            if self.session_cancel.is_cancelled() {
                break;
            }
            let ann_turn = new_uuid_v7().to_string();
            let _ = ev_tx.send(BrainEvent::AssistantText {
                turn_id: ann_turn.clone(),
                text: ann.clone(),
            });
            self.speak_sentence(&ann_turn, &ann, &ev_tx, self.session_cancel.child_token())
                .await;
        }
    }

    async fn build_step_request(
        &self,
        current_user_text: &str,
    ) -> (ComputerStreamInferenceRequest, bool) {
        let vision_disabled = self.vision_disabled.load(Ordering::SeqCst);
        let st = self.state.lock().await;

        let mut instructions = String::new();
        if !st.seed.system_instruction.is_empty() {
            instructions.push_str(&st.seed.system_instruction);
            instructions.push_str("\n\n");
        }
        instructions.push_str(
            "Respond strictly using incremental lines:\n\
             - `SAY: <short spoken sentence>` for brief voice output\n\
             - `ACT: {\"tool\":\"host_screen\"|\"enable_screen_control\"|\"refresh_screen_controls\"|\"dispatch_background_task\", ...}` for one action per line\n\
             - `DONE` when finished.\n",
        );
        if vision_disabled {
            instructions.push_str(
                "VISION IS DISABLED for this model. Rely strictly on the AX controls list (`controlIdx` + `controlVersion`) and `focus_app`.\n",
            );
        }

        // Single-frame visual boundedness invariant:
        // ALL history messages MUST have `images: vec![]` (0 historical screenshots!).
        let mut messages: Vec<StreamInferenceMessage> = st
            .history
            .iter()
            .map(|m| StreamInferenceMessage {
                role: m.role.clone(),
                text: m.text.clone(),
                images: Vec::new(),
            })
            .collect();

        let mut obs_text = current_user_text.to_owned();
        if !st.screen.ax_summary.is_empty() {
            obs_text.push_str("\n\n[AX controls]\n");
            obs_text.push_str(&st.screen.ax_summary);
        }

        let images = if !vision_disabled
            && let Some(b64) = &st.screen.jpeg_base64
            && !b64.is_empty()
        {
            vec![StreamInferenceImage {
                mime_type: "image/jpeg".to_owned(),
                data_base64: b64.clone(),
            }]
        } else {
            Vec::new()
        };
        let has_image = !images.is_empty();

        messages.push(StreamInferenceMessage {
            role: "user".to_owned(),
            text: obs_text,
            images,
        });

        (
            ComputerStreamInferenceRequest {
                instructions,
                messages,
                model: None,
                reasoning: Some(ReasoningLevel::Off),
                max_tokens: Some(1024),
                timeout_ms: Some(30_000),
            },
            has_image,
        )
    }

    async fn run_single_stream_step(
        &self,
        turn_id: &str,
        req: ComputerStreamInferenceRequest,
        ev_tx: &mpsc::UnboundedSender<BrainEvent>,
        cancel: CancellationToken,
    ) -> StepOutcome {
        let step_started = std::time::Instant::now();
        let mut first_text_logged = false;
        let mut rx = self.infer_client.stream_infer(req, cancel.clone()).await;
        let mut parser = CascadedStreamParser::default();
        let mut spoken_text = String::new();
        let mut sync_waiters: Vec<(String, String, oneshot::Receiver<BrainToolResponse>)> =
            Vec::new();

        // Serial TTS synthesis queue so sentences speak in exact order without blocking LLM parsing
        let (tts_tx, mut tts_rx) = mpsc::unbounded_channel::<String>();
        let tts_pool = Arc::clone(&self.tts_pool);
        let ev_tx_tts = ev_tx.clone();
        let turn_id_tts = turn_id.to_owned();
        let cancel_tts = cancel.clone();
        let tts_worker = tokio::spawn(async move {
            while let Some(sentence) = tts_rx.recv().await {
                if cancel_tts.is_cancelled() {
                    break;
                }
                synthesize_and_emit(
                    &tts_pool,
                    &turn_id_tts,
                    &sentence,
                    &ev_tx_tts,
                    cancel_tts.clone(),
                )
                .await;
            }
        });

        let mut outcome: Option<StepOutcome> = None;

        while let Some(ev) = tokio::select! {
            _ = cancel.cancelled() => None,
            item = rx.recv() => item,
        } {
            match ev {
                ComputerStreamInferenceEvent::Delta { text } => {
                    if !first_text_logged && !text.is_empty() {
                        first_text_logged = true;
                        let first_text_ms = step_started.elapsed().as_millis() as u64;
                        tracing::info!(
                            turn_id = %turn_id,
                            first_text_ms,
                            "Cascaded voice first LLM text delta received"
                        );
                    }
                    for parsed in parser.push_delta(&text) {
                        self.handle_parsed_event(
                            turn_id,
                            parsed,
                            &mut spoken_text,
                            &tts_tx,
                            ev_tx,
                            &mut sync_waiters,
                        )
                        .await;
                    }
                }
                ComputerStreamInferenceEvent::Done { .. } => {
                    for parsed in parser.finish() {
                        self.handle_parsed_event(
                            turn_id,
                            parsed,
                            &mut spoken_text,
                            &tts_tx,
                            ev_tx,
                            &mut sync_waiters,
                        )
                        .await;
                    }
                    outcome = Some(StepOutcome::Completed {
                        assistant_text: spoken_text.clone(),
                        sync_tool_waiters: std::mem::take(&mut sync_waiters),
                        saw_done: parser.saw_done(),
                    });
                    break;
                }
                ComputerStreamInferenceEvent::Error { code, .. } => {
                    outcome = Some(match code.as_str() {
                        "vision_unsupported" => StepOutcome::VisionUnsupported,
                        "model_unconfigured" => StepOutcome::ModelUnconfigured,
                        _ => StepOutcome::Unavailable(code),
                    });
                    break;
                }
            }
        }

        drop(tts_tx);
        if cancel.is_cancelled() {
            tts_worker.abort();
            return StepOutcome::Cancelled;
        }
        let _ = tts_worker.await;

        outcome.unwrap_or_else(|| {
            if cancel.is_cancelled() {
                StepOutcome::Cancelled
            } else {
                StepOutcome::Completed {
                    assistant_text: spoken_text,
                    sync_tool_waiters: sync_waiters,
                    saw_done: parser.saw_done(),
                }
            }
        })
    }

    async fn handle_parsed_event(
        &self,
        turn_id: &str,
        parsed: CascadedParseEvent,
        spoken_text: &mut String,
        tts_tx: &mpsc::UnboundedSender<String>,
        ev_tx: &mpsc::UnboundedSender<BrainEvent>,
        sync_waiters: &mut Vec<(String, String, oneshot::Receiver<BrainToolResponse>)>,
    ) {
        match parsed {
            CascadedParseEvent::Speak(sentence) => {
                if !spoken_text.is_empty() {
                    spoken_text.push(' ');
                }
                spoken_text.push_str(&sentence);
                let _ = ev_tx.send(BrainEvent::AssistantText {
                    turn_id: turn_id.to_owned(),
                    text: sentence.clone(),
                });
                let _ = tts_tx.send(sentence);
            }
            CascadedParseEvent::Action(act) => {
                let call_id = new_uuid_v7().to_string();
                let is_sync = matches!(
                    act.tool.as_str(),
                    "host_screen" | "enable_screen_control" | "refresh_screen_controls"
                );
                if is_sync {
                    let (tx, rx) = oneshot::channel();
                    self.state
                        .lock()
                        .await
                        .pending_tool_waiters
                        .insert(call_id.clone(), tx);
                    sync_waiters.push((call_id.clone(), act.tool.clone(), rx));
                }
                let _ = ev_tx.send(BrainEvent::ToolCall(BrainToolCall {
                    call_id,
                    tool: act.tool,
                    args: act.args,
                }));
            }
            CascadedParseEvent::Done => {}
        }
    }

    async fn speak_sentence(
        &self,
        turn_id: &str,
        sentence: &str,
        ev_tx: &mpsc::UnboundedSender<BrainEvent>,
        cancel: CancellationToken,
    ) {
        synthesize_and_emit(&self.tts_pool, turn_id, sentence, ev_tx, cancel).await;
    }

    async fn append_history(&self, user_text: &str, assistant_text: &str) {
        let mut st = self.state.lock().await;
        if !user_text.trim().is_empty() {
            st.history.push(StreamInferenceMessage {
                role: "user".to_owned(),
                text: user_text.trim().to_owned(),
                images: Vec::new(),
            });
        }
        if !assistant_text.trim().is_empty() {
            st.history.push(StreamInferenceMessage {
                role: "assistant".to_owned(),
                text: assistant_text.trim().to_owned(),
                images: Vec::new(),
            });
        }
        // Bound sliding window: max 16 messages and 12,000 chars
        while st.history.len() > CASCADED_HISTORY_MAX_MESSAGES {
            st.history.remove(0);
        }
        while st
            .history
            .iter()
            .map(|m| m.text.chars().count())
            .sum::<usize>()
            > CASCADED_HISTORY_MAX_CHARS
            && st.history.len() > 2
        {
            st.history.remove(0);
        }
    }
}

enum StepOutcome {
    Completed {
        assistant_text: String,
        sync_tool_waiters: Vec<(String, String, oneshot::Receiver<BrainToolResponse>)>,
        saw_done: bool,
    },
    VisionUnsupported,
    ModelUnconfigured,
    Unavailable(String),
    Cancelled,
}

async fn synthesize_and_emit(
    pool: &WarmTtsPool,
    turn_id: &str,
    sentence: &str,
    ev_tx: &mpsc::UnboundedSender<BrainEvent>,
    cancel: CancellationToken,
) {
    let t0 = std::time::Instant::now();
    if let Ok((sess, mut rx)) = pool.acquire(None, cancel.clone()).await {
        if sess.send_text(sentence).await.is_ok() && sess.finish().await.is_ok() {
            let first_tts_sent_ms = t0.elapsed().as_millis() as u64;
            let mut first_audio_logged = false;
            while let Some(item) = tokio::select! {
                _ = cancel.cancelled() => None,
                chunk = rx.recv() => chunk,
            } {
                if let Ok(pcm) = item
                    && !pcm.is_empty()
                {
                    if !first_audio_logged {
                        first_audio_logged = true;
                        let first_audio_ms = t0.elapsed().as_millis() as u64;
                        tracing::info!(
                            turn_id = %turn_id,
                            first_tts_sent_ms,
                            first_audio_ms,
                            "Cascaded voice first TTS audio chunk emitted"
                        );
                    }
                    let _ = ev_tx.send(BrainEvent::AssistantAudio24k {
                        turn_id: turn_id.to_owned(),
                        pcm_24k: pcm,
                    });
                }
            }
        }
    }
}

#[async_trait]
impl RealtimeVoiceBrain for CascadedVoiceBrain {
    fn engine_name(&self) -> &'static str {
        "cascaded"
    }

    async fn connect(
        &self,
        seed: LiveVoiceSeedContext,
    ) -> Result<mpsc::UnboundedReceiver<BrainEvent>, String> {
        let setup_started = std::time::Instant::now();
        let (tx, rx) = mpsc::unbounded_channel();
        *self.ev_tx.lock().await = Some(tx);
        {
            let mut st = self.state.lock().await;
            st.history = seed
                .turns
                .iter()
                .map(|t| StreamInferenceMessage {
                    role: t.role.clone(),
                    text: t.text.clone(),
                    images: Vec::new(),
                })
                .collect();
            st.seed = seed;
        }
        self.tts_pool
            .warm(None, self.session_cancel.child_token())
            .await;
        let setup_ms = setup_started.elapsed().as_millis() as u64;
        tracing::info!(
            engine = "cascaded",
            setup_ms,
            reason_code = "connected",
            "Cascaded voice brain initialized"
        );
        Ok(rx)
    }

    async fn send_audio_16k(&self, _samples_16k: &[i16]) {
        // Cascaded mode routes uplink PCM through `VoiceTurnController` -> `handle_user_transcript`.
    }

    async fn update_screen_frame(&self, jpeg_base64: String, ax_summary: String) {
        {
            let mut st = self.state.lock().await;
            if !jpeg_base64.is_empty() {
                st.screen.jpeg_base64 = Some(jpeg_base64);
            }
            if !ax_summary.is_empty() {
                st.screen.ax_summary = ax_summary;
            }
            st.screen.version = st.screen.version.saturating_add(1);
        }
        self.frame_notify.notify_waiters();
    }

    async fn submit_tool_response(&self, resp: BrainToolResponse) {
        let waiter = self
            .state
            .lock()
            .await
            .pending_tool_waiters
            .remove(&resp.call_id);
        if let Some(tx) = waiter {
            let _ = tx.send(resp);
        }
    }

    async fn announce_when_idle(&self, text: String) {
        // If idle (can acquire turn_lock immediately), announce right away; else queue for post-turn.
        if let Ok(_guard) = self.turn_lock.try_lock() {
            if let Some(ev_tx) = self.ev_tx.lock().await.clone() {
                let tid = new_uuid_v7().to_string();
                let _ = ev_tx.send(BrainEvent::AssistantText {
                    turn_id: tid.clone(),
                    text: text.clone(),
                });
                self.speak_sentence(&tid, &text, &ev_tx, self.session_cancel.child_token())
                    .await;
            }
        } else {
            self.state.lock().await.pending_announcements.push(text);
        }
    }

    async fn interrupt(&self) {
        let waiters = {
            let mut st = self.state.lock().await;
            if let Some(c) = st.active_turn_cancel.take() {
                c.cancel();
            }
            std::mem::take(&mut st.pending_tool_waiters)
        };
        for (call_id, tx) in waiters {
            let _ = tx.send(BrainToolResponse {
                call_id,
                tool: "cancelled".to_owned(),
                result: serde_json::json!({ "ok": false, "status": "cancelled" }),
                terminal_status: Some("cancelled".to_owned()),
            });
        }
        if let Some(ev_tx) = self.ev_tx.lock().await.as_ref() {
            let _ = ev_tx.send(BrainEvent::Interrupted);
        }
    }

    async fn close(&self) {
        self.session_cancel.cancel();
        self.interrupt().await;
        self.tts_pool.close_all().await;
    }
}
