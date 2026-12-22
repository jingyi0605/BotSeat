//! Unified `VoiceTurnController` managing:
//! - Open-mic VAD (Energy / Silero with mid-turn fallback) + 600ms `PcmPreroll`
//! - Candidate Barge-in (`output.hold` <= 2000ms -> confirm `barge_in`+`audio.stopped` before `transcript.final`,
//!   or `output.resume` on noise/empty/timeout, at most once per turn)
//! - Non-AEC echo protection & explicit `stop` override
//! - Push-to-Talk (`input.mode`, `ptt.start`/`ptt.end`/`ptt.cancel`, 60s seal, busy rejection)
//! - Bounded finalizing queue (at most 1 recording + 2 finalizing turns, `voice_turn_busy`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{
    AudioStopReason, PcmPreroll, VOICE_CANDIDATE_HOLD_MAX_MS, VOICE_MAX_FINALIZING_TURNS,
    VOICE_MAX_TURN_MS, VadEndReason, VadEvent, VoiceInputMode, VoiceInteractionConfig,
    VoiceServerPayload, is_meaningful_transcript,
};
use botseat_messaging::voice::{StreamingSttSession, SttEvent, VoiceSttFactory};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

use crate::voice::media_queue::{OutboundWsItem, VoiceMediaQueue};
use crate::voice::opus::pcm16_to_le_bytes;
use crate::voice::silero_vad::RuntimeVadDriver;

/// Sink receiving ordered committed user transcripts & live partial hooks (e.g. emergency stop).
#[async_trait]
pub trait TurnTranscriptSink: Send + Sync {
    async fn on_partial(&self, turn_id: &str, text: &str);
    async fn on_final_accepted(&self, turn_id: &str, text: &str, duration_ms: u64);
}

#[derive(Debug, Clone)]
pub struct TurnControllerConfig {
    pub echo_cancellation: bool,
    pub supports_pause_output: bool,
    pub interaction: VoiceInteractionConfig,
    pub language: Option<String>,
    pub candidate_hold_max_ms: u64,
    pub max_turn_ms: u64,
}

impl Default for TurnControllerConfig {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            supports_pause_output: true,
            interaction: VoiceInteractionConfig::default(),
            language: Some("zh-CN".to_owned()),
            candidate_hold_max_ms: VOICE_CANDIDATE_HOLD_MAX_MS,
            max_turn_ms: VOICE_MAX_TURN_MS,
        }
    }
}

struct ActiveTurn {
    turn_id: String,
    started_at: Instant,
    elapsed_ms: u64,
    ptt_press_id: Option<String>,
    stt: Arc<dyn StreamingSttSession>,
    cancel: CancellationToken,
    candidate_used: bool,
}

struct ControllerState {
    input_mode: VoiceInputMode,
    vad: RuntimeVadDriver,
    preroll: PcmPreroll,
    active_turn: Option<ActiveTurn>,
    finalizing_count: usize,
    /// Tracks active candidate holds across `recording -> finalizing` keyed by `turn_id`.
    candidate_holds: HashMap<String, (u32, CancellationToken)>,
}

/// Core speech-turn state machine shared by Classic mode and `CascadedVoiceBrain`.
pub struct VoiceTurnController {
    cfg: TurnControllerConfig,
    stt_factory: Arc<dyn VoiceSttFactory>,
    media: VoiceMediaQueue,
    out_tx: mpsc::UnboundedSender<OutboundWsItem>,
    sink: Arc<dyn TurnTranscriptSink>,
    state: Arc<Mutex<ControllerState>>,
    /// Serializes turn submission so finalizing turns always commit in start order.
    commit_lock: Arc<Mutex<()>>,
    session_cancel: CancellationToken,
}

impl VoiceTurnController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: TurnControllerConfig,
        vad: RuntimeVadDriver,
        stt_factory: Arc<dyn VoiceSttFactory>,
        media: VoiceMediaQueue,
        out_tx: mpsc::UnboundedSender<OutboundWsItem>,
        sink: Arc<dyn TurnTranscriptSink>,
        initial_mode: VoiceInputMode,
        session_cancel: CancellationToken,
    ) -> Self {
        Self {
            cfg,
            stt_factory,
            media,
            out_tx,
            sink,
            state: Arc::new(Mutex::new(ControllerState {
                input_mode: initial_mode,
                vad,
                preroll: PcmPreroll::default_600ms(),
                active_turn: None,
                finalizing_count: 0,
                candidate_holds: HashMap::new(),
            })),
            commit_lock: Arc::new(Mutex::new(())),
            session_cancel,
        }
    }

    pub async fn input_mode(&self) -> VoiceInputMode {
        self.state.lock().await.input_mode
    }

    pub async fn has_active_turn(&self) -> bool {
        self.state.lock().await.active_turn.is_some()
    }

    /// Wait up to `max_wait` for any active recording turn to finish before non-AEC playback.
    pub async fn wait_until_idle_for_non_aec(&self, max_wait: Duration) {
        if self.cfg.echo_cancellation {
            return;
        }
        let start = Instant::now();
        while start.elapsed() < max_wait {
            if !self.has_active_turn().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Switch between `open` and `hold` (Push-to-Talk). Only accepted when idle!
    pub async fn set_input_mode(&self, requested: VoiceInputMode) -> bool {
        let mut st = self.state.lock().await;
        if st.active_turn.is_some() || st.finalizing_count > 0 {
            let _ = self
                .out_tx
                .send(OutboundWsItem::Control(VoiceServerPayload::InputModeAck {
                    mode: st.input_mode,
                    accepted: false,
                    reason: Some("busy".to_owned()),
                }));
            return false;
        }
        st.input_mode = requested;
        st.vad.reset();
        st.preroll.clear();
        let _ = self
            .out_tx
            .send(OutboundWsItem::Control(VoiceServerPayload::InputModeAck {
                mode: requested,
                accepted: true,
                reason: None,
            }));
        true
    }

    /// Push-to-Talk start (`ptt.start(pressId)`).
    pub async fn ptt_start(&self, press_id: &str) {
        let is_speaking = self.media.is_speaking().await;
        if is_speaking && !self.cfg.echo_cancellation {
            let _ = self
                .out_tx
                .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                    code: "voice_stop_required".to_owned(),
                    message: "Stop playback before starting Push-to-Talk without AEC".to_owned(),
                    retryable: true,
                }));
            return;
        }

        let st = self.state.lock().await;
        if st.input_mode != VoiceInputMode::Hold || st.active_turn.is_some() {
            return;
        }
        if st.finalizing_count >= VOICE_MAX_FINALIZING_TURNS {
            let _ = self
                .out_tx
                .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                    code: "voice_turn_busy".to_owned(),
                    message: "Too many voice turns finalizing; please wait".to_owned(),
                    retryable: true,
                }));
            return;
        }
        drop(st);

        // If playback is running with AEC + interrupt enabled, immediately barge-in on PTT start
        if is_speaking && self.cfg.interaction.allow_interrupt {
            let tid = new_uuid_v7().to_string();
            let _ = self
                .media
                .stop_generation(AudioStopReason::BargeIn, Some(&tid))
                .await;
            let _ = self
                .begin_turn(Some(tid), Some(press_id.to_owned()), false)
                .await;
            return;
        }

        let _ = self
            .begin_turn(None, Some(press_id.to_owned()), false)
            .await;
    }

    /// Push-to-Talk end (`ptt.end(pressId)`).
    pub async fn ptt_end(&self, press_id: &str) {
        let matches = {
            let st = self.state.lock().await;
            st.active_turn
                .as_ref()
                .and_then(|t| t.ptt_press_id.as_deref())
                == Some(press_id)
        };
        if matches {
            self.seal_active_turn(false).await;
        }
    }

    /// Push-to-Talk cancel (`ptt.cancel(pressId)`).
    pub async fn ptt_cancel(&self, press_id: &str) {
        let matches = {
            let st = self.state.lock().await;
            st.active_turn
                .as_ref()
                .and_then(|t| t.ptt_press_id.as_deref())
                == Some(press_id)
        };
        if matches {
            self.abort_active_turn().await;
        }
    }

    /// Fast-path `cancel_turn` from client.
    pub async fn cancel_turn(&self, target_turn_id: Option<&str>) {
        let should_abort = {
            let st = self.state.lock().await;
            match (&st.active_turn, target_turn_id) {
                (Some(t), Some(wanted)) => t.turn_id == wanted,
                (Some(_), None) => true,
                (None, _) => false,
            }
        };
        if should_abort {
            self.abort_active_turn().await;
        }
    }

    /// Handle one decoded 20ms 16kHz mono PCM16 uplink frame (320 samples).
    pub async fn push_pcm16_16k(&self, samples_16k: &[i16]) {
        let mode = self.state.lock().await.input_mode;
        match mode {
            VoiceInputMode::Hold => self.handle_ptt_frame(samples_16k).await,
            VoiceInputMode::Open => self.handle_open_mic_frame(samples_16k).await,
        }
    }

    async fn handle_ptt_frame(&self, samples_16k: &[i16]) {
        let (stt_opt, hit_limit) = {
            let mut st = self.state.lock().await;
            if let Some(turn) = &mut st.active_turn {
                turn.elapsed_ms = turn.elapsed_ms.saturating_add(20);
                let limit = turn.elapsed_ms >= self.cfg.max_turn_ms;
                (Some(Arc::clone(&turn.stt)), limit)
            } else {
                (None, false)
            }
        };

        if let Some(stt) = stt_opt {
            let pcm_bytes = pcm16_to_le_bytes(samples_16k);
            let _ = stt.send_pcm16_16k(&pcm_bytes).await;
            if hit_limit {
                let _ = self
                    .out_tx
                    .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                        code: "voice_turn_limit".to_owned(),
                        message: "Maximum 60s push-to-talk duration reached".to_owned(),
                        retryable: false,
                    }));
                self.seal_active_turn(false).await;
            }
        }
    }

    async fn handle_open_mic_frame(&self, samples_16k: &[i16]) {
        let is_speaking = self.media.is_speaking().await;
        let can_interrupt = self.cfg.echo_cancellation && self.cfg.interaction.allow_interrupt;

        // Non-AEC or interrupt-disabled protection during playback when idle:
        // do NOT feed VAD and clear preroll so speaker bleed never triggers a false turn.
        {
            let mut st = self.state.lock().await;
            if is_speaking && !can_interrupt && st.active_turn.is_none() {
                st.preroll.clear();
                st.vad.reset();
                return;
            }
        }

        // Run VAD on this frame
        let events = {
            let mut st = self.state.lock().await;
            st.vad.process_frame(samples_16k).await
        };

        if events.is_empty() {
            let mut st = self.state.lock().await;
            if st.active_turn.is_none() {
                st.preroll.push(samples_16k);
            }
            return;
        }

        for ev in events {
            match ev {
                VadEvent::Started => {
                    let busy = {
                        let st = self.state.lock().await;
                        st.finalizing_count >= VOICE_MAX_FINALIZING_TURNS
                    };
                    if busy {
                        let _ =
                            self.out_tx
                                .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                                    code: "voice_turn_busy".to_owned(),
                                    message: "Voice turn queue is busy; please try again shortly"
                                        .to_owned(),
                                    retryable: true,
                                }));
                        self.state.lock().await.vad.reset();
                        continue;
                    }

                    // Determine barge-in behavior if bot is currently speaking
                    let speaking_now = self.media.is_speaking().await;
                    let use_candidate_hold = speaking_now
                        && can_interrupt
                        && self.cfg.supports_pause_output
                        && self.cfg.interaction.recover_noise;

                    let pre_tid = new_uuid_v7().to_string();
                    if speaking_now && can_interrupt && !use_candidate_hold {
                        // Direct immediate barge-in (no pauseOutput or recoverNoise=false)
                        let _ = self
                            .media
                            .stop_generation(AudioStopReason::BargeIn, Some(&pre_tid))
                            .await;
                    }

                    if self
                        .begin_turn(Some(pre_tid.clone()), None, true)
                        .await
                        .is_ok()
                    {
                        if use_candidate_hold {
                            self.enter_candidate_hold(&pre_tid).await;
                        }
                        // Send the triggering frame ONCE after preroll (preroll did NOT include this frame)
                        let stt_opt = {
                            let st = self.state.lock().await;
                            st.active_turn.as_ref().map(|t| Arc::clone(&t.stt))
                        };
                        if let Some(stt) = stt_opt {
                            let _ = stt.send_pcm16_16k(&pcm16_to_le_bytes(samples_16k)).await;
                        }
                    }
                }
                VadEvent::Speech => {
                    // If playback started mid-turn, also check candidate hold (at most once per turn)
                    let speaking_now = self.media.is_speaking().await;
                    let needs_hold = {
                        let st = self.state.lock().await;
                        st.active_turn.as_ref().is_some_and(|t| !t.candidate_used)
                    };
                    if speaking_now && can_interrupt && needs_hold {
                        let tid = {
                            self.state
                                .lock()
                                .await
                                .active_turn
                                .as_ref()
                                .map(|t| t.turn_id.clone())
                        };
                        if let Some(tid) = tid {
                            if self.cfg.supports_pause_output && self.cfg.interaction.recover_noise
                            {
                                self.enter_candidate_hold(&tid).await;
                            } else {
                                let _ = self
                                    .media
                                    .stop_generation(AudioStopReason::BargeIn, Some(&tid))
                                    .await;
                                if let Some(t) = self.state.lock().await.active_turn.as_mut() {
                                    t.candidate_used = true;
                                }
                            }
                        }
                    }

                    let stt_opt = {
                        let mut st = self.state.lock().await;
                        if let Some(t) = st.active_turn.as_mut() {
                            t.elapsed_ms = t.elapsed_ms.saturating_add(20);
                            Some(Arc::clone(&t.stt))
                        } else {
                            None
                        }
                    };
                    if let Some(stt) = stt_opt {
                        let _ = stt.send_pcm16_16k(&pcm16_to_le_bytes(samples_16k)).await;
                    }
                }
                VadEvent::Ended { reason } => {
                    let stt_opt = {
                        let st = self.state.lock().await;
                        st.active_turn.as_ref().map(|t| Arc::clone(&t.stt))
                    };
                    if let Some(stt) = stt_opt {
                        let _ = stt.send_pcm16_16k(&pcm16_to_le_bytes(samples_16k)).await;
                    }
                    if reason == VadEndReason::MaxDuration {
                        let _ =
                            self.out_tx
                                .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                                    code: "voice_turn_limit".to_owned(),
                                    message: "Maximum 60s voice turn duration reached".to_owned(),
                                    retryable: false,
                                }));
                    }
                    self.seal_active_turn(false).await;
                }
            }
        }
    }

    async fn enter_candidate_hold(&self, turn_id: &str) {
        let hold_gen = self.media.hold_output(turn_id).await;
        let Some(gen_id) = hold_gen else {
            return;
        };
        let timer_cancel = CancellationToken::new();
        {
            let mut st = self.state.lock().await;
            if let Some(turn) = st.active_turn.as_mut()
                && turn.turn_id == turn_id
            {
                turn.candidate_used = true;
            }
            st.candidate_holds
                .insert(turn_id.to_owned(), (gen_id, timer_cancel.clone()));
        }

        let media = self.media.clone();
        let state = Arc::clone(&self.state);
        let tid = turn_id.to_owned();
        let max_ms = self.cfg.candidate_hold_max_ms;
        let sess_cancel = self.session_cancel.clone();

        tokio::spawn(async move {
            tokio::select! {
                _ = timer_cancel.cancelled() => {}
                _ = sess_cancel.cancelled() => {}
                _ = tokio::time::sleep(Duration::from_millis(max_ms)) => {
                    let still_held = {
                        let mut st = state.lock().await;
                        if st
                            .candidate_holds
                            .get(&tid)
                            .is_some_and(|(g, _)| *g == gen_id)
                        {
                            st.candidate_holds.remove(&tid);
                            true
                        } else {
                            false
                        }
                    };
                    if still_held {
                        let _ = media.resume_output(gen_id, &tid).await;
                    }
                }
            }
        });
    }

    async fn begin_turn(
        &self,
        pre_turn_id: Option<String>,
        ptt_press_id: Option<String>,
        flush_preroll: bool,
    ) -> Result<String, ()> {
        let turn_id = pre_turn_id.unwrap_or_else(|| new_uuid_v7().to_string());
        let turn_cancel = self.session_cancel.child_token();

        let (stt, mut stt_rx) = match self
            .stt_factory
            .open_session(self.cfg.language.as_deref(), turn_cancel.clone())
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                let _ = self
                    .out_tx
                    .send(OutboundWsItem::Control(VoiceServerPayload::Error {
                        code: err.code,
                        message: err.message,
                        retryable: err.retryable,
                    }));
                return Err(());
            }
        };

        let preroll_frames = {
            let mut st = self.state.lock().await;
            let frames = if flush_preroll {
                st.preroll.drain_ordered()
            } else {
                st.preroll.clear();
                Vec::new()
            };
            st.active_turn = Some(ActiveTurn {
                turn_id: turn_id.clone(),
                started_at: Instant::now(),
                elapsed_ms: 0,
                ptt_press_id,
                stt: Arc::clone(&stt),
                cancel: turn_cancel.clone(),
                candidate_used: false,
            });
            frames
        };

        let _ = self
            .out_tx
            .send(OutboundWsItem::Control(VoiceServerPayload::TurnStarted {
                turn_id: turn_id.clone(),
            }));

        for frame in preroll_frames {
            let _ = stt.send_pcm16_16k(&pcm16_to_le_bytes(&frame)).await;
        }

        // Spawn ordered STT consumer for this turn
        let state_ref = Arc::clone(&self.state);
        let media = self.media.clone();
        let out_tx = self.out_tx.clone();
        let sink = Arc::clone(&self.sink);
        let commit_lock = Arc::clone(&self.commit_lock);
        let tid = turn_id.clone();

        tokio::spawn(async move {
            let started_at_local = Instant::now();
            let mut finalized = false;

            while let Some(ev) = stt_rx.recv().await {
                if turn_cancel.is_cancelled() {
                    break;
                }
                match ev {
                    SttEvent::Partial(text) => {
                        sink.on_partial(&tid, &text).await;
                        if is_meaningful_transcript(&text) {
                            // If we are in candidate hold, confirm barge-in immediately!
                            if take_candidate_hold(&state_ref, &tid).await.is_some() {
                                let _ = media
                                    .stop_generation(AudioStopReason::BargeIn, Some(&tid))
                                    .await;
                            }
                        }
                        let _ = out_tx.send(OutboundWsItem::Control(
                            VoiceServerPayload::TranscriptPartial {
                                turn_id: tid.clone(),
                                text,
                                is_final: false,
                            },
                        ));
                    }
                    SttEvent::Final(text) => {
                        finalized = true;
                        let _guard = commit_lock.lock().await;
                        let held_gen = take_candidate_hold(&state_ref, &tid).await;
                        let dur_ms = {
                            let st = state_ref.lock().await;
                            st.active_turn
                                .as_ref()
                                .filter(|a| a.turn_id == tid)
                                .map(|a| a.started_at.elapsed().as_millis() as u64)
                                .unwrap_or_else(|| started_at_local.elapsed().as_millis() as u64)
                        };

                        let trimmed = text.trim();
                        let stt_final_ms = started_at_local.elapsed().as_millis() as u64;
                        if is_meaningful_transcript(trimmed) {
                            // Confirm barge-in strictly BEFORE sending `transcript.final`!
                            if held_gen.is_some() {
                                let _ = media
                                    .stop_generation(AudioStopReason::BargeIn, Some(&tid))
                                    .await;
                            }
                            let _ = out_tx.send(OutboundWsItem::Control(
                                VoiceServerPayload::TranscriptFinal {
                                    turn_id: tid.clone(),
                                    text: trimmed.to_owned(),
                                    is_final: true,
                                },
                            ));
                            let accepted_ms = started_at_local.elapsed().as_millis() as u64;
                            tracing::info!(
                                turn_id = %tid,
                                stt_final_ms,
                                accepted_ms,
                                reason_code = "accepted",
                                "Voice STT final transcript accepted"
                            );
                            sink.on_final_accepted(&tid, trimmed, dur_ms).await;
                        } else {
                            // Noise or empty final transcript: resume held playback on SAME generation
                            // and clear partial subtitle with empty string.
                            if let Some(gen_id) = held_gen {
                                let _ = media.resume_output(gen_id, &tid).await;
                            }
                            tracing::info!(
                                turn_id = %tid,
                                stt_final_ms,
                                reason_code = "ignored_noise_or_empty",
                                "Voice STT final transcript ignored"
                            );
                            let _ = out_tx.send(OutboundWsItem::Control(
                                VoiceServerPayload::TranscriptPartial {
                                    turn_id: tid.clone(),
                                    text: String::new(),
                                    is_final: false,
                                },
                            ));
                        }
                        decrement_finalizing(&state_ref).await;
                        break;
                    }
                    SttEvent::Error(err) => {
                        finalized = true;
                        if let Some(gen_id) = take_candidate_hold(&state_ref, &tid).await {
                            let _ = media.resume_output(gen_id, &tid).await;
                        }
                        let _ = out_tx.send(OutboundWsItem::Control(VoiceServerPayload::Error {
                            code: err.code,
                            message: err.message,
                            retryable: err.retryable,
                        }));
                        decrement_finalizing(&state_ref).await;
                        break;
                    }
                }
            }

            if !finalized && !turn_cancel.is_cancelled() {
                if let Some(gen_id) = take_candidate_hold(&state_ref, &tid).await {
                    let _ = media.resume_output(gen_id, &tid).await;
                }
                decrement_finalizing(&state_ref).await;
            }
        });

        Ok(turn_id)
    }

    async fn seal_active_turn(&self, abort: bool) {
        let active = {
            let mut st = self.state.lock().await;
            let taken = st.active_turn.take();
            if taken.is_some() && !abort {
                st.finalizing_count = st.finalizing_count.saturating_add(1);
            }
            taken
        };

        if let Some(turn) = active {
            if abort {
                if let Some(gen_id) = take_candidate_hold(&self.state, &turn.turn_id).await {
                    let _ = self.media.resume_output(gen_id, &turn.turn_id).await;
                }
                turn.cancel.cancel();
                turn.stt.abort().await;
                let _ = self.out_tx.send(OutboundWsItem::Control(
                    VoiceServerPayload::TranscriptPartial {
                        turn_id: turn.turn_id,
                        text: String::new(),
                        is_final: false,
                    },
                ));
            } else {
                // Candidate hold remains tracked in `candidate_holds` until STT final resolves!
                let _ = turn.stt.finish().await;
            }
        }
    }

    async fn abort_active_turn(&self) {
        self.seal_active_turn(true).await;
    }

    /// Cleanly abort any active recording turn when the connection closes.
    pub async fn shutdown(&self) {
        self.abort_active_turn().await;
    }
}

async fn take_candidate_hold(state: &Arc<Mutex<ControllerState>>, turn_id: &str) -> Option<u32> {
    let mut st = state.lock().await;
    if let Some((gen_id, timer_cancel)) = st.candidate_holds.remove(turn_id) {
        timer_cancel.cancel();
        return Some(gen_id);
    }
    None
}

async fn decrement_finalizing(state: &Arc<Mutex<ControllerState>>) {
    let mut st = state.lock().await;
    st.finalizing_count = st.finalizing_count.saturating_sub(1);
}
