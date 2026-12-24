//! Full-duplex `botseat-voice.v1` WebSocket session connection (`FP-067`, `FP-069`, `FP-070`):
//! - Fast path (`ping`, `playback.ack`, `stop`, `cancel_turn`) bypasses ordered audio queue
//! - Ordered input queue bounded to 50 frames (`voice_input_overflow` + WS `1013` close)
//! - Strict monotonic client `sequence` validation (violation closes WS `1008`)
//! - 18-byte binary Opus frame validation & 48kHz->16kHz decoding
//! - Group streaming speech (`speak_group_chunk` + `on_group_delivery_settled` `unspoken_remainder`)
//!   with `wait_for_playback` -> `onAudible` subtitle synchronization & `replaces` swap.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message as AxumWsMsg, WebSocket};
use botseat_core::enums::VoiceSessionStatus;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{
    AudioStopReason, LiveVoiceSeedContext, ScreenControlStateKind, VOICE_FRAME_MS,
    VOICE_INPUT_QUEUE_MAX_FRAMES, VOICE_MAX_FRAME_BYTES, VOICE_MAX_TURN_MS, VOICE_PROTOCOL_VERSION,
    VoiceAudioConfig, VoiceClientEnvelope, VoiceClientPayload, VoiceFeature, VoiceFrame,
    VoiceFrameKind, VoiceInputMode, VoiceInteractionConfig, VoiceServerEnvelope,
    VoiceServerPayload, intersect_features, pick_greeting, pick_opening, strip_voice_mentions,
    unspoken_remainder,
};
use botseat_messaging::voice::{VoiceSttFactory, VoiceTtsFactory, WarmTtsPool};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::voice::brain::RealtimeVoiceBrain;
use crate::voice::cascaded_brain::CascadedVoiceBrain;
use crate::voice::coordinator::{
    BackgroundTaskDispatcher, LiveTurnPersistenceSink, LiveVoiceCoordinator,
};
use crate::voice::digest::LiveVoiceDigestService;
use crate::voice::live_screen::LiveVoiceScreen;
use crate::voice::media_queue::{OutboundWsItem, VoiceMediaQueue};
use crate::voice::opus::VoiceOpusPipeline;
use crate::voice::silero_vad::RuntimeVadDriver;
use crate::voice::turn_controller::{
    TurnControllerConfig, TurnTranscriptSink, VoiceTurnController,
};

const MAX_CONTROL_JSON_BYTES: usize = 64 * 1024;
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Tracked group `SendToUserSpeech` chunk state per `(runId, callId)` (`FP-069`).
#[derive(Debug, Clone)]
struct GroupStreamTrack {
    raw_spoken: String,
    generation: u32,
    stream_message_id: String,
    captioned: bool,
}

/// Callback invoked when a Classic / Group turn commits a valid final user transcript.
#[async_trait]
pub trait VoiceTurnCommitHandler: Send + Sync {
    async fn handle_classic_turn(
        &self,
        session_id: Uuid,
        turn_id: String,
        text: String,
        duration_ms: u64,
        conn: Arc<ActiveVoiceConnHandle>,
    );
}

/// Handle stored inside `VoiceService` for an active WebSocket connection (allows settings
/// hot-switch revocation with WS `1008`, group streaming speech push, and reconnect replacement).
pub struct ActiveVoiceConnHandle {
    pub conn_id: Uuid,
    pub session_id: Uuid,
    pub channel_id: Uuid,
    pub bot_id: Uuid,
    pub is_group: bool,
    pub is_enterprise: bool,
    pub uses_cloud_or_compat: bool,
    pub settings_epoch: u64,
    pub participant_names: Vec<String>,
    pub cancel: CancellationToken,
    close_code: Mutex<Option<(u16, &'static str)>>,
    out_tx: mpsc::UnboundedSender<OutboundWsItem>,
    media: VoiceMediaQueue,
    tts_pool: Arc<WarmTtsPool>,
    group_tracks: Mutex<HashMap<(String, String), GroupStreamTrack>>,
    speak_lock: Mutex<()>,
}

impl ActiveVoiceConnHandle {
    pub fn send_control(&self, payload: VoiceServerPayload) {
        let _ = self.out_tx.send(OutboundWsItem::Control(payload));
    }

    pub fn media(&self) -> &VoiceMediaQueue {
        &self.media
    }

    /// Close this active connection immediately with a specific WS close code (e.g. `1008` on
    /// settings revocation or `1000` when replaced by a reconnecting client).
    pub async fn request_close(&self, code: u16, reason: &'static str) {
        *self.close_code.lock().await = Some((code, reason));
        self.cancel.cancel();
    }

    /// Synthesize and play an assistant reply in Classic / DM mode with `wait_for_playback` ->
    /// `onAudible` subtitle synchronization.
    pub async fn speak_reply(
        &self,
        turn_id: &str,
        message_id: &str,
        full_text: &str,
        speaker_bot_id: Option<Uuid>,
        voice_override: Option<&str>,
        replaces: Option<&str>,
    ) -> Result<(), String> {
        let _guard = self.speak_lock.lock().await;
        let gen_id = self.media.current_generation().await;
        let pre_buffered = self.media.buffered_ms().await;
        let prev_seq = self
            .media
            .flush_pcm_tail(
                gen_id,
                turn_id,
                speaker_bot_id.map(|id| id.to_string()).as_deref(),
            )
            .await
            .unwrap_or(0);

        // Start parallel TTS synthesis before waiting for prior audio to become audible
        let synth_started = std::time::Instant::now();
        let synth_cancel = self.cancel.child_token();
        let (tts_sess, mut pcm_rx) = self
            .tts_pool
            .acquire(voice_override, synth_cancel.clone())
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
        tts_sess
            .send_text(full_text)
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
        let first_tts_sent_ms = synth_started.elapsed().as_millis() as u64;
        tts_sess
            .finish()
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;

        // Wait until prior queued audio is acknowledged before emitting `reply.message` (`onAudible`)
        if prev_seq > 0 {
            let caught_up = self
                .media
                .wait_for_playback(gen_id, prev_seq, pre_buffered + 3_000)
                .await;
            if !caught_up && self.media.current_generation().await != gen_id {
                tts_sess.abort().await;
                return Ok(());
            }
        }

        if self.media.current_generation().await != gen_id {
            tts_sess.abort().await;
            return Ok(());
        }

        self.send_control(VoiceServerPayload::ReplyMessage {
            turn_id: turn_id.to_owned(),
            message_id: message_id.to_owned(),
            text: full_text.to_owned(),
            generation: gen_id,
            speaker_bot_id: speaker_bot_id.map(|id| id.to_string()),
            replaces: replaces.map(str::to_owned),
        });

        let speaker_str = speaker_bot_id.map(|id| id.to_string());
        let mut logged_first_audio = false;
        while let Some(item) = tokio::select! {
            _ = self.cancel.cancelled() => None,
            chunk = pcm_rx.recv() => chunk,
        } {
            if self.media.current_generation().await != gen_id {
                tts_sess.abort().await;
                break;
            }
            match item {
                Ok(pcm) => {
                    if !logged_first_audio && !pcm.is_empty() {
                        logged_first_audio = true;
                        let first_audio_ms = synth_started.elapsed().as_millis() as u64;
                        tracing::info!(
                            session_id = %self.session_id,
                            first_tts_sent_ms,
                            first_audio_ms,
                            "Voice reply first audio emitted"
                        );
                    }
                    if let Err(e) = self
                        .media
                        .push_pcm24k_bytes(gen_id, turn_id, speaker_str.as_deref(), &pcm)
                        .await
                    {
                        return Err(e.to_string());
                    }
                }
                Err(e) => {
                    self.send_control(VoiceServerPayload::Error {
                        code: e.code.clone(),
                        message: e.message.clone(),
                        retryable: e.retryable,
                    });
                    return Err(e.message);
                }
            }
        }

        let _ = self
            .media
            .flush_pcm_tail(gen_id, turn_id, speaker_str.as_deref())
            .await;
        Ok(())
    }

    pub async fn has_stream_track(&self, run_id: &str, call_id: &str) -> bool {
        let key = (run_id.to_owned(), call_id.to_owned());
        self.group_tracks.lock().await.contains_key(&key)
    }

    /// Group streaming write-while-speaking chunk handler (`SendToUserSpeech(to_room=true)`, `FP-069`).
    /// Strips `@mentions`, tracks spoken raw prefix per `(runId, callId)` & generation, and emits
    /// temporary subtitle `stream:<runId>:<callId>` strictly on `onAudible`.
    pub async fn speak_group_chunk(
        &self,
        turn_id: &str,
        run_id: &str,
        call_id: &str,
        speaker_bot_id: Uuid,
        raw_chunk: &str,
        voice_override: Option<&str>,
    ) -> Result<(), String> {
        let _guard = self.speak_lock.lock().await;
        let gen_id = self.media.current_generation().await;
        let key = (run_id.to_owned(), call_id.to_owned());
        let stream_msg_id = format!("stream:{run_id}:{call_id}");

        let (should_caption, updated_raw) = {
            let mut tracks = self.group_tracks.lock().await;
            let entry = tracks
                .entry(key.clone())
                .or_insert_with(|| GroupStreamTrack {
                    raw_spoken: String::new(),
                    generation: gen_id,
                    stream_message_id: stream_msg_id.clone(),
                    captioned: false,
                });
            // If user barged in (generation advanced), discard stale reply chunks!
            if entry.generation != gen_id {
                return Ok(());
            }
            entry.raw_spoken.push_str(raw_chunk);
            let cap = !entry.captioned;
            entry.captioned = true;
            (cap, entry.raw_spoken.clone())
        };

        let names: Vec<&str> = self.participant_names.iter().map(String::as_str).collect();
        let spoken_text = strip_voice_mentions(raw_chunk, &names);
        if spoken_text.trim().is_empty() {
            return Ok(());
        }

        let pre_buffered = self.media.buffered_ms().await;
        let prev_seq = self
            .media
            .flush_pcm_tail(gen_id, turn_id, Some(&speaker_bot_id.to_string()))
            .await
            .unwrap_or(0);

        let (tts_sess, mut pcm_rx) = self
            .tts_pool
            .acquire(voice_override, self.cancel.child_token())
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
        tts_sess
            .send_text(&spoken_text)
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;
        tts_sess
            .finish()
            .await
            .map_err(|e| format!("{}: {}", e.code, e.message))?;

        if prev_seq > 0 {
            let ok = self
                .media
                .wait_for_playback(gen_id, prev_seq, pre_buffered + 3_000)
                .await;
            if !ok && self.media.current_generation().await != gen_id {
                tts_sess.abort().await;
                return Ok(());
            }
        }
        if self.media.current_generation().await != gen_id {
            tts_sess.abort().await;
            return Ok(());
        }

        if should_caption {
            self.send_control(VoiceServerPayload::ReplyMessage {
                turn_id: turn_id.to_owned(),
                message_id: stream_msg_id,
                text: updated_raw,
                generation: gen_id,
                speaker_bot_id: Some(speaker_bot_id.to_string()),
                replaces: None,
            });
        }

        let speaker_str = speaker_bot_id.to_string();
        while let Some(item) = tokio::select! {
            _ = self.cancel.cancelled() => None,
            chunk = pcm_rx.recv() => chunk,
        } {
            if self.media.current_generation().await != gen_id {
                tts_sess.abort().await;
                break;
            }
            if let Ok(pcm) = item {
                let _ = self
                    .media
                    .push_pcm24k_bytes(gen_id, turn_id, Some(&speaker_str), &pcm)
                    .await;
            }
        }
        let _ = self
            .media
            .flush_pcm_tail(gen_id, turn_id, Some(&speaker_str))
            .await;
        Ok(())
    }

    /// Group delivery settled handler (`on_group_delivery_settled`, `FP-069`):
    /// speaks ONLY `unspoken_remainder`, never replays already-spoken chunks, drops stale
    /// generations after barge-in, and emits `reply.message` with `replaces: "stream:<runId>:<callId>"`.
    #[allow(clippy::too_many_arguments)]
    pub async fn on_group_delivery_settled(
        &self,
        turn_id: &str,
        run_id: &str,
        call_id: &str,
        persisted_message_id: &str,
        speaker_bot_id: Uuid,
        full_text: &str,
        voice_override: Option<&str>,
    ) -> Result<Option<String>, String> {
        let _guard = self.speak_lock.lock().await;
        let gen_id = self.media.current_generation().await;
        let key = (run_id.to_owned(), call_id.to_owned());

        let track = self.group_tracks.lock().await.remove(&key);
        if let Some(ref t) = track
            && t.generation != gen_id
        {
            // Barged in before settlement -> discard stale completion audio!
            return Ok(None);
        }

        let already_spoken = track
            .as_ref()
            .map(|t| t.raw_spoken.as_str())
            .unwrap_or_default();
        let replaces_id = track.as_ref().map(|t| t.stream_message_id.clone());

        let remainder_raw = unspoken_remainder(full_text, already_spoken);
        let names: Vec<&str> = self.participant_names.iter().map(String::as_str).collect();
        let remainder_spoken = remainder_raw
            .as_deref()
            .map(|r| strip_voice_mentions(r, &names))
            .filter(|s| !s.trim().is_empty());

        let pre_buffered = self.media.buffered_ms().await;
        let prev_seq = self
            .media
            .flush_pcm_tail(gen_id, turn_id, Some(&speaker_bot_id.to_string()))
            .await
            .unwrap_or(0);

        let mut tts_stream_opt = None;
        if let Some(ref rem) = remainder_spoken {
            let (tts_sess, pcm_rx) = self
                .tts_pool
                .acquire(voice_override, self.cancel.child_token())
                .await
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            tts_sess
                .send_text(rem)
                .await
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            tts_sess
                .finish()
                .await
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            tts_stream_opt = Some((tts_sess, pcm_rx));
        }

        if prev_seq > 0 {
            let ok = self
                .media
                .wait_for_playback(gen_id, prev_seq, pre_buffered + 3_000)
                .await;
            if !ok && self.media.current_generation().await != gen_id {
                if let Some((sess, _)) = tts_stream_opt {
                    sess.abort().await;
                }
                return Ok(None);
            }
        }
        if self.media.current_generation().await != gen_id {
            if let Some((sess, _)) = tts_stream_opt {
                sess.abort().await;
            }
            return Ok(None);
        }

        // Emit authoritative persisted subtitle replacing `stream:<runId>:<callId>`
        self.send_control(VoiceServerPayload::ReplyMessage {
            turn_id: turn_id.to_owned(),
            message_id: persisted_message_id.to_owned(),
            text: full_text.to_owned(),
            generation: gen_id,
            speaker_bot_id: Some(speaker_bot_id.to_string()),
            replaces: replaces_id,
        });

        let speaker_str = speaker_bot_id.to_string();
        if let Some((tts_sess, mut pcm_rx)) = tts_stream_opt {
            while let Some(item) = tokio::select! {
                _ = self.cancel.cancelled() => None,
                chunk = pcm_rx.recv() => chunk,
            } {
                if self.media.current_generation().await != gen_id {
                    tts_sess.abort().await;
                    break;
                }
                if let Ok(pcm) = item {
                    let _ = self
                        .media
                        .push_pcm24k_bytes(gen_id, turn_id, Some(&speaker_str), &pcm)
                        .await;
                }
            }
            let _ = self
                .media
                .flush_pcm_tail(gen_id, turn_id, Some(&speaker_str))
                .await;
        }

        Ok(remainder_spoken)
    }
}

/// Deferred live-brain wiring instantiated once real WS `VoiceMediaQueue` & `out_tx` exist.
pub struct LiveBrainWiring {
    pub brain: Arc<dyn RealtimeVoiceBrain>,
    pub screen: Arc<LiveVoiceScreen>,
    pub digest: Arc<LiveVoiceDigestService>,
    pub bg_dispatcher: Option<Arc<dyn BackgroundTaskDispatcher>>,
    pub turn_persistence: Option<Arc<dyn LiveTurnPersistenceSink>>,
    pub cascaded_brain: Option<Arc<CascadedVoiceBrain>>,
    pub direct_live_brain: Option<Arc<dyn RealtimeVoiceBrain>>,
}

/// Initialization parameters passed when upgrading a verified `botseat-voice.v1` WebSocket.
pub struct VoiceConnectionRuntime {
    pub session_id: Uuid,
    pub channel_id: Uuid,
    pub bot_id: Uuid,
    pub is_group: bool,
    pub is_enterprise: bool,
    pub is_reconnect: bool,
    pub uses_cloud_or_compat: bool,
    pub settings_epoch: u64,
    pub interaction: VoiceInteractionConfig,
    pub language: Option<String>,
    pub participant_names: Vec<String>,
    pub server_features: Vec<VoiceFeature>,
    pub stt_factory: Arc<dyn VoiceSttFactory>,
    pub tts_factory: Arc<dyn VoiceTtsFactory>,
    pub commit_handler: Arc<dyn VoiceTurnCommitHandler>,
    pub live_wiring: Option<LiveBrainWiring>,
    pub seed_context: LiveVoiceSeedContext,
    pub max_session_remaining: Duration,
}

struct OrderedSinkAdapter {
    session_id: Uuid,
    conn_handle: Arc<ActiveVoiceConnHandle>,
    commit_handler: Arc<dyn VoiceTurnCommitHandler>,
    live_coordinator: Option<Arc<LiveVoiceCoordinator>>,
    cascaded_brain: Option<Arc<CascadedVoiceBrain>>,
    last_opening: Mutex<Option<String>>,
}

#[async_trait]
impl TurnTranscriptSink for OrderedSinkAdapter {
    async fn on_partial(&self, _turn_id: &str, text: &str) {
        if let Some(coord) = &self.live_coordinator {
            let _ = coord.on_partial_transcript(text).await;
        }
    }

    async fn on_final_accepted(&self, turn_id: &str, text: &str, duration_ms: u64) {
        if let Some(coord) = &self.live_coordinator {
            if coord.try_instant_screen_command(turn_id, text).await {
                return;
            }
            if let Some(cascaded) = &self.cascaded_brain {
                coord.record_cascaded_user_turn(turn_id, text).await;
                cascaded
                    .handle_user_transcript(turn_id.to_owned(), text.to_owned())
                    .await;
                return;
            }
        }
        // In Classic single-chat DM voice, immediately speak a short opening phrase
        // (social reply vs working acknowledgement) so the caller never hears awkward silence
        // while the model thinks or runs tools.
        if !self.conn_handle.is_group {
            let opening = {
                let mut prev = self.last_opening.lock().await;
                let chosen = pick_opening(text, prev.as_deref());
                *prev = Some(chosen.to_owned());
                chosen
            };
            let opening_handle = Arc::clone(&self.conn_handle);
            let opening_turn_id = turn_id.to_owned();
            tokio::spawn(async move {
                let _ = opening_handle
                    .speak_reply(
                        &opening_turn_id,
                        &format!("opening:{opening_turn_id}"),
                        opening,
                        Some(opening_handle.bot_id),
                        None,
                        None,
                    )
                    .await;
            });
        }
        self.commit_handler
            .handle_classic_turn(
                self.session_id,
                turn_id.to_owned(),
                text.to_owned(),
                duration_ms,
                Arc::clone(&self.conn_handle),
            )
            .await;
    }
}

enum OrderedInputItem {
    Control(VoiceClientPayload),
    AudioFrame(VoiceFrame),
}

/// Spawn & run the full-duplex `botseat-voice.v1` WebSocket connection loop.
pub async fn run_voice_ws_connection<F>(
    ws: WebSocket,
    runtime: VoiceConnectionRuntime,
    register_handle: F,
    on_closed: impl FnOnce(Uuid, String) + Send + 'static,
) where
    F: FnOnce(
        Arc<ActiveVoiceConnHandle>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
{
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundWsItem>();
    let media = match VoiceMediaQueue::new(out_tx.clone()) {
        Ok(m) => m,
        Err(e) => {
            let mut ws = ws;
            let _ = ws
                .send(AxumWsMsg::Close(Some(CloseFrame {
                    code: 1011,
                    reason: format!("voice_codec_unavailable: {e}").into(),
                })))
                .await;
            on_closed(runtime.session_id, "voice_codec_unavailable".to_owned());
            return;
        }
    };

    let opening_started = std::time::Instant::now();
    let cancel = CancellationToken::new();
    let tts_pool = Arc::new(WarmTtsPool::new(Arc::clone(&runtime.tts_factory)));
    let handle = Arc::new(ActiveVoiceConnHandle {
        conn_id: new_uuid_v7(),
        session_id: runtime.session_id,
        channel_id: runtime.channel_id,
        bot_id: runtime.bot_id,
        is_group: runtime.is_group,
        is_enterprise: runtime.is_enterprise,
        uses_cloud_or_compat: runtime.uses_cloud_or_compat,
        settings_epoch: runtime.settings_epoch,
        participant_names: runtime.participant_names.clone(),
        cancel: cancel.clone(),
        close_code: Mutex::new(None),
        out_tx: out_tx.clone(),
        media: media.clone(),
        tts_pool: Arc::clone(&tts_pool),
        group_tracks: Mutex::new(HashMap::new()),
        speak_lock: Mutex::new(()),
    });

    register_handle(Arc::clone(&handle)).await;

    let (mut ws_sink, mut ws_stream) = ws.split();
    let session_id_str = runtime.session_id.to_string();
    let seq_counter = Arc::new(AtomicU64::new(1));

    // Writer task: serializes JSON envelopes + 18B binary Opus frames
    let writer_cancel = cancel.clone();
    let writer_handle = Arc::clone(&handle);
    let writer_sid = session_id_str.clone();
    let writer_seq = Arc::clone(&seq_counter);
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = writer_cancel.cancelled() => {
                    let (code, reason) = writer_handle
                        .close_code
                        .lock()
                        .await
                        .unwrap_or((1000, "session closed"));
                    let env = VoiceServerEnvelope::new(
                        writer_sid.clone(),
                        writer_seq.fetch_add(1, Ordering::SeqCst),
                        VoiceServerPayload::Ended { reason: reason.to_owned() },
                    );
                    if let Ok(txt) = serde_json::to_string(&env) {
                        let _ = ws_sink.send(AxumWsMsg::Text(txt.into())).await;
                    }
                    let _ = ws_sink
                        .send(AxumWsMsg::Close(Some(CloseFrame {
                            code,
                            reason: reason.into(),
                        })))
                        .await;
                    break;
                }
                item = out_rx.recv() => {
                    match item {
                        Some(OutboundWsItem::Control(payload)) => {
                            let env = VoiceServerEnvelope::new(
                                writer_sid.clone(),
                                writer_seq.fetch_add(1, Ordering::SeqCst),
                                payload,
                            );
                            if let Ok(txt) = serde_json::to_string(&env)
                                && ws_sink.send(AxumWsMsg::Text(txt.into())).await.is_err()
                            {
                                break;
                            }
                        }
                        Some(OutboundWsItem::AudioFrame(bytes)) => {
                            if ws_sink.send(AxumWsMsg::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    // Instantiate `LiveVoiceCoordinator` directly against the real WS `media` & `out_tx`
    let (live_coord_init, cascaded_brain_init, direct_brain_init) =
        if let Some(wiring) = runtime.live_wiring {
            let mut coord = LiveVoiceCoordinator::new(
                runtime.session_id,
                wiring.brain,
                wiring.screen,
                media.clone(),
                wiring.digest,
                wiring.bg_dispatcher,
                out_tx.clone(),
                cancel.child_token(),
            );
            if let Some(persist) = wiring.turn_persistence {
                coord = coord.with_turn_persistence(persist);
            }
            (
                Some(Arc::new(coord)),
                wiring.cascaded_brain,
                wiring.direct_live_brain,
            )
        } else {
            (None, None, None)
        };

    // Bounded ordered input queue (50 frames max -> `voice_input_overflow` + WS `1013`)
    let (ord_tx, mut ord_rx) = mpsc::channel::<OrderedInputItem>(VOICE_INPUT_QUEUE_MAX_FRAMES);
    let active_vtc: Arc<Mutex<Option<Arc<VoiceTurnController>>>> = Arc::new(Mutex::new(None));
    let handshake_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let live_coord_slot: Arc<Mutex<Option<Arc<LiveVoiceCoordinator>>>> =
        Arc::new(Mutex::new(live_coord_init));
    let direct_brain_slot: Arc<Mutex<Option<Arc<dyn RealtimeVoiceBrain>>>> =
        Arc::new(Mutex::new(direct_brain_init));

    // Ordered consumer task (handles `hello`, `input.mode`, `ptt.*`, `screen_control.set`, audio frames)
    let ord_cancel = cancel.clone();
    let ord_handle = Arc::clone(&handle);
    let ord_vtc = Arc::clone(&active_vtc);
    let ord_handshake = Arc::clone(&handshake_done);
    let ord_coord = Arc::clone(&live_coord_slot);
    let ord_direct_brain = Arc::clone(&direct_brain_slot);
    let ord_media = media.clone();
    let ord_out_tx = out_tx.clone();
    let ord_tts_pool = Arc::clone(&tts_pool);

    let ordered_task = tokio::spawn(async move {
        let mut opus_pipe = match VoiceOpusPipeline::new() {
            Ok(p) => p,
            Err(e) => {
                ord_handle.send_control(VoiceServerPayload::Error {
                    code: "voice_codec_unavailable".to_owned(),
                    message: e.to_string(),
                    retryable: false,
                });
                ord_handle
                    .request_close(1011, "voice_codec_unavailable")
                    .await;
                return;
            }
        };

        let mut negotiated_features: Vec<VoiceFeature> = Vec::new();
        let mut direct_live_mode = VoiceInputMode::Open;
        let mut direct_live_press: Option<(String, Vec<Vec<i16>>)> = None;
        let mut greeted = runtime.is_reconnect;
        let max_ptt_frames = (VOICE_MAX_TURN_MS / u64::from(VOICE_FRAME_MS)) as usize;

        while let Some(item) = tokio::select! {
            _ = ord_cancel.cancelled() => None,
            ev = ord_rx.recv() => ev,
        } {
            match item {
                OrderedInputItem::Control(VoiceClientPayload::Hello {
                    echo_cancellation,
                    features,
                    input_mode,
                }) => {
                    if ord_handshake.load(Ordering::SeqCst) {
                        continue;
                    }
                    let mut server_feats = runtime.server_features.clone();
                    // Start live coordinator if configured; on connect failure degrade smoothly to Classic!
                    let mut live_active = false;
                    if let Some(coord) = ord_coord.lock().await.clone() {
                        match coord.start(runtime.seed_context.clone()).await {
                            Ok(()) => {
                                live_active = true;
                            }
                            Err(_) => {
                                // Smooth fallback to Classic + revoke screenControl
                                *ord_coord.lock().await = None;
                                *ord_direct_brain.lock().await = None;
                                server_feats.retain(|f| *f != VoiceFeature::ScreenControl);
                                ord_handle.send_control(VoiceServerPayload::ScreenControlState {
                                    enabled: false,
                                    state: ScreenControlStateKind::Off,
                                    machine_id: None,
                                    reason_code: Some("live_brain_unavailable".to_owned()),
                                });
                            }
                        }
                    }

                    negotiated_features = intersect_features(features.as_deref(), &server_feats);
                    let supports_pause = negotiated_features.contains(&VoiceFeature::PauseOutput);
                    let eff_mode = if negotiated_features.contains(&VoiceFeature::PushToTalk) {
                        input_mode.unwrap_or(VoiceInputMode::Open)
                    } else {
                        VoiceInputMode::Open
                    };
                    direct_live_mode = eff_mode;
                    direct_live_press = None;

                    let (vad_driver, vad_mode, vad_fallback_reason) = RuntimeVadDriver::build(
                        runtime.interaction.vad,
                        runtime.interaction.end_silence_ms,
                        None,
                    );

                    let sink = Arc::new(OrderedSinkAdapter {
                        session_id: runtime.session_id,
                        conn_handle: Arc::clone(&ord_handle),
                        commit_handler: Arc::clone(&runtime.commit_handler),
                        live_coordinator: if live_active {
                            ord_coord.lock().await.clone()
                        } else {
                            None
                        },
                        cascaded_brain: if live_active {
                            cascaded_brain_init.clone()
                        } else {
                            None
                        },
                        last_opening: Mutex::new(None),
                    });

                    let vtc = Arc::new(VoiceTurnController::new(
                        TurnControllerConfig {
                            echo_cancellation,
                            supports_pause_output: supports_pause,
                            interaction: runtime.interaction.clone(),
                            language: runtime.language.clone(),
                            ..TurnControllerConfig::default()
                        },
                        vad_driver,
                        Arc::clone(&runtime.stt_factory),
                        ord_media.clone(),
                        ord_out_tx.clone(),
                        sink,
                        eff_mode,
                        ord_cancel.clone(),
                    ));
                    *ord_vtc.lock().await = Some(vtc);
                    ord_handshake.store(true, Ordering::SeqCst);

                    ord_tts_pool.warm(None, ord_cancel.child_token()).await;

                    ord_handle.send_control(VoiceServerPayload::SessionState {
                        state: VoiceSessionStatus::Active,
                    });
                    ord_handle.send_control(VoiceServerPayload::Ready {
                        input: VoiceAudioConfig::default_input(),
                        output: VoiceAudioConfig::default_output(),
                        echo_cancellation,
                        features: (!negotiated_features.is_empty())
                            .then_some(negotiated_features.clone()),
                        input_mode: Some(eff_mode),
                        vad_mode: Some(vad_mode),
                        vad_fallback_reason,
                    });
                    let opening_ms = opening_started.elapsed().as_millis() as u64;
                    tracing::info!(
                        session_id = %runtime.session_id,
                        opening_ms,
                        "Voice WebSocket session ready"
                    );
                }
                OrderedInputItem::Control(VoiceClientPayload::ClientReady) => {
                    // Reconnecting clients and direct Gemini Live sessions never play the Classic greeting.
                    if !greeted && ord_coord.lock().await.is_none() {
                        greeted = true;
                        let greeting = pick_greeting(runtime.language.as_deref(), runtime.is_group);
                        let handle_clone = Arc::clone(&ord_handle);
                        let msg_id = format!("greeting:{}", runtime.session_id);
                        let bot_id = runtime.bot_id;
                        tokio::spawn(async move {
                            let _ = handle_clone
                                .speak_reply("", &msg_id, greeting, Some(bot_id), None, None)
                                .await;
                        });
                    }
                }
                OrderedInputItem::Control(VoiceClientPayload::InputMode { mode }) => {
                    if !negotiated_features.contains(&VoiceFeature::PushToTalk) {
                        ord_handle.send_control(VoiceServerPayload::InputModeAck {
                            mode: VoiceInputMode::Open,
                            accepted: false,
                            reason: Some("unsupported".to_owned()),
                        });
                    } else if ord_direct_brain.lock().await.is_some() {
                        direct_live_mode = mode;
                        direct_live_press = None;
                        ord_handle.send_control(VoiceServerPayload::InputModeAck {
                            mode,
                            accepted: true,
                            reason: None,
                        });
                    } else if let Some(vtc) = ord_vtc.lock().await.clone() {
                        let _ = vtc.set_input_mode(mode).await;
                    }
                }
                OrderedInputItem::Control(VoiceClientPayload::PttStart { press_id }) => {
                    if !negotiated_features.contains(&VoiceFeature::PushToTalk) {
                        continue;
                    }
                    if ord_direct_brain.lock().await.is_some() {
                        if direct_live_mode == VoiceInputMode::Hold && direct_live_press.is_none() {
                            direct_live_press = Some((press_id, Vec::new()));
                        }
                    } else if let Some(vtc) = ord_vtc.lock().await.clone() {
                        vtc.ptt_start(&press_id).await;
                    }
                }
                OrderedInputItem::Control(VoiceClientPayload::PttEnd { press_id }) => {
                    if !negotiated_features.contains(&VoiceFeature::PushToTalk) {
                        continue;
                    }
                    if let Some(live_brain) = ord_direct_brain.lock().await.clone() {
                        if let Some((active_id, frames)) = direct_live_press.take() {
                            if active_id == press_id {
                                if !frames.is_empty() {
                                    for pcm in frames {
                                        live_brain.send_audio_16k(&pcm).await;
                                    }
                                    live_brain.end_input().await;
                                }
                            } else {
                                direct_live_press = Some((active_id, frames));
                            }
                        }
                    } else if let Some(vtc) = ord_vtc.lock().await.clone() {
                        vtc.ptt_end(&press_id).await;
                    }
                }
                OrderedInputItem::Control(VoiceClientPayload::PttCancel { press_id }) => {
                    if !negotiated_features.contains(&VoiceFeature::PushToTalk) {
                        continue;
                    }
                    if ord_direct_brain.lock().await.is_some() {
                        if direct_live_press
                            .as_ref()
                            .is_some_and(|(active_id, _)| *active_id == press_id)
                        {
                            direct_live_press = None;
                        }
                    } else if let Some(vtc) = ord_vtc.lock().await.clone() {
                        vtc.ptt_cancel(&press_id).await;
                    }
                }
                OrderedInputItem::Control(VoiceClientPayload::ScreenControlSet {
                    enabled,
                    machine_id,
                    instant_commands,
                }) => {
                    if runtime.is_enterprise || runtime.is_group {
                        ord_handle.send_control(VoiceServerPayload::ScreenControlState {
                            enabled: false,
                            state: ScreenControlStateKind::Off,
                            machine_id,
                            reason_code: Some("screen_space_unsupported".to_owned()),
                        });
                    } else if let Some(coord) = ord_coord.lock().await.clone() {
                        coord
                            .set_screen_control(enabled, machine_id, instant_commands)
                            .await;
                    } else {
                        ord_handle.send_control(VoiceServerPayload::ScreenControlState {
                            enabled: false,
                            state: ScreenControlStateKind::Off,
                            machine_id,
                            reason_code: Some("live_brain_unavailable".to_owned()),
                        });
                    }
                }
                OrderedInputItem::AudioFrame(frame) => {
                    if !ord_handshake.load(Ordering::SeqCst) {
                        continue;
                    }
                    match opus_pipe.decode_uplink_to_16k(&frame.payload) {
                        Ok(pcm_16k) => {
                            // If running direct Gemini Live duplex brain, honor Open vs Hold (PTT) buffering;
                            // otherwise feed `VoiceTurnController` (Classic + Cascaded).
                            if let Some(live_brain) = ord_direct_brain.lock().await.clone() {
                                if direct_live_mode == VoiceInputMode::Open {
                                    live_brain.send_audio_16k(&pcm_16k).await;
                                } else if let Some((_, ref mut frames)) = direct_live_press {
                                    frames.push(pcm_16k);
                                    if frames.len() >= max_ptt_frames {
                                        if let Some((_, flushed)) = direct_live_press.take() {
                                            for pcm in flushed {
                                                live_brain.send_audio_16k(&pcm).await;
                                            }
                                            live_brain.end_input().await;
                                        }
                                        ord_handle.send_control(VoiceServerPayload::Error {
                                            code: "voice_turn_limit".to_owned(),
                                            message: "Push-to-talk reached 60s limit and was sent."
                                                .to_owned(),
                                            retryable: true,
                                        });
                                    }
                                }
                            } else if let Some(vtc) = ord_vtc.lock().await.clone() {
                                vtc.push_pcm16_16k(&pcm_16k).await;
                            }
                        }
                        Err(e) => {
                            ord_handle.send_control(VoiceServerPayload::Error {
                                code: "voice_codec_unavailable".to_owned(),
                                message: e.to_string(),
                                retryable: false,
                            });
                        }
                    }
                }
                _ => {}
            }
        }

        // Shutdown cleanup
        if let Some(vtc) = ord_vtc.lock().await.take() {
            vtc.shutdown().await;
        }
        if let Some(coord) = ord_coord.lock().await.take() {
            coord.shutdown().await;
        }
        ord_tts_pool.close_all().await;
    });

    // Session deadline + playback.ack stall watchdog
    let mut ack_check = tokio::time::interval(Duration::from_millis(500));
    let session_deadline = tokio::time::sleep(runtime.max_session_remaining);
    tokio::pin!(session_deadline);

    let mut last_client_seq: Option<u64> = None;
    let mut close_reason = "client_disconnected".to_owned();

    loop {
        let next_msg = tokio::select! {
            _ = cancel.cancelled() => {
                close_reason = handle
                    .close_code
                    .lock()
                    .await
                    .map(|(_, r)| r.to_owned())
                    .unwrap_or_else(|| "server_closed".to_owned());
                break;
            }
            _ = &mut session_deadline => {
                close_reason = "session_expired".to_owned();
                handle.request_close(1000, "session_expired").await;
                break;
            }
            _ = ack_check.tick() => {
                if media.is_ack_stalled().await {
                    handle.send_control(VoiceServerPayload::Error {
                        code: "voice_playback_stalled".to_owned(),
                        message: "Client playback.ack stalled for over 5 seconds".to_owned(),
                        retryable: true,
                    });
                    close_reason = "playback_ack_stalled".to_owned();
                    handle.request_close(1013, "playback_ack_stalled").await;
                    break;
                }
                continue;
            }
            msg = tokio::time::timeout(WS_IDLE_TIMEOUT, ws_stream.next()) => {
                match msg {
                    Ok(m) => m,
                    Err(_) => {
                        close_reason = "idle_timeout".to_owned();
                        handle.request_close(1000, "idle_timeout").await;
                        break;
                    }
                }
            }
        };

        match next_msg {
            Some(Ok(AxumWsMsg::Text(txt))) => {
                if txt.len() > MAX_CONTROL_JSON_BYTES {
                    close_reason = "control_payload_too_large".to_owned();
                    handle
                        .request_close(1009, "control_payload_too_large")
                        .await;
                    break;
                }
                let env: VoiceClientEnvelope = match serde_json::from_str(&txt) {
                    Ok(e) => e,
                    Err(_) => {
                        close_reason = "invalid_control_message".to_owned();
                        handle.request_close(1008, "invalid_control_message").await;
                        break;
                    }
                };
                if env.version != VOICE_PROTOCOL_VERSION || env.session_id != session_id_str {
                    close_reason = "invalid_envelope".to_owned();
                    handle.request_close(1008, "invalid_envelope").await;
                    break;
                }
                if let Some(prev) = last_client_seq
                    && env.sequence <= prev
                {
                    close_reason = "sequence_not_monotonic".to_owned();
                    handle.request_close(1008, "sequence_not_monotonic").await;
                    break;
                }
                last_client_seq = Some(env.sequence);

                // FAST PATH: execute immediately without queueing behind slow STT/LLM
                if env.payload.is_fast_path() {
                    match env.payload {
                        VoiceClientPayload::Ping => {
                            handle.send_control(VoiceServerPayload::Pong);
                        }
                        VoiceClientPayload::PlaybackAck {
                            generation,
                            frame_sequence,
                        } => {
                            media.on_playback_ack(generation, frame_sequence).await;
                        }
                        VoiceClientPayload::Stop => {
                            if let Some(coord) = live_coord_slot.lock().await.clone() {
                                coord.interrupt().await;
                            }
                            let _ = media.stop_generation(AudioStopReason::Stop, None).await;
                        }
                        VoiceClientPayload::CancelTurn { turn_id } => {
                            if let Some(coord) = live_coord_slot.lock().await.clone() {
                                coord.interrupt().await;
                            }
                            if let Some(vtc) = active_vtc.lock().await.clone() {
                                vtc.cancel_turn(turn_id.as_deref()).await;
                            }
                            let _ = media.stop_generation(AudioStopReason::Cancel, None).await;
                        }
                        _ => {}
                    }
                    continue;
                }

                // Ordered control path
                if ord_tx
                    .try_send(OrderedInputItem::Control(env.payload))
                    .is_err()
                {
                    handle.send_control(VoiceServerPayload::Error {
                        code: "voice_input_overflow".to_owned(),
                        message: "Voice input queue overflow".to_owned(),
                        retryable: true,
                    });
                    close_reason = "voice_input_overflow".to_owned();
                    handle.request_close(1013, "voice_input_overflow").await;
                    break;
                }
            }
            Some(Ok(AxumWsMsg::Binary(bytes))) => {
                if bytes.len() > VOICE_MAX_FRAME_BYTES {
                    close_reason = "invalid_audio_frame".to_owned();
                    handle.request_close(1003, "invalid_audio_frame").await;
                    break;
                }
                let frame = match VoiceFrame::decode(&bytes) {
                    Ok(f) if f.kind == VoiceFrameKind::Input => f,
                    _ => {
                        close_reason = "invalid_audio_frame".to_owned();
                        handle.request_close(1003, "invalid_audio_frame").await;
                        break;
                    }
                };
                if ord_tx
                    .try_send(OrderedInputItem::AudioFrame(frame))
                    .is_err()
                {
                    if !handshake_done.load(Ordering::SeqCst) {
                        // During handshake initialization drop oldest silently rather than killing
                        continue;
                    }
                    handle.send_control(VoiceServerPayload::Error {
                        code: "voice_input_overflow".to_owned(),
                        message: "Voice uplink audio queue exceeded 50 frames".to_owned(),
                        retryable: true,
                    });
                    close_reason = "voice_input_overflow".to_owned();
                    handle.request_close(1013, "voice_input_overflow").await;
                    break;
                }
            }
            Some(Ok(AxumWsMsg::Ping(_))) | Some(Ok(AxumWsMsg::Pong(_))) => {}
            Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => break,
        }
    }

    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), ordered_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), writer_task).await;
    on_closed(runtime.session_id, close_reason);
}
