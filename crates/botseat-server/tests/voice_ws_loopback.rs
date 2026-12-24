//! Real Opus + `botseat-voice.v1` WebSocket full-duplex loopback integration tests
//! exercising the **default production `DefaultVoiceTurnCommitHandler`** + real HTTP
//! `POST /api/internal/voice/reply-ready` auto-TTS delivery (`P0-3`), `bot_dm` cross-channel /
//! cross-owner authorization (`P1-1`), and WS disconnect / expiry quota reclamation (`P1-3`)
//! (`Spec 009`, Task 1.3 & 1.4 / `FP-067`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use botseat_core::AuthMode;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{
    AudioStopReason, VOICE_SUBPROTOCOL, VoiceClientEnvelope, VoiceClientPayload, VoiceFeature,
    VoiceFrame, VoiceFrameKind, VoiceInputMode, VoiceProviderKind, VoiceServerEnvelope,
    VoiceServerPayload,
};
use botseat_db::{PgPoolFactory, VoiceRepo, run_migrations};
use botseat_messaging::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsAudioSender,
    TtsCapabilities, VoiceStageError, VoiceSttFactory, VoiceTtsFactory,
};
use botseat_server::voice::VoiceRuntimeOverrides;
use botseat_server::voice::opus::{OpusMonoDecoder, OpusMonoEncoder};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::Row;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct LoopbackSttFactory;
struct LoopbackSttSession {
    tx: mpsc::UnboundedSender<SttEvent>,
}

#[async_trait]
impl StreamingSttSession for LoopbackSttSession {
    async fn send_pcm16_16k(&self, _pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        Ok(())
    }
    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.tx.send(SttEvent::Final("你好机器人".to_owned()));
        Ok(())
    }
    async fn abort(&self) {}
}

#[async_trait]
impl VoiceSttFactory for LoopbackSttFactory {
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
        let (tx, rx) = mpsc::unbounded_channel();
        Ok((Arc::new(LoopbackSttSession { tx }), rx))
    }
}

struct LoopbackTtsFactory;
struct LoopbackTtsSession {
    tx: tokio::sync::Mutex<Option<TtsAudioSender>>,
}

#[async_trait]
impl StreamingTtsSession for LoopbackTtsSession {
    async fn send_text(&self, _text: &str) -> Result<(), VoiceStageError> {
        // Emit 3 frames (60ms) of 24kHz mono PCM16
        let mut pcm = Vec::with_capacity(480 * 3 * 2);
        for i in 0..(480 * 3) {
            let s = ((i % 48) as i16) * 200;
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        if let Some(tx) = self.tx.lock().await.as_ref() {
            let _ = tx.send(Ok(pcm));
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
impl VoiceTtsFactory for LoopbackTtsFactory {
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
        "zh_female_vv_uranus_bigtts"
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
            Arc::new(LoopbackTtsSession {
                tx: tokio::sync::Mutex::new(Some(tx)),
            }),
            rx,
        ))
    }
}

async fn setup_server() -> (String, AppState, Uuid, Uuid, Uuid, Uuid, String, TempDir) {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url)
        .await
        .expect("connect ephemeral PG17");
    run_migrations(&pool).await.expect("run migrations");

    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let ctrl_tok = "voice-internal-ctrl-tok-001".to_owned();
    cfg.control_token = Some(ctrl_tok.clone());

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    // NOTE (P0-3): NO `classic_turn_handler` override! Uses real `DefaultVoiceTurnCommitHandler`.
    state
        .voice
        .set_overrides(VoiceRuntimeOverrides {
            stt_factory: Some(Arc::new(LoopbackSttFactory)),
            tts_factory: Some(Arc::new(LoopbackTtsFactory)),
            ..VoiceRuntimeOverrides::default()
        })
        .await;

    // Seed active bot & bot_dm channel owned by local-owner + another channel for P1-1 negative tests
    sqlx::query("INSERT INTO users (id, username) VALUES ('local-owner', 'owner'), ('other-user', 'other-dm-user') ON CONFLICT DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    let other_bot_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'local-owner', '语音测试助手', '你是一个语音助手', 'active', 'completed', 'personal', 'active', 1, 'default_shared'), ($2, 'other-user', '他人助手', 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
    )
    .bind(bot_id)
    .bind(other_bot_id)
    .execute(&pool)
    .await
    .unwrap();

    let chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'DM', $2, now(), now())",
    )
    .bind(chan_id)
    .bind(json!({ "ownerUserId": "local-owner", "botId": bot_id }))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
    )
    .bind(chan_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    // Unrelated DM channel (owned by local-owner, but `bot_id` is NOT a member!)
    let unrelated_chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'OtherDM', $2, now(), now())",
    )
    .bind(unrelated_chan_id)
    .bind(json!({ "ownerUserId": "local-owner" }))
    .execute(&pool)
    .await
    .unwrap();

    // Channel belonging to `other-user`
    let foreign_chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'ForeignDM', $2, now(), now())",
    )
    .bind(foreign_chan_id)
    .bind(json!({ "ownerUserId": "other-user", "botId": other_bot_id }))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
    )
    .bind(foreign_chan_id)
    .bind(other_bot_id)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("DELETE FROM voice_sessions")
        .execute(&pool)
        .await
        .unwrap();

    state
        .voice
        .put_settings(&json!({
            "enabled": true,
            "realtimeMode": "classic",
            "routing": null,
            "providers": {
                "volcengine": { "apiKey": "volc-test-key-1234" }
            }
        }))
        .await
        .unwrap();

    let app = build_app(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    (
        format!("http://{addr}"),
        state,
        bot_id,
        chan_id,
        unrelated_chan_id,
        foreign_chan_id,
        ctrl_tok,
        tmp,
    )
}

#[tokio::test]
async fn full_duplex_opus_ws_ticket_replay_origin_fast_path_reconnect_and_concurrency() {
    let (base, state, bot_id, chan_id, unrelated_chan_id, foreign_chan_id, ctrl_tok, _tmp) =
        setup_server().await;
    let http = reqwest::Client::new();

    // 0. P1-1 negative authz tests:
    //    (a) bot_id not a member of target bot_dm channel -> 403 `channel_bot_mismatch`
    let mismatch_resp = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": unrelated_chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-test-authz-001",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(mismatch_resp.status(), StatusCode::FORBIDDEN);
    let mismatch_json: Value = mismatch_resp.json().await.unwrap();
    assert_eq!(mismatch_json["error"]["code"], "channel_bot_mismatch");

    //    (b) channel owned by another user -> 403 `forbidden`
    let foreign_resp = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": foreign_chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-test-authz-002",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_resp.status(), StatusCode::FORBIDDEN);

    // 1. Create voice session (201 + Cache-Control: no-store)
    let create_resp = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .header("origin", "http://127.0.0.1:8787")
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-test-instance-001",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    assert_eq!(
        create_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let ticket_view: Value = create_resp.json().await.unwrap();
    let sid = ticket_view["id"].as_str().unwrap().to_owned();
    let sid_uuid = Uuid::parse_str(&sid).unwrap();
    let protocols = ticket_view["protocols"].as_array().unwrap();
    let subproto_header = format!(
        "{}, {}",
        protocols[0].as_str().unwrap(),
        protocols[1].as_str().unwrap()
    );
    let ws_url = format!(
        "{}{}",
        base.replace("http://", "ws://"),
        ticket_view["path"].as_str().unwrap()
    );

    // 2. Wrong Origin MUST be rejected with 403 (and ticket consumed atomically!)
    let mut bad_origin_req = ws_url.clone().into_client_request().unwrap();
    bad_origin_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&subproto_header).unwrap(),
    );
    bad_origin_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("https://evil.example"));
    let bad_err = connect_async(bad_origin_req).await.unwrap_err();
    assert!(bad_err.to_string().contains("403"));

    // 3. Replaying the consumed ticket with right Origin MUST also fail 403
    let mut replay_req = ws_url.clone().into_client_request().unwrap();
    replay_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&subproto_header).unwrap(),
    );
    replay_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("http://127.0.0.1:8787"));
    assert!(connect_async(replay_req).await.is_err());

    // 4. Issue reconnect ticket & connect cleanly
    let re_resp = http
        .post(format!("{base}/api/v0/voice/sessions/{sid}/tickets"))
        .header("origin", "http://127.0.0.1:8787")
        .send()
        .await
        .unwrap();
    assert_eq!(re_resp.status(), StatusCode::OK);
    let re_view: Value = re_resp.json().await.unwrap();
    let re_proto = format!(
        "{}, {}",
        re_view["protocols"][0].as_str().unwrap(),
        re_view["protocols"][1].as_str().unwrap()
    );

    let mut ws_req = ws_url.clone().into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&re_proto).unwrap(),
    );
    ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("http://127.0.0.1:8787"));
    let (mut ws, resp) = connect_async(ws_req).await.expect("WS upgrade succeeds");
    assert_eq!(
        resp.headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok()),
        Some(VOICE_SUBPROTOCOL)
    );

    // Send `hello` with PTT mode + feature negotiation
    let hello = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 1,
        payload: VoiceClientPayload::Hello {
            echo_cancellation: true,
            features: Some(vec![VoiceFeature::PauseOutput, VoiceFeature::PushToTalk]),
            input_mode: Some(VoiceInputMode::Hold),
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();

    // Expect `session.state(active)` and `ready`
    let mut saw_ready = false;
    for _ in 0..4 {
        if let Some(Ok(WsMsg::Text(txt))) = ws.next().await {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::Ready {
                features,
                input_mode,
                ..
            } = env.payload
            {
                assert_eq!(input_mode, Some(VoiceInputMode::Hold));
                assert_eq!(
                    features,
                    Some(vec![VoiceFeature::PauseOutput, VoiceFeature::PushToTalk])
                );
                saw_ready = true;
                break;
            }
        }
    }
    assert!(saw_ready);

    // Fast-path `ping` -> `pong`
    let ping = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 2,
        payload: VoiceClientPayload::Ping,
    };
    ws.send(WsMsg::Text(serde_json::to_string(&ping).unwrap().into()))
        .await
        .unwrap();
    let pong_msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    if let WsMsg::Text(txt) = pong_msg {
        let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
        assert_eq!(env.payload, VoiceServerPayload::Pong);
    } else {
        panic!("expected pong text frame");
    }

    // PTT start -> send real 48kHz Opus 18B binary frame -> PTT end
    // Production path (`P0-3`): `DefaultVoiceTurnCommitHandler` persists `channel_messages` + `voice_turns`
    // + enqueues `bot_wake` job in PG17!
    let ptt_start = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 3,
        payload: VoiceClientPayload::PttStart {
            press_id: "p1".to_owned(),
        },
    };
    ws.send(WsMsg::Text(
        serde_json::to_string(&ptt_start).unwrap().into(),
    ))
    .await
    .unwrap();

    let mut enc48 = OpusMonoEncoder::new_48k_input().unwrap();
    let opus_pkt = enc48.encode_frame(&vec![1500i16; 960]).unwrap();
    let frame = VoiceFrame {
        kind: VoiceFrameKind::Input,
        generation: 0,
        sequence: 1,
        timestamp_ms: 20,
        payload: opus_pkt,
    };
    ws.send(WsMsg::Binary(frame.encode().unwrap().into()))
        .await
        .unwrap();

    let ptt_end = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 4,
        payload: VoiceClientPayload::PttEnd {
            press_id: "p1".to_owned(),
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&ptt_end).unwrap().into()))
        .await
        .unwrap();

    // Wait for `transcript.final` & extract committed `turn_id`
    let mut committed_turn_id = String::new();
    for _ in 0..8 {
        if let Ok(Some(Ok(WsMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::TranscriptFinal { turn_id, text, .. } = env.payload {
                assert_eq!(text, "你好机器人");
                committed_turn_id = turn_id;
                break;
            }
        }
    }
    assert!(!committed_turn_id.is_empty());

    // Wait briefly for `DefaultVoiceTurnCommitHandler` to enqueue real `bot_wake` job in PG17
    tokio::time::sleep(Duration::from_millis(80)).await;
    let job_row = sqlx::query(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("voice-turn:{sid}:{committed_turn_id}"))
    .fetch_one(&state.pool)
    .await
    .expect("DefaultVoiceTurnCommitHandler must enqueue real bot_wake job in PG17");
    let job_payload: Value = job_row.try_get("payload").unwrap();
    assert_eq!(job_payload["voiceSessionId"], sid);
    assert_eq!(job_payload["voiceTurnId"], committed_turn_id);
    assert_eq!(job_payload["voiceSpeech"], true);
    assert_eq!(job_payload["voiceNarration"], true);

    // Now invoke the real production internal callback `POST /api/internal/voice/reply-ready`
    // (as Worker does when the assistant finishes replying) -> triggers `speak_reply` TTS audio +
    // `reply.message` + `audio.started` + `turn.completed`!
    let assistant_msg_id = new_uuid_v7().to_string();
    let reply_cb = http
        .post(format!("{base}/api/internal/voice/reply-ready"))
        .bearer_auth(&ctrl_tok)
        .json(&json!({
            "sessionId": sid_uuid,
            "channelId": chan_id,
            "botId": bot_id,
            "turnId": committed_turn_id,
            "messageId": assistant_msg_id,
            "text": "你好，我是生产链路自动朗读回复。"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reply_cb.status(), StatusCode::OK);
    let reply_cb_json: Value = reply_cb.json().await.unwrap();
    assert_eq!(reply_cb_json["spoken"], true);

    let mut dec24 = OpusMonoDecoder::new_24k_output().unwrap();
    let mut got_opening = false;
    let mut got_reply = false;
    let mut got_audio_started = false;
    let mut got_turn_completed_with_reply = false;
    let mut got_audio_frames = 0usize;
    let mut last_gen = 1u32;
    let mut last_seq = 0u32;
    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            msg = ws.next() => {
                match msg {
                    Some(Ok(WsMsg::Text(txt))) => {
                        let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                        match env.payload {
                            VoiceServerPayload::ReplyMessage { message_id, text, generation, .. } => {
                                if message_id == format!("opening:{committed_turn_id}") {
                                    assert!(!text.is_empty());
                                    got_opening = true;
                                } else if message_id == assistant_msg_id {
                                    assert_eq!(text, "你好，我是生产链路自动朗读回复。");
                                    last_gen = generation;
                                    got_reply = true;
                                }
                            }
                            VoiceServerPayload::AudioStarted { .. } => {
                                got_audio_started = true;
                            }
                            VoiceServerPayload::TurnCompleted { assistant_message_ids, .. } => {
                                if assistant_message_ids.contains(&assistant_msg_id) {
                                    got_turn_completed_with_reply = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMsg::Binary(bytes))) => {
                        let out_frame = VoiceFrame::decode(&bytes).expect("valid 18B output frame");
                        assert_eq!(out_frame.kind, VoiceFrameKind::Output);
                        let pcm24 = dec24.decode_frame(&out_frame.payload).expect("valid 24kHz opus decode");
                        assert_eq!(pcm24.len(), 480);
                        last_seq = out_frame.sequence;
                        got_audio_frames += 1;
                    }
                    _ => break,
                }
                if got_opening && got_reply && got_audio_started && got_turn_completed_with_reply && got_audio_frames >= 3 {
                    break;
                }
            }
        }
    }
    assert!(
        got_opening,
        "client must receive immediate opening:<turnId> reply.message"
    );
    assert!(got_reply, "client must receive reply.message");
    assert!(got_audio_started, "client must receive audio.started");
    assert!(
        got_turn_completed_with_reply,
        "client must receive turn.completed with assistantMessageIds"
    );
    assert!(
        got_audio_frames >= 3,
        "client must receive real 24kHz Opus audio frames"
    );

    // Verify `voice_turns` persisted both user & assistant transcripts in PG17!
    let turns = VoiceRepo::new(state.pool.clone())
        .list_turns(sid_uuid)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].transcript_user.as_deref(), Some("你好机器人"));
    assert_eq!(
        turns[0].transcript_assistant.as_deref(),
        Some("你好，我是生产链路自动朗读回复。")
    );

    // Send playback.ack + explicit `stop` -> expect `audio.stopped(reason="stop")`
    let ack = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 5,
        payload: VoiceClientPayload::PlaybackAck {
            generation: last_gen,
            frame_sequence: last_seq,
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&ack).unwrap().into()))
        .await
        .unwrap();
    let stop = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 6,
        payload: VoiceClientPayload::Stop,
    };
    ws.send(WsMsg::Text(serde_json::to_string(&stop).unwrap().into()))
        .await
        .unwrap();
    let mut saw_stop = false;
    for _ in 0..5 {
        if let Ok(Some(Ok(WsMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(1), ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if matches!(
                env.payload,
                VoiceServerPayload::AudioStopped {
                    reason: AudioStopReason::Stop,
                    ..
                }
            ) {
                saw_stop = true;
                break;
            }
        }
    }
    assert!(saw_stop);

    // 5. Non-monotonic sequence MUST close WS with code `1008`
    let bad_seq = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
        sequence: 6, // duplicate, not strictly increasing!
        payload: VoiceClientPayload::Ping,
    };
    ws.send(WsMsg::Text(serde_json::to_string(&bad_seq).unwrap().into()))
        .await
        .unwrap();
    let mut closed_1008 = false;
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(1), ws.next()).await {
        if let WsMsg::Close(Some(cf)) = msg {
            assert_eq!(u16::from(cf.code), 1008);
            closed_1008 = true;
            break;
        }
    }
    assert!(closed_1008);

    // 6. Enforce concurrency cap (max 3 active sessions; 4th returns 429 `voice_concurrency_limit`)
    let mut extra_sids = Vec::new();
    for i in 2..=3 {
        let r = http
            .post(format!("{base}/api/v0/voice/sessions"))
            .json(&json!({
                "botId": bot_id,
                "channelId": chan_id,
                "clientPlatform": "macos",
                "clientInstanceId": format!("mac-test-instance-00{i}"),
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
        let v: Value = r.json().await.unwrap();
        extra_sids.push(v["id"].as_str().unwrap().to_owned());
    }
    let fourth = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-test-instance-004",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(fourth.status(), StatusCode::TOO_MANY_REQUESTS);
    let err_body: Value = fourth.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], "voice_concurrency_limit");

    // 7. P1-3: Expiry sweeper reclaims expired sessions & frees concurrency quota!
    sqlx::query(
        "UPDATE voice_sessions SET provider_metadata = provider_metadata || jsonb_build_object('expiresAt', '2020-01-01T00:00:00Z') WHERE id = $1",
    )
    .bind(Uuid::parse_str(&extra_sids[0]).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();
    let swept = state.voice.sweep_expired_sessions_once().await;
    assert!(swept >= 1, "expiry sweeper must reclaim expired DB session");

    // Now a new session succeeds because concurrency quota was released!
    let reclaimed_ok = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-test-instance-005",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reclaimed_ok.status(), StatusCode::CREATED);

    // 8. DELETE session -> subsequent reconnect ticket returns 409 `voice_session_ended`
    let del = http
        .delete(format!("{base}/api/v0/voice/sessions/{sid}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    let after_del = http
        .post(format!("{base}/api/v0/voice/sessions/{sid}/tickets"))
        .send()
        .await
        .unwrap();
    assert_eq!(after_del.status(), StatusCode::CONFLICT);
    let err_ended: Value = after_del.json().await.unwrap();
    assert_eq!(err_ended["error"]["code"], "voice_session_ended");
}
