//! End-to-end blackbox parity tests for Spec 008 (`FP-060` .. `FP-066`) in personal space:
//! 38 presets, provider CRUD + model discovery + live SSE probe + active-provider delete guard,
//! 5-state OAuth/DPoP sessions, web provider advisory-lock round-robin, image generation test +
//! `assets` SHA-256 dedup, offline voice-note transcription (concurrency=2, secret isolation,
//! FFmpeg whitelist), real `/api/internal/acp-model-proxy/*` forwarding, and 4-dim usage conservation.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::AuthMode;
use botseat_core::enums::{AccountingStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::image_generation::ImageMagicFormat;
use botseat_core::model_governance::{
    PersonalTokenUsageDetailsView, verify_four_dimension_conservation,
};
use botseat_db::{
    InferenceProviderRepo, ModelUsageRepo, PgPoolFactory, run_migrations,
    validate_test_database_url,
};
use botseat_messaging::{AccountHealthState, AccountSlot, OAuthProviderConfig};
use botseat_server::model_gateway::{
    decode_audio_to_pcm_chunks_whitelisted, pcm_s16le_to_wav_bytes, store_generated_image_as_asset,
};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use botseat_worker::{UsageProjectionService, UsageReportedEvent};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
];

async fn isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_bb8_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    let rep = run_migrations(&pool).await.unwrap();
    assert_eq!(rep.table_count, 83);
    pool
}

async fn start_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn resp_json(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 10 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn build_personal_state(pool: PgPool, tmp: &TempDir) -> AppState {
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn spec008_personal_end_to_end_llm_web_image_transcription_acp_and_usage() {
    let pool = isolated_pool().await;
    let tmp = TempDir::new().unwrap();
    let state = build_personal_state(pool.clone(), &tmp);
    let app = build_app(state.clone());

    let slow_stt_hits = Arc::new(AtomicUsize::new(0));
    let slow_counter = Arc::clone(&slow_stt_hits);
    let slot1_hits = Arc::new(AtomicUsize::new(0));
    let slot1_counter = Arc::clone(&slot1_hits);
    let slot2_hits = Arc::new(AtomicUsize::new(0));
    let slot2_counter = Arc::clone(&slot2_hits);
    let oauth_dpop_hits = Arc::new(AtomicUsize::new(0));
    let oauth_dpop_counter = Arc::clone(&oauth_dpop_hits);

    // Unified local Mock upstream for LLM, AccountPool Failover, OAuth/DPoP, Image, and Transcription
    let mock_router = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                Json(json!({
                    "data": [
                        { "id": "gpt-5", "context_length": 128000 },
                        { "id": "text-embedding-3-small" }
                    ]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let s1 = Arc::clone(&slot1_counter);
                let s2 = Arc::clone(&slot2_counter);
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth == "Bearer sk-slot-1-limited" {
                        s1.fetch_add(1, Ordering::SeqCst);
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::CONTENT_TYPE, "application/json")],
                            Body::from(r#"{"error":{"message":"rate limit exceeded"}}"#),
                        );
                    }
                    if auth == "Bearer sk-slot-2-healthy" {
                        s2.fetch_add(1, Ordering::SeqCst);
                    } else {
                        assert_eq!(auth, "Bearer sk-personal-live");
                    }

                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    if parsed.get("stream").and_then(Value::as_bool) == Some(true) {
                        // True split-chunk SSE stream: finish_reason first, separate trailing usage chunk
                        let sse = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            Body::from(sse),
                        )
                    } else {
                        // Non-streaming ACP proxy call
                        let resp = json!({
                            "id": "chatcmpl-acp-1",
                            "choices": [{ "message": { "role": "assistant", "content": "ACP proxied reply" } }],
                            "usage": { "prompt_tokens": 111, "completion_tokens": 22 }
                        });
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            Body::from(resp.to_string()),
                        )
                    }
                }
            }),
        )
        .route(
            "/oauth/token",
            post(move |headers: axum::http::HeaderMap, body: String| {
                let c = Arc::clone(&oauth_dpop_counter);
                async move {
                    assert!(
                        headers.get("dpop").is_some(),
                        "google-ai-ultra OAuth token exchange MUST include RFC 9449 DPoP proof"
                    );
                    assert!(
                        body.contains("code=oauth-code-ok") && body.contains("code_verifier="),
                        "OAuth exchange body must contain authorization code and PKCE code_verifier: {body}"
                    );
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "access_token": "real-dpop-access-token",
                        "refresh_token": "real-dpop-refresh-token",
                        "expires_in": 3600,
                        "scope": "openid email https://www.googleapis.com/auth/peruserquota"
                    }))
                }
            }),
        )
        .route(
            "/v1/images/generations",
            post(|| async {
                Json(json!({ "data": [{ "b64_json": STANDARD.encode(TINY_PNG) }] }))
            }),
        )
        .route(
            "/v1/images/edits",
            post(|| async {
                Json(json!({ "data": [{ "b64_json": STANDARD.encode(TINY_PNG) }] }))
            }),
        )
        .route(
            "/stt/audio/transcriptions",
            post(move || {
                let c = Arc::clone(&slow_counter);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        // Hold briefly so 3rd concurrent request hits `429 transcription_busy`
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Json(json!({ "text": "hello from offline voice note" }))
                }
            }),
        );
    let mock_base = start_mock(mock_router).await;

    // 1. FP-061: 38 declarative presets
    let presets_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v0/inference-provider-presets")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(presets_resp.status(), StatusCode::OK);
    let presets = resp_json(presets_resp).await;
    assert_eq!(presets.as_array().unwrap().len(), 38);

    // 2. Add custom provider -> discovers only chat model `gpt-5` (filters embedding)
    let add_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/inference-providers")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Local Mock",
                        "apiFormat": "openai-completions",
                        "baseUrl": format!("{mock_base}/v1"),
                        "apiKey": "sk-personal-live"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_resp.status(), StatusCode::CREATED);
    let added = resp_json(add_resp).await;
    assert_eq!(added["id"], "custom-local-mock");
    assert_eq!(added["models"].as_array().unwrap().len(), 1);
    assert_eq!(added["models"][0]["id"], "gpt-5");

    // 3. Save active inference selection + run live probe + verify active delete returns 409
    let save_inf = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/server-settings/inference")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "providerId": "custom-local-mock",
                        "modelId": "gpt-5",
                        "reasoning": "high",
                        "contextWindowLimit": 64000,
                        "compactionThresholdPercent": 85
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_inf.status(), StatusCode::OK);

    let probe_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/server-settings/inference/test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), StatusCode::OK);
    let probe = resp_json(probe_resp).await;
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["modelId"], "gpt-5");

    let del_active = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/inference-custom-providers/custom-local-mock")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_active.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(del_active).await["error"]["code"],
        "provider_in_use"
    );

    // 4. FP-062: 5-state OAuth/DPoP auth session (`google-ai-ultra`, `poweredBy: "pi"`)
    // Point `google-ai-ultra` OAuth token endpoint to our local Mock OAuth Server (validates PKCE + DPoP + peruserquota!)
    state
        .model_gateway
        .auth_sessions
        .set_oauth_provider_override(OAuthProviderConfig {
            provider_id: "google-ai-ultra".to_owned(),
            authorize_url: format!("{mock_base}/oauth/authorize"),
            token_url: format!("{mock_base}/oauth/token"),
            client_id: "test-google-ultra-client".to_owned(),
            scopes: "openid email https://www.googleapis.com/auth/peruserquota".to_owned(),
            default_redirect_uri: "http://127.0.0.1:1455/callback".to_owned(),
            use_dpop: true,
            required_scope: Some("peruserquota".to_owned()),
            token_body_json: false,
            powered_by: Some("pi".to_owned()),
        })
        .await;

    let start_auth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/inference-providers/google-ai-ultra/auth-sessions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "method": "oauth" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_auth.status(), StatusCode::CREATED);
    let session = resp_json(start_auth).await;
    assert_eq!(session["status"], "waiting");
    assert_eq!(session["poweredBy"], "pi");
    assert!(
        session["authorizationUrl"]
            .as_str()
            .unwrap()
            .contains("code_challenge_method=S256")
    );
    let sid = session["sessionId"].as_str().unwrap().to_owned();

    let resp_auth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/inference-provider-auth-sessions/{sid}/respond"
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "value": "oauth-code-ok" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_auth.status(), StatusCode::OK);
    assert_eq!(resp_json(resp_auth).await["status"], "connected");
    assert_eq!(oauth_dpop_hits.load(Ordering::SeqCst), 1);

    // 4b. FP-062: Persistent PG17 AccountPool failover across 2 slots (slot 1 -> 429, slot 2 -> 200)
    let add_pool_prov = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/inference-providers")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Pooled Mock",
                        "apiFormat": "openai-completions",
                        "baseUrl": format!("{mock_base}/v1"),
                        "skipDiscovery": true,
                        "models": [{ "id": "gpt-5", "name": "gpt-5" }],
                        "accountSlots": [
                            AccountSlot {
                                profile_id: "slot-1".to_owned(),
                                provider_id: "custom-pooled-mock".to_owned(),
                                priority: 0,
                                enabled: true,
                                credential_ref: "api_key:sk-slot-1-limited".to_owned(),
                                capabilities: vec![],
                                supports_image_input: true,
                                health_state: AccountHealthState::Healthy,
                                cooldown_until: None,
                                last_error: None,
                            },
                            AccountSlot {
                                profile_id: "slot-2".to_owned(),
                                provider_id: "custom-pooled-mock".to_owned(),
                                priority: 1,
                                enabled: true,
                                credential_ref: "api_key:sk-slot-2-healthy".to_owned(),
                                capabilities: vec![],
                                supports_image_input: true,
                                health_state: AccountHealthState::Healthy,
                                cooldown_until: None,
                                last_error: None,
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_pool_prov.status(), StatusCode::CREATED);

    let pooled_probe1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/server-settings/inference/test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "providerId": "custom-pooled-mock", "modelId": "gpt-5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let p1 = resp_json(pooled_probe1).await;
    assert_eq!(p1["ok"], true);
    assert_eq!(p1["profileId"], "slot-2");
    assert_eq!(slot1_hits.load(Ordering::SeqCst), 1);
    assert_eq!(slot2_hits.load(Ordering::SeqCst), 1);

    // Next call MUST skip cooled-down slot-1 (persisted in PG17) and go straight to slot-2!
    let pooled_probe2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/server-settings/inference/test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "providerId": "custom-pooled-mock", "modelId": "gpt-5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let p2 = resp_json(pooled_probe2).await;
    assert_eq!(p2["ok"], true);
    assert_eq!(p2["profileId"], "slot-2");
    assert_eq!(
        slot1_hits.load(Ordering::SeqCst),
        1,
        "cooled-down slot-1 must stay skipped via PG17 persistence"
    );
    assert_eq!(slot2_hits.load(Ordering::SeqCst), 2);

    let prov_repo = InferenceProviderRepo::new(pool.clone());
    let stored_pooled = prov_repo.get("custom-pooled-mock").await.unwrap().unwrap();
    let slots_json = InferenceProviderRepo::decrypt_account_slots_json(
        &state.config.auth_secret,
        &stored_pooled,
    )
    .unwrap()
    .unwrap();
    let persisted_slots: Vec<AccountSlot> = serde_json::from_value(slots_json).unwrap();
    assert_eq!(
        persisted_slots[0].health_state,
        AccountHealthState::RateLimited
    );

    // 5. FP-063: Web providers schedule save & internal round-robin rotation
    let patch_web = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/server-settings/web-providers")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "search": { "strategy": "round_robin", "providers": ["exa", "brave"], "selected": "exa" },
                        "keys": [
                            { "tool": "search", "provider": "exa", "apiKey": "exa-k-1" },
                            { "tool": "search", "provider": "brave", "apiKey": "brave-k-1" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_web.status(), StatusCode::OK);
    let web_pub = resp_json(patch_web).await;
    assert!(!web_pub.to_string().contains("exa-k-1"));

    let rt1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/internal/web-providers/runtime?tool=search")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rt1.status(), StatusCode::OK);
    assert_eq!(resp_json(rt1).await["providers"][0]["provider"], "exa");

    let rt2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/internal/web-providers/runtime?tool=search")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_json(rt2).await["providers"][0]["provider"], "brave");

    // 6. FP-064: Image generation settings, live generate+edit tests, and `assets` SHA-256 dedup
    let put_img = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/server-settings/image-generation")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "model": { "providerId": "custom-local-mock", "modelId": "gpt-image-1" },
                        "maxCallsPerTurn": 4
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_img.status(), StatusCode::OK);
    let img_cfg = resp_json(put_img).await;
    assert_eq!(img_cfg["effectiveEditModel"]["modelId"], "gpt-image-1");

    for mode in ["generate", "edit"] {
        let t_img = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/server-settings/image-generation/test")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "mode": mode }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(t_img.status(), StatusCode::OK);
        assert_eq!(resp_json(t_img).await["ok"], true);
    }

    let a1 =
        store_generated_image_as_asset(&state, TINY_PNG.to_vec(), ImageMagicFormat::Png, "a.png")
            .await
            .unwrap();
    let a2 =
        store_generated_image_as_asset(&state, TINY_PNG.to_vec(), ImageMagicFormat::Png, "b.png")
            .await
            .unwrap();
    assert_eq!(a1.sha256, a2.sha256);
    assert_eq!(a2.ref_count, 2);

    // 7. FP-065: Transcription config, endpoint secret isolation, concurrency=2 -> 429, FFmpeg playlist rejection
    let put_stt = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/server-settings/transcription")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "provider": "openai-compatible",
                        "baseUrl": format!("{mock_base}/stt"),
                        "model": "gpt-transcribe-mini",
                        "language": "en",
                        "apiKey": "sk-stt-secret-4321"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_stt.status(), StatusCode::OK);
    let stt_pub = resp_json(put_stt).await;
    assert_eq!(stt_pub["hasApiKey"], true);
    assert_eq!(stt_pub["apiKeySuffix"], "4321");

    // Changing baseUrl without new key or clearApiKey MUST fail
    let bad_switch = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/server-settings/transcription")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "provider": "openai-compatible",
                        "baseUrl": "https://other-stt.example/v1",
                        "model": "whisper-1",
                        "language": "en"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_switch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp_json(bad_switch).await["error"]["code"],
        "transcription_secret_endpoint_mismatch"
    );

    // Concurrency=2 enforcement: spawn 3 simultaneous transcriptions -> 2 succeed, 1 gets 429 transcription_busy
    let fake_wav = vec![0x52_u8; 256];
    let mut stt_tasks = Vec::new();
    for _ in 0..3 {
        let a = app.clone();
        let bytes = fake_wav.clone();
        stt_tasks.push(tokio::spawn(async move {
            let r = a
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v0/transcriptions")
                        .header(header::CONTENT_TYPE, "audio/wav")
                        .body(Body::from(bytes))
                        .unwrap(),
                )
                .await
                .unwrap();
            r.status()
        }));
    }
    let mut statuses = Vec::new();
    for t in stt_tasks {
        statuses.push(t.await.unwrap());
    }
    assert_eq!(statuses.iter().filter(|s| **s == StatusCode::OK).count(), 2);
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        1
    );

    // FFmpeg positive real WAV decode test + shared STT pipeline via `POST /api/v0/transcriptions`
    let valid_pcm = vec![0_u8; 16_000 * 2 / 4]; // 0.25s silence @ 16kHz mono s16le
    let valid_wav = pcm_s16le_to_wav_bytes(&valid_pcm, 16_000, 1);
    let decoded_chunks = decode_audio_to_pcm_chunks_whitelisted(&valid_wav, "audio/wav")
        .await
        .expect("real ffmpeg binary must decode valid WAV into PCM chunks");
    assert_eq!(decoded_chunks.len(), 1);
    assert!(!decoded_chunks[0].is_empty());

    let shared_stt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/transcriptions")
                .header(header::CONTENT_TYPE, "audio/wav")
                .header("x-botseat-shared-stt", "1")
                .body(Body::from(valid_wav))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(shared_stt_resp.status(), StatusCode::OK);
    assert_eq!(
        resp_json(shared_stt_resp).await["text"],
        "hello from offline voice note"
    );

    // FFmpeg whitelist MUST explicitly reject malicious HLS / local file playlist (never missing binary!)
    let malicious_m3u8 = b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:10.0,\nfile:///etc/passwd\n";
    let ff_err = decode_audio_to_pcm_chunks_whitelisted(malicious_m3u8, "audio/wav")
        .await
        .unwrap_err();
    assert!(
        ff_err.contains("ffmpeg rejected audio container"),
        "expected explicit FFmpeg container/whitelist rejection, got: {ff_err}"
    );

    // 8. Real `/api/internal/acp-model-proxy/*` forwarding (both JSON + true SSE streaming with dynamic `task_kind`)
    let acp_inv_json = format!("acp-json-{}", new_uuid_v7());
    let acp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header("x-botseat-invocation-id", &acp_inv_json)
                .header("x-botseat-used-cloud-computer", "true")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "model": "gpt-5", "messages": [{ "role": "user", "content": "hi" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_resp.status(), StatusCode::OK);
    let acp_json = resp_json(acp_resp).await;
    assert_eq!(
        acp_json["choices"][0]["message"]["content"],
        "ACP proxied reply"
    );

    // True streaming SSE pass-through + non-hardcoded `task_kind = "routine"`
    let acp_inv_sse = format!("acp-sse-{}", new_uuid_v7());
    let acp_sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header("x-botseat-invocation-id", &acp_inv_sse)
                .header("x-botseat-task-kind", "routine")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "model": "gpt-5", "stream": true, "messages": [{ "role": "user", "content": "stream" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_sse_resp.status(), StatusCode::OK);
    assert!(
        acp_sse_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    let sse_body = String::from_utf8(
        to_bytes(acp_sse_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_body.contains("\"content\":\"OK\""));
    assert!(sse_body.contains("[DONE]"));

    // Wait briefly for streaming background usage recorder to commit to PG17
    let usage_repo = ModelUsageRepo::new(pool.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(Some(rec)) = usage_repo.get_by_invocation_id(&acp_inv_sse).await {
            assert_eq!(rec.task_kind, "routine");
            assert_eq!(rec.input_tokens, Some(10));
            assert_eq!(rec.output_tokens, Some(5));
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 9. FP-066: Worker usage projection + Personal 4-dim conserved details API
    let projector = UsageProjectionService::new(pool.clone());
    projector
        .project_usage_event(&UsageReportedEvent {
            invocation_id: format!("chat-{}", new_uuid_v7()),
            space_mode: SpaceType::Personal,
            space_id: "personal".to_owned(),
            owner_user_id: "local-owner".to_owned(),
            bot_id: None,
            run_id: None,
            subagent_id: None,
            capability: "chat".to_owned(),
            run_origin: Some("dm".to_owned()),
            has_routine_origin: false,
            used_cloud_computer_tool: false,
            runtime_engine: "native".to_owned(),
            adapter_id: None,
            provider_id: "custom-local-mock".to_owned(),
            model_id: "gpt-5".to_owned(),
            accounting_status: AccountingStatus::Known,
            input_tokens: Some(200),
            output_tokens: Some(100),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_micros: None,
            created_at: None,
        })
        .await
        .unwrap();
    projector
        .record_background_auxiliary_non_blocking(
            SpaceType::Personal,
            "personal",
            "local-owner",
            "background",
            "custom-local-mock",
            "gpt-5",
            Some(50),
            Some(25),
        )
        .await;

    let details_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v0/workspace/token-usage/details?period=today&tzOffsetMinutes=480")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(details_resp.status(), StatusCode::OK);
    assert_eq!(
        details_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let details: PersonalTokenUsageDetailsView =
        serde_json::from_value(resp_json(details_resp).await).unwrap();
    assert!(verify_four_dimension_conservation(&details));
    // ACP JSON (133) + ACP SSE (15) + Chat (300) + Background (75) = 523 known tokens; plus 3 transcription `not_applicable` calls
    assert_eq!(details.summary.total_tokens, Some(523));

    // Invalid period & timezone -> 400
    let bad_period = app
        .oneshot(
            Request::builder()
                .uri("/api/v0/workspace/token-usage/details?period=invalid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_period.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn spec008_real_botseat_daemon_role_all_smoke_test() {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_d8_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut db_url = Url::parse(&base_url).unwrap();
    db_url.set_path(&format!("/{db_name}"));

    // Local Mock LLM upstream
    let mock_llm = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "gpt-5" }] })) }),
        )
        .route(
            "/v1/chat/completions",
            post(|| async {
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"daemon-ok\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2}}\n\n",
                    "data: [DONE]\n\n"
                );
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from(sse),
                )
            }),
        );
    let mock_base = start_mock(mock_llm).await;

    // Pick a free ephemeral TCP port for the real `botseat-daemon --role=all` child process
    let probe_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe_listener.local_addr().unwrap().port();
    drop(probe_listener);

    let tmp = TempDir::new().unwrap();
    let bridge_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../services/pi-model-bridge")
        .canonicalize()
        .expect("services/pi-model-bridge directory must exist");
    let sock_path = tmp.path().join("pi-bridge.sock");

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", db_url.as_str())
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_PI_BRIDGE_DIR", &bridge_dir)
        .env("BOTSEAT_PI_BRIDGE_SOCKET", &sock_path)
        .env("BOTSEAT_CONTROL_TOKEN", "daemon-smoke-token")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn real botseat-daemon binary");

    let daemon_base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // Wait for real daemon HTTP health
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(r) = client
            .get(format!("{daemon_base}/api/v0/health"))
            .send()
            .await
            && r.status().is_success()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "botseat-daemon --role=all failed to become healthy within 15s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Exercise Spec 008 routes over real HTTP against the live daemon process
    let presets: Value = client
        .get(format!("{daemon_base}/api/v0/inference-provider-presets"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(presets.as_array().unwrap().len(), 38);

    let add_resp = client
        .post(format!("{daemon_base}/api/v0/inference-providers"))
        .json(&json!({
            "name": "Daemon Smoke LLM",
            "apiFormat": "openai-completions",
            "baseUrl": format!("{mock_base}/v1"),
            "apiKey": "sk-daemon-smoke"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), reqwest::StatusCode::CREATED);

    let save_resp = client
        .patch(format!("{daemon_base}/api/v0/server-settings/inference"))
        .json(&json!({
            "providerId": "custom-daemon-smoke-llm",
            "modelId": "gpt-5",
            "reasoning": "medium"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(save_resp.status(), reqwest::StatusCode::OK);

    let test_resp: Value = client
        .post(format!(
            "{daemon_base}/api/v0/server-settings/inference/test"
        ))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test_resp["ok"], true);
    assert_eq!(test_resp["modelId"], "gpt-5");

    // Clean POSIX SIGTERM shutdown
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let exit = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("botseat-daemon must exit cleanly within 10s after SIGTERM")
        .unwrap();
    assert!(exit.success(), "botseat-daemon exited non-zero: {exit}");
}
