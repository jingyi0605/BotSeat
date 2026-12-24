//! Unit/integration tests for `VoiceTurnController`, Silero VAD mid-turn fallback,
//! candidate barge-in (`output.hold` / `output.resume` / confirm `barge_in`+`audio.stopped`
//! before `transcript.final`), non-AEC protection, and Push-to-Talk (`Spec 009`, Task 1.2).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::voice::{
    AudioStopReason, SILERO_VAD_WINDOW_SAMPLES, VoiceFrame, VoiceFrameKind, VoiceInputMode,
    VoiceInteractionConfig, VoiceProviderKind, VoiceServerPayload, VoiceVadKind,
};
use botseat_messaging::voice::{
    StreamingSttSession, SttCapabilities, SttEvent, VoiceStageError, VoiceSttFactory,
};
use botseat_server::voice::media_queue::{OutboundWsItem, VoiceMediaQueue};
use botseat_server::voice::opus::{OpusMonoDecoder, OpusMonoEncoder};
use botseat_server::voice::silero_vad::{RuntimeVadDriver, SileroWindowScorer};
use botseat_server::voice::turn_controller::{
    TurnControllerConfig, TurnTranscriptSink, VoiceTurnController,
};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

struct ScriptedSttFactory {
    script: Mutex<Vec<Vec<SttEvent>>>,
    received_bytes: Arc<Mutex<Vec<usize>>>,
}

impl ScriptedSttFactory {
    fn new(scripts: Vec<Vec<SttEvent>>) -> Self {
        Self {
            script: Mutex::new(scripts),
            received_bytes: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

struct ScriptedSttSession {
    events: Mutex<Vec<SttEvent>>,
    ev_tx: mpsc::UnboundedSender<SttEvent>,
    bytes_acc: Arc<Mutex<usize>>,
    all_bytes: Arc<Mutex<Vec<usize>>>,
    emit_partial_on_audio: bool,
}

#[async_trait]
impl StreamingSttSession for ScriptedSttSession {
    async fn send_pcm16_16k(&self, pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        *self.bytes_acc.lock().await += pcm_bytes.len();
        if self.emit_partial_on_audio {
            let mut evs = self.events.lock().await;
            if let Some(pos) = evs.iter().position(|e| matches!(e, SttEvent::Partial(_))) {
                let ev = evs.remove(pos);
                let _ = self.ev_tx.send(ev);
            }
        }
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let total = *self.bytes_acc.lock().await;
        self.all_bytes.lock().await.push(total);
        let evs: Vec<SttEvent> = self.events.lock().await.drain(..).collect();
        for ev in evs {
            let _ = self.ev_tx.send(ev);
        }
        Ok(())
    }

    async fn abort(&self) {
        self.events.lock().await.clear();
    }
}

#[async_trait]
impl VoiceSttFactory for ScriptedSttFactory {
    fn kind(&self) -> VoiceProviderKind {
        VoiceProviderKind::Volcengine
    }

    fn capabilities(&self) -> SttCapabilities {
        SttCapabilities {
            partial: true,
            warmable: false,
        }
    }

    async fn open_session(
        &self,
        _language: Option<&str>,
        _cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingSttSession>,
            mpsc::UnboundedReceiver<SttEvent>,
        ),
        VoiceStageError,
    > {
        let mut guard = self.script.lock().await;
        let evs = if guard.is_empty() {
            vec![SttEvent::Final(String::new())]
        } else {
            guard.remove(0)
        };
        let has_partial = evs.iter().any(|e| matches!(e, SttEvent::Partial(_)));
        let (tx, rx) = mpsc::unbounded_channel();
        Ok((
            Arc::new(ScriptedSttSession {
                events: Mutex::new(evs),
                ev_tx: tx,
                bytes_acc: Arc::new(Mutex::new(0)),
                all_bytes: Arc::clone(&self.received_bytes),
                emit_partial_on_audio: has_partial,
            }),
            rx,
        ))
    }
}

#[derive(Default)]
struct RecordingSink {
    finals: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl TurnTranscriptSink for RecordingSink {
    async fn on_partial(&self, _turn_id: &str, _text: &str) {}
    async fn on_final_accepted(&self, turn_id: &str, text: &str, _duration_ms: u64) {
        self.finals
            .lock()
            .await
            .push((turn_id.to_owned(), text.to_owned()));
    }
}

fn loud_frame_16k() -> Vec<i16> {
    vec![3000i16; 320]
}

fn quiet_frame_16k() -> Vec<i16> {
    vec![0i16; 320]
}

#[tokio::test]
async fn candidate_barge_in_recovers_on_noise_timeout_and_confirms_on_meaningful_partial() {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let media = VoiceMediaQueue::new(out_tx.clone()).expect("opus encoder");

    // Start speaking on generation 1
    let gen1 = media.current_generation().await;
    assert_eq!(gen1, 1);
    media
        .push_pcm24k_samples(gen1, "bot-turn-0", None, &vec![500i16; 480 * 10])
        .await
        .unwrap();
    assert!(media.is_speaking().await);

    // Turn 1: noise only (no partial, final is filler "嗯嗯") -> output.hold then output.resume on SAME gen 1
    // Turn 2: real speech ("帮我查天气") -> output.hold then barge_in(gen1) + audio.stopped(gen1) strictly BEFORE transcript.final
    let stt = Arc::new(ScriptedSttFactory::new(vec![
        vec![SttEvent::Final("嗯嗯".to_owned())],
        vec![
            SttEvent::Partial("帮我查".to_owned()),
            SttEvent::Final("帮我查天气".to_owned()),
        ],
    ]));
    let sink = Arc::new(RecordingSink::default());
    let (vad, _, _) = RuntimeVadDriver::build(VoiceVadKind::Energy, 300, None);
    let ctrl = VoiceTurnController::new(
        TurnControllerConfig {
            echo_cancellation: true,
            supports_pause_output: true,
            interaction: VoiceInteractionConfig {
                end_silence_ms: 300,
                vad: VoiceVadKind::Energy,
                allow_interrupt: true,
                recover_noise: true,
            },
            candidate_hold_max_ms: 2_000,
            ..TurnControllerConfig::default()
        },
        vad,
        stt,
        media.clone(),
        out_tx,
        sink.clone(),
        VoiceInputMode::Open,
        CancellationToken::new(),
    );

    // Feed 5 quiet frames into preroll, then 15 loud frames (300ms onset) + 15 quiet frames (300ms silence)
    for _ in 0..5 {
        ctrl.push_pcm16_16k(&quiet_frame_16k()).await;
    }
    for _ in 0..16 {
        ctrl.push_pcm16_16k(&loud_frame_16k()).await;
    }
    for _ in 0..16 {
        ctrl.push_pcm16_16k(&quiet_frame_16k()).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    let mut controls = Vec::new();
    while let Ok(item) = out_rx.try_recv() {
        if let OutboundWsItem::Control(p) = item {
            controls.push(p);
        }
    }
    assert!(
        controls
            .iter()
            .any(|p| matches!(p, VoiceServerPayload::OutputHold { generation: 1, .. }))
    );
    assert!(
        controls
            .iter()
            .any(|p| matches!(p, VoiceServerPayload::OutputResume { generation: 1, .. }))
    );
    assert!(
        !controls
            .iter()
            .any(|p| matches!(p, VoiceServerPayload::BargeIn { .. }))
    );
    assert_eq!(media.current_generation().await, 1);
    assert!(sink.finals.lock().await.is_empty());

    // Turn 2: real speech interrupts gen 1 -> barge_in(1) + audio.stopped(1, barge_in) strictly before transcript.final
    for _ in 0..17 {
        ctrl.push_pcm16_16k(&loud_frame_16k()).await;
    }
    for _ in 0..16 {
        ctrl.push_pcm16_16k(&quiet_frame_16k()).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    let mut controls2 = Vec::new();
    while let Ok(item) = out_rx.try_recv() {
        if let OutboundWsItem::Control(p) = item {
            controls2.push(p);
        }
    }

    let pos_barge = controls2
        .iter()
        .position(|p| matches!(p, VoiceServerPayload::BargeIn { generation: 1, .. }))
        .expect("must emit barge_in with OLD generation 1");
    let pos_stopped = controls2
        .iter()
        .position(|p| {
            matches!(
                p,
                VoiceServerPayload::AudioStopped {
                    generation: 1,
                    reason: AudioStopReason::BargeIn
                }
            )
        })
        .expect("must emit audio.stopped with OLD generation 1");
    let pos_final = controls2
        .iter()
        .position(|p| matches!(p, VoiceServerPayload::TranscriptFinal { text, .. } if text == "帮我查天气"))
        .expect("must emit transcript.final");

    assert!(pos_barge < pos_stopped);
    assert!(pos_stopped < pos_final);
    assert_eq!(media.current_generation().await, 2);
    assert_eq!(sink.finals.lock().await.len(), 1);
}

#[tokio::test]
async fn ptt_mode_switching_busy_rejection_cancel_and_60s_limit() {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let media = VoiceMediaQueue::new(out_tx.clone()).unwrap();
    let stt = Arc::new(ScriptedSttFactory::new(vec![
        vec![SttEvent::Final("取消的话轮".to_owned())],
        vec![SttEvent::Final("按住说话提交".to_owned())],
    ]));
    let sink = Arc::new(RecordingSink::default());
    let (vad, _, _) = RuntimeVadDriver::build(VoiceVadKind::Energy, 650, None);

    let ctrl = VoiceTurnController::new(
        TurnControllerConfig {
            max_turn_ms: 100, // 5 frames = 100ms in test to deterministically verify limit seal
            ..TurnControllerConfig::default()
        },
        vad,
        stt.clone(),
        media,
        out_tx,
        sink.clone(),
        VoiceInputMode::Open,
        CancellationToken::new(),
    );

    // Switch to Hold while idle -> accepted
    assert!(ctrl.set_input_mode(VoiceInputMode::Hold).await);

    // Push audio before ptt.start -> ignored (zero preroll in PTT)
    ctrl.push_pcm16_16k(&loud_frame_16k()).await;

    // Start PTT, try switching mode while busy -> rejected (`reason = "busy"`)
    ctrl.ptt_start("press-1").await;
    assert!(!ctrl.set_input_mode(VoiceInputMode::Open).await);
    ctrl.push_pcm16_16k(&loud_frame_16k()).await;
    // Cancel PTT -> discards uncommitted turn
    ctrl.ptt_cancel("press-1").await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(sink.finals.lock().await.is_empty());

    // Start second PTT and feed 5 frames -> hits max_turn_ms, seals automatically + emits `voice_turn_limit`
    ctrl.ptt_start("press-2").await;
    for _ in 0..5 {
        ctrl.push_pcm16_16k(&quiet_frame_16k()).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    let mut saw_busy = false;
    let mut saw_limit = false;
    while let Ok(item) = out_rx.try_recv() {
        if let OutboundWsItem::Control(p) = item {
            match p {
                VoiceServerPayload::InputModeAck {
                    accepted: false,
                    reason: Some(r),
                    ..
                } if r == "busy" => saw_busy = true,
                VoiceServerPayload::Error { code, .. } if code == "voice_turn_limit" => {
                    saw_limit = true
                }
                _ => {}
            }
        }
    }
    assert!(saw_busy);
    assert!(saw_limit);
    assert_eq!(sink.finals.lock().await.len(), 1);
    assert_eq!(sink.finals.lock().await[0].1, "按住说话提交");
}

struct FailingAfterOnsetScorer {
    fail_now: AtomicBool,
}

impl SileroWindowScorer for FailingAfterOnsetScorer {
    fn score_window(&self, _window: &[i16; SILERO_VAD_WINDOW_SAMPLES]) -> Result<f32, String> {
        if self.fail_now.load(Ordering::SeqCst) {
            Err("onnx runtime boom".to_owned())
        } else {
            Ok(0.92)
        }
    }
}

#[tokio::test]
async fn silero_vad_degrades_gracefully_on_missing_model_and_mid_turn_runtime_error() {
    // 1. Missing model directory -> smooth fallback to Energy VAD with fallback_reason
    let missing_dir = std::path::PathBuf::from("/nonexistent/voice-models-path");
    let (_drv, eff_kind, reason) =
        RuntimeVadDriver::build(VoiceVadKind::Silero, 650, Some(&missing_dir));
    assert_eq!(eff_kind, VoiceVadKind::Energy);
    assert_eq!(reason.as_deref(), Some("silero_model_missing"));

    // 1b. When `silero_vad.onnx` exists with a valid manifest digest but contains invalid/corrupted
    // non-ONNX bytes, real `TractSileroScorer` fails parsing and honestly falls back to Energy VAD
    // with `vadFallbackReason = "silero_model_corrupted"`.
    let tmp = tempfile::TempDir::new().unwrap();
    let model_dir = tmp.path().join("silero-vad-v5");
    std::fs::create_dir_all(&model_dir).unwrap();
    let payload = b"mock-onnx-weights-bytes";
    std::fs::write(model_dir.join("silero_vad.onnx"), payload).unwrap();
    let digest = botseat_core::ids::sha256_hex(payload);
    std::fs::write(
        model_dir.join(".verified-manifest.json"),
        serde_json::json!({ "files": { "silero_vad.onnx": digest } }).to_string(),
    )
    .unwrap();
    let (drv_bad_onnx, eff_bad_onnx, reason_bad_onnx) =
        RuntimeVadDriver::build(VoiceVadKind::Silero, 650, Some(tmp.path()));
    assert_eq!(eff_bad_onnx, VoiceVadKind::Energy);
    assert_eq!(drv_bad_onnx.effective_kind(), VoiceVadKind::Energy);
    assert_eq!(reason_bad_onnx.as_deref(), Some("silero_model_corrupted"));
    assert_eq!(
        drv_bad_onnx.fallback_reason(),
        Some("silero_model_corrupted")
    );

    // 2. Mid-turn Silero runtime failure -> finishes active turn via Energy VAD and stays degraded
    let scorer = Arc::new(FailingAfterOnsetScorer {
        fail_now: AtomicBool::new(false),
    });
    let mut drv = RuntimeVadDriver::with_custom_silero(300, scorer.clone());
    assert_eq!(drv.effective_kind(), VoiceVadKind::Silero);

    // Feed enough frames for 3 windows of 512 samples (1536 samples = 5 frames of 320 samples)
    let mut started = false;
    for _ in 0..6 {
        let evs = drv.process_frame(&loud_frame_16k()).await;
        if evs
            .iter()
            .any(|e| matches!(e, botseat_core::voice::VadEvent::Started))
        {
            started = true;
            break;
        }
    }
    assert!(started);
    assert!(drv.is_in_speech());

    // Inject Silero runtime failure mid-turn
    scorer.fail_now.store(true, Ordering::SeqCst);
    let mut ended = false;
    for _ in 0..25 {
        let evs = drv.process_frame(&quiet_frame_16k()).await;
        if evs
            .iter()
            .any(|e| matches!(e, botseat_core::voice::VadEvent::Ended { .. }))
        {
            ended = true;
            break;
        }
    }
    assert!(ended);
    assert_eq!(drv.effective_kind(), VoiceVadKind::Energy);
    assert_eq!(drv.fallback_reason(), Some("silero_runtime_error"));
}

#[tokio::test]
async fn three_concurrent_sessions_opus_frame_jitter_under_15ms() {
    // Spec 009 NFR 1.3: 3 concurrent realtime voice sessions must keep 20ms Opus frame
    // end-to-end processing jitter < 15ms with zero dropped frames.
    const SESSIONS: usize = 3;
    const FRAMES_PER_SESSION: usize = 25;

    let mut handles = Vec::with_capacity(SESSIONS);
    for session_idx in 0..SESSIONS {
        handles.push(tokio::spawn(async move {
            let (out_tx, mut out_rx) = mpsc::unbounded_channel();
            let media = VoiceMediaQueue::new(out_tx).expect("24kHz opus encoder");
            let mut enc48 = OpusMonoEncoder::new_48k_input().expect("48kHz encoder");
            let mut dec48 = OpusMonoDecoder::new_48k_input().expect("48kHz decoder");
            let mut dec24 = OpusMonoDecoder::new_24k_output().expect("24kHz decoder");

            let pcm48 = vec![((session_idx as i16) + 1) * 400; 960];
            let pcm24 = vec![((session_idx as i16) + 1) * 300; 480];
            let generation = media.current_generation().await;

            let mut proc_times_ms = Vec::with_capacity(FRAMES_PER_SESSION);
            let mut ticker = tokio::time::interval(Duration::from_millis(20));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            for seq in 1..=FRAMES_PER_SESSION as u32 {
                ticker.tick().await;
                let t0 = std::time::Instant::now();

                // Uplink 48kHz Opus encode -> 18B VoiceFrame wire roundtrip -> decode
                let pkt_in = enc48.encode_frame(&pcm48).expect("encode 48k");
                let wire_in = VoiceFrame {
                    kind: VoiceFrameKind::Input,
                    generation: 0,
                    sequence: seq,
                    timestamp_ms: seq * 20,
                    payload: pkt_in,
                }
                .encode()
                .expect("encode wire frame");
                let decoded_in = VoiceFrame::decode(&wire_in).expect("decode wire frame");
                let pcm_decoded_in = dec48.decode_frame(&decoded_in.payload).expect("decode 48k");
                assert_eq!(pcm_decoded_in.len(), 960);

                // Downlink 24kHz queue encode -> 18B VoiceFrame -> decode
                media
                    .push_pcm24k_samples(generation, "jitter-turn", None, &pcm24)
                    .await
                    .expect("enqueue 24k frame");
                let mut got_bin = false;
                while let Ok(item) = out_rx.try_recv() {
                    if let OutboundWsItem::AudioFrame(bytes) = item {
                        let out_frame = VoiceFrame::decode(&bytes).expect("decode output wire");
                        let pcm_out = dec24
                            .decode_frame(&out_frame.payload)
                            .expect("decode 24k output");
                        assert_eq!(pcm_out.len(), 480);
                        media.on_playback_ack(generation, out_frame.sequence).await;
                        got_bin = true;
                        break;
                    }
                }
                assert!(
                    got_bin,
                    "each 20ms frame must emit an encoded 24kHz Opus packet"
                );
                proc_times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }

            proc_times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p95 = proc_times_ms[(proc_times_ms.len() * 95) / 100];
            let jitter_ms = proc_times_ms.last().copied().unwrap_or(0.0)
                - proc_times_ms.first().copied().unwrap_or(0.0);
            (p95, jitter_ms)
        }));
    }

    for h in handles {
        let (p95, jitter_ms) = h.await.expect("concurrent session task panicked");
        assert!(
            p95 < 15.0,
            "3-way concurrent voice P95 frame processing ({p95:.2}ms) exceeded 15ms budget"
        );
        assert!(
            jitter_ms < 15.0,
            "3-way concurrent voice frame jitter ({jitter_ms:.2}ms) exceeded 15ms budget"
        );
    }
}
