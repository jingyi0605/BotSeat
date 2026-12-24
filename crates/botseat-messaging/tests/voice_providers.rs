//! Integration & contract tests for the 5 independent voice STT/TTS providers,
//! `StreamingTtsAudioNormalizer`, `ContinuousMonoResampler`, `WarmTtsPool`, and
//! secret sanitization (`Spec 009`, Task 2.1 / `FP-068`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::ws::{Message as AxumWsMsg, WebSocketUpgrade};
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::voice::VoiceProviderKind;
use botseat_messaging::voice::{
    ContinuousMonoResampler, ResolvedVoiceStageConfig, StreamingTtsAudioNormalizer, SttEvent,
    TtsInputFormat, VoiceProviderRegistry, WarmTtsPool, decode_volcengine_frame, encode_pcm16_wav,
    encode_volcengine_frame,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct MockUpstreamState {
    volc_tts_calls: AtomicUsize,
    compat_tts_voice_attempts: tokio::sync::Mutex<Vec<String>>,
}

async fn start_mock_voice_upstream() -> (String, Arc<MockUpstreamState>) {
    let state = Arc::new(MockUpstreamState::default());
    let app = Router::new()
        // 1. Volcengine ASR & TTS WebSocket endpoints
        .route("/api/v3/sauc/bigmodel_async", get(mock_volc_asr_ws))
        .route("/api/v3/tts/unidirectional/stream", get(mock_volc_tts_ws))
        // 2. Deepgram STT & TTS WebSocket endpoints
        .route("/v1/listen", get(mock_deepgram_stt_ws))
        .route("/v1/speak", get(mock_deepgram_tts_ws))
        // 3. Gemini Live STT WS & Interactions SSE TTS
        .route(
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            get(mock_gemini_live_stt_ws),
        )
        .route("/v1beta/interactions", post(mock_gemini_sse_tts))
        // 4. OpenAI-compatible & Managed (`voice-local`) HTTP endpoints
        .route("/v1/audio/transcriptions", post(mock_compat_stt))
        .route("/v1/audio/speech", post(mock_compat_tts))
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state)
}

async fn mock_volc_asr_ws(ws: WebSocketUpgrade, headers: HeaderMap) -> Response {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if key != "volc-secret-key-9999" {
        return (StatusCode::UNAUTHORIZED, "bad key").into_response();
    }
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(AxumWsMsg::Binary(bytes))) = socket.next().await {
            if let Some(frame) = decode_volcengine_frame(&bytes) {
                if frame.msg_type == 2 && (frame.flags & 0x2) != 0 {
                    let resp = serde_json::to_vec(&json!({
                        "result": { "text": "火山语音识别成功" },
                        "is_final": true
                    }))
                    .unwrap();
                    let out = encode_volcengine_frame(9, 0x2, 1, 0, &resp);
                    let _ = socket.send(AxumWsMsg::Binary(out.into())).await;
                    break;
                } else if frame.msg_type == 2 {
                    let partial = serde_json::to_vec(&json!({
                        "result": { "text": "火山" },
                        "is_final": false
                    }))
                    .unwrap();
                    let out = encode_volcengine_frame(9, 0, 1, 0, &partial);
                    let _ = socket.send(AxumWsMsg::Binary(out.into())).await;
                }
            }
        }
    })
}

async fn mock_volc_tts_ws(
    State(state): State<Arc<MockUpstreamState>>,
    ws: WebSocketUpgrade,
    headers: HeaderMap,
) -> Response {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if key != "volc-secret-key-9999" {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    state.volc_tts_calls.fetch_add(1, Ordering::SeqCst);
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(AxumWsMsg::Binary(bytes))) = socket.next().await {
            if let Some(frame) = decode_volcengine_frame(&bytes) {
                if (frame.flags & 0x2) != 0 {
                    // Send event 152 (end)
                    let mut end_frame = vec![0x11, (11 << 4) | 0x04, 0x00, 0x00];
                    end_frame.extend_from_slice(&152u32.to_be_bytes());
                    end_frame.extend_from_slice(&0u32.to_be_bytes());
                    let _ = socket.send(AxumWsMsg::Binary(end_frame.into())).await;
                    break;
                } else {
                    // Send event 352 audio payload (960 bytes = 20ms @ 24kHz)
                    let pcm = vec![0x12u8; 960];
                    let mut audio_frame = vec![0x11, (11 << 4) | 0x04, 0x00, 0x00];
                    audio_frame.extend_from_slice(&352u32.to_be_bytes());
                    audio_frame.extend_from_slice(&(pcm.len() as u32).to_be_bytes());
                    audio_frame.extend_from_slice(&pcm);
                    let _ = socket.send(AxumWsMsg::Binary(audio_frame.into())).await;
                }
            }
        }
    })
}

async fn mock_deepgram_stt_ws(ws: WebSocketUpgrade, headers: HeaderMap) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if auth != "Token dg-secret-key-8888" {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(msg)) = socket.next().await {
            match msg {
                AxumWsMsg::Binary(_) => {
                    let partial = json!({
                        "type": "Results",
                        "is_final": false,
                        "channel": { "alternatives": [{ "transcript": "hello" }] }
                    });
                    let _ = socket
                        .send(AxumWsMsg::Text(partial.to_string().into()))
                        .await;
                }
                AxumWsMsg::Text(t) if t.contains("CloseStream") => {
                    let fin = json!({
                        "type": "Results",
                        "is_final": true,
                        "channel": { "alternatives": [{ "transcript": "hello deepgram" }] }
                    });
                    let _ = socket.send(AxumWsMsg::Text(fin.to_string().into())).await;
                    let meta = json!({ "type": "Metadata" });
                    let _ = socket.send(AxumWsMsg::Text(meta.to_string().into())).await;
                    break;
                }
                _ => {}
            }
        }
    })
}

async fn mock_deepgram_tts_ws(ws: WebSocketUpgrade, headers: HeaderMap) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if auth != "Token dg-secret-key-8888" {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(AxumWsMsg::Text(t))) = socket.next().await {
            if t.contains("Speak") {
                let _ = socket
                    .send(AxumWsMsg::Binary(vec![0x33u8; 960].into()))
                    .await;
            } else if t.contains("Flush") {
                let _ = socket
                    .send(AxumWsMsg::Text(r#"{"type":"Flushed"}"#.into()))
                    .await;
                break;
            }
        }
    })
}

async fn mock_gemini_live_stt_ws(ws: WebSocketUpgrade, headers: HeaderMap) -> Response {
    let key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if key != "gem-secret-key-7777" {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(AxumWsMsg::Text(txt))) = socket.next().await {
            if txt.contains("\"setup\"") {
                let _ = socket
                    .send(AxumWsMsg::Text(
                        json!({ "setupComplete": {} }).to_string().into(),
                    ))
                    .await;
            } else if txt.contains("activityEnd") {
                let msg = json!({
                    "serverContent": {
                        "inputTranscription": { "text": "gemini live verbatim" },
                        "turnComplete": true
                    }
                });
                let _ = socket.send(AxumWsMsg::Text(msg.to_string().into())).await;
                break;
            }
        }
    })
}

async fn mock_gemini_sse_tts(headers: HeaderMap) -> Response {
    let key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if key != "gem-secret-key-7777" {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let pcm_b64 = STANDARD.encode(vec![0x44u8; 960]);
    let sse = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({ "event_type": "step.delta", "delta": { "type": "audio", "data": pcm_b64 } })
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        sse,
    )
        .into_response()
}

async fn mock_compat_stt(mut multipart: Multipart) -> Response {
    let mut got_wav = false;
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("file")
            && let Ok(bytes) = field.bytes().await
            && bytes.len() >= 44
            && &bytes[0..4] == b"RIFF"
            && &bytes[8..12] == b"WAVE"
        {
            got_wav = true;
        }
    }
    if !got_wav {
        return (StatusCode::BAD_REQUEST, "missing wav").into_response();
    }
    Json(json!({ "text": "兼容接口转写结果" })).into_response()
}

async fn mock_compat_tts(
    State(state): State<Arc<MockUpstreamState>>,
    Json(body): Json<Value>,
) -> Response {
    let voice = body
        .get("voice")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    state
        .compat_tts_voice_attempts
        .lock()
        .await
        .push(voice.clone());

    if voice == "bad-custom-voice" {
        return (StatusCode::BAD_REQUEST, "invalid voice").into_response();
    }
    if voice == "mp3-trap" {
        let mut fake_mp3 = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
        fake_mp3.extend_from_slice(&[0u8; 32]);
        return (StatusCode::OK, fake_mp3).into_response();
    }

    let fmt = body
        .get("response_format")
        .and_then(Value::as_str)
        .unwrap_or("pcm");
    if fmt == "wav" {
        // Emit 16kHz stereo WAV so normalizer must downmix + resample to 24kHz mono
        let mut stereo_16k = Vec::new();
        for i in 0..160i16 {
            let s = i.wrapping_mul(100);
            stereo_16k.extend_from_slice(&s.to_le_bytes());
            stereo_16k.extend_from_slice(&s.to_le_bytes());
        }
        let wav = encode_pcm16_wav(&stereo_16k, 16_000, 2);
        return (StatusCode::OK, [(header::CONTENT_TYPE, "audio/wav")], wav).into_response();
    }

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "audio/pcm")],
        vec![0x55u8; 960],
    )
        .into_response()
}

#[tokio::test]
async fn all_five_voice_providers_and_warm_pool_work_end_to_end() {
    let (base, state) = start_mock_voice_upstream().await;

    // 1. Volcengine STT + TTS + WarmTtsPool + auth failure sanitization
    let volc_stt = VoiceProviderRegistry::build_stt(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Volcengine,
        base_url: base.clone(),
        api_key: Some("volc-secret-key-9999".to_owned()),
        resource_id: None,
        model: "bigmodel".to_owned(),
        voice: None,
        language: Some("zh-CN".to_owned()),
        format: None,
    })
    .unwrap();
    let (sess, mut rx) = volc_stt
        .open_session(Some("zh-CN"), CancellationToken::new())
        .await
        .unwrap();
    sess.send_pcm16_16k(&vec![0u8; 640]).await.unwrap();
    sess.finish().await.unwrap();
    let mut saw_partial = false;
    let mut final_text = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            SttEvent::Partial(_) => saw_partial = true,
            SttEvent::Final(t) => {
                final_text = t;
                break;
            }
            SttEvent::Error(e) => panic!("unexpected error: {e}"),
        }
    }
    assert!(saw_partial);
    assert_eq!(final_text, "火山语音识别成功");

    // Bad Volcengine API key must fail with 401 and NEVER echo the secret
    let bad_volc = VoiceProviderRegistry::build_stt(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Volcengine,
        base_url: base.clone(),
        api_key: Some("super-secret-leak-check-12345".to_owned()),
        resource_id: None,
        model: "bigmodel".to_owned(),
        voice: None,
        language: None,
        format: None,
    })
    .unwrap();
    let err = bad_volc
        .open_session(None, CancellationToken::new())
        .await
        .err()
        .expect("bad key must fail");
    assert_eq!(err.http_status, Some(401));
    assert!(!err.message.contains("super-secret-leak-check-12345"));

    let volc_tts = VoiceProviderRegistry::build_tts(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Volcengine,
        base_url: base.clone(),
        api_key: Some("volc-secret-key-9999".to_owned()),
        resource_id: None,
        model: "seed-tts".to_owned(),
        voice: Some("zh_female_vv_uranus_bigtts".to_owned()),
        language: None,
        format: Some("pcm".to_owned()),
    })
    .unwrap();
    let pool = WarmTtsPool::new(volc_tts);
    pool.warm(None, CancellationToken::new()).await;
    assert_eq!(state.volc_tts_calls.load(Ordering::SeqCst), 1);
    let (tts_sess, mut tts_rx) = pool.acquire(None, CancellationToken::new()).await.unwrap();
    // Reused warm connection -> still 1 connect call
    assert_eq!(state.volc_tts_calls.load(Ordering::SeqCst), 1);
    tts_sess.send_text("你好").await.unwrap();
    tts_sess.finish().await.unwrap();
    let pcm = tts_rx.recv().await.unwrap().unwrap();
    assert_eq!(pcm.len(), 960);
    pool.close_all().await;

    // 2. Deepgram STT + TTS
    let dg_stt = VoiceProviderRegistry::build_stt(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Deepgram,
        base_url: base.clone(),
        api_key: Some("dg-secret-key-8888".to_owned()),
        resource_id: None,
        model: "nova-3".to_owned(),
        voice: None,
        language: Some("en".to_owned()),
        format: None,
    })
    .unwrap();
    let (dg_sess, mut dg_rx) = dg_stt
        .open_session(Some("en"), CancellationToken::new())
        .await
        .unwrap();
    dg_sess.send_pcm16_16k(&vec![0u8; 640]).await.unwrap();
    dg_sess.finish().await.unwrap();
    let mut dg_final = String::new();
    while let Some(ev) = dg_rx.recv().await {
        if let SttEvent::Final(t) = ev {
            dg_final = t;
            break;
        }
    }
    assert_eq!(dg_final, "hello deepgram");

    let dg_tts = VoiceProviderRegistry::build_tts(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Deepgram,
        base_url: base.clone(),
        api_key: Some("dg-secret-key-8888".to_owned()),
        resource_id: None,
        model: String::new(),
        voice: Some("aura-2-thalia-en".to_owned()),
        language: None,
        format: None,
    })
    .unwrap();
    let (dg_t, mut dg_trx) = dg_tts
        .open_session(None, CancellationToken::new())
        .await
        .unwrap();
    dg_t.send_text("hi").await.unwrap();
    dg_t.finish().await.unwrap();
    assert_eq!(dg_trx.recv().await.unwrap().unwrap().len(), 960);

    // 3. Gemini Live STT + Interactions SSE TTS
    let gem_stt = VoiceProviderRegistry::build_stt(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Gemini,
        base_url: base.clone(),
        api_key: Some("gem-secret-key-7777".to_owned()),
        resource_id: None,
        model: "gemini-transcribe-live-1".to_owned(),
        voice: None,
        language: None,
        format: None,
    })
    .unwrap();
    let (g_s, mut g_rx) = gem_stt
        .open_session(None, CancellationToken::new())
        .await
        .unwrap();
    g_s.send_pcm16_16k(&vec![0u8; 640]).await.unwrap();
    g_s.finish().await.unwrap();
    let mut g_final = String::new();
    while let Some(ev) = g_rx.recv().await {
        if let SttEvent::Final(t) = ev {
            g_final = t;
            break;
        }
    }
    assert_eq!(g_final, "gemini live verbatim");

    let gem_tts = VoiceProviderRegistry::build_tts(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Gemini,
        base_url: base.clone(),
        api_key: Some("gem-secret-key-7777".to_owned()),
        resource_id: None,
        model: "gemini-3.8-flash-tts".to_owned(),
        voice: Some("Kore".to_owned()),
        language: None,
        format: None,
    })
    .unwrap();
    let (gt_s, mut gt_rx) = gem_tts
        .open_session(None, CancellationToken::new())
        .await
        .unwrap();
    gt_s.send_text("hello gemini").await.unwrap();
    gt_s.finish().await.unwrap();
    assert_eq!(gt_rx.recv().await.unwrap().unwrap().len(), 960);

    // 4 & 5. Compatible + Managed HTTP STT/TTS (WAV downmix+resample, 400 voice fallback, MP3 reject)
    let compat_base = format!("{base}/v1");
    let compat_stt = VoiceProviderRegistry::build_stt(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Compatible,
        base_url: compat_base.clone(),
        api_key: None,
        resource_id: None,
        model: "whisper-1".to_owned(),
        voice: None,
        language: Some("zh".to_owned()),
        format: None,
    })
    .unwrap();
    let (cs, mut crx) = compat_stt
        .open_session(None, CancellationToken::new())
        .await
        .unwrap();
    cs.send_pcm16_16k(&vec![0u8; 640]).await.unwrap();
    cs.finish().await.unwrap();
    assert_eq!(
        crx.recv().await,
        Some(SttEvent::Final("兼容接口转写结果".to_owned()))
    );

    let compat_tts = VoiceProviderRegistry::build_tts(&ResolvedVoiceStageConfig {
        kind: VoiceProviderKind::Managed,
        base_url: compat_base.clone(),
        api_key: Some("internal-voice-local-token-xyz".to_owned()),
        resource_id: None,
        model: "kokoro-multi-lang-v1_1".to_owned(),
        voice: Some("zf_001".to_owned()),
        language: None,
        format: Some("wav".to_owned()),
    })
    .unwrap();
    // Test 400 invalid custom voice -> silent fallback retry to default voice `zf_001`
    let (ct, mut ctrx) = compat_tts
        .open_session(Some("bad-custom-voice"), CancellationToken::new())
        .await
        .unwrap();
    ct.send_text("你好世界。").await.unwrap();
    ct.finish().await.unwrap();
    let mut total_pcm = 0usize;
    while let Ok(item) = ctrx.try_recv() {
        total_pcm += item.unwrap().len();
    }
    // 160 samples @ 16kHz resampled to 24kHz => ~240 samples => ~480 bytes
    assert!((460..=500).contains(&total_pcm));
    let attempts = state.compat_tts_voice_attempts.lock().await.clone();
    assert_eq!(attempts, vec!["bad-custom-voice", "zf_001"]);

    // Test MP3 compressed header rejection (MUST NOT fallback retry!)
    let (ct_bad, mut ctrx_bad) = compat_tts
        .open_session(Some("mp3-trap"), CancellationToken::new())
        .await
        .unwrap();
    ct_bad.send_text("测试").await.unwrap();
    let mp3_err = ct_bad.finish().await.unwrap_err();
    assert_eq!(mp3_err.code, "voice_format_unsupported");
    assert!(matches!(ctrx_bad.try_recv(), Ok(Err(_))));
}

#[test]
fn streaming_wav_normalizer_handles_arbitrary_chunks_ext_chunks_streaming_size_and_errors() {
    // Build a WAV with a LIST/INFO extension chunk, indeterminate 0xFFFFFFFF data size,
    // 16kHz stereo PCM, and feed it 3 bytes at a time!
    let mut pcm_stereo = Vec::new();
    for i in 0..80i16 {
        let l = i.wrapping_mul(200);
        let r = i.wrapping_mul(100);
        pcm_stereo.extend_from_slice(&l.to_le_bytes());
        pcm_stereo.extend_from_slice(&r.to_le_bytes());
    }

    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    // Extension chunk `JUNK` with odd size 5 (+1 pad byte)
    wav.extend_from_slice(b"JUNK");
    wav.extend_from_slice(&5u32.to_le_bytes());
    wav.extend_from_slice(b"12345\x00");
    // `fmt ` chunk (16kHz, 2ch, 16-bit PCM)
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&(16_000u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    // `data` chunk with indeterminate size 0xFFFFFFFF
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    wav.extend_from_slice(&pcm_stereo);

    let mut norm = StreamingTtsAudioNormalizer::new(TtsInputFormat::Wav);
    let mut out = Vec::new();
    for piece in wav.chunks(3) {
        out.extend_from_slice(&norm.push(piece).expect("push 3B chunk"));
    }
    out.extend_from_slice(&norm.finish().expect("finish wav"));
    assert!((220..=260).contains(&out.len()));

    // Truncated trailing odd byte in PCM must error cleanly
    let mut trunc = StreamingTtsAudioNormalizer::new(TtsInputFormat::Pcm24k);
    let _ = trunc.push(&[0u8; 15]).unwrap();
    assert_eq!(trunc.finish().unwrap_err().code, "voice_format_unsupported");

    // Compressed magic rejection (Ogg / FLAC / MP4)
    for bad in [
        &b"OggS000000000000"[..],
        b"fLaC000000000000",
        b"\x00\x00\x00\x18ftypisom0000",
    ] {
        let mut n = StreamingTtsAudioNormalizer::new(TtsInputFormat::Pcm24k);
        assert_eq!(n.push(bad).unwrap_err().code, "voice_format_unsupported");
    }

    // ContinuousMonoResampler maintains continuity across chunk splits
    let mut r_whole = ContinuousMonoResampler::new(16_000, 24_000);
    let mut r_split = ContinuousMonoResampler::new(16_000, 24_000);
    let signal: Vec<i16> = (0..320).map(|i| (i * 50) as i16).collect();
    let mut whole = r_whole.push(&signal);
    whole.extend(r_whole.flush());
    let mut split = Vec::new();
    for c in signal.chunks(17) {
        split.extend(r_split.push(c));
    }
    split.extend(r_split.flush());
    assert_eq!(whole, split);
}
