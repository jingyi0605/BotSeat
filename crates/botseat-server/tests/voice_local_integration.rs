//! Integration tests for the real `docker/voice-local/server.py` HTTP service and
//! `botseat-server` proxy endpoints, catalog enforcement, SHA-256 download verification,
//! injection rejection, lease acquire/renew/release, retention (`release`/`balanced`/`resident`),
//! 24kHz WAV/PCM `/v1/audio/speech`, honest `/v1/audio/transcriptions`, and `DELETE /v1/models/:id`
//! (`Spec 009`, Task 2.3 / P0-4).

use std::net::TcpListener as StdTcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use botseat_core::AuthMode;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_db::{PgPoolFactory, run_migrations};
use botseat_server::voice::VoiceService;
use botseat_server::voice::local_client::VoiceLocalClient;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

struct VoiceLocalChild {
    child: Child,
}

impl Drop for VoiceLocalChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find_free_port() -> u16 {
    let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind free port");
    listener.local_addr().unwrap().port()
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

async fn spawn_real_voice_local(
    models_dir: &std::path::Path,
    mirror_dir: &std::path::Path,
    catalog_path: &std::path::Path,
    token: &str,
    enable_test_tone: bool,
) -> (String, VoiceLocalChild) {
    let port = find_free_port();
    let script = workspace_root().join("docker/voice-local/server.py");
    assert!(
        script.is_file(),
        "real voice-local server script must exist at {}",
        script.display()
    );

    let mut cmd = Command::new("python3");
    cmd.arg(&script)
        .env("VOICE_LOCAL_HOST", "127.0.0.1")
        .env("VOICE_LOCAL_PORT", port.to_string())
        .env("VOICE_MODELS_DIR", models_dir)
        .env("VOICE_LOCAL_MIRROR_DIR", mirror_dir)
        .env("VOICE_CATALOG_PATH", catalog_path)
        .env("BOTSEAT_VOICE_LOCAL_TOKEN", token)
        .env_remove("VOICE_LOCAL_TEST_TONE")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if enable_test_tone {
        cmd.env("VOICE_LOCAL_TEST_TONE", "1");
    }
    let child = cmd
        .spawn()
        .expect("spawn real docker/voice-local/server.py");

    let guard = VoiceLocalChild { child };
    let base_url = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();
    for _ in 0..40 {
        if let Ok(r) = http.get(format!("{base_url}/health")).send().await
            && r.status().is_success()
        {
            return (base_url, guard);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("real voice-local server failed to become healthy on {base_url}");
}

#[tokio::test]
async fn voice_local_graceful_unavailable_injection_block_and_lease_lifecycle() {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    let pool = PgPoolFactory::connect_test(&url).await.unwrap();
    run_migrations(&pool).await.unwrap();
    let tmp = TempDir::new().unwrap();

    // 1. When `voice-local` is NOT running, GET /models MUST return 200 `{ available: false, health: "unavailable" }`
    let dead_client = Arc::new(VoiceLocalClient::new("http://127.0.0.1:1".to_owned(), None));
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let state_dead = AppState::new(
        pool.clone(),
        cfg.clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let voice_dead = Arc::new(VoiceService::with_local_client(
        pool.clone(),
        Arc::clone(&state_dead.config),
        Arc::clone(&state_dead.model_gateway.hub_client),
        dead_client,
    ));
    let dead_view = voice_dead.list_local_models().await.unwrap();
    assert_eq!(dead_view["available"], false);
    assert_eq!(dead_view["health"], "unavailable");

    // 2. Stage mirror files & catalog with real SHA-256 checksums (including one intentional bad hash test)
    let models_dir = tmp.path().join("models");
    let mirror_dir = tmp.path().join("mirror");
    std::fs::create_dir_all(mirror_dir.join("sensevoice-small-int8")).unwrap();
    std::fs::create_dir_all(mirror_dir.join("kokoro-multi-lang-v1_1")).unwrap();
    std::fs::create_dir_all(mirror_dir.join("silero-vad-v5")).unwrap();

    let sv_model = b"sensevoice-int8-artifact-payload";
    let sv_tokens = b"0 <blank>\n1 hello\n";
    std::fs::write(
        mirror_dir.join("sensevoice-small-int8/model.int8.onnx"),
        sv_model,
    )
    .unwrap();
    std::fs::write(
        mirror_dir.join("sensevoice-small-int8/tokens.txt"),
        sv_tokens,
    )
    .unwrap();

    let kokoro_model = b"kokoro-onnx-artifact-payload";
    let kokoro_voices = b"kokoro-voices-bin";
    let kokoro_tokens = b"a b c";
    std::fs::write(
        mirror_dir.join("kokoro-multi-lang-v1_1/model.onnx"),
        kokoro_model,
    )
    .unwrap();
    std::fs::write(
        mirror_dir.join("kokoro-multi-lang-v1_1/voices.bin"),
        kokoro_voices,
    )
    .unwrap();
    std::fs::write(
        mirror_dir.join("kokoro-multi-lang-v1_1/tokens.txt"),
        kokoro_tokens,
    )
    .unwrap();

    // Silero artifact intentionally has a mismatched SHA-256 in catalog to verify rejection
    std::fs::write(
        mirror_dir.join("silero-vad-v5/silero_vad.onnx"),
        b"corrupted-silero-bytes",
    )
    .unwrap();

    let catalog_path = tmp.path().join("catalog.json");
    std::fs::write(
        &catalog_path,
        serde_json::to_vec_pretty(&json!({
            "catalogVersion": "2026.12.15-v1",
            "models": [
                {
                    "id": "sensevoice-small-int8",
                    "stage": "stt",
                    "displayName": "SenseVoice Small (INT8)",
                    "sizeBytes": sv_model.len() + sv_tokens.len(),
                    "requiredFiles": ["model.int8.onnx", "tokens.txt"],
                    "files": [
                        { "name": "model.int8.onnx", "sha256": sha256_hex(sv_model), "url": null },
                        { "name": "tokens.txt", "sha256": sha256_hex(sv_tokens), "url": null }
                    ],
                    "verified": true
                },
                {
                    "id": "whisper-large-v3-turbo-int8",
                    "stage": "stt",
                    "displayName": "Whisper Large V3 Turbo (INT8)",
                    "sizeBytes": 560000000,
                    "requiredFiles": ["encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"],
                    "files": [
                        { "name": "encoder.int8.onnx", "sha256": null, "url": null },
                        { "name": "decoder.int8.onnx", "sha256": null, "url": null },
                        { "name": "tokens.txt", "sha256": null, "url": null }
                    ],
                    "verified": false
                },
                {
                    "id": "kokoro-multi-lang-v1_1",
                    "stage": "tts",
                    "displayName": "Kokoro Multi-Lang v1.1",
                    "sizeBytes": kokoro_model.len() + kokoro_voices.len() + kokoro_tokens.len(),
                    "requiredFiles": ["model.onnx", "voices.bin", "tokens.txt"],
                    "files": [
                        { "name": "model.onnx", "sha256": sha256_hex(kokoro_model), "url": null },
                        { "name": "voices.bin", "sha256": sha256_hex(kokoro_voices), "url": null },
                        { "name": "tokens.txt", "sha256": sha256_hex(kokoro_tokens), "url": null }
                    ],
                    "verified": true
                },
                {
                    "id": "silero-vad-v5",
                    "stage": "vad",
                    "displayName": "Silero VAD v5",
                    "sizeBytes": 22,
                    "requiredFiles": ["silero_vad.onnx"],
                    "files": [
                        { "name": "silero_vad.onnx", "sha256": "0000000000000000000000000000000000000000000000000000000000000000", "url": null }
                    ],
                    "verified": false
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let token = "secret-local-tok";
    // Start default production-mode voice-local WITHOUT `VOICE_LOCAL_TEST_TONE=1`
    let (local_url, _child_guard) =
        spawn_real_voice_local(&models_dir, &mirror_dir, &catalog_path, token, false).await;
    let http = reqwest::Client::new();

    // 3. Direct contract verification against real `docker/voice-local/server.py`
    // 3a. /health works without auth; /v1/models requires bearer token
    let health: Value = http
        .get(format!("{local_url}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");
    let unauth = http
        .get(format!("{local_url}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 3b. Uninstalled model audio endpoints return honest 503 voice_model_not_ready
    let speech_uninstalled = http
        .post(format!("{local_url}/v1/audio/speech"))
        .bearer_auth(token)
        .json(&json!({ "model": "kokoro-multi-lang-v1_1", "input": "你好", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    assert_eq!(speech_uninstalled.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 3c. SHA-256 mismatch rejected with 422 and leaves model uninstalled
    let bad_sha = http
        .post(format!("{local_url}/v1/models/download"))
        .bearer_auth(token)
        .json(&json!({ "modelId": "silero-vad-v5" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_sha.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bad_sha_json: Value = bad_sha.json().await.unwrap();
    assert_eq!(
        bad_sha_json["error"]["code"],
        "voice_model_checksum_mismatch"
    );
    assert!(!models_dir.join("silero-vad-v5/silero_vad.onnx").exists());

    // 3d. Unprovisioned offline model returns honest 503 voice_model_download_unavailable
    let missing_dl = http
        .post(format!("{local_url}/v1/models/download"))
        .bearer_auth(token)
        .json(&json!({ "modelId": "whisper-large-v3-turbo-int8" }))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_dl.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 3e. Valid SHA-256 downloads install sensevoice & kokoro cleanly
    for mid in ["sensevoice-small-int8", "kokoro-multi-lang-v1_1"] {
        let dl = http
            .post(format!("{local_url}/v1/models/download"))
            .bearer_auth(token)
            .json(&json!({ "modelId": mid }))
            .send()
            .await
            .unwrap();
        assert_eq!(dl.status(), StatusCode::OK);
        assert!(
            models_dir
                .join(mid)
                .join(".verified-manifest.json")
                .is_file()
        );
    }

    // 3f. R-1: Default (WITHOUT `VOICE_LOCAL_TEST_TONE=1`) `/v1/audio/speech` MUST honestly return
    //     503 `voice_local_tts_runtime_unavailable` instead of fabricating harmonic sine audio!
    let tts_default = http
        .post(format!("{local_url}/v1/audio/speech"))
        .bearer_auth(token)
        .json(&json!({ "model": "kokoro-multi-lang-v1_1", "input": "你好 BotSeat 本地语音", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    assert_eq!(tts_default.status(), StatusCode::SERVICE_UNAVAILABLE);
    let tts_default_json: Value = tts_default.json().await.unwrap();
    assert_eq!(
        tts_default_json["error"]["code"],
        "voice_local_tts_runtime_unavailable"
    );

    // 3f-2. With explicit `VOICE_LOCAL_TEST_TONE=1`, `/v1/audio/speech` returns valid 24kHz 16-bit mono WAV
    let (tone_url, _tone_guard) =
        spawn_real_voice_local(&models_dir, &mirror_dir, &catalog_path, token, true).await;
    let wav_resp = http
        .post(format!("{tone_url}/v1/audio/speech"))
        .bearer_auth(token)
        .json(&json!({ "model": "kokoro-multi-lang-v1_1", "input": "你好 BotSeat 本地语音", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    assert_eq!(wav_resp.status(), StatusCode::OK);
    let wav_bytes = wav_resp.bytes().await.unwrap();
    assert!(wav_bytes.len() > 44);
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    let channels = u16::from_le_bytes([wav_bytes[22], wav_bytes[23]]);
    let sample_rate =
        u32::from_le_bytes([wav_bytes[24], wav_bytes[25], wav_bytes[26], wav_bytes[27]]);
    let bits_per_sample = u16::from_le_bytes([wav_bytes[34], wav_bytes[35]]);
    assert_eq!(channels, 1);
    assert_eq!(sample_rate, 24_000);
    assert_eq!(bits_per_sample, 16);

    // 3g. Real `/v1/audio/transcriptions` verifies installed model & audio, returning honest 503 if sherpa-onnx absent
    let stt_resp = http
        .post(format!("{local_url}/v1/audio/transcriptions"))
        .bearer_auth(token)
        .header("content-type", "audio/wav")
        .body(wav_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(stt_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let stt_json: Value = stt_resp.json().await.unwrap();
    assert_eq!(
        stt_json["error"]["code"],
        "voice_local_asr_runtime_unavailable"
    );

    // 3h. Lease acquire -> renew -> release + retention (`resident` vs `release`)
    let lease_acq: Value = http
        .post(format!("{local_url}/v1/leases"))
        .bearer_auth(token)
        .json(&json!({ "modelId": "kokoro-multi-lang-v1_1", "ttlSeconds": 30 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let lease_id = lease_acq["leaseId"].as_str().unwrap().to_owned();
    assert_eq!(lease_acq["activeLeases"], 1);

    let renew = http
        .post(format!("{local_url}/v1/leases/{lease_id}/renew"))
        .bearer_auth(token)
        .json(&json!({ "ttlSeconds": 60 }))
        .send()
        .await
        .unwrap();
    assert_eq!(renew.status(), StatusCode::OK);

    // Under `resident`, releasing lease keeps memoryStatus = "ready"
    http.post(format!("{local_url}/v1/retention"))
        .bearer_auth(token)
        .json(&json!({ "retention": "resident" }))
        .send()
        .await
        .unwrap();
    let rel_res: Value = http
        .delete(format!("{local_url}/v1/leases/{lease_id}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rel_res["activeLeases"], 0);
    assert_eq!(rel_res["memoryStatus"], "ready");

    // 4. Wire real `voice-local` into `botseat-server` proxy & session lifecycle
    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let voice_live = Arc::new(VoiceService::with_local_client(
        pool.clone(),
        Arc::clone(&state.config),
        Arc::clone(&state.model_gateway.hub_client),
        Arc::new(VoiceLocalClient::new(
            local_url.clone(),
            Some(token.to_owned()),
        )),
    ));
    let state = state.with_voice_service(voice_live);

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
        "INSERT INTO bots (id, owner_user_id, name, instructions, status, onboarding_status, space_type, enterprise_lifecycle, ownership_epoch, environment_mode) VALUES ($1, 'local-owner', '本地语音助手', 'prompt', 'active', 'completed', 'personal', 'active', 1, 'default_shared')",
    )
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();
    let chan_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, metadata, created_at, updated_at) VALUES ($1, 'bot_dm', 'LocalDM', $2, now(), now())",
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

    let app = build_app(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        use axum::ServiceExt;
        let _ = axum::serve(listener, app.into_make_service()).await;
    });

    // Reject injection attempts (`url`, `path`, `modelsDir`) & unknown model ID
    for bad_body in [
        json!({ "modelId": "sensevoice-small-int8", "action": "download", "url": "https://evil.invalid/m.onnx" }),
        json!({ "modelId": "sensevoice-small-int8", "action": "warm", "path": "/etc/passwd" }),
        json!({ "modelId": "sensevoice-small-int8", "action": "warm", "modelsDir": "/tmp" }),
    ] {
        let r = http
            .post(format!(
                "{base}/api/v0/server-settings/voice/models/actions"
            ))
            .json(&bad_body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    let unknown = http
        .post(format!(
            "{base}/api/v0/server-settings/voice/models/actions"
        ))
        .json(&json!({ "modelId": "unknown-model-xyz", "action": "download" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    // Configure managed localOnly routing (`retention: release`) & create session -> acquires real leases!
    let put = http
        .put(format!("{base}/api/v0/server-settings/voice"))
        .json(&json!({
            "enabled": true,
            "routing": {
                "localOnly": true,
                "retention": "release",
                "stt": { "kind": "managed", "model": "sensevoice-small-int8" },
                "tts": { "kind": "managed", "model": "kokoro-multi-lang-v1_1", "voice": "zf_001" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK);

    let sess: Value = http
        .post(format!("{base}/api/v0/voice/sessions"))
        .json(&json!({
            "botId": bot_id,
            "channelId": chan_id,
            "clientPlatform": "macos",
            "clientInstanceId": "mac-local-inst-001",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = sess["id"].as_str().unwrap();

    // Unload & DELETE while active lease is held -> MUST return 409 `voice_model_in_use`!
    let unload_busy = http
        .post(format!(
            "{base}/api/v0/server-settings/voice/models/actions"
        ))
        .json(&json!({ "modelId": "sensevoice-small-int8", "action": "unload" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unload_busy.status(), StatusCode::CONFLICT);
    let busy_json: Value = unload_busy.json().await.unwrap();
    assert_eq!(busy_json["error"]["code"], "voice_model_in_use");

    let delete_busy = http
        .delete(format!("{local_url}/v1/models/sensevoice-small-int8"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(delete_busy.status(), StatusCode::CONFLICT);

    // DELETE session -> releases real leases -> under `release`, memoryStatus immediately becomes `unloaded`,
    // and both unload (202) and DELETE /v1/models/:id (200) succeed!
    let del = http
        .delete(format!("{base}/api/v0/voice/sessions/{sid}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);

    let models_after: Value = http
        .get(format!("{local_url}/v1/models"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sv_after = models_after["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "sensevoice-small-int8")
        .unwrap();
    assert_eq!(sv_after["activeLeases"], 0);
    assert_eq!(sv_after["memoryStatus"], "unloaded");

    let unload_ok = http
        .post(format!(
            "{base}/api/v0/server-settings/voice/models/actions"
        ))
        .json(&json!({ "modelId": "sensevoice-small-int8", "action": "unload" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unload_ok.status(), StatusCode::ACCEPTED);

    let delete_ok = http
        .delete(format!("{local_url}/v1/models/sensevoice-small-int8"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(delete_ok.status(), StatusCode::OK);
    assert!(!models_dir.join("sensevoice-small-int8").exists());
}
