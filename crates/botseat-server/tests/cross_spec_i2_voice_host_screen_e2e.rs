//! Cross-Spec Integration Wave I2 E2E test (`Spec 009` Real-time Voice Screen Control <->
//! `Spec 013` Host Bridge):
//! Uses real `AppState::new` default production assembly (NO `screen_bridge` override and NO
//! `stream_infer_client` override), ephemeral PG17, real `botseat-computer` `/v1/infer/stream`,
//! real HTTP/WS `botseat-voice.v1`, real Spec 013 outbound `MachineRelay` poll consumer, and
//! real `botseat-screen-stream-v1` publisher WS.
//!
//! Note: Native desktop host `/v1/screen/*` (`voice-session`, `sync-frame`, `ax-list`) relay
//! consumers are mounted on the host side when converging with Spec 012 Task 4.3; this E2E test
//! exercises a full outbound relay consumer implementing those exact endpoints plus the
//! `capabilities.screen.routesReady` readiness flag.
//!
//! Scenarios verified:
//! 1. Personal voice session with no online host machine -> `capabilities.screenControl == false`
//!    (both HTTP settings/session ticket and WS `ready.features`).
//! 2. Negative authorization & readiness checks:
//!    - Online desktop with `host_shell`-only grant (no `HostScreen`) -> `screenControl == false`
//!      and `screen_control.set` rejected with `env_host_machine_unauthorized`;
//!    - Cross-user `machineId` -> rejected with `env_host_machine_unauthorized`;
//!    - Host reporting `capabilities.screen.routesReady == false` -> `screenControl == false`;
//!    - Granting `allow_screen_control` with `routesReady: true` -> `screenControl == true`.
//! 3. Host publishes JPEG frame over Spec 013 `botseat-screen-stream-v1` WS, sends `SessionEnd`
//!    (capture restart), stalls >3s (`Degraded`), then publishes a fresh JPEG frame -> active voice
//!    session preserves its internal frame subscription, recovers to `Active`, and forwards the
//!    latest in-memory frame to `CascadedVoiceBrain`.
//! 4. Cascaded brain outputs `ACT:` (`host_screen`) -> dispatched through `MachineRelay` to the
//!    host consumer with result returned; password/secure AX controls remain strictly redacted.
//! 5. Streaming partial emergency stop phrase (`<200ms`) delivers `emergency_stop` to the host
//!    consumer immediately; real-time grant revocation (`DELETE /api/v0/host-machine-grants/{id}`)
//!    immediately converges voice screen control to `off`, and even after the host reconnects and
//!    heartbeats `screen.enabled = true`, `screenControl` stays `false` and enabling is denied.
//! 6. Enterprise space strictly keeps `capabilities.screenControl == false` and rejects
//!    `screen_control.set` with `screen_space_unsupported` even when a host machine is online.

mod common;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use botseat_computer::infer_stream::StreamInferBackend;
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::{HostDeviceKind, PasswordAlgo, ServerKind, SpaceType};
use botseat_core::host_bridge::{
    HostScreenCapability, HostScreenPermissions, SCREEN_STREAM_PROTOCOL, ScreenStreamMessage,
    TOTAL_TILES,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::User;
use botseat_core::voice::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, ScreenControlStateKind,
    VOICE_SUBPROTOCOL, VoiceClientEnvelope, VoiceClientPayload, VoiceFeature, VoiceFrame,
    VoiceFrameKind, VoiceInputMode, VoiceProviderKind, VoiceServerEnvelope, VoiceServerPayload,
};
use botseat_db::{IdentityRepo, run_migrations};
use botseat_host_bridge::MachineEnrollmentClient;
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_messaging::voice::{
    StreamingSttSession, StreamingTtsSession, SttCapabilities, SttEvent, TtsAudioSender,
    TtsCapabilities, VoiceStageError, VoiceSttFactory, VoiceTtsFactory,
};
use botseat_server::auth::session::issue_local_session;
use botseat_server::voice::VoiceRuntimeOverrides;
use botseat_server::voice::opus::OpusMonoEncoder;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use bytes::Bytes;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Scripted STT & fast PCM TTS (no external cloud voice keys needed)
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ScriptedSttTurn {
    FinalOnly(String),
    PartialImmediate(String),
}

struct ScriptedSttFactory {
    turns: Arc<Mutex<VecDeque<ScriptedSttTurn>>>,
}

struct ScriptedSttSession {
    turn: ScriptedSttTurn,
    partial_emitted: std::sync::atomic::AtomicBool,
    tx: mpsc::UnboundedSender<SttEvent>,
}

#[async_trait]
impl StreamingSttSession for ScriptedSttSession {
    async fn send_pcm16_16k(&self, _pcm_bytes: &[u8]) -> Result<(), VoiceStageError> {
        if let ScriptedSttTurn::PartialImmediate(ref text) = self.turn
            && !self.partial_emitted.swap(true, Ordering::SeqCst)
        {
            let _ = self.tx.send(SttEvent::Partial(text.clone()));
        }
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        match &self.turn {
            ScriptedSttTurn::FinalOnly(text) => {
                let _ = self.tx.send(SttEvent::Final(text.clone()));
            }
            ScriptedSttTurn::PartialImmediate(text) => {
                if !self.partial_emitted.swap(true, Ordering::SeqCst) {
                    let _ = self.tx.send(SttEvent::Partial(text.clone()));
                }
            }
        }
        Ok(())
    }

    async fn abort(&self) {}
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
        let turn = self
            .turns
            .lock()
            .await
            .pop_front()
            .unwrap_or_else(|| ScriptedSttTurn::FinalOnly("继续".to_owned()));
        let (tx, rx) = mpsc::unbounded_channel();
        Ok((
            Arc::new(ScriptedSttSession {
                turn,
                partial_emitted: std::sync::atomic::AtomicBool::new(false),
                tx,
            }),
            rx,
        ))
    }
}

struct FastMockTtsFactory;
struct FastMockTtsSession(Mutex<Option<TtsAudioSender>>);

#[async_trait]
impl StreamingTtsSession for FastMockTtsSession {
    async fn send_text(&self, _text: &str) -> Result<(), VoiceStageError> {
        if let Some(tx) = self.0.lock().await.as_ref() {
            let _ = tx.send(Ok(vec![0x12u8; 960]));
        }
        Ok(())
    }

    async fn finish(&self) -> Result<(), VoiceStageError> {
        let _ = self.0.lock().await.take();
        Ok(())
    }

    async fn abort(&self) {
        let _ = self.0.lock().await.take();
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
        Ok((Arc::new(FastMockTtsSession(Mutex::new(Some(tx)))), rx))
    }
}

// ---------------------------------------------------------------------------
// Recording StreamInferBackend hosted by real `botseat-computer` HTTP router
// ---------------------------------------------------------------------------

struct RecordingScreenInferBackend {
    seen_requests: Mutex<Vec<ComputerStreamInferenceRequest>>,
    call_count: AtomicUsize,
}

impl RecordingScreenInferBackend {
    fn new() -> Self {
        Self {
            seen_requests: Mutex::new(Vec::new()),
            call_count: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl StreamInferBackend for RecordingScreenInferBackend {
    async fn stream_infer(
        &self,
        req: ComputerStreamInferenceRequest,
        _cancel: CancellationToken,
    ) -> mpsc::UnboundedReceiver<ComputerStreamInferenceEvent> {
        let n = self.call_count.fetch_add(1, Ordering::SeqCst) + 1;
        self.seen_requests.lock().await.push(req);
        let (tx, rx) = mpsc::unbounded_channel();

        if n == 1 {
            let delta = "SAY: 好的，我来点击提交按钮。\n\
                         ACT: {\"tool\":\"host_screen\",\"action\":\"click\",\"controlIdx\":1,\"controlVersion\":1}\n";
            let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                text: delta.to_owned(),
            });
            let _ = tx.send(ComputerStreamInferenceEvent::Done {
                text: delta.to_owned(),
                provider_id: Some("mock".to_owned()),
                model_id: Some("mock-vision".to_owned()),
                usage: None,
            });
        } else {
            let delta = "SAY: 提交按钮已点击完成。\nDONE\n";
            let _ = tx.send(ComputerStreamInferenceEvent::Delta {
                text: delta.to_owned(),
            });
            let _ = tx.send(ComputerStreamInferenceEvent::Done {
                text: delta.to_owned(),
                provider_id: Some("mock".to_owned()),
                model_id: Some("mock-vision".to_owned()),
                usage: None,
            });
        }
        rx
    }
}

// ---------------------------------------------------------------------------
// Host relay consumer recording real outbound `MachineRelay` requests
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordedHostRelayEvents {
    voice_sessions: Vec<Value>,
    ax_lists: Vec<Value>,
    sync_frames: Vec<Value>,
    capabilities: Vec<Value>,
}

async fn spawn_host_relay_consumer(
    client: MachineEnrollmentClient,
    label: String,
    screen_cap: HostScreenCapability,
    secret_password: String,
    cancel: CancellationToken,
) -> Arc<Mutex<RecordedHostRelayEvents>> {
    let recorded = Arc::new(Mutex::new(RecordedHostRelayEvents::default()));
    let rec_c = Arc::clone(&recorded);
    tokio::spawn(async move {
        let mut auth_epoch = 1u64;
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let batch = tokio::select! {
                _ = cancel.cancelled() => break,
                res = client.poll(&label, Some(&screen_cap)) => match res {
                    Ok(b) => b,
                    Err(_) => break,
                },
            };
            for req in batch.requests {
                let body_bytes = if req.has_body {
                    match client.claim_request_body(req.id).await {
                        Ok(b) => b,
                        Err(_) => continue,
                    }
                } else {
                    Bytes::new()
                };
                let body_json: Value =
                    serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
                let clean_path = req.path.split('?').next().unwrap_or(&req.path);

                let resp_json = match clean_path {
                    "/v1/screen/voice-session" => {
                        rec_c.lock().await.voice_sessions.push(body_json.clone());
                        let action = body_json["action"].as_str().unwrap_or("");
                        match action {
                            "start" => {
                                auth_epoch += 1;
                                json!({ "ok": true, "state": "active", "authEpoch": auth_epoch })
                            }
                            "stop" => json!({ "ok": true, "state": "off" }),
                            "emergency_stop" => json!({ "ok": true, "state": "stopped" }),
                            _ => json!({ "ok": false, "error": { "code": "invalid_action" } }),
                        }
                    }
                    "/v1/screen/ax-list" => {
                        rec_c.lock().await.ax_lists.push(body_json.clone());
                        // Intentionally include a secure password field with plaintext secret to
                        // prove server-side `HostBridgeLiveScreenBridge` + `sanitize_ax_controls`
                        // strips ALL password data before reaching the LLM!
                        json!({
                            "items": [
                                {
                                    "idx": 1,
                                    "role": "AXButton",
                                    "title": "Submit",
                                    "secure": false,
                                    "bounds": { "x": 400.0, "y": 240.0, "width": 120.0, "height": 40.0 }
                                },
                                {
                                    "idx": 2,
                                    "role": "AXSecureTextField",
                                    "title": "Admin Password",
                                    "value": secret_password,
                                    "identifier": "pwd-input",
                                    "secure": true,
                                    "bounds": { "x": 300.0, "y": 160.0, "width": 200.0, "height": 32.0 }
                                }
                            ],
                            "runningApps": []
                        })
                    }
                    "/v1/screen/sync-frame" => {
                        rec_c.lock().await.sync_frames.push(body_json.clone());
                        json!({ "ok": true })
                    }
                    "/v1/capabilities" => {
                        rec_c.lock().await.capabilities.push(body_json.clone());
                        json!({
                            "ok": true,
                            "status": "clicked",
                            "actions": ["click"]
                        })
                    }
                    _ => json!({ "ok": false, "error": { "code": "not_found" } }),
                };

                let _ = client
                    .submit_response(
                        req.id,
                        200,
                        "application/json",
                        Bytes::from(serde_json::to_vec(&resp_json).unwrap_or_default()),
                    )
                    .await;
            }
        }
    });
    recorded
}

// ---------------------------------------------------------------------------
// Helpers for user/bot/channel seeding and WS frame exchange
// ---------------------------------------------------------------------------

async fn seed_user_bot_channel(
    pool: &sqlx::PgPool,
    username: &str,
    space_type: &str,
) -> (String, String, Uuid, Uuid) {
    let now = Utc::now();
    let uid = format!("usr-i2-{}", new_uuid_v7());
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: uid.clone(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: None,
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_sess, raw_tok) = issue_local_session(pool, &uid).await.unwrap();

    let bot_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) \
         VALUES ($1, $2, '语音控屏助手', '你是实时语音控屏助手', 'active', 'completed', $3, 'active', 1, 'default_shared')",
    )
    .bind(bot_id)
    .bind(&uid)
    .bind(space_type)
    .execute(pool)
    .await
    .unwrap();

    let chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) \
         VALUES ($1, 'bot_dm', 'I2DM', $2, now(), now())",
    )
    .bind(chan_id)
    .bind(json!({ "ownerUserId": uid, "botId": bot_id }))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
    )
    .bind(chan_id)
    .bind(bot_id)
    .execute(pool)
    .await
    .unwrap();

    (uid, raw_tok, bot_id, chan_id)
}

async fn connect_voice_ws(
    base_url: &str,
    ticket_view: &Value,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let protocols = ticket_view["protocols"].as_array().unwrap();
    let proto_hdr = format!(
        "{}, {}",
        protocols[0].as_str().unwrap(),
        protocols[1].as_str().unwrap()
    );
    let ws_url = format!(
        "{}{}",
        base_url.replace("http://", "ws://"),
        ticket_view["path"].as_str().unwrap()
    );
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&proto_hdr).unwrap(),
    );
    let (ws, resp) = connect_async(req).await.expect("voice WS upgrade succeeds");
    assert_eq!(
        resp.headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok()),
        Some(VOICE_SUBPROTOCOL)
    );
    ws
}

async fn send_voice_hello_and_wait_ready(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    session_id: &str,
) -> Vec<VoiceFeature> {
    let hello = VoiceClientEnvelope {
        version: 1,
        session_id: session_id.to_owned(),
        sequence: 1,
        payload: VoiceClientPayload::Hello {
            echo_cancellation: true,
            features: Some(vec![
                VoiceFeature::PauseOutput,
                VoiceFeature::PushToTalk,
                VoiceFeature::ScreenControl,
            ]),
            input_mode: Some(VoiceInputMode::Hold),
        },
    };
    ws.send(TungMsg::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();

    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(3), ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::Ready { features, .. } = env.payload {
                return features.unwrap_or_default();
            }
        }
    }
    panic!("Timed out waiting for voice WS `ready`");
}

async fn spawn_computer_infer_server(
    backend: Arc<dyn StreamInferBackend>,
    token: &str,
) -> (SocketAddr, TempDir) {
    let tmp = TempDir::new().unwrap();
    let comp_state = ComputerAppState::initialize(
        token.to_owned(),
        tmp.path().join("ws"),
        tmp.path().join("st"),
        tmp.path().join("bx"),
    )
    .unwrap()
    .with_infer_stream_backend(backend);
    let comp_app = build_computer_router(comp_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, comp_app).await;
    });
    (addr, tmp)
}

#[tokio::test]
async fn cross_spec_i2_personal_voice_host_bridge_screen_control_and_enterprise_isolation_pg17() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "Run via `bash scripts/test-db.sh -p botseat-server --test cross_spec_i2_voice_host_screen_e2e`"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    // Start real `botseat-computer` `/v1/infer/stream` server (NO `stream_infer_client` override!)
    let infer_backend = Arc::new(RecordingScreenInferBackend::new());
    let comp_token = "i2-computer-token-001";
    let (comp_addr, _comp_tmp) =
        spawn_computer_infer_server(infer_backend.clone(), comp_token).await;

    // Start real personal `botseat-server` via default `AppState::new` (NO `screen_bridge` override!)
    let srv_tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(srv_tmp.path().to_path_buf());
    cfg.computer_base_url = Some(format!("http://{comp_addr}"));
    cfg.computer_control_token = Some(comp_token.to_owned());

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );

    let stt_turns = Arc::new(Mutex::new(VecDeque::from([
        ScriptedSttTurn::FinalOnly("帮我点击提交按钮".to_owned()),
        ScriptedSttTurn::PartialImmediate("停一下".to_owned()),
    ])));
    // IMPORTANT: `screen_bridge` and `stream_infer_client` are strictly `None`!
    // Production `HostBridgeLiveScreenBridge` and `HttpStreamInferClient` run unaltered.
    state
        .voice
        .set_overrides(VoiceRuntimeOverrides {
            stt_factory: Some(Arc::new(ScriptedSttFactory {
                turns: Arc::clone(&stt_turns),
            })),
            tts_factory: Some(Arc::new(FastMockTtsFactory)),
            ..VoiceRuntimeOverrides::default()
        })
        .await;

    // Configure cascaded realtime voice mode with Volcengine key (STT/TTS factories overridden above)
    state
        .voice
        .put_settings(&json!({
            "enabled": true,
            "realtimeMode": "cascaded",
            "routing": null,
            "providers": {
                "volcengine": { "apiKey": "volc-i2-test-key-0001" }
            }
        }))
        .await
        .unwrap();

    let app = build_app(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    let (_owner_id, bearer, bot_id, chan_id) =
        seed_user_bot_channel(&pool, "i2-personal-owner", "personal").await;
    let http = reqwest::Client::new();

    // =========================================================================
    // Scenario 1: No online host machine -> capabilities.screenControl == false
    // =========================================================================
    let settings_before: Value = http
        .get(format!("{base_url}/api/v0/server-settings/voice"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(settings_before["capabilities"]["screenControl"], false);

    let sess1_resp = http
        .post(format!("{base_url}/api/v0/voice/sessions"))
        .bearer_auth(&bearer)
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-i2-no-host-001",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sess1_resp.status(), StatusCode::CREATED);
    let sess1: Value = sess1_resp.json().await.unwrap();
    assert_eq!(
        sess1["capabilities"]["screenControl"], false,
        "Without an online authorized host machine, capabilities.screenControl MUST be false"
    );

    let sid1 = sess1["id"].as_str().unwrap().to_owned();
    let mut ws1 = connect_voice_ws(&base_url, &sess1).await;
    let feats1 = send_voice_hello_and_wait_ready(&mut ws1, &sid1).await;
    assert!(
        !feats1.contains(&VoiceFeature::ScreenControl),
        "WS ready.features MUST NOT advertise screenControl when no host machine is online"
    );
    let _ = ws1.close(None).await;
    let del1 = http
        .delete(format!("{base_url}/api/v0/voice/sessions/{sid1}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(del1.status(), StatusCode::OK);

    // =========================================================================
    // Scenario 2: Host enrolls & connects; verify negative authz (P2-7) &
    //             `routesReady: false` (P1-1), then grant `allowScreenControl`
    //             -> capabilities.screenControl == true
    // =========================================================================
    let machine_id = Uuid::now_v7();
    let host_client = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = host_client
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id,
                label: "MacBook Pro I2".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _initial_conn_id = host_client.connect().await.unwrap();
    let screen_cap = HostScreenCapability {
        supported: None,
        enabled: true,
        permissions: HostScreenPermissions {
            screen_recording: true,
            accessibility: true,
        },
        routes_ready: Some(true),
    };
    host_client
        .heartbeat("MacBook Pro I2", Some(&screen_cap))
        .await
        .unwrap();

    // P2-7a: Granting ONLY `host_shell` (without `HostScreen` / `allowScreenControl`) MUST NOT
    // expose `capabilities.screenControl == true` and MUST reject `screen_control.set`.
    let shell_only_grant: Value = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": machine_id,
            "scopeType": "bot",
            "scopeId": bot_id.to_string(),
            "allowedCapabilities": ["host_shell"],
            "allowHostShell": true,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let shell_only_grant_id = shell_only_grant["id"].as_str().unwrap().to_owned();

    // P2-7b: Enroll & connect a second user's authorized desktop machine for cross-user test.
    let (_other_uid, other_bearer, other_bot_id, _other_chan_id) =
        seed_user_bot_channel(&pool, "i2-other-owner", "personal").await;
    let other_machine_id = Uuid::now_v7();
    let other_host = MachineEnrollmentClient::new(&base_url).unwrap();
    let _ = other_host
        .enroll(
            &other_bearer,
            &EnrollRequestPayload {
                machine_id: other_machine_id,
                label: "Other User Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _ = other_host.connect().await.unwrap();
    other_host
        .heartbeat("Other User Mac", Some(&screen_cap))
        .await
        .unwrap();
    let other_grant = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&other_bearer)
        .json(&json!({
            "machineId": other_machine_id,
            "scopeType": "bot",
            "scopeId": other_bot_id.to_string(),
            "allowedCapabilities": ["HostScreen"],
            "allowScreenControl": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(other_grant.status(), StatusCode::OK);

    // User 1 has only a `host_shell` grant -> `screenControl` MUST be false!
    let settings_shell_only: Value = http
        .get(format!("{base_url}/api/v0/server-settings/voice"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(settings_shell_only["capabilities"]["screenControl"], false);

    let neg_sess: Value = http
        .post(format!("{base_url}/api/v0/voice/sessions"))
        .bearer_auth(&bearer)
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-i2-neg-authz-001",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(neg_sess["capabilities"]["screenControl"], false);
    let neg_sid = neg_sess["id"].as_str().unwrap().to_owned();
    let mut neg_ws = connect_voice_ws(&base_url, &neg_sess).await;
    let _ = send_voice_hello_and_wait_ready(&mut neg_ws, &neg_sid).await;

    // Attempt 1: own machine with `host_shell`-only grant -> MUST reject with `env_host_machine_unauthorized`
    neg_ws
        .send(TungMsg::Text(
            serde_json::to_string(&VoiceClientEnvelope {
                version: 1,
                session_id: neg_sid.clone(),
                sequence: 2,
                payload: VoiceClientPayload::ScreenControlSet {
                    enabled: true,
                    machine_id: Some(machine_id.to_string()),
                    instant_commands: None,
                },
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut rejected_no_screen_grant = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), neg_ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ScreenControlState {
                enabled,
                state,
                reason_code,
                ..
            } = env.payload
            {
                assert!(!enabled);
                assert_eq!(state, ScreenControlStateKind::Off);
                assert_eq!(
                    reason_code.as_deref(),
                    Some("env_host_machine_unauthorized")
                );
                rejected_no_screen_grant = true;
                break;
            }
        }
    }
    assert!(rejected_no_screen_grant);

    // Attempt 2: cross-user `machineId` -> MUST reject with `env_host_machine_unauthorized`
    neg_ws
        .send(TungMsg::Text(
            serde_json::to_string(&VoiceClientEnvelope {
                version: 1,
                session_id: neg_sid.clone(),
                sequence: 3,
                payload: VoiceClientPayload::ScreenControlSet {
                    enabled: true,
                    machine_id: Some(other_machine_id.to_string()),
                    instant_commands: None,
                },
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut rejected_cross_user = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), neg_ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ScreenControlState {
                enabled,
                state,
                reason_code,
                ..
            } = env.payload
            {
                assert!(!enabled);
                assert_eq!(state, ScreenControlStateKind::Off);
                assert_eq!(
                    reason_code.as_deref(),
                    Some("env_host_machine_unauthorized")
                );
                rejected_cross_user = true;
                break;
            }
        }
    }
    assert!(rejected_cross_user);

    let _ = neg_ws.close(None).await;
    let _ = http
        .delete(format!("{base_url}/api/v0/voice/sessions/{neg_sid}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    // Clean up `host_shell`-only grant and reconnect `host_client` cleanly
    let _ = http
        .delete(format!(
            "{base_url}/api/v0/host-machine-grants/{shell_only_grant_id}"
        ))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    let conn_id = host_client.connect().await.unwrap();

    // Grant `allowScreenControl: true` for this bot via real Spec 013/007 grant API
    let grant_resp = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": machine_id,
            "scopeType": "bot",
            "scopeId": bot_id.to_string(),
            "allowedCapabilities": ["HostScreen"],
            "allowScreenControl": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(grant_resp.status(), StatusCode::OK);
    let grant_json: Value = grant_resp.json().await.unwrap();
    let grant_id = grant_json["id"].as_str().unwrap().to_owned();

    // P1-1: If host reports `routesReady: false`, `capabilities.screenControl` MUST honestly be `false`!
    host_client
        .heartbeat(
            "MacBook Pro I2",
            Some(&HostScreenCapability {
                supported: None,
                enabled: true,
                permissions: HostScreenPermissions {
                    screen_recording: true,
                    accessibility: true,
                },
                routes_ready: Some(false),
            }),
        )
        .await
        .unwrap();
    let settings_routes_not_ready: Value = http
        .get(format!("{base_url}/api/v0/server-settings/voice"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        settings_routes_not_ready["capabilities"]["screenControl"], false,
        "Host reporting routesReady:false MUST keep capabilities.screenControl == false"
    );

    // Restore `routesReady: true` heartbeat and start real outbound `MachineRelay` consumer
    host_client
        .heartbeat("MacBook Pro I2", Some(&screen_cap))
        .await
        .unwrap();
    let relay_cancel = CancellationToken::new();
    let secret_pwd = "SuperSecretMacPass!2026".to_owned();
    let recorded_relay = spawn_host_relay_consumer(
        host_client.clone(),
        "MacBook Pro I2".to_owned(),
        screen_cap.clone(),
        secret_pwd.clone(),
        relay_cancel.clone(),
    )
    .await;

    // Verify `GET /api/v0/server-settings/voice` now reports `capabilities.screenControl == true`
    let settings_after: Value = http
        .get(format!("{base_url}/api/v0/server-settings/voice"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(settings_after["capabilities"]["screenControl"], true);

    // Create new personal voice session -> `capabilities.screenControl == true`
    let sess2_resp = http
        .post(format!("{base_url}/api/v0/voice/sessions"))
        .bearer_auth(&bearer)
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-i2-with-host-002",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sess2_resp.status(), StatusCode::CREATED);
    let sess2: Value = sess2_resp.json().await.unwrap();
    assert_eq!(
        sess2["capabilities"]["screenControl"], true,
        "With online authorized host machine, capabilities.screenControl MUST be true"
    );

    let sid2 = sess2["id"].as_str().unwrap().to_owned();
    let mut ws2 = connect_voice_ws(&base_url, &sess2).await;
    let feats2 = send_voice_hello_and_wait_ready(&mut ws2, &sid2).await;
    assert!(
        feats2.contains(&VoiceFeature::ScreenControl),
        "WS ready.features MUST negotiate screenControl when host machine is online & granted"
    );

    // Enable live screen control on the active voice session (machine_id omitted -> auto-selects M1!)
    let mut client_seq = 2u64;
    let sc_enable = VoiceClientEnvelope {
        version: 1,
        session_id: sid2.clone(),
        sequence: client_seq,
        payload: VoiceClientPayload::ScreenControlSet {
            enabled: true,
            machine_id: None,
            instant_commands: Some(true),
        },
    };
    client_seq += 1;
    ws2.send(TungMsg::Text(
        serde_json::to_string(&sc_enable).unwrap().into(),
    ))
    .await
    .unwrap();

    // Expect `ScreenControlState(enabled=true, state=Active, machineId=machine_id)`
    let mut screen_active = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(3), ws2.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ScreenControlState {
                enabled,
                state,
                machine_id: mid,
                ..
            } = env.payload
            {
                assert!(enabled);
                assert_eq!(state, ScreenControlStateKind::Active);
                assert_eq!(mid.as_deref(), Some(machine_id.to_string().as_str()));
                screen_active = true;
                break;
            }
        }
    }
    assert!(screen_active, "Expected ScreenControlState(Active)");
    {
        let rec = recorded_relay.lock().await;
        assert!(
            rec.voice_sessions
                .iter()
                .any(|v| v["action"] == "start" && v["voiceSessionId"] == sid2),
            "Host consumer must receive real /v1/screen/voice-session(start)"
        );
        assert!(
            !rec.ax_lists.is_empty(),
            "Host consumer must receive real /v1/screen/ax-list"
        );
    }

    // =========================================================================
    // Scenario 3: Host publishes JPEG frame over Spec 013 `botseat-screen-stream-v1` WS,
    //             sends `SessionEnd` (P1-3), stalls >3s (`Degraded`), then re-publishes
    //             a new JPEG frame -> active voice session recovers to `Active` and
    //             forwards the recovered frame to `CascadedVoiceBrain`!
    // =========================================================================
    let mut pub_req = format!("ws://{addr}/api/v0/machines/channel/screen-stream")
        .into_client_request()
        .unwrap();
    pub_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", creds.credential).parse().unwrap(),
    );
    pub_req.headers_mut().insert(
        "x-botseat-machine-id",
        machine_id.to_string().parse().unwrap(),
    );
    pub_req.headers_mut().insert(
        "x-botseat-connection-id",
        conn_id.to_string().parse().unwrap(),
    );
    pub_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    pub_req.headers_mut().remove("Origin");
    let (mut pub_ws, _) = connect_async(pub_req).await.unwrap();

    let raw_jpeg_bytes_1: Vec<u8> =
        vec![0xFF, 0xD8, 0xFF, 0xE0, 0x42, 0x4F, 0x54, 0x31, 0xFF, 0xD9];
    let frame_b64_1 = base64::engine::general_purpose::STANDARD.encode(&raw_jpeg_bytes_1);
    let frame_msg_1 = ScreenStreamMessage::Frame {
        seq: 1,
        captured_at: Utc::now().to_rfc3339(),
        display: "main".into(),
        width: 1280,
        height: 720,
        displays: vec![],
        mime_type: "image/jpeg".into(),
        data: frame_b64_1,
        byte_length: raw_jpeg_bytes_1.len(),
        changed_tiles: 24,
        total_tiles: TOTAL_TILES,
    };
    pub_ws
        .send(TungMsg::Text(
            serde_json::to_string(&frame_msg_1).unwrap().into(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // P1-3: Host sends `SessionEnd` (e.g. capture pipeline restart). Cached latest_frame is wiped,
    //       but the active voice session's internal subscription MUST stay alive!
    let session_end_msg = ScreenStreamMessage::SessionEnd {
        reason: Some("capture_restart".into()),
    };
    pub_ws
        .send(TungMsg::Text(
            serde_json::to_string(&session_end_msg).unwrap().into(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        state
            .host_bridge
            .screen_stream
            .latest_frame(machine_id)
            .await
            .is_none(),
        "SessionEnd must wipe latest_frame from RAM"
    );

    // Wait for the 3-second stall watchdog to transition active screen control to `Degraded`.
    let degrade_deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(degrade_deadline);
    loop {
        tokio::select! {
            _ = &mut degrade_deadline => panic!("Timed out waiting for ScreenControlState(Degraded)"),
            msg = ws2.next() => {
                if let Some(Ok(TungMsg::Text(txt))) = msg {
                    let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                    if let VoiceServerPayload::ScreenControlState {
                        enabled: true,
                        state: ScreenControlStateKind::Degraded,
                        reason_code,
                        ..
                    } = env.payload
                    {
                        assert_eq!(reason_code.as_deref(), Some("screen_frame_stalled"));
                        break;
                    }
                }
            }
        }
    }

    // Host resumes publishing a fresh JPEG frame after `SessionEnd` -> voice session MUST
    // automatically recover from `Degraded` back to `Active` and deliver the new frame!
    let raw_jpeg_bytes: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x42, 0x4F, 0x54, 0x53, 0xFF, 0xD9];
    let frame_b64 = base64::engine::general_purpose::STANDARD.encode(&raw_jpeg_bytes);
    let frame_msg = ScreenStreamMessage::Frame {
        seq: 2,
        captured_at: Utc::now().to_rfc3339(),
        display: "main".into(),
        width: 1280,
        height: 720,
        displays: vec![],
        mime_type: "image/jpeg".into(),
        data: frame_b64.clone(),
        byte_length: raw_jpeg_bytes.len(),
        changed_tiles: 32,
        total_tiles: TOTAL_TILES,
    };
    pub_ws
        .send(TungMsg::Text(
            serde_json::to_string(&frame_msg).unwrap().into(),
        ))
        .await
        .unwrap();

    let recover_deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(recover_deadline);
    loop {
        tokio::select! {
            _ = &mut recover_deadline => panic!("Timed out waiting for ScreenControlState(Active) recovery after SessionEnd"),
            msg = ws2.next() => {
                if let Some(Ok(TungMsg::Text(txt))) = msg {
                    let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                    if matches!(
                        env.payload,
                        VoiceServerPayload::ScreenControlState {
                            enabled: true,
                            state: ScreenControlStateKind::Active,
                            ..
                        }
                    ) {
                        break;
                    }
                }
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(60)).await;

    // =========================================================================
    // Scenario 4: Cascaded brain receives frame + redacted AX controls, outputs `ACT:`,
    //             delivered through `MachineRelay` to host consumer and completes turn
    // =========================================================================
    let mut enc48 = OpusMonoEncoder::new_48k_input().unwrap();
    let opus_pkt = enc48.encode_frame(&vec![1400i16; 960]).unwrap();

    ws2.send(TungMsg::Text(
        serde_json::to_string(&VoiceClientEnvelope {
            version: 1,
            session_id: sid2.clone(),
            sequence: client_seq,
            payload: VoiceClientPayload::PttStart {
                press_id: "p-act-1".to_owned(),
            },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    client_seq += 1;

    ws2.send(TungMsg::Binary(
        VoiceFrame {
            kind: VoiceFrameKind::Input,
            generation: 0,
            sequence: 1,
            timestamp_ms: 20,
            payload: opus_pkt.clone(),
        }
        .encode()
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    ws2.send(TungMsg::Text(
        serde_json::to_string(&VoiceClientEnvelope {
            version: 1,
            session_id: sid2.clone(),
            sequence: client_seq,
            payload: VoiceClientPayload::PttEnd {
                press_id: "p-act-1".to_owned(),
            },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    client_seq += 1;

    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("Timed out waiting for cascaded screen-control TurnCompleted"),
            msg = ws2.next() => {
                if let Some(Ok(TungMsg::Text(txt))) = msg {
                    let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                    if matches!(env.payload, VoiceServerPayload::TurnCompleted { .. }) {
                        break;
                    }
                }
            }
        }
    }

    // Assert real `botseat-computer` received the EXACT JPEG frame from `ScreenFrameStreamService`
    // AND sanitized AX controls with ZERO password plaintext!
    {
        let reqs = infer_backend.seen_requests.lock().await;
        assert!(
            reqs.len() >= 2,
            "Expected step 1 (ACT) + step 2 (DONE) requests to botseat-computer"
        );
        let step1 = &reqs[0];
        let last_msg = step1.messages.last().unwrap();
        assert_eq!(
            last_msg.images.len(),
            1,
            "LiveVoiceCoordinator MUST forward the published host JPEG frame to CascadedVoiceBrain"
        );
        assert_eq!(last_msg.images[0].data_base64, frame_b64);
        assert!(
            last_msg.text.contains("Submit"),
            "Sanitized AX summary must include non-secure button title"
        );
        assert!(
            last_msg.text.contains("\"secure\":true"),
            "Sanitized AX summary must mark password field as secure:true"
        );
        assert!(
            !last_msg.text.contains(&secret_pwd),
            "Password field plaintext MUST NEVER reach the LLM!"
        );
        assert!(
            !last_msg.text.contains("Admin Password"),
            "Password field title MUST be stripped!"
        );
    }

    // Assert host relay consumer received the real `HostScreen` click action!
    {
        let rec = recorded_relay.lock().await;
        assert_eq!(rec.capabilities.len(), 1);
        assert_eq!(rec.capabilities[0]["tool"], "HostScreen");
        assert_eq!(rec.capabilities[0]["arguments"]["action"], "click");
        assert_eq!(rec.capabilities[0]["arguments"]["controlIdx"], 1);
        assert_eq!(rec.capabilities[0]["arguments"]["voiceSessionId"], sid2);
    }

    // =========================================================================
    // Scenario 5a: Emergency stop phrase (`<200ms`) delivers `emergency_stop`
    //              to host consumer without invoking the LLM
    // =========================================================================
    let infer_calls_before_stop = infer_backend.call_count.load(Ordering::SeqCst);
    ws2.send(TungMsg::Text(
        serde_json::to_string(&VoiceClientEnvelope {
            version: 1,
            session_id: sid2.clone(),
            sequence: client_seq,
            payload: VoiceClientPayload::PttStart {
                press_id: "p-stop-1".to_owned(),
            },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    client_seq += 1;

    let stop_started = Instant::now();
    ws2.send(TungMsg::Binary(
        VoiceFrame {
            kind: VoiceFrameKind::Input,
            generation: 0,
            sequence: 2,
            timestamp_ms: 40,
            payload: opus_pkt,
        }
        .encode()
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    let stop_deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(stop_deadline);
    loop {
        tokio::select! {
            _ = &mut stop_deadline => panic!("Timed out waiting for ScreenControlState(Stopped)"),
            msg = ws2.next() => {
                if let Some(Ok(TungMsg::Text(txt))) = msg {
                    let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                    if let VoiceServerPayload::ScreenControlState {
                        state: ScreenControlStateKind::Stopped,
                        reason_code,
                        ..
                    } = env.payload
                    {
                        assert_eq!(reason_code.as_deref(), Some("user_stopped"));
                        break;
                    }
                }
            }
        }
    }
    let stop_elapsed = stop_started.elapsed();
    assert!(
        stop_elapsed < Duration::from_millis(200),
        "Model-free emergency stop exceeded 200ms budget: {stop_elapsed:?}"
    );
    assert_eq!(
        infer_backend.call_count.load(Ordering::SeqCst),
        infer_calls_before_stop,
        "Emergency stop MUST be model-free (zero LLM calls)"
    );
    // Because P2-3 emits `Stopped` in parallel with dispatching host emergency_stop,
    // allow up to 200ms for the host relay consumer to record the `emergency_stop` delivery.
    let mut host_got_emergency_stop = false;
    for _ in 0..20 {
        if recorded_relay
            .lock()
            .await
            .voice_sessions
            .iter()
            .any(|v| v["action"] == "emergency_stop")
        {
            host_got_emergency_stop = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        host_got_emergency_stop,
        "Host relay consumer MUST receive immediate emergency_stop"
    );

    // =========================================================================
    // Scenario 5b: Real-time revocation of `allow_screen_control` grant immediately
    //              aborts active voice screen control and blocks subsequent actions
    // =========================================================================
    // Re-enable screen control first so we test live revocation during an active session
    ws2.send(TungMsg::Text(
        serde_json::to_string(&VoiceClientEnvelope {
            version: 1,
            session_id: sid2.clone(),
            sequence: client_seq,
            payload: VoiceClientPayload::ScreenControlSet {
                enabled: true,
                machine_id: Some(machine_id.to_string()),
                instant_commands: Some(true),
            },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    client_seq += 1;

    let mut re_enabled = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws2.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if matches!(
                env.payload,
                VoiceServerPayload::ScreenControlState {
                    enabled: true,
                    state: ScreenControlStateKind::Active,
                    ..
                }
            ) {
                re_enabled = true;
                break;
            }
        }
    }
    assert!(re_enabled);

    // Revoke grant in real time via `DELETE /api/v0/host-machine-grants/{grant_id}`!
    let revoke_resp = http
        .delete(format!("{base_url}/api/v0/host-machine-grants/{grant_id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke_resp.status(), StatusCode::OK);

    // Active voice WS session MUST immediately receive `ScreenControlState(Off, reasonCode="grant_revoked")`!
    let rev_deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(rev_deadline);
    loop {
        tokio::select! {
            _ = &mut rev_deadline => panic!("Timed out waiting for grant_revoked ScreenControlState(Off)"),
            msg = ws2.next() => {
                if let Some(Ok(TungMsg::Text(txt))) = msg {
                    let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
                    if let VoiceServerPayload::ScreenControlState {
                        enabled,
                        state,
                        reason_code,
                        ..
                    } = env.payload
                    {
                        if !enabled && state == ScreenControlStateKind::Off {
                            assert_eq!(reason_code.as_deref(), Some("grant_revoked"));
                            break;
                        }
                    }
                }
            }
        }
    }

    // P1-2: Reconnect the host machine AND heartbeat `screen.enabled = true` after revoking
    //       the sole `allow_screen_control` grant! Even though the host is online with screen
    //       enabled, there is NO active grant -> `capabilities.screenControl` MUST stay `false`
    //       and enabling screen control MUST remain strictly rejected!
    let _reconnected_conn_id = host_client.connect().await.unwrap();
    host_client
        .heartbeat("MacBook Pro I2", Some(&screen_cap))
        .await
        .unwrap();
    assert!(
        state.host_bridge.relay.is_online(machine_id).await,
        "Host machine should be online again after reconnect"
    );

    // Attempting to re-enable screen control after revocation + reconnect MUST STILL be blocked!
    ws2.send(TungMsg::Text(
        serde_json::to_string(&VoiceClientEnvelope {
            version: 1,
            session_id: sid2.clone(),
            sequence: client_seq,
            payload: VoiceClientPayload::ScreenControlSet {
                enabled: true,
                machine_id: Some(machine_id.to_string()),
                instant_commands: None,
            },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    let mut blocked_after_revoke = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ws2.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ScreenControlState {
                enabled,
                state,
                reason_code,
                ..
            } = env.payload
            {
                assert!(!enabled);
                assert_eq!(state, ScreenControlStateKind::Off);
                assert_eq!(
                    reason_code.as_deref(),
                    Some("env_host_machine_unauthorized")
                );
                blocked_after_revoke = true;
                break;
            }
        }
    }
    assert!(blocked_after_revoke);

    // Capabilities MUST STILL report `screenControl == false` on both settings and new session!
    let settings_revoked: Value = http
        .get(format!("{base_url}/api/v0/server-settings/voice"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        settings_revoked["capabilities"]["screenControl"], false,
        "Host reconnect with screen.enabled=true MUST NOT re-enable screenControl without a grant"
    );
    let sess_post_revoke: Value = http
        .post(format!("{base_url}/api/v0/voice/sessions"))
        .bearer_auth(&bearer)
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-i2-post-revoke-003",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sess_post_revoke["capabilities"]["screenControl"], false);
    let _ = http
        .delete(format!(
            "{base_url}/api/v0/voice/sessions/{}",
            sess_post_revoke["id"].as_str().unwrap()
        ))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();

    relay_cancel.cancel();
    let _ = pub_ws.close(None).await;
    let _ = ws2.close(None).await;

    // =========================================================================
    // Scenario 6: Enterprise space strictly keeps `screenControl == false` and
    //             rejects `screen_control.set` with `screen_space_unsupported`
    //             even when a desktop host machine is enrolled & online!
    // =========================================================================
    let hub_app = Router::new()
        .route(
            "/api/v1/models/workspace-policy",
            get(|| async {
                Json(json!({
                    "policyConfirmed": true,
                    "enabledCapabilities": ["realtime_voice", "realtime_stt", "realtime_tts"]
                }))
            }),
        )
        .route(
            "/api/v1/models/authorize-invocation",
            post(|Json(body): Json<Value>| async move {
                let slot = body["capabilitySlot"].as_str().unwrap_or("");
                Json(json!({
                    "gatewayUrl": "http://127.0.0.1:19999/hub-gw",
                    "executionLease": format!("lease-{slot}-i2"),
                    "invocationToken": format!("tok-{slot}-i2"),
                }))
            }),
        );
    let hub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_addr = hub_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(hub_listener, hub_app).await;
    });

    let ent_tmp = TempDir::new().unwrap();
    let mut ent_cfg = ServerConfig::for_tests(ent_tmp.path().to_path_buf());
    ent_cfg.space_env.server_kind = ServerKind::EnterpriseEmployeeInstance;
    ent_cfg.space_env.space_type = SpaceType::Enterprise;
    ent_cfg.space_env.enterprise_id = Some("ent-i2-001".to_owned());
    ent_cfg.space_env.hub_url = Some(format!("http://{hub_addr}"));
    ent_cfg.space_env.hub_instance_token = Some("hub-i2-tok".to_owned());
    ent_cfg.extra_mandatory_client_capabilities = Vec::new();
    let ent_state = AppState::new(
        pool.clone(),
        ent_cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    ent_state
        .voice
        .set_overrides(VoiceRuntimeOverrides {
            stt_factory: Some(Arc::new(ScriptedSttFactory {
                turns: Arc::new(Mutex::new(VecDeque::new())),
            })),
            tts_factory: Some(Arc::new(FastMockTtsFactory)),
            ..VoiceRuntimeOverrides::default()
        })
        .await;

    let ent_app = build_app(ent_state.clone());
    let ent_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ent_addr = ent_listener.local_addr().unwrap();
    let ent_base = format!("http://{ent_addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(ent_listener, ent_app.into_make_service()).await;
    });

    let (_ent_uid, ent_bearer, ent_bot_id, ent_chan_id) =
        seed_user_bot_channel(&pool, "i2-enterprise-emp", "enterprise").await;

    // Enroll & connect a desktop host machine in enterprise space + grant it
    let ent_caps = common::ENTERPRISE_CAPS_HEADER;
    let ent_machine_id = Uuid::now_v7();
    let ent_host = MachineEnrollmentClient::new(&ent_base)
        .unwrap()
        .with_client_capabilities(ent_caps);
    let _ = ent_host
        .enroll(
            &ent_bearer,
            &EnrollRequestPayload {
                machine_id: ent_machine_id,
                label: "Enterprise Laptop".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _ = ent_host.connect().await.unwrap();
    let ent_grant_resp = http
        .post(format!("{ent_base}/api/v0/host-machine-grants"))
        .bearer_auth(&ent_bearer)
        .header("x-botseat-client-capabilities", ent_caps)
        .json(&json!({
            "machineId": ent_machine_id,
            "scopeType": "bot",
            "scopeId": ent_bot_id.to_string(),
            "allowedCapabilities": ["HostScreen"],
            "allowScreenControl": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ent_grant_resp.status(), StatusCode::OK);
    assert!(ent_state.host_bridge.relay.is_online(ent_machine_id).await);

    // Enterprise settings MUST report `capabilities.screenControl == false`
    let ent_settings: Value = http
        .get(format!("{ent_base}/api/v0/server-settings/voice"))
        .bearer_auth(&ent_bearer)
        .header("x-botseat-client-capabilities", ent_caps)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ent_settings["workspaceScope"], "enterprise");
    assert_eq!(ent_settings["capabilities"]["screenControl"], false);

    // Enterprise voice session ticket MUST report `capabilities.screenControl == false`
    let ent_sess_resp = http
        .post(format!("{ent_base}/api/v0/voice/sessions"))
        .bearer_auth(&ent_bearer)
        .header("x-botseat-client-capabilities", ent_caps)
        .json(&json!({
            "botId": ent_bot_id,
            "channelId": ent_chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "ent-i2-mac-001",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ent_sess_resp.status(), StatusCode::CREATED);
    let ent_sess: Value = ent_sess_resp.json().await.unwrap();
    assert_eq!(ent_sess["capabilities"]["screenControl"], false);

    // Enterprise WS MUST NOT negotiate `screenControl` and MUST reject `screen_control.set`
    // with `screen_space_unsupported`!
    let ent_sid = ent_sess["id"].as_str().unwrap().to_owned();
    let mut ent_ws = connect_voice_ws(&ent_base, &ent_sess).await;
    let ent_feats = send_voice_hello_and_wait_ready(&mut ent_ws, &ent_sid).await;
    assert!(!ent_feats.contains(&VoiceFeature::ScreenControl));

    ent_ws
        .send(TungMsg::Text(
            serde_json::to_string(&VoiceClientEnvelope {
                version: 1,
                session_id: ent_sid.clone(),
                sequence: 2,
                payload: VoiceClientPayload::ScreenControlSet {
                    enabled: true,
                    machine_id: Some(ent_machine_id.to_string()),
                    instant_commands: None,
                },
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let mut saw_ent_unsupported = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(TungMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(2), ent_ws.next()).await
        {
            let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
            if let VoiceServerPayload::ScreenControlState {
                enabled,
                state,
                reason_code,
                ..
            } = env.payload
            {
                assert!(!enabled);
                assert_eq!(state, ScreenControlStateKind::Off);
                assert_eq!(reason_code.as_deref(), Some("screen_space_unsupported"));
                saw_ent_unsupported = true;
                break;
            }
        }
    }
    assert!(saw_ent_unsupported);
    let _ = ent_ws.close(None).await;
}
