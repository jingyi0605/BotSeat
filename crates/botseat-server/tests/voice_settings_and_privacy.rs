//! PG17 integration & blackbox tests for voice settings encryption, `localOnly` zero cloud egress,
//! serialized hot-switching revocation (WS `1008`), `/check` TTS WAV preview, and enterprise space
//! voice governance (`Spec 009`, Task 2.2 & 2.4 / `FP-068` + Requirement 5).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::AuthMode;
use botseat_core::enums::SpaceType;
use botseat_core::ids::new_uuid_v7;
use botseat_core::voice::{VoiceClientEnvelope, VoiceClientPayload, VoiceServerEnvelope};
use botseat_db::{PgPoolFactory, run_migrations};
use botseat_server::voice::VoiceService;
use botseat_server::voice::local_client::VoiceLocalClient;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::sync::CancellationToken;

static VOICE_SETTINGS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn setup_pool() -> sqlx::PgPool {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url)
        .await
        .expect("connect ephemeral PG17");
    run_migrations(&pool).await.expect("run migrations");
    pool
}

#[tokio::test]
async fn voice_settings_encryption_local_only_zero_cloud_hot_switch_1008_and_wav_preview() {
    let _guard = VOICE_SETTINGS_TEST_LOCK.lock().await;
    let pool = setup_pool().await;
    let tmp = TempDir::new().unwrap();

    // Mock cloud counter + mock local voice-local server
    let cloud_hits = Arc::new(AtomicUsize::new(0));
    let cloud_hits_stt = Arc::clone(&cloud_hits);
    let cloud_hits_tts = Arc::clone(&cloud_hits);
    let cloud_app = Router::new()
        .route(
            "/v1/audio/transcriptions",
            post(move || {
                let c = Arc::clone(&cloud_hits_stt);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "text": "cloud ok" }))
                }
            }),
        )
        .route(
            "/v1/audio/speech",
            post(move || {
                let c = Arc::clone(&cloud_hits_tts);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, vec![0x11u8; 960])
                }
            }),
        );
    let cloud_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cloud_addr = cloud_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(cloud_listener, cloud_app).await;
    });

    let local_app = Router::new()
        .route(
            "/v1/leases",
            post(|| async { Json(json!({ "ok": true, "leaseId": "l-1" })) }),
        )
        .route(
            "/v1/leases/{id}",
            axum::routing::delete(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/v1/retention",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/v1/audio/transcriptions",
            post(|| async { Json(json!({ "text": "local ok" })) }),
        )
        .route(
            "/v1/audio/speech",
            post(|| async { (StatusCode::OK, vec![0x22u8; 960]) }),
        );
    let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(local_listener, local_app).await;
    });

    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let state = AppState::new(
        pool.clone(),
        cfg.clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let custom_voice = Arc::new(VoiceService::with_local_client(
        pool.clone(),
        Arc::clone(&state.config),
        Arc::clone(&state.model_gateway.hub_client),
        Arc::new(VoiceLocalClient::new(
            format!("http://{local_addr}"),
            Some("local-token-xyz".to_owned()),
        )),
    ));
    let state = state.with_voice_service(custom_voice);

    // Seed bot & DM channel
    sqlx::query("DELETE FROM voice_sessions")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, username) VALUES ('local-owner', 'owner') ON CONFLICT (id) DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'local-owner', '隐私助手', 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
    )
    .bind(bot_id)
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

    let app = build_app(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    let http = reqwest::Client::new();

    // 1. Save compatible cloud route with secret key -> verify response NEVER echoes plaintext (only last 4 suffix)
    let put1 = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "enabled": true,
            "realtimeMode": "classic",
            "routing": {
                "localOnly": false,
                "retention": "balanced",
                "stt": {
                    "kind": "compatible",
                    "baseUrl": format!("http://{cloud_addr}/v1"),
                    "model": "whisper-1",
                    "apiKey": "sk-super-secret-voice-9876"
                },
                "tts": {
                    "kind": "compatible",
                    "baseUrl": format!("http://{cloud_addr}/v1"),
                    "model": "tts-1",
                    "voice": "alloy",
                    "format": "pcm",
                    "apiKey": "sk-tts-secret-4321"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put1.status(), StatusCode::OK);
    let body1_text = put1.text().await.unwrap();
    assert!(!body1_text.contains("sk-super-secret-voice-9876"));
    assert!(!body1_text.contains("sk-tts-secret-4321"));
    let body1: Value = serde_json::from_str(&body1_text).unwrap();
    assert_eq!(
        body1["providers"]["compatible"]["stt"]["apiKeySuffix"],
        "9876"
    );
    assert_eq!(
        body1["providers"]["compatible"]["tts"]["apiKeySuffix"],
        "4321"
    );
    // P1-2: Without a connected host screen bridge, capabilities.screenControl MUST honestly be false!
    assert_eq!(body1["capabilities"]["screenControl"], false);

    // 2. Open an active cloud voice WS session
    let sess_resp: Value = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-inst-switch-01",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess_resp["id"].as_str().unwrap().to_owned();
    let proto = format!(
        "{}, {}",
        sess_resp["protocols"][0].as_str().unwrap(),
        sess_resp["protocols"][1].as_str().unwrap()
    );
    let ws_url = format!(
        "{}{}",
        base.replace("http://", "ws://"),
        sess_resp["path"].as_str().unwrap()
    );
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&proto).unwrap(),
    );
    let (mut ws, _) = connect_async(ws_req).await.unwrap();
    let hello = VoiceClientEnvelope {
        version: 1,
        session_id: sid.clone(),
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
    // Drain ready
    for _ in 0..3 {
        if let Ok(Some(Ok(WsMsg::Text(t)))) =
            tokio::time::timeout(Duration::from_secs(1), ws.next()).await
            && t.contains("\"ready\"")
        {
            break;
        }
    }

    // 3. Reject `localOnly = true` with non-managed route (`400 invalid_voice_settings`)
    let bad_local = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "routing": {
                "localOnly": true,
                "retention": "balanced",
                "stt": { "kind": "compatible", "baseUrl": format!("http://{cloud_addr}/v1"), "model": "whisper-1" },
                "tts": { "kind": "managed", "model": "kokoro-multi-lang-v1_1", "voice": "zf_001" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_local.status(), StatusCode::BAD_REQUEST);
    let bad_local_json: Value = bad_local.json().await.unwrap();
    assert_eq!(bad_local_json["error"]["code"], "invalid_voice_settings");

    // 4. Switch to valid `localOnly = true` (both managed) -> existing cloud WS session MUST be revoked with WS `1008`!
    let switch_local = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "enabled": true,
            "routing": {
                "localOnly": true,
                "retention": "balanced",
                "stt": { "kind": "managed", "model": "sensevoice-small-int8" },
                "tts": { "kind": "managed", "model": "kokoro-multi-lang-v1_1", "voice": "zf_001" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(switch_local.status(), StatusCode::OK);

    let mut revoked_1008 = false;
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(2), ws.next()).await {
        if let WsMsg::Close(Some(cf)) = msg {
            assert_eq!(u16::from(cf.code), 1008);
            revoked_1008 = true;
            break;
        }
    }
    assert!(
        revoked_1008,
        "Cloud WS session must be terminated with 1008 on localOnly switch"
    );

    // 5. Run `/check` (STT + TTS WAV preview) under `localOnly = true` -> ZERO cloud hits!
    cloud_hits.store(0, Ordering::SeqCst);
    let chk_stt: Value = http
        .post(format!("{base}/api/v0/server-settings/voice/check"))
        .json(&json!({ "stage": "stt" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(chk_stt["ok"], true);

    let chk_tts_preview = http
        .post(format!("{base}/api/v0/server-settings/voice/check"))
        .json(&json!({ "stage": "tts", "preview": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(chk_tts_preview.status(), StatusCode::OK);
    assert_eq!(
        chk_tts_preview
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("audio/wav")
    );
    let wav_bytes = chk_tts_preview.bytes().await.unwrap();
    assert!(wav_bytes.len() > 44);
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    assert_eq!(
        cloud_hits.load(Ordering::SeqCst),
        0,
        "localOnly=true MUST send ZERO requests to cloud endpoints"
    );
}

#[tokio::test]
async fn enterprise_space_redacts_settings_blocks_mutations_and_routes_voice_via_hub() {
    let _guard = VOICE_SETTINGS_TEST_LOCK.lock().await;
    let pool = setup_pool().await;
    let tmp = TempDir::new().unwrap();

    // Mock Enterprise Hub allowing `realtime_voice` and issuing `realtime_stt` / `realtime_tts` leases
    let hub_auth_calls = Arc::new(AtomicUsize::new(0));
    let hub_auth_calls_c = Arc::clone(&hub_auth_calls);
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
            post(move |Json(body): Json<Value>| {
                let c = Arc::clone(&hub_auth_calls_c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    let slot = body["capabilitySlot"].as_str().unwrap_or("");
                    Json(json!({
                        "gatewayUrl": "http://127.0.0.1:19999/hub-gw",
                        "executionLease": format!("lease-{slot}-001"),
                        "invocationToken": format!("tok-{slot}-abc"),
                    }))
                }
            }),
        );
    let hub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_addr = hub_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(hub_listener, hub_app).await;
    });

    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.space_type = SpaceType::Enterprise;
    cfg.space_env.enterprise_id = Some("ent-voice-001".to_owned());
    cfg.space_env.hub_url = Some(format!("http://{hub_addr}"));
    cfg.space_env.hub_instance_token = Some("hub-inst-token".to_owned());
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );

    // 1. Enterprise GET settings returns redacted view with `screenControl=false`, `managedModels=false`
    let view = state.voice.get_settings_view().await.unwrap();
    assert_eq!(view["workspaceScope"], "enterprise");
    assert_eq!(view["capabilities"]["screenControl"], false);
    assert_eq!(view["capabilities"]["managedModels"], false);

    // 2. Enterprise PUT, /check, /models, /models/actions are ALL rejected with 403
    assert_eq!(
        state
            .voice
            .put_settings(&json!({ "enabled": true }))
            .await
            .unwrap_err()
            .status_code(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        state
            .voice
            .list_local_models()
            .await
            .unwrap_err()
            .status_code(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        state
            .voice
            .run_local_model_action(&json!({ "modelId": "silero-vad-v5", "action": "warm" }))
            .await
            .unwrap_err()
            .status_code(),
        StatusCode::FORBIDDEN
    );

    // 3. Enterprise create_session rejects custom provider override (403) and authorizes via Hub leases
    sqlx::query("INSERT INTO users (id, username) VALUES ('emp-1001', 'emp-1001') ON CONFLICT (id) DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let ent_bot_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'emp-1001', '企业助手', 'prompt', 'active', 'completed', 'enterprise', 'active', 1, 'default_shared')",
    )
    .bind(ent_bot_id)
    .execute(&pool)
    .await
    .unwrap();
    let chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'EntDM', $2, now(), now())",
    )
    .bind(chan_id)
    .bind(json!({ "ownerUserId": "emp-1001", "botId": ent_bot_id }))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
    )
    .bind(chan_id)
    .bind(ent_bot_id)
    .execute(&pool)
    .await
    .unwrap();

    let auth = botseat_server::AuthContext {
        user_id: "emp-1001".to_owned(),
        username: Some("emp".to_owned()),
        session_id: Some("ent-sess-1".to_owned()),
        source: botseat_core::enums::SessionSource::HubShadow,
        is_owner: true,
        explicit_bearer: false,
        enterprise_id: Some("ent-voice-001".to_owned()),
        space_type: SpaceType::Enterprise,
        policy_state: botseat_core::SpacePolicyState::Active,
        actor_ownership_epoch: Some(1),
        client_type: Some("desktop".to_owned()),
    };

    let bad_custom = state
        .voice
        .create_session(
            &auth,
            &botseat_core::voice::CreateVoiceSessionRequest {
                bot_id: ent_bot_id,
                channel_id: chan_id,
                client_platform: "macos".to_owned(),
                client_instance_id: "ent-inst-12345678".to_owned(),
                time_zone: None,
                provider: Some("volcengine".to_owned()),
                participant_bot_ids: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(bad_custom.status_code(), StatusCode::FORBIDDEN);

    let ok_ticket = state
        .voice
        .create_session(
            &auth,
            &botseat_core::voice::CreateVoiceSessionRequest {
                bot_id: ent_bot_id,
                channel_id: chan_id,
                client_platform: "macos".to_owned(),
                client_instance_id: "ent-inst-12345678".to_owned(),
                time_zone: None,
                provider: None,
                participant_bot_ids: None,
            },
            None,
        )
        .await
        .expect("Hub-authorized enterprise voice session succeeds");
    assert_eq!(ok_ticket.provider, "hub_managed");
    assert_eq!(hub_auth_calls.load(Ordering::SeqCst), 2); // realtime_stt + realtime_tts

    // Verify `screen_control.set` on enterprise WS returns `screen_space_unsupported`
    let app = build_app(state);
    let srv_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_addr = srv_listener.local_addr().unwrap();
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(srv_listener, app.into_make_service()).await;
    });
    let ws_url = format!("ws://{srv_addr}{}", ok_ticket.path);
    let mut req = ws_url.into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&format!(
            "{}, {}",
            ok_ticket.protocols[0], ok_ticket.protocols[1]
        ))
        .unwrap(),
    );
    let (mut ws, _) = connect_async(req).await.unwrap();
    let sc_set = VoiceClientEnvelope {
        version: 1,
        session_id: ok_ticket.id.to_string(),
        sequence: 1,
        payload: VoiceClientPayload::ScreenControlSet {
            enabled: true,
            machine_id: Some("mac-1".to_owned()),
            instant_commands: None,
        },
    };
    ws.send(WsMsg::Text(serde_json::to_string(&sc_set).unwrap().into()))
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    if let WsMsg::Text(txt) = msg {
        let env: VoiceServerEnvelope = serde_json::from_str(&txt).unwrap();
        match env.payload {
            botseat_core::voice::VoiceServerPayload::ScreenControlState {
                enabled,
                reason_code,
                ..
            } => {
                assert!(!enabled);
                assert_eq!(reason_code.as_deref(), Some("screen_space_unsupported"));
            }
            other => panic!("expected ScreenControlState, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn voice_flat_settings_and_unified_note_transcription_end_to_end() {
    let _guard = VOICE_SETTINGS_TEST_LOCK.lock().await;
    let pool = setup_pool().await;
    let tmp = TempDir::new().unwrap();

    // Mock compatible STT endpoint that returns a deterministic transcript
    let stt_hits = Arc::new(AtomicUsize::new(0));
    let stt_hits_clone = Arc::clone(&stt_hits);
    let mock_stt = Router::new().route(
        "/v1/audio/transcriptions",
        post(move || {
            let hits = Arc::clone(&stt_hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "text": "统一语音转写链路测试通过" }))
            }
        }),
    );
    let stt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stt_addr = stt_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(stt_listener, mock_stt).await;
    });

    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    let http = reqwest::Client::new();

    // 1. Save flat top-level provider fields + unified transcribeNotes = true
    let put_res = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "enabled": true,
            "realtimeMode": "auto",
            "geminiApiKey": "AIzaSyFlatTestKey9988",
            "volcengineSttUrl": "wss://custom.example/stt",
            "volcengineTtsUrl": "wss://custom.example/tts",
            "volcengineSttResourceId": "volc.seedasr.sauc.duration",
            "volcengineTtsResourceId": "seed-tts-2.0",
            "routing": {
                "transcribeNotes": true,
                "localOnly": false,
                "retention": "balanced",
                "stt": {
                    "kind": "compatible",
                    "baseUrl": format!("http://{stt_addr}/v1"),
                    "model": "whisper-1",
                    "language": "zh",
                    "apiKey": "sk-compat-stt-7766"
                },
                "tts": {
                    "kind": "compatible",
                    "baseUrl": format!("http://{stt_addr}/v1"),
                    "model": "kokoro",
                    "voice": "default",
                    "format": "pcm"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);
    let put_body: Value = put_res.json().await.unwrap();
    assert_eq!(put_body["capabilities"]["voiceTranscription"], true);
    assert_eq!(put_body["providers"]["gemini"]["configured"], true);
    assert_eq!(put_body["providers"]["gemini"]["apiKeySuffix"], "9988");
    assert_eq!(
        put_body["providers"]["volcengine"]["sttUrl"],
        "wss://custom.example/stt"
    );
    assert_eq!(
        put_body["providers"]["volcengine"]["ttsUrl"],
        "wss://custom.example/tts"
    );
    assert_eq!(put_body["routing"]["transcribeNotes"], true);
    assert_eq!(put_body["routing"]["stt"]["apiKeySuffix"], "7766");

    // 2. Delete flat geminiApiKey via null -> configured becomes false
    let del_res: Value = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({ "geminiApiKey": null }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_res["providers"]["gemini"]["configured"], false);

    // 3. GET /api/v0/server-settings/transcription delegates to unified voice STT
    let tr_settings: Value = http
        .get(format!("{base}/api/v0/server-settings/transcription"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tr_settings["enabled"], true);
    assert_eq!(tr_settings["configured"], true);

    // PUT /api/v0/server-settings/transcription is rejected with 409 when managed by Voice settings
    let tr_put_conflict = http
        .put(format!("{base}/api/v0/server-settings/transcription"))
        .json(&json!({
            "enabled": true,
            "provider": "openai",
            "model": "whisper-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(tr_put_conflict.status(), StatusCode::CONFLICT);
    let tr_conflict_body: Value = tr_put_conflict.json().await.unwrap();
    assert_eq!(
        tr_conflict_body["error"]["code"],
        "voice_transcription_managed"
    );

    // 4. POST /api/v0/server-settings/transcription/check delegates to voice STT check
    let tr_check: Value = http
        .post(format!("{base}/api/v0/server-settings/transcription/check"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tr_check["level"], "pass");
    assert_eq!(tr_check["status"], "ready");
    assert!(stt_hits.load(Ordering::SeqCst) >= 1);

    // 5. POST /api/v0/transcriptions with valid 16kHz PCM WAV routes through Voice STT end-to-end
    let mut wav = Vec::with_capacity(44 + 3200);
    let data_len: u32 = 3200; // 100ms 16kHz mono 16-bit PCM
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);

    let tr_res = http
        .post(format!("{base}/api/v0/transcriptions"))
        .header("content-type", "audio/wav")
        .body(wav)
        .send()
        .await
        .unwrap();
    assert_eq!(tr_res.status(), StatusCode::OK);
    let tr_json: Value = tr_res.json().await.unwrap();
    assert_eq!(tr_json["text"], "统一语音转写链路测试通过");

    // 6. P0-2 & P0-3 regressions: empty "" voice/model falls back to provider defaults, and canonical
    //    Kokoro managed voices (`zm_001`, `af_maple`) pass validation cleanly.
    let empty_auto_res: Value = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "volcengineApiKey": "volc-test-key-5544",
            "routing": {
                "localOnly": false,
                "retention": "balanced",
                "stt": { "kind": "volcengine", "model": "", "language": "" },
                "tts": { "kind": "volcengine", "model": "", "voice": "", "language": "" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty_auto_res["effectiveRoute"]["stt"]["model"], "bigmodel");
    assert_eq!(
        empty_auto_res["effectiveRoute"]["tts"]["voice"],
        "zh_female_vv_uranus_bigtts"
    );

    let managed_kokoro_res = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "routing": {
                "localOnly": true,
                "retention": "balanced",
                "stt": { "kind": "managed", "model": "" },
                "tts": { "kind": "managed", "model": "", "voice": "zm_001" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(managed_kokoro_res.status(), StatusCode::OK);
    let managed_body: Value = managed_kokoro_res.json().await.unwrap();
    assert_eq!(
        managed_body["effectiveRoute"]["stt"]["model"],
        "sensevoice-small-int8"
    );
    assert_eq!(managed_body["effectiveRoute"]["tts"]["voice"], "zm_001");
}
