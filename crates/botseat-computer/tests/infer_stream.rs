//! Integration tests for `botseat-computer` `POST /v1/infer/stream`, `vision_unsupported`,
//! `enterprise_stream_unsupported`, cancellation propagation, `SendToUserSpeech(to_room)`,
//! and `voice-digest-silent` tool isolation (`Spec 009`, Task 4.1 / `FP-070`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use botseat_computer::infer_stream::{
    HttpStreamInferBackend, HttpStreamInferConfig, StreamInferBackend, VOICE_DIGEST_SILENT_SOURCE,
    apply_voice_digest_isolation,
};
use botseat_computer::runtime::SendToUserSpeech;
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::SpaceType;
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, StreamInferenceImage,
    StreamInferenceMessage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct SlowCancellableBackend {
    cancelled: Arc<AtomicBool>,
}

#[async_trait]
impl StreamInferBackend for SlowCancellableBackend {
    async fn stream_infer(
        &self,
        _req: ComputerStreamInferenceRequest,
        cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let flag = Arc::clone(&self.cancelled);
        tokio::spawn(async move {
            let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                text: "SAY: 正在处理。".to_owned(),
            });
            tokio::select! {
                _ = cancel.cancelled() => {
                    flag.store(true, Ordering::SeqCst);
                }
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    let _ = tx.send(ComputerStreamInferenceEvent::Done {
                        text: "SAY: 正在处理。".to_owned(),
                        provider_id: Some("mock".to_owned()),
                        model_id: Some("mock-1".to_owned()),
                        usage: None,
                    });
                }
            }
        });
        rx
    }
}

async fn spawn_computer(state: ComputerAppState) -> String {
    let app = build_computer_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn infer_stream_validates_streams_ndjson_handles_vision_and_enterprise_and_cancels() {
    // 1. Start mock OpenAI SSE upstream verifying reasoning_effort=off & streaming chunks
    let mock_upstream = Router::new().route(
        "/v1/chat/completions",
        post(|axum::Json(body): axum::Json<Value>| async move {
            assert_eq!(body["reasoning_effort"], "off");
            assert_eq!(body["stream"], true);
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"SAY: 好的，我先点开设置。\\n\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ACT: {\\\"tool\\\":\\\"host_screen\\\",\\\"action\\\":\\\"click\\\",\\\"controlIdx\\\":2}\\nDONE\\n\"}}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":24}}\n\n",
                "data: [DONE]\n\n"
            );
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                sse,
            )
                .into_response()
        }),
    );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, mock_upstream).await;
    });

    let tmp = TempDir::new().unwrap();
    let backend = Arc::new(HttpStreamInferBackend::new(HttpStreamInferConfig {
        upstream_url: Some(format!("http://{up_addr}/v1/chat/completions")),
        bearer_token: None,
        default_provider_id: "openai".to_owned(),
        default_model_id: "gpt-4o".to_owned(),
        supports_image_input: true,
    }));
    let state = ComputerAppState::initialize(
        "ctrl-token-123".to_owned(),
        tmp.path().join("ws"),
        tmp.path().join("state"),
        tmp.path().join("box"),
    )
    .unwrap()
    .with_infer_stream_backend(backend);
    let base = spawn_computer(state).await;

    let http = reqwest::Client::new();
    let req = ComputerStreamInferenceRequest {
        instructions: "Output SAY/ACT/DONE lines.".to_owned(),
        messages: vec![StreamInferenceMessage {
            role: "user".to_owned(),
            text: "Open settings".to_owned(),
            images: vec![StreamInferenceImage {
                mime_type: "image/jpeg".to_owned(),
                data_base64: "AAAA".to_owned(),
            }],
        }],
        model: None,
        reasoning: None,
        max_tokens: Some(512),
        timeout_ms: Some(15_000),
    };

    // Unauthenticated rejected 401
    let unauth = http
        .post(format!("{base}/v1/infer/stream"))
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Authenticated NDJSON stream succeeds
    let resp = http
        .post(format!("{base}/v1/infer/stream"))
        .bearer_auth("ctrl-token-123")
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(ct.starts_with("application/x-ndjson"));
    let body = resp.text().await.unwrap();
    let events: Vec<ComputerStreamInferenceEvent> = body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid ndjson event"))
        .collect();
    assert!(events.len() >= 3);
    assert!(matches!(
        events.last(),
        Some(ComputerStreamInferenceEvent::Done { .. })
    ));

    // 2. Non-vision model receiving image -> immediate `vision_unsupported`
    let tmp_nv = TempDir::new().unwrap();
    let nv_backend = Arc::new(HttpStreamInferBackend::new(HttpStreamInferConfig {
        upstream_url: Some(format!("http://{up_addr}/v1/chat/completions")),
        bearer_token: None,
        default_provider_id: "deepseek".to_owned(),
        default_model_id: "deepseek-chat".to_owned(),
        supports_image_input: false,
    }));
    let nv_state = ComputerAppState::initialize(
        "ctrl-token-123".to_owned(),
        tmp_nv.path().join("ws"),
        tmp_nv.path().join("state"),
        tmp_nv.path().join("box"),
    )
    .unwrap()
    .with_infer_stream_backend(nv_backend);
    let nv_base = spawn_computer(nv_state).await;
    let nv_body = http
        .post(format!("{nv_base}/v1/infer/stream"))
        .bearer_auth("ctrl-token-123")
        .json(&req)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let nv_ev: ComputerStreamInferenceEvent =
        serde_json::from_str(nv_body.lines().next().unwrap()).unwrap();
    assert!(matches!(
        nv_ev,
        ComputerStreamInferenceEvent::Error { ref code, .. } if code == "vision_unsupported"
    ));

    // 3. Enterprise space rejected with `enterprise_stream_unsupported`
    let tmp_ent = TempDir::new().unwrap();
    let ent_state = ComputerAppState::initialize(
        "ctrl-token-123".to_owned(),
        tmp_ent.path().join("ws"),
        tmp_ent.path().join("state"),
        tmp_ent.path().join("box"),
    )
    .unwrap()
    .with_space_type(SpaceType::Enterprise);
    let ent_base = spawn_computer(ent_state).await;
    let ent_resp = http
        .post(format!("{ent_base}/v1/infer/stream"))
        .bearer_auth("ctrl-token-123")
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(ent_resp.status(), StatusCode::FORBIDDEN);
    let ent_body = ent_resp.text().await.unwrap();
    let ent_ev: ComputerStreamInferenceEvent =
        serde_json::from_str(ent_body.lines().next().unwrap()).unwrap();
    assert!(matches!(
        ent_ev,
        ComputerStreamInferenceEvent::Error { ref code, .. } if code == "enterprise_stream_unsupported"
    ));

    // 4. Client drop cancels upstream stream promptly
    let tmp_cancel = TempDir::new().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_state = ComputerAppState::initialize(
        "ctrl-token-123".to_owned(),
        tmp_cancel.path().join("ws"),
        tmp_cancel.path().join("state"),
        tmp_cancel.path().join("box"),
    )
    .unwrap()
    .with_infer_stream_backend(Arc::new(SlowCancellableBackend {
        cancelled: Arc::clone(&cancelled),
    }));
    let cancel_base = spawn_computer(cancel_state).await;
    let resp_stream = http
        .post(format!("{cancel_base}/v1/infer/stream"))
        .bearer_auth("ctrl-token-123")
        .json(&json!({
            "instructions": "test",
            "messages": [{"role": "user", "text": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    let mut bytes_stream = resp_stream.bytes_stream();
    let first = bytes_stream.next().await.unwrap().unwrap();
    assert!(!first.is_empty());
    drop(bytes_stream);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(cancelled.load(Ordering::SeqCst));
}

#[test]
fn voice_digest_silent_strips_messaging_and_screen_tools_and_send_to_user_speech_filters_room() {
    let tools = vec![
        "SendToUser".to_owned(),
        "host_screen".to_owned(),
        "UpdateMemory".to_owned(),
        "ReadMemory".to_owned(),
        "dispatch_background_task".to_owned(),
    ];
    let silent = apply_voice_digest_isolation(Some(VOICE_DIGEST_SILENT_SOURCE), &tools);
    assert!(silent.is_silent_digest);
    assert!(!silent.is_delivery_owed);
    assert_eq!(silent.allowed_tools, vec!["UpdateMemory", "ReadMemory"]);

    let normal = apply_voice_digest_isolation(Some("voice_turn"), &tools);
    assert!(!normal.is_silent_digest);
    assert!(normal.is_delivery_owed);
    assert_eq!(normal.allowed_tools.len(), tools.len());

    let mut speech = SendToUserSpeech::for_group_room("chan-group-1");
    assert!(speech.matches_target(Some("room"), Some("chan-group-1")));
    assert!(!speech.matches_target(Some("dm"), Some("chan-group-1")));
    assert!(!speech.matches_target(Some("room"), Some("chan-other")));
    let mut emitted = Vec::new();
    speech.push_delta("今天我们先讨论架构方案。", |s| {
        emitted.push(s.to_owned());
        Ok(())
    });
    assert_eq!(emitted, vec!["今天我们先讨论架构方案。"]);
    assert_eq!(speech.spoken_raw(), "今天我们先讨论架构方案。");
}

#[tokio::test]
async fn infer_stream_preserves_multibyte_utf8_across_split_sse_chunks_and_streams_group_voice() {
    use axum::body::Body;
    use tokio::sync::Mutex;

    // 1. P1-6: Split a 3-byte Chinese UTF-8 character (`好` = E5 A5 BD) right across two HTTP chunks!
    let sse_line = "data: {\"choices\":[{\"delta\":{\"content\":\"SAY: 你好世界，中文零乱码。\\nDONE\\n\"}}]}\n\ndata: [DONE]\n\n";
    let raw_bytes = sse_line.as_bytes().to_vec();
    let split_idx = raw_bytes
        .windows(3)
        .position(|w| w == "好".as_bytes())
        .expect("contains 好")
        + 1; // cut inside the 3-byte UTF-8 sequence!
    let part1 = raw_bytes[..split_idx].to_vec();
    let part2 = raw_bytes[split_idx..].to_vec();

    let mock_split_upstream = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let p1 = part1.clone();
            let p2 = part2.clone();
            async move {
                let s = futures_util::stream::iter(vec![
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(p1)),
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(p2)),
                ]);
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(s))
                    .unwrap()
            }
        }),
    );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, mock_split_upstream).await;
    });

    let tmp = TempDir::new().unwrap();
    let backend = Arc::new(HttpStreamInferBackend::new(HttpStreamInferConfig {
        upstream_url: Some(format!("http://{up_addr}/v1/chat/completions")),
        bearer_token: None,
        default_provider_id: "openai".to_owned(),
        default_model_id: "gpt-4o".to_owned(),
        supports_image_input: true,
    }));
    let state = ComputerAppState::initialize(
        "ctrl-utf8-1".to_owned(),
        tmp.path().join("ws"),
        tmp.path().join("st"),
        tmp.path().join("bx"),
    )
    .unwrap()
    .with_infer_stream_backend(backend);
    let base = spawn_computer(state).await;

    let http = reqwest::Client::new();
    let body = http
        .post(format!("{base}/v1/infer/stream"))
        .bearer_auth("ctrl-utf8-1")
        .json(&json!({
            "instructions": "test",
            "messages": [{"role": "user", "text": "hi"}]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("你好世界，中文零乱码。"),
        "Expected intact Chinese UTF-8 across split chunks, got: {body}"
    );
    assert!(
        !body.contains('\u{FFFD}'),
        "Must contain ZERO UTF-8 replacement characters: {body}"
    );

    // 2. P0-5: `POST /v1/turns` with `voiceSpeech: true` streams real chunks via `SendToUserSpeech`
    //    to `/api/internal/voice/group-speech-chunk`!
    let received_chunks: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recv_c = Arc::clone(&received_chunks);
    let mock_server = Router::new().route(
        "/api/internal/voice/group-speech-chunk",
        post(move |axum::Json(v): axum::Json<Value>| {
            let r = Arc::clone(&recv_c);
            async move {
                r.lock().await.push(v);
                axum::Json(json!({ "ok": true }))
            }
        }),
    );
    let srv_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_addr = srv_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(srv_listener, mock_server).await;
    });

    // Create a tiny mock ACP executable outputting two text delta lines
    let tmp_turn = TempDir::new().unwrap();
    let script_path = tmp_turn.path().join("mock-voice-acp.sh");
    std::fs::write(
        &script_path,
        "#!/bin/sh\necho '{\"type\":\"agent_message\",\"payload\":{\"delta\":\"第一句方案已经准备完毕。第二句继续汇报进度。\"}}'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut turn_state = ComputerAppState::initialize(
        "ctrl-turn-1".to_owned(),
        tmp_turn.path().join("ws"),
        tmp_turn.path().join("st"),
        tmp_turn.path().join("bx"),
    )
    .unwrap();
    let mut acp = botseat_computer::runtime::AcpRuntimeAdapter::new(tmp_turn.path().join("acp"));
    acp.register_binary("mock-voice-acp", script_path);
    turn_state.acp_adapter = Arc::new(acp);
    let turn_base = spawn_computer(turn_state).await;

    let turn_resp = http
        .post(format!("{turn_base}/v1/turns"))
        .bearer_auth("ctrl-turn-1")
        .json(&json!({
            "runId": "run-group-voice-1",
            "botId": "00000000-0000-0000-0000-000000000001",
            "runtimeEngine": "acp",
            "adapterId": "mock-voice-acp",
            "prompt": "汇报进度",
            "voiceSpeech": true,
            "voiceSessionId": "00000000-0000-0000-0000-000000000099",
            "voiceTurnId": "turn-voice-1",
            "voiceChannelId": "chan-group-1",
            "voiceCallbackUrl": format!("http://{srv_addr}"),
            "voiceCallbackToken": "ctrl-turn-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn_resp.status(), StatusCode::OK);
    let _ = turn_resp.text().await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let chunks = received_chunks.lock().await;
    assert!(
        !chunks.is_empty(),
        "Expected POST /v1/turns with voiceSpeech=true to push chunks to /api/internal/voice/group-speech-chunk"
    );
    let combined: String = chunks
        .iter()
        .filter_map(|c| c.get("chunk").and_then(Value::as_str))
        .collect();
    assert!(combined.contains("第一句方案已经准备完毕。"));
    assert!(combined.contains("第二句继续汇报进度。"));
}
