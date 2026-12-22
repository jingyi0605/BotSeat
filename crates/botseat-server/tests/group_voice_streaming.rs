//! PG17 + real WebSocket integration tests for group voice creation validation (1..=6 active
//! participants), write-while-speaking (`speak_group_chunk`), `@mention` stripping,
//! `on_group_delivery_settled` (`unspoken_remainder` diffing), `replaces` subtitle swap,
//! `onAudible` playback sync, and barge-in stale drop (`Spec 009`, Task 3.2 & 3.3 / `FP-069`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use botseat_core::AuthMode;
use botseat_core::enums::GroupMode;
use botseat_core::group::WakePolicy;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{
    VoiceClientEnvelope, VoiceClientPayload, VoiceFrame, VoiceProviderKind, VoiceServerEnvelope,
    VoiceServerPayload,
};
use botseat_db::{PgPoolFactory, Spec005GroupRepo, run_migrations};
use botseat_messaging::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsAudioSender,
    TtsCapabilities, VoiceStageError, VoiceSttFactory, VoiceTtsFactory,
};
use botseat_server::voice::VoiceRuntimeOverrides;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;

struct DummySttFactory;
struct DummySttSession;
#[async_trait]
impl StreamingSttSession for DummySttSession {
    async fn send_pcm16_16k(&self, _pcm: &[u8]) -> Result<(), VoiceStageError> {
        Ok(())
    }
    async fn finish(&self) -> Result<(), VoiceStageError> {
        Ok(())
    }
    async fn abort(&self) {}
}
#[async_trait]
impl VoiceSttFactory for DummySttFactory {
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
        _lang: Option<&str>,
        _cancel: CancellationToken,
    ) -> Result<
        (
            Arc<dyn StreamingSttSession>,
            mpsc::UnboundedReceiver<SttEvent>,
        ),
        VoiceStageError,
    > {
        let (_tx, rx) = mpsc::unbounded_channel();
        Ok((Arc::new(DummySttSession), rx))
    }
}

struct RecordingTtsFactory {
    spoken_texts: Arc<Mutex<Vec<String>>>,
}
struct RecordingTtsSession {
    spoken_texts: Arc<Mutex<Vec<String>>>,
    tx: Mutex<Option<TtsAudioSender>>,
}

#[async_trait]
impl StreamingTtsSession for RecordingTtsSession {
    async fn send_text(&self, text: &str) -> Result<(), VoiceStageError> {
        self.spoken_texts.lock().await.push(text.to_owned());
        // Emit 2 frames (40ms @ 24kHz)
        if let Some(tx) = self.tx.lock().await.as_ref() {
            let _ = tx.send(Ok(vec![0x11u8; 480 * 2 * 2]));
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
impl VoiceTtsFactory for RecordingTtsFactory {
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
            Arc::new(RecordingTtsSession {
                spoken_texts: Arc::clone(&self.spoken_texts),
                tx: Mutex::new(Some(tx)),
            }),
            rx,
        ))
    }
}

#[tokio::test]
async fn group_voice_participants_validation_write_while_speaking_remainder_and_barge_in() {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let tmp = TempDir::new().unwrap();

    sqlx::query("INSERT INTO users (id, username) VALUES ('local-owner', 'owner') ON CONFLICT (id) DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();

    let bot_a = new_uuid_v7();
    let bot_b = new_uuid_v7();
    let outsider = new_uuid_v7();
    for (bid, name) in [(bot_a, "小明"), (bot_b, "小红"), (outsider, "外人")] {
        sqlx::query(
            "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'local-owner', $2, 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
        )
        .bind(bid)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }

    let group_repo = Spec005GroupRepo::new(pool.clone());
    let (group_chan, _) = group_repo
        .create_group_channel(
            "local-owner",
            "多Bot语音会议",
            None,
            GroupMode::Relay,
            &[bot_a, bot_b],
            None,
            WakePolicy::AllTurns,
        )
        .await
        .unwrap();

    let spoken_texts = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let ctrl_tok = "group-internal-ctrl-tok-001".to_owned();
    cfg.control_token = Some(ctrl_tok.clone());
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    state
        .voice
        .set_overrides(VoiceRuntimeOverrides {
            stt_factory: Some(Arc::new(DummySttFactory)),
            tts_factory: Some(Arc::new(RecordingTtsFactory {
                spoken_texts: Arc::clone(&spoken_texts),
            })),
            ..VoiceRuntimeOverrides::default()
        })
        .await;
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
            "providers": { "volcengine": { "apiKey": "volc-group-test-key" } }
        }))
        .await
        .unwrap();

    let app = build_app(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    let http = reqwest::Client::new();

    // 1. Invalid participants (non-member outsider, or missing default botId) -> `400 voice_invalid_participants`
    let bad_outsider = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_a,
            "channelId": group_chan.id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-grp-inst-001",
            "participantBotIds": [bot_a, outsider]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_outsider.status(), StatusCode::BAD_REQUEST);
    let bad_json: Value = bad_outsider.json().await.unwrap();
    assert_eq!(bad_json["error"]["code"], "voice_invalid_participants");

    // 1b. P1-1: Group channel owned by another user MUST be rejected with 403 `forbidden`!
    sqlx::query("INSERT INTO users (id, username) VALUES ('other-group-owner', 'other') ON CONFLICT (id) DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let other_bot_1 = new_uuid_v7();
    let other_bot_2 = new_uuid_v7();
    for (bid, name) in [(other_bot_1, "外组甲"), (other_bot_2, "外组乙")] {
        sqlx::query(
            "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'other-group-owner', $2, 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
        )
        .bind(bid)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }
    let (foreign_group, _) = group_repo
        .create_group_channel(
            "other-group-owner",
            "他人语音组",
            None,
            GroupMode::Relay,
            &[other_bot_1, other_bot_2],
            None,
            WakePolicy::AllTurns,
        )
        .await
        .unwrap();
    let bad_owner = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_a,
            "channelId": foreign_group.id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-grp-inst-foreign",
            "participantBotIds": [bot_a]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_owner.status(), StatusCode::FORBIDDEN);

    // 2. Valid group voice session creation
    let ok_resp: Value = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_a,
            "channelId": group_chan.id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-grp-inst-002",
            "participantBotIds": [bot_b, bot_a] // intentionally reversed; server normalizes by channel ordinal
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid_str = ok_resp["id"].as_str().unwrap().to_owned();
    let sid = uuid::Uuid::parse_str(&sid_str).unwrap();
    let proto = format!(
        "{}, {}",
        ok_resp["protocols"][0].as_str().unwrap(),
        ok_resp["protocols"][1].as_str().unwrap()
    );
    let ws_url = format!("ws://{addr}{}", ok_resp["path"].as_str().unwrap());
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&proto).unwrap(),
    );
    let (mut ws, _) = connect_async(ws_req).await.unwrap();

    // Complete `hello` -> `ready`
    let hello = VoiceClientEnvelope {
        version: 1,
        session_id: sid_str.clone(),
        sequence: 1,
        payload: VoiceClientPayload::Hello {
            echo_cancellation: true,
            features: None,
            input_mode: None,
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    for _ in 0..3 {
        if let Ok(Some(Ok(WsMsg::Text(t)))) =
            tokio::time::timeout(Duration::from_secs(1), ws.next()).await
            && t.contains("\"ready\"")
        {
            break;
        }
    }

    // 3. Push streaming chunk 1 via REAL production HTTP `POST /api/internal/voice/group-speech-chunk` (`P0-5`)
    let chunk_resp = http
        .post(format!("{base}/api/internal/voice/group-speech-chunk"))
        .bearer_auth(&ctrl_tok)
        .json(&json!({
            "sessionId": sid,
            "turnId": "t1",
            "runId": "run1",
            "callId": "call1",
            "speakerBotId": bot_a,
            "chunk": "@小红 第一句方案已经确定。"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chunk_resp.status(), StatusCode::OK);

    let mut last_audio_seq = 0u32;
    let mut saw_stream_sub = false;
    let mut saw_audio_started_bot_a = false;
    for _ in 0..8 {
        match tokio::time::timeout(Duration::from_millis(400), ws.next()).await {
            Ok(Some(Ok(WsMsg::Text(txt)))) => {
                let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                match env.payload {
                    VoiceServerPayload::ReplyMessage {
                        message_id,
                        speaker_bot_id,
                        replaces,
                        ..
                    } => {
                        assert_eq!(message_id, "stream:run1:call1");
                        assert_eq!(speaker_bot_id.as_deref(), Some(bot_a.to_string().as_str()));
                        assert!(replaces.is_none());
                        saw_stream_sub = true;
                    }
                    VoiceServerPayload::AudioStarted { speaker_bot_id, .. } => {
                        assert_eq!(speaker_bot_id.as_deref(), Some(bot_a.to_string().as_str()));
                        saw_audio_started_bot_a = true;
                    }
                    _ => {}
                }
            }
            Ok(Some(Ok(WsMsg::Binary(b)))) => {
                let f = VoiceFrame::decode(&b).unwrap();
                last_audio_seq = last_audio_seq.max(f.sequence);
            }
            _ => break,
        }
    }
    assert!(saw_stream_sub);
    assert!(saw_audio_started_bot_a);
    assert!(last_audio_seq >= 2);

    // Spawn settlement task via REAL production HTTP `POST /api/internal/voice/group-delivery-settled` (`P0-5`)
    let http_settle = http.clone();
    let base_settle = base.clone();
    let tok_settle = ctrl_tok.clone();
    let settle_task = tokio::spawn(async move {
        let resp = http_settle
            .post(format!(
                "{base_settle}/api/internal/voice/group-delivery-settled"
            ))
            .bearer_auth(&tok_settle)
            .json(&json!({
                "sessionId": sid,
                "turnId": "t1",
                "runId": "run1",
                "callId": "call1",
                "messageId": "persisted-msg-001",
                "speakerBotId": bot_a,
                "fullText": "@小红 第一句方案已经确定。第二句是补充细节。"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.unwrap();
        body["spokenRemainder"].as_str().map(str::to_owned)
    });

    // Acknowledge prior chunk audio -> unblocks `onAudible` settlement!
    let ack = VoiceClientEnvelope {
        version: 1,
        session_id: sid_str.clone(),
        sequence: 2,
        payload: VoiceClientPayload::PlaybackAck {
            generation: 1,
            frame_sequence: last_audio_seq,
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&ack).unwrap().into()))
        .await
        .unwrap();

    let remainder = settle_task.await.unwrap();
    assert_eq!(remainder.as_deref(), Some("第二句是补充细节。"));

    // Verify `reply.message` arrived with `replaces: "stream:run1:call1"`
    let mut saw_replaced = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(WsMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(500), ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ReplyMessage {
                message_id,
                replaces,
                speaker_bot_id,
                ..
            } = env.payload
                && message_id == "persisted-msg-001"
            {
                assert_eq!(replaces.as_deref(), Some("stream:run1:call1"));
                assert_eq!(speaker_bot_id.as_deref(), Some(bot_a.to_string().as_str()));
                saw_replaced = true;
                break;
            }
        }
    }
    assert!(saw_replaced);

    // Verify TTS spoke strictly chunk 1 (stripped `@小红`) + unspoken remainder (ZERO replay!)
    let spoken = spoken_texts.lock().await.clone();
    assert_eq!(spoken, vec!["第一句方案已经确定。", "第二句是补充细节。"]);

    // 4. Barge-in (`stop` advances generation) -> stale delivery settlement via HTTP MUST be discarded!
    let chunk2 = http
        .post(format!("{base}/api/internal/voice/group-speech-chunk"))
        .bearer_auth(&ctrl_tok)
        .json(&json!({
            "sessionId": sid,
            "turnId": "t2",
            "runId": "run2",
            "callId": "call2",
            "speakerBotId": bot_b,
            "chunk": "准备发言。"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chunk2.status(), StatusCode::OK);
    let stop = VoiceClientEnvelope {
        version: 1,
        session_id: sid_str,
        sequence: 3,
        payload: VoiceClientPayload::Stop,
    };
    ws.send(WsMsg::Text(serde_json::to_string(&stop).unwrap().into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    let count_before = spoken_texts.lock().await.len();
    let stale_resp: Value = http
        .post(format!("{base}/api/internal/voice/group-delivery-settled"))
        .bearer_auth(&ctrl_tok)
        .json(&json!({
            "sessionId": sid,
            "turnId": "t2",
            "runId": "run2",
            "callId": "call2",
            "messageId": "persisted-stale",
            "speakerBotId": bot_b,
            "fullText": "准备发言。这段作废不应播报。"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(stale_resp["spokenRemainder"].is_null());
    assert_eq!(spoken_texts.lock().await.len(), count_before);
}
