//! End-to-end blackbox security & governance tests for Spec 008 Enterprise redlines:
//! - ALL model/provider/auth-session/web-provider/image-gen/transcription write/test endpoints
//!   and personal token usage details MUST return `403 enterprise_model_managed_by_hub`
//! - Desensitized GET views expose zero models/providers/secrets
//! - `GET /api/v0/workspace/token-usage` & `/api/internal/workspace/token-usage` strictly enforce
//!   the 8-field whitelist (`ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS`) + `cache-control: no-store`
//! - Hub disconnect Fail-Closed (ZERO personal fallback!)
//! - Hub ACP proxy forwarding + usage batch reporting with canonical `runtimeEngine` (ZERO `"pi"` disguise)
//! - `POST /api/v0/runs/:id/verification` single-owner + ownership_epoch + lifecycle enforcement.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, RunStatus, SideEffectState, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::model_governance::ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS;
use botseat_core::models::{Bot, Run, User};
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::{
    BotRepo, IdentityRepo, PgPoolFactory, RuntimeRepo, run_migrations, validate_test_database_url,
};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use botseat_worker::UsageProjectionService;
use chrono::Utc;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

const ENT_CAPS: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";

async fn isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_ent8_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    let rep = run_migrations(&pool).await.unwrap();
    assert!(
        rep.table_count >= 83,
        "expected at least 83 core schema tables, got {}",
        rep.table_count
    );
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

fn make_ed25519_keypair_and_pem() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    // Wrap 32-byte raw Ed25519 public key in standard SPKI DER header
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        STANDARD.encode(&spki)
    );
    (kp, pem)
}

fn signed_enterprise_request(
    method: Method,
    uri: &str,
    kp: &Ed25519KeyPair,
    enterprise_id: &str,
    member_id: &str,
    body: Body,
) -> Request<Body> {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": member_id,
        "sessionId": format!("hub-sess-{member_id}"),
        "issuedAt": Utc::now().to_rfc3339(),
        "username": member_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig = kp.sign(ctx_b64.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());

    Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-client-capabilities", ENT_CAPS)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap()
}

fn build_enterprise_state(
    pool: PgPool,
    tmp: &TempDir,
    enterprise_id: &str,
    hub_url: String,
    hub_pub_pem: String,
) -> AppState {
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some(enterprise_id.to_owned()),
        enterprise_name: Some("Acme Enterprise".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-inst-token".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.hub_public_key_pem = Some(hub_pub_pem);
    AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn enterprise_enforces_403_redlines_8_field_whitelist_fail_closed_and_verification() {
    let pool = isolated_pool().await;
    let tmp = TempDir::new().unwrap();
    let (kp, pub_pem) = make_ed25519_keypair_and_pem();
    let reported_engines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let re_clone = Arc::clone(&reported_engines);
    let hub_image_hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let img_hits_gen = Arc::clone(&hub_image_hits);
    let img_hits_edit = Arc::clone(&hub_image_hits);

    let mock_hub = Router::new()
        .route(
            "/api/v1/models/workspace-policy",
            get(|| async {
                Json(json!({
                    "policyConfirmed": true,
                    "enabledCapabilities": ["chat", "acp", "image_gen", "image_edit", "transcription"]
                }))
            }),
        )
        .route(
            "/api/v1/models/authorize-invocation",
            post(|Json(body): Json<Value>| async move {
                let slot = body["capabilitySlot"].as_str().unwrap_or("chat");
                Json(json!({
                    "executionLease": format!("lease-for-{slot}"),
                    "invocationToken": "hub-inv-tok-1"
                }))
            }),
        )
        .route(
            "/api/v1/models/gateway/v1/chat/completions",
            post(|headers: HeaderMap| async move {
                assert!(headers.get("x-hub-execution-lease").is_some());
                assert_eq!(headers.get("x-botseat-capability-slot").unwrap(), "acp");
                // Verify zero legacy x-outcomego-* headers
                for (k, _) in headers.iter() {
                    assert!(!k.as_str().starts_with("x-outcomego-"));
                }
                Json(json!({
                    "choices": [{ "message": { "role": "assistant", "content": "Hub ACP OK" } }],
                    "usage": { "prompt_tokens": 80, "completion_tokens": 20 }
                }))
            }),
        )
        .route(
            "/api/v1/models/gateway/v1/images/generations",
            post(move |headers: HeaderMap| {
                let store = Arc::clone(&img_hits_gen);
                async move {
                    assert_eq!(
                        headers.get("x-botseat-capability-slot").unwrap(),
                        "image_gen"
                    );
                    assert!(headers.get("x-hub-execution-lease").is_some());
                    store.lock().unwrap().push("images/generations".to_owned());
                    let tiny_png: &[u8] = &[
                        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
                        0x49, 0x48, 0x44, 0x52,
                    ];
                    Json(json!({ "data": [{ "b64_json": STANDARD.encode(tiny_png) }] }))
                }
            }),
        )
        .route(
            "/api/v1/models/gateway/v1/images/edits",
            post(move |headers: HeaderMap| {
                let store = Arc::clone(&img_hits_edit);
                async move {
                    assert_eq!(
                        headers.get("x-botseat-capability-slot").unwrap(),
                        "image_edit"
                    );
                    assert!(headers.get("x-hub-execution-lease").is_some());
                    store.lock().unwrap().push("images/edits".to_owned());
                    let tiny_png: &[u8] = &[
                        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
                        0x49, 0x48, 0x44, 0x52,
                    ];
                    Json(json!({ "data": [{ "b64_json": STANDARD.encode(tiny_png) }] }))
                }
            }),
        )
        .route(
            "/api/v1/models/gateway/v1/audio/transcriptions",
            post(|| async { Json(json!({ "text": "Hub transcribed audio" })) }),
        )
        .route(
            "/api/v1/models/usage-reports",
            post(move |Json(body): Json<Value>| {
                let store = Arc::clone(&re_clone);
                async move {
                    if let Some(arr) = body.get("reports").and_then(Value::as_array) {
                        let mut g = store.lock().unwrap();
                        for item in arr {
                            if let Some(eng) = item.get("runtimeEngine").and_then(Value::as_str) {
                                g.push(eng.to_owned());
                            }
                        }
                    }
                    Json(json!({ "accepted": true }))
                }
            }),
        )
        .route(
            "/api/v1/me/token-usage",
            get(|| async {
                // Deliberately include sensitive fields that MUST be stripped by the 8-field whitelist!
                Json(json!({
                    "status": "ready",
                    "totalTokens": 5000,
                    "inputTokens": 4000,
                    "outputTokens": 1000,
                    "windowLabel": "30d",
                    "updatedAt": "2026-12-22T05:00:00Z",
                    "providerId": "openai",
                    "modelId": "gpt-5",
                    "account": "corp-billing-acct",
                    "cost": 19.99,
                    "budget": 500,
                    "quota": 100000,
                    "peerUserId": "emp-other"
                }))
            }),
        );
    let hub_url = start_mock(mock_hub).await;

    let state = build_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-acme",
        hub_url.clone(),
        pub_pem.clone(),
    );
    // Hard invariant: enterprise RoutedLlmGateway MUST NEVER attach a pi-model-bridge!
    assert!(state.model_gateway.routed_gateway.is_enterprise());
    assert!(!state.model_gateway.routed_gateway.has_pi_bridge());
    let app = build_app(state);

    // 1. ALL restricted write/test/auth/details endpoints MUST return `403 enterprise_model_managed_by_hub`
    let forbidden_cases: Vec<(Method, &str, Value)> = vec![
        (
            Method::POST,
            "/api/v0/inference-providers",
            json!({ "name": "Rogue", "baseUrl": "https://x.test/v1" }),
        ),
        (
            Method::DELETE,
            "/api/v0/inference-custom-providers/foo",
            json!({}),
        ),
        (
            Method::DELETE,
            "/api/v0/inference-providers/openai",
            json!({}),
        ),
        (
            Method::PATCH,
            "/api/v0/server-settings/inference",
            json!({ "providerId": "openai", "modelId": "gpt-5" }),
        ),
        (
            Method::POST,
            "/api/v0/server-settings/inference/test",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v0/inference-providers/openai/auth-sessions",
            json!({ "method": "api_key" }),
        ),
        (
            Method::GET,
            "/api/v0/inference-provider-auth-sessions/sid-1",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v0/inference-provider-auth-sessions/sid-1/respond",
            json!({ "value": "k" }),
        ),
        (
            Method::DELETE,
            "/api/v0/inference-provider-auth-sessions/sid-1",
            json!({}),
        ),
        (
            Method::PATCH,
            "/api/v0/server-settings/web-providers",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v0/server-settings/web-providers/check",
            json!({ "tool": "search", "provider": "exa" }),
        ),
        (
            Method::PUT,
            "/api/v0/server-settings/image-generation",
            json!({ "maxCallsPerTurn": 2 }),
        ),
        (
            Method::POST,
            "/api/v0/server-settings/image-generation/test",
            json!({ "mode": "generate" }),
        ),
        (
            Method::PUT,
            "/api/v0/server-settings/transcription",
            json!({ "enabled": true, "provider": "openai" }),
        ),
        (
            Method::POST,
            "/api/v0/server-settings/transcription/models",
            json!({}),
        ),
        (
            Method::POST,
            "/api/v0/server-settings/transcription/check",
            json!({}),
        ),
        (
            Method::GET,
            "/api/v0/workspace/token-usage/details?period=30d",
            json!({}),
        ),
    ];

    for (method, uri, body_val) in forbidden_cases {
        let body = if method == Method::GET || method == Method::DELETE {
            Body::empty()
        } else {
            Body::from(body_val.to_string())
        };
        let req = signed_enterprise_request(method.clone(), uri, &kp, "ent-acme", "emp-1", body);
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {uri}"
        );
        let err = resp_json(resp).await;
        assert_eq!(
            err["error"]["code"], "enterprise_model_managed_by_hub",
            "wrong error code for {method} {uri}: {err}"
        );
    }

    // 2. Desensitized GET views hide all models/providers/keys
    let presets = resp_json(
        app.clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/inference-provider-presets",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(presets, json!([]));

    let srv_settings = resp_json(
        app.clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/server-settings",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(srv_settings["inference"]["providerId"], "hub-managed");
    assert_eq!(srv_settings["providers"], json!([]));
    assert_eq!(srv_settings["models"], json!([]));

    // `GET /api/v0/settings` hides model settings & omits custom inference overrides
    let root_settings = resp_json(
        app.clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/settings",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(root_settings["modelSettingsHidden"], true);
    assert!(root_settings.get("inference").is_none());

    // 2b. Enterprise Hub `images/generations` & `images/edits` execution path
    let gen_img_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/image-generation/execute")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "prompt": "Enterprise icon", "memberId": "emp-1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gen_img_resp.status(), StatusCode::OK);
    let gen_img = resp_json(gen_img_resp).await;
    assert_eq!(gen_img["endpoint"], "images/generations");
    assert!(gen_img["asset"]["sha256"].is_string());

    let edit_img_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/image-generation/execute")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "prompt": "Brighten enterprise icon",
                        "memberId": "emp-1",
                        "inputImagesBase64": ["iVBORw0KGgo="]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(edit_img_resp.status(), StatusCode::OK);
    assert_eq!(resp_json(edit_img_resp).await["endpoint"], "images/edits");
    assert_eq!(
        *hub_image_hits.lock().unwrap(),
        vec!["images/generations".to_owned(), "images/edits".to_owned()]
    );

    let policy = resp_json(
        app.clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/workspace/model-policy",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(policy["allowModelConfiguration"], false);
    assert_eq!(policy["hideModelSettings"], true);
    assert_eq!(policy["modelSourceMode"], "hub_managed");
    assert_eq!(policy["policyConfirmed"], true);

    // 3. Employee token usage strictly obeys the 8-field whitelist + `cache-control: no-store`
    let usage_resp = app
        .clone()
        .oneshot(signed_enterprise_request(
            Method::GET,
            "/api/v0/workspace/token-usage?window=30d",
            &kp,
            "ent-acme",
            "emp-1",
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(usage_resp.status(), StatusCode::OK);
    assert_eq!(
        usage_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let usage_json = resp_json(usage_resp).await;
    let keys: BTreeSet<&str> = usage_json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let allowed: BTreeSet<&str> = ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS.into_iter().collect();
    assert_eq!(keys, allowed);
    assert_eq!(usage_json["totalTokens"], 5000);

    // 4. Enterprise ACP proxy forwards via Hub + Worker flushes reports with canonical runtimeEngine (NO "pi"!)
    let acp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header("x-botseat-member-id", "emp-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "messages": [] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_resp.status(), StatusCode::OK);
    assert_eq!(
        resp_json(acp_resp).await["choices"][0]["message"]["content"],
        "Hub ACP OK"
    );

    // Wait briefly for streaming background usage write to commit before flushing
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let projector = UsageProjectionService::new(pool.clone());
    let flushed = projector
        .flush_pending_reports_to_hub(&hub_url, Some("hub-inst-token"), 50)
        .await
        .unwrap();
    // 2 image calls (`native`) + 1 ACP call (`acp`) = 3 records
    assert_eq!(flushed, 3);
    let engines = reported_engines.lock().unwrap().clone();
    assert!(engines.iter().any(|e| e == "acp"));
    assert!(engines.iter().any(|e| e == "native"));
    assert!(!engines.iter().any(|e| e == "pi"));

    // 5. `POST /api/v0/runs/:id/verification` single-owner + ownership_epoch enforcement
    let id_repo = IdentityRepo::new(pool.clone());
    let bot_repo = BotRepo::new(pool.clone());
    let rt_repo = RuntimeRepo::new(pool.clone());
    let now = Utc::now();
    id_repo
        .upsert_user(&User {
            id: "emp-1".to_owned(),
            username: Some("emp1".to_owned()),
            display_name: None,
            email: None,
            account_source: "hub".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: true,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    bot_repo
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: "emp-1".to_owned(),
            name: "EntBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Enterprise,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 3,
            environment_mode: "default".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "every_message".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let run_id = new_uuid_v7();
    rt_repo
        .insert_run(&Run {
            id: run_id,
            bot_id,
            context_session_id: None,
            user_message_id: None,
            channel_id: None,
            delivery_id: None,
            group_task_id: None,
            outcome_id: None,
            outcome_work_item_id: None,
            outcome_thread_id: None,
            origin: "chat".to_owned(),
            status: RunStatus::Running,
            runtime_turn_id: None,
            runtime_engine: "native".to_owned(),
            runtime_adapter_id: None,
            ownership_epoch: 3,
            target_computer_id: None,
            required_isolation_rank: 0,
            desktop_required: false,
            working_directory: None,
            external_side_effect_state: SideEffectState::PendingVerify,
            pause_reason_code: Some("paused_needs_verification".to_owned()),
            request_progress: None,
            request_next_check_at: None,
            memory_review_pending: false,
            background_work_pending: false,
            inference_provider: None,
            inference_model: None,
            inference_fallback: None,
            result_summary: None,
            error: None,
            started_at: Some(now),
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Non-owner -> 403
    let non_owner = app
        .clone()
        .oneshot(signed_enterprise_request(
            Method::POST,
            &format!("/api/v0/runs/{run_id}/verification"),
            &kp,
            "ent-acme",
            "emp-other",
            Body::from(json!({ "decision": "verified_continue", "ownershipEpoch": 3 }).to_string()),
        ))
        .await
        .unwrap();
    assert_eq!(non_owner.status(), StatusCode::FORBIDDEN);

    // Stale ownership epoch -> 409
    let stale = app
        .clone()
        .oneshot(signed_enterprise_request(
            Method::POST,
            &format!("/api/v0/runs/{run_id}/verification"),
            &kp,
            "ent-acme",
            "emp-1",
            Body::from(json!({ "decision": "verified_continue", "ownershipEpoch": 2 }).to_string()),
        ))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);

    // Concurrent double-verification race by exclusive owner at current epoch:
    // MUST result in exactly 1x 200 OK (status='queued' + bot-wake job enqueued) and 1x 409 Conflict!
    let (r1, r2) = tokio::join!(
        app.clone().oneshot(signed_enterprise_request(
            Method::POST,
            &format!("/api/v0/runs/{run_id}/verification"),
            &kp,
            "ent-acme",
            "emp-1",
            Body::from(json!({ "decision": "verified_continue", "ownershipEpoch": 3 }).to_string()),
        )),
        app.clone().oneshot(signed_enterprise_request(
            Method::POST,
            &format!("/api/v0/runs/{run_id}/verification"),
            &kp,
            "ent-acme",
            "emp-1",
            Body::from(json!({ "decision": "verified_continue", "ownershipEpoch": 3 }).to_string()),
        )),
    );
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let mut statuses = vec![r1.status(), r2.status()];
    statuses.sort_by_key(|s| s.as_u16());
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT]);

    let ok_resp = if r1.status() == StatusCode::OK {
        r1
    } else {
        r2
    };
    let ok_body = resp_json(ok_resp).await;
    assert_eq!(ok_body["externalSideEffectState"], "confirmed");
    assert_eq!(ok_body["status"], "queued");
    assert!(ok_body["resumedJobId"].is_string());

    let wake_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("verify-resume:{run_id}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(wake_count, 1);

    // 5b. Missing `policyConfirmed` from Hub MUST default to `false` (Fail-Closed!)
    let unconfirmed_hub = start_mock(Router::new().route(
        "/api/v1/models/workspace-policy",
        get(|| async { Json(json!({ "enabledCapabilities": ["chat", "acp"] })) }),
    ))
    .await;
    let unconf_state = build_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-acme",
        unconfirmed_hub,
        pub_pem.clone(),
    );
    let unconf_policy = resp_json(
        build_app(unconf_state)
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/workspace/model-policy?refresh=1",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(unconf_policy["policyConfirmed"], false);
    assert_eq!(unconf_policy["enabledCapabilities"], json!([]));

    // 6. Hub Disconnect Fail-Closed (ZERO fallback to local personal models!)
    let dead_state = build_enterprise_state(
        pool,
        &tmp,
        "ent-acme",
        "http://127.0.0.1:1".to_owned(),
        pub_pem,
    );
    let dead_app = build_app(dead_state);

    let dead_policy = resp_json(
        dead_app
            .clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/workspace/model-policy?refresh=1",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dead_policy["policyConfirmed"], false);
    assert_eq!(dead_policy["enabledCapabilities"], json!([]));

    let dead_usage = resp_json(
        dead_app
            .clone()
            .oneshot(signed_enterprise_request(
                Method::GET,
                "/api/v0/workspace/token-usage?window=30d",
                &kp,
                "ent-acme",
                "emp-1",
                Body::empty(),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dead_usage["status"], "unknown");
    assert!(dead_usage["totalTokens"].is_null());

    let dead_acp = dead_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "messages": [] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dead_acp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp_json(dead_acp).await["error"]["code"],
        "hub_unreachable"
    );
}
