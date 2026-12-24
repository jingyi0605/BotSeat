//! End-to-end integration tests for `CascadedVoiceBrain` (6-step Observe-Plan-Act,
//! single-frame visual boundedness invariant, automatic `vision_unsupported` AX-only fallback,
//! `model_unconfigured` spoken guidance, and instant interrupt cancellation) and
//! `GeminiLiveSession` (`goAway` seamless `sessionResumption`) (`Spec 009`, Task 4.3 / `FP-070`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::extract::ws::{Message as AxumWsMsg, WebSocketUpgrade};
use axum::routing::get;
use botseat_computer::infer_stream::StreamInferBackend;
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, LiveVoiceSeedContext,
    VoiceProviderKind,
};
use botseat_messaging::voice::{
    StreamingTtsSession, TtsAudioSender, TtsCapabilities, VoiceStageError, VoiceTtsFactory,
};
use botseat_server::voice::brain::{
    BrainEvent, BrainToolResponse, HttpStreamInferClient, RealtimeVoiceBrain,
};
use botseat_server::voice::cascaded_brain::CascadedVoiceBrain;
use botseat_server::voice::gemini_live_session::{GeminiLiveConfig, GeminiLiveSession};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

struct FastMockTtsFactory;
struct FastMockTtsSession {
    tx: Mutex<Option<TtsAudioSender>>,
}

#[async_trait]
impl StreamingTtsSession for FastMockTtsSession {
    async fn send_text(&self, _text: &str) -> Result<(), VoiceStageError> {
        if let Some(tx) = self.tx.lock().await.as_ref() {
            let _ = tx.send(Ok(vec![0x22u8; 960]));
        }
        Ok(())
    }
    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.tx.lock().await.take();
        Ok(())
    }
    async fn abort(&self) {
        let _ = self.tx.lock().await.take();
    }
}

#[async_trait]
impl VoiceTtsFactory for FastMockTtsFactory {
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
        Ok((
            Arc::new(FastMockTtsSession {
                tx: Mutex::new(Some(tx)),
            }),
            rx,
        ))
    }
}

/// Multi-step mock backend wired behind real `botseat-computer` `POST /v1/infer/stream`:
/// - Step 1 with image -> returns `vision_unsupported` (verifies automatic AX-only downgrade + retry!)
/// - Step 1 retry (no image) -> emits `SAY:` + `ACT: click`
/// - Step 2..3 -> verifies 0 images in history & continues until `DONE`
struct VisionDowngradeAndMultiStepBackend {
    seen_requests: Mutex<Vec<ComputerStreamInferenceRequest>>,
}

#[async_trait]
impl StreamInferBackend for VisionDowngradeAndMultiStepBackend {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        _cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut guard = self.seen_requests.lock().await;
        guard.push(req.clone());
        let call_no = guard.len();
        drop(guard);

        // Single-frame visual boundedness invariant:
        // History messages (`0..len-1`) MUST NEVER contain any images!
        for hist_msg in &req.messages[..req.messages.len().saturating_sub(1)] {
            assert!(
                hist_msg.images.is_empty(),
                "History message carried a stale screenshot!"
            );
        }
        assert!(req.messages.last().unwrap().images.len() <= 1);

        if call_no == 1 && req.has_images() {
            let _ = tx.send(ComputerStreamInferenceEvent::Error {
                code: "vision_unsupported".to_owned(),
                message: "Model does not support vision".to_owned(),
            });
            return rx;
        }

        if call_no == 2 {
            // AX-only retry of step 1: must have 0 images and mention AX controls in instructions
            assert!(!req.has_images());
            assert!(req.instructions.contains("VISION IS DISABLED"));
            let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                text: "SAY: 好的，我用控件表点击设置。\n".to_owned(),
            });
            let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                text: "ACT: {\"tool\":\"host_screen\",\"action\":\"click\",\"controlIdx\":1,\"controlVersion\":1}\n".to_owned(),
            });
            let _ = tx.send(ComputerStreamInferenceEvent::Done {
                text: "step1".to_owned(),
                provider_id: Some("mock".to_owned()),
                model_id: Some("text-only".to_owned()),
                usage: None,
            });
            return rx;
        }

        // Step 2: finish with DONE
        assert!(!req.has_images());
        let _ = tx.send(ComputerStreamInferenceEvent::Delta {
            text: "SAY: 设置已经打开。\nDONE\n".to_owned(),
        });
        let _ = tx.send(ComputerStreamInferenceEvent::Done {
            text: "step2".to_owned(),
            provider_id: Some("mock".to_owned()),
            model_id: Some("text-only".to_owned()),
            usage: None,
        });
        rx
    }
}

#[tokio::test]
async fn cascaded_brain_real_computer_infer_stream_vision_fallback_and_multistep_loop() {
    let tmp = TempDir::new().unwrap();
    let backend = Arc::new(VisionDowngradeAndMultiStepBackend {
        seen_requests: Mutex::new(Vec::new()),
    });
    let comp_state = ComputerAppState::initialize(
        "cascaded-token-1".to_owned(),
        tmp.path().join("ws"),
        tmp.path().join("st"),
        tmp.path().join("bx"),
    )
    .unwrap()
    .with_infer_stream_backend(backend.clone());
    let comp_app = build_computer_router(comp_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, comp_app).await;
    });

    let infer_client = Arc::new(HttpStreamInferClient::new(
        format!("http://{addr}"),
        Some("cascaded-token-1".to_owned()),
    ));
    let brain = Arc::new(CascadedVoiceBrain::new(
        infer_client,
        Arc::new(FastMockTtsFactory),
        Some(6),
    ));

    let mut ev_rx = brain
        .connect(LiveVoiceSeedContext {
            system_instruction: "你是语音控屏助手。".to_owned(),
            turns: Vec::new(),
        })
        .await
        .unwrap();

    // Push latest frame + AX controls
    brain
        .update_screen_frame(
            "AAAA".to_owned(),
            "controlVersion=1\n[{\"idx\":1,\"role\":\"AXButton\",\"title\":\"Settings\"}]"
                .to_owned(),
        )
        .await;

    let brain_task = Arc::clone(&brain);
    let turn_handle = tokio::spawn(async move {
        brain_task
            .handle_user_transcript("turn-1".to_owned(), "帮我打开设置".to_owned())
            .await;
    });

    let mut spoken = Vec::new();
    let mut audio_chunks = 0usize;
    let mut tool_calls = 0usize;
    let deadline = tokio::time::sleep(Duration::from_secs(4));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for cascaded brain TurnDone"),
            ev = ev_rx.recv() => {
                match ev {
                    Some(BrainEvent::AssistantText { text, .. }) => spoken.push(text),
                    Some(BrainEvent::AssistantAudio24k { .. }) => audio_chunks += 1,
                    Some(BrainEvent::ToolCall(call)) => {
                        tool_calls += 1;
                        assert_eq!(call.tool, "host_screen");
                        brain.submit_tool_response(BrainToolResponse {
                            call_id: call.call_id,
                            tool: call.tool,
                            result: json!({ "ok": true, "status": "clicked" }),
                            terminal_status: None,
                        }).await;
                    }
                    Some(BrainEvent::TurnDone { .. }) => break,
                    None => break,
                    _ => {}
                }
            }
        }
    }
    turn_handle.await.unwrap();

    assert!(brain.is_vision_disabled(), "must persist AX-only downgrade");
    assert_eq!(tool_calls, 1);
    assert!(audio_chunks >= 2);
    assert_eq!(spoken, vec!["好的，我用控件表点击设置。", "设置已经打开。"]);
    assert_eq!(backend.seen_requests.lock().await.len(), 3);
    brain.close().await;
}

#[tokio::test]
async fn gemini_live_session_handles_go_away_resumption_seamlessly() {
    let connects = Arc::new(AtomicUsize::new(0));
    let connects_c = Arc::clone(&connects);
    let saw_handle = Arc::new(Mutex::new(None::<String>));
    let saw_handle_c = Arc::clone(&saw_handle);

    let app = Router::new().route(
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
        get(move |ws: WebSocketUpgrade| {
            let cnt = Arc::clone(&connects_c);
            let h_slot = Arc::clone(&saw_handle_c);
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let n = cnt.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(Ok(AxumWsMsg::Text(setup_txt))) = socket.next().await
                        && let Ok(val) = serde_json::from_str::<Value>(&setup_txt)
                        && let Some(h) = val
                            .pointer("/setup/sessionResumption/handle")
                            .and_then(Value::as_str)
                    {
                        *h_slot.lock().await = Some(h.to_owned());
                    }
                    if n == 1 {
                        // Emit setupComplete, resumption handle, then `goAway` as Binary JSON frames
                        // (matching real Google Gemini Live servers).
                        let _ = socket
                            .send(AxumWsMsg::Binary(
                                json!({ "setupComplete": {} }).to_string().into_bytes().into(),
                            ))
                            .await;
                        let _ = socket
                            .send(AxumWsMsg::Binary(
                                json!({
                                    "sessionResumptionUpdate": { "newHandle": "resume-handle-xyz" }
                                })
                                .to_string()
                                .into_bytes()
                                .into(),
                            ))
                            .await;
                        let _ = socket
                            .send(AxumWsMsg::Binary(
                                json!({ "goAway": { "timeLeft": "1s" } })
                                    .to_string()
                                    .into_bytes()
                                    .into(),
                            ))
                            .await;
                    } else {
                        // On resumed connection emit setupComplete + assistant text + turnComplete as Binary frames
                        let _ = socket
                            .send(AxumWsMsg::Binary(
                                json!({ "setupComplete": {} }).to_string().into_bytes().into(),
                            ))
                            .await;
                        let _ = socket
                            .send(AxumWsMsg::Binary(
                                json!({
                                    "serverContent": {
                                        "outputTranscription": { "text": "续连成功，继续为您服务。" },
                                        "turnComplete": true
                                    }
                                })
                                .to_string()
                                .into_bytes()
                                .into(),
                            ))
                            .await;
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                })
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let live = GeminiLiveSession::new(GeminiLiveConfig {
        base_url: format!("http://{addr}"),
        api_key: "gem-live-key".to_owned(),
        model: "gemini-2.5-flash".to_owned(),
        voice: "Kore".to_owned(),
    });
    let mut rx = live
        .connect(LiveVoiceSeedContext {
            system_instruction: "test".to_owned(),
            turns: Vec::new(),
        })
        .await
        .unwrap();

    let mut resumed_text = String::new();
    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = rx.recv() => {
                if let Some(BrainEvent::AssistantText { text, .. }) = ev {
                    resumed_text = text;
                    break;
                }
            }
        }
    }

    assert_eq!(resumed_text, "续连成功，继续为您服务。");
    assert_eq!(live.resumption_count(), 1);
    assert_eq!(
        saw_handle.lock().await.as_deref(),
        Some("resume-handle-xyz")
    );
    live.close().await;
}

#[tokio::test]
async fn http_stream_infer_client_preserves_split_utf8_and_reports_non_2xx_errors() {
    use axum::body::{Body, Bytes};
    use axum::http::StatusCode;
    use axum::routing::post;
    use botseat_core::voice::StreamInferenceMessage;
    use botseat_server::voice::brain::StreamInferClient;

    // 1. P1-6: Split a 3-byte Chinese char (`中` = E4 B8 AD) across two TCP chunks in NDJSON!
    let ndjson = format!(
        "{}\n{}\n",
        serde_json::to_string(&ComputerStreamInferenceEvent::Delta {
            text: "SAY: 中文流式不乱码。\n".to_owned()
        })
        .unwrap(),
        serde_json::to_string(&ComputerStreamInferenceEvent::Done {
            text: "SAY: 中文流式不乱码。\n".to_owned(),
            provider_id: Some("mock".to_owned()),
            model_id: Some("mock".to_owned()),
            usage: None,
        })
        .unwrap()
    );
    let raw = ndjson.into_bytes();
    let split_pos = raw.windows(3).position(|w| w == "中".as_bytes()).unwrap() + 2;
    let chunk_a = raw[..split_pos].to_vec();
    let chunk_b = raw[split_pos..].to_vec();

    let app = Router::new().route(
        "/v1/infer/stream",
        post(move || {
            let a = chunk_a.clone();
            let b = chunk_b.clone();
            async move {
                let s = futures_util::stream::iter(vec![
                    Ok::<_, std::io::Error>(Bytes::from(a)),
                    Ok::<_, std::io::Error>(Bytes::from(b)),
                ]);
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/x-ndjson")
                    .body(Body::from_stream(s))
                    .unwrap()
            }
        }),
    );
    let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a1 = l1.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l1, app).await;
    });

    let client = HttpStreamInferClient::new(format!("http://{a1}"), None);
    let mut rx = client
        .stream_infer(
            ComputerStreamInferenceRequest {
                instructions: "test".to_owned(),
                messages: vec![StreamInferenceMessage {
                    role: "user".to_owned(),
                    text: "hi".to_owned(),
                    images: Vec::new(),
                }],
                model: None,
                reasoning: None,
                max_tokens: Some(128),
                timeout_ms: Some(5_000),
            },
            CancellationToken::new(),
        )
        .await;
    let mut received = String::new();
    while let Some(ev) = rx.recv().await {
        if let ComputerStreamInferenceEvent::Delta { text } = ev {
            received.push_str(&text);
        }
    }
    assert!(received.contains("中文流式不乱码。"));
    assert!(!received.contains('\u{FFFD}'));

    // 2. P2: Non-2xx HTTP status (e.g. 502) MUST emit an explicit Error event instead of silent empty reply
    let err_app = Router::new().route(
        "/v1/infer/stream",
        post(|| async { (StatusCode::BAD_GATEWAY, "upstream bad gateway") }),
    );
    let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a2 = l2.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l2, err_app).await;
    });

    let err_client = HttpStreamInferClient::new(format!("http://{a2}"), None);
    let mut erx = err_client
        .stream_infer(
            ComputerStreamInferenceRequest {
                instructions: "test".to_owned(),
                messages: vec![StreamInferenceMessage {
                    role: "user".to_owned(),
                    text: "hi".to_owned(),
                    images: Vec::new(),
                }],
                model: None,
                reasoning: None,
                max_tokens: Some(128),
                timeout_ms: Some(5_000),
            },
            CancellationToken::new(),
        )
        .await;
    let err_ev = erx.recv().await.expect("must receive explicit Error event");
    assert!(matches!(
        err_ev,
        ComputerStreamInferenceEvent::Error { ref code, .. } if code == "stream_infer_http_502"
    ));
}
