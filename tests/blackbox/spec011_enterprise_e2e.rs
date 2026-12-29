//! Comprehensive end-to-end blackbox acceptance suite for Spec 011 (`FP-077` .. `FP-082`).
//!
//! Uses real ephemeral PostgreSQL 17 databases (`TEST_DATABASE_URL`), real local HTTP Mock Hub
//! servers, a real local intranet HTTP-MCP JSON-RPC server, and two isolated enterprise employee
//! instances (Departing Employee A + Successor Manager B) for full two-phase handover verification.
//! Strictly verifies single canonical `BOTSEAT_*` / `x-botseat-hub-*` headers (zero `OUTCOMEGO_*`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::extract::Path as AxumPath;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, EnterpriseLifecycle, JobQueueName, MemoryScope, MemoryTier,
    MemoryVisibility, OutcomeKind, RunStatus, SideEffectState, SpacePolicyState, SpaceType,
};
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{ApprovalRequest, EnqueueJob, JobRecord, Outcome, ProcessSecret, Run};
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::{
    AddMemoryInput, CreateRoutineInput, DbError, JobQueueRepo, OutcomeRepo, PgPoolFactory,
    PluginRepo, RuntimeRepo, Spec005MemoryRepo, Spec005RoutineRepo, Spec011HandoverRepo,
    encrypt_secret, run_migrations, validate_test_database_url,
};
use botseat_plugins::enterprise_policy::private_package::build_stored_zip_bytes;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use botseat_worker::{
    DIRECTIVE_POLL_DEGRADE_THRESHOLD, EnterpriseSyncConfig, JobHandler, WorkerConfig,
    WorkerRuntime, enforce_startup_ownership_reconciliation_fail_closed,
    flush_enterprise_collab_outbox, poll_enterprise_policy_directives,
    reconcile_enterprise_ownership_on_startup,
};
use chrono::Utc;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

const ENT_CAPS: &str = "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1";
const CONTROL_TOKEN: &str = "test-control-token-secret";

async fn isolated_pool(prefix: &str) -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s11_{prefix}_{}", &suffix[..10]);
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

async fn start_mock_http(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn resp_json(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 10 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON body ({e}): {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

fn gen_ed25519() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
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

fn signed_req(
    method: Method,
    uri: &str,
    kp: &Ed25519KeyPair,
    key_id: Option<&str>,
    enterprise_id: &str,
    member_id: &str,
    body: Value,
) -> Request<Body> {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": member_id,
        "sessionId": format!("hub-sess-{member_id}"),
        "authVersion": 1,
        "issuedAt": Utc::now().to_rfc3339(),
        "username": member_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-client-capabilities", ENT_CAPS)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(kid) = key_id {
        builder = builder.header("x-botseat-hub-key-id", kid);
    }
    let body_bytes = if body.is_null() {
        Body::empty()
    } else {
        Body::from(body.to_string())
    };
    builder.body(body_bytes).unwrap()
}

fn internal_req(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {CONTROL_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap()
}

fn make_enterprise_state(
    pool: PgPool,
    tmp: &TempDir,
    enterprise_id: &str,
    hub_url: String,
    owner_user_id: Option<&str>,
    static_pub_pem: Option<String>,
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
        enterprise_name: Some("Acme Corp".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-inst-secret-token".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.hub_public_key_pem = static_pub_pem;
    cfg.instance_id = Some(format!("inst-{}", owner_user_id.unwrap_or("generic")));
    cfg.enterprise_owner_user_id = owner_user_id.map(str::to_owned);
    AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
}

// ============================================================================
// Test 1: FP-077 Space Isolation, Ed25519 Key Rotation, Auxiliary Header Check, 426 Gate
// ============================================================================

#[tokio::test]
async fn fp077_ed25519_key_rotation_aux_header_consistency_and_personal_isolation() {
    let (kp1, pem1) = gen_ed25519();
    let (kp2, pem2) = gen_ed25519();
    let key_fetch_count = Arc::new(AtomicUsize::new(0));
    let rotate_active = Arc::new(AtomicBool::new(false));

    let kfc = Arc::clone(&key_fetch_count);
    let rot = Arc::clone(&rotate_active);
    let p1 = pem1.clone();
    let p2 = pem2.clone();
    let mock_hub = Router::new().route(
        "/api/v1/internal/signing-public-key",
        get(move |headers: axum::http::HeaderMap| {
            let kfc = Arc::clone(&kfc);
            let rot = Arc::clone(&rot);
            let p1 = p1.clone();
            let p2 = p2.clone();
            async move {
                assert_eq!(
                    headers
                        .get("x-hub-internal-token")
                        .and_then(|v| v.to_str().ok()),
                    Some("hub-inst-secret-token")
                );
                kfc.fetch_add(1, Ordering::SeqCst);
                if rot.load(Ordering::SeqCst) {
                    Json(json!({
                        "keys": [
                            { "keyId": "k1", "publicKeyPem": p1 },
                            { "keyId": "k2", "publicKeyPem": p2 }
                        ]
                    }))
                } else {
                    Json(json!({ "keyId": "k1", "publicKeyPem": p1 }))
                }
            }
        }),
    );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("fp077").await;
    let tmp = TempDir::new().unwrap();
    // Dynamic key fetch (static_pub_pem = None)
    let state = make_enterprise_state(pool.clone(), &tmp, "ent-77", hub_url, Some("emp-a"), None);
    let app = build_app(state);

    // 1. Auth config exposes canonical enterprise compatibility metadata
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);
    let cfg_json = resp_json(cfg_resp).await;
    assert_eq!(cfg_json["mode"], "required");
    assert_eq!(cfg_json["serverKind"], "enterprise_employee_instance");
    assert_eq!(cfg_json["space"]["spaceKind"], "enterprise");

    // 2. Dynamic key fetch with keyId = k1 succeeds and caches key
    let r1 = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/v0/client-bootstrap",
            &kp1,
            Some("k1"),
            "ent-77",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(key_fetch_count.load(Ordering::SeqCst), 1);

    // 3. Smooth key rotation to k2 forces single refresh and succeeds
    rotate_active.store(true, Ordering::SeqCst);
    let r2 = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/v0/settings",
            &kp2,
            Some("k2"),
            "ent-77",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    assert_eq!(key_fetch_count.load(Ordering::SeqCst), 2);

    // 4a. Negative Ed25519 checks (P2-5): bad signature -> 401, expired issuedAt -> 401
    let mut bad_sig_req = signed_req(
        Method::GET,
        "/api/v0/settings",
        &kp1,
        Some("k2"),
        "ent-77",
        "emp-a",
        Value::Null,
    );
    bad_sig_req.headers_mut().insert(
        "x-botseat-hub-signature",
        URL_SAFE_NO_PAD.encode([0u8; 64]).parse().unwrap(),
    );
    let r_bad_sig = app.clone().oneshot(bad_sig_req).await.unwrap();
    assert_eq!(r_bad_sig.status(), StatusCode::UNAUTHORIZED);

    let expired_ctx = json!({
        "enterpriseId": "ent-77",
        "memberId": "emp-a",
        "sessionId": "hub-sess-expired",
        "authVersion": 1,
        "issuedAt": (Utc::now() - chrono::Duration::minutes(10)).to_rfc3339(),
        "username": "emp-a",
    });
    let expired_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&expired_ctx).unwrap());
    let expired_sig = URL_SAFE_NO_PAD.encode(kp2.sign(expired_b64.as_bytes()).as_ref());
    let expired_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v0/settings")
        .header("x-botseat-client-capabilities", ENT_CAPS)
        .header("x-botseat-hub-context", &expired_b64)
        .header("x-botseat-hub-signature", &expired_sig)
        .header("x-botseat-hub-key-id", "k2")
        .body(Body::empty())
        .unwrap();
    let r_expired = app.clone().oneshot(expired_req).await.unwrap();
    assert_eq!(r_expired.status(), StatusCode::UNAUTHORIZED);

    // 4b. Conflicting auxiliary header x-botseat-enterprise-id returns 400 hub_enterprise_header_mismatch
    let mut bad_aux = signed_req(
        Method::GET,
        "/api/v0/settings",
        &kp2,
        Some("k2"),
        "ent-77",
        "emp-a",
        Value::Null,
    );
    bad_aux
        .headers_mut()
        .insert("x-botseat-enterprise-id", "ent-other".parse().unwrap());
    let r_bad_aux = app.clone().oneshot(bad_aux).await.unwrap();
    assert_eq!(r_bad_aux.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp_json(r_bad_aux).await["error"]["code"],
        "hub_enterprise_header_mismatch"
    );

    // 5. Dynamic runtime policy update (P1-2): Hub pushes `policyState: "exiting"` +
    //    dynamic `mandatoryClientCapabilities: ["corp_dlp_v2"]` on the LIVE running `app`
    //    (without rebuilding ServerConfig), immediately enforcing 426 on subsequent HTTP routes!
    let push_policy = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "policyState": "exiting",
                "mandatoryClientCapabilities": ["corp_dlp_v2"],
                "directives": [{
                    "directiveId": "dir-exit-cap-1",
                    "policyType": "space_policy_state_changed",
                    "enforcement": "mandatory",
                    "policyState": "exiting",
                    "mandatoryClientCapabilities": ["corp_dlp_v2"]
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(push_policy.status(), StatusCode::OK);
    assert_eq!(resp_json(push_policy).await["policyState"], "exiting");

    // Auth config dynamically reflects `exiting`
    let cfg_after_push = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_after_push.status(), StatusCode::OK);
    let cfg_after_json = resp_json(cfg_after_push).await;
    assert_eq!(cfg_after_json["space"]["policyState"], "exiting");
    assert_eq!(cfg_after_json["compatibility"]["policyState"], "exiting");

    // Real HTTP route immediately returns 426 with BOTH `enterprise_exit_notice_v1` & `corp_dlp_v2`
    let r_exit = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/v0/settings",
            &kp2,
            Some("k2"),
            "ent-77",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(r_exit.status(), StatusCode::UPGRADE_REQUIRED);
    let exit_body = resp_json(r_exit).await;
    assert_eq!(exit_body["error"]["code"], "enterprise_capability_missing");
    let missing = exit_body["error"]["details"]["missingCapabilities"]
        .as_array()
        .unwrap();
    assert!(missing.iter().any(|v| v == "enterprise_exit_notice_v1"));
    assert!(missing.iter().any(|v| v == "corp_dlp_v2"));

    // Providing the newly required dynamic capabilities unblocks the live router
    let mut upgraded_req = signed_req(
        Method::GET,
        "/api/v0/settings",
        &kp2,
        Some("k2"),
        "ent-77",
        "emp-a",
        Value::Null,
    );
    upgraded_req.headers_mut().insert(
        "x-botseat-client-capabilities",
        format!("{ENT_CAPS},enterprise_exit_notice_v1,corp_dlp_v2")
            .parse()
            .unwrap(),
    );
    let r_upgraded = app.clone().oneshot(upgraded_req).await.unwrap();
    assert_eq!(r_upgraded.status(), StatusCode::OK);
    let _ = pem1;

    // 6. Personal space blocks all enterprise collab/templates/skills endpoints with 403 and 0 Hub calls
    let tmp_p = TempDir::new().unwrap();
    let mut p_cfg = ServerConfig::for_tests(tmp_p.path().to_path_buf());
    p_cfg.space_env.auth_mode = AuthMode::Disabled;
    let p_app = build_app(AppState::new(
        pool,
        p_cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    ));
    for (uri, expected_code) in [
        (
            "/api/enterprise/collab/directory",
            "enterprise_collab_disabled",
        ),
        (
            "/api/enterprise/templates/catalog",
            "enterprise_templates_disabled",
        ),
        (
            "/api/enterprise/skills/catalog",
            "enterprise_skills_disabled",
        ),
    ] {
        let resp = p_app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(resp_json(resp).await["error"]["code"], expected_code);
    }
}

// ============================================================================
// Test 2: FP-079 Cross-Employee Directory, Channels, Delegations, OriginChain,
//         Auto-Accept, Outbound Sanitizer, Idempotency & Revocation Abort-Ack
// ============================================================================

#[tokio::test]
async fn fp079_cross_employee_collab_delegation_sanitizer_and_revocation_e2e() {
    let (kp, pem) = gen_ed25519();
    let abort_acks = Arc::new(Mutex::new(Vec::<Value>::new()));
    let manifests = Arc::new(Mutex::new(HashMap::<String, Value>::new()));

    let acks_c = Arc::clone(&abort_acks);
    let man_put = Arc::clone(&manifests);
    let man_get = Arc::clone(&manifests);
    let mock_hub = Router::new()
        .route(
            "/api/v1/collab/directory",
            get(|| async {
                Json(json!({
                    "members": [
                        {
                            "userId": "emp-b",
                            "displayName": "Bob",
                            "memberType": "member",
                            "botId": "should-be-stripped-remote-bot",
                            "controllableBot": true
                        },
                        {
                            "userId": "guest-1",
                            "displayName": "External Guest",
                            "memberType": "guest",
                            "delegatable": true
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/v1/collab/channels",
            get(|| async {
                Json(json!({
                    "channels": [{
                        "id": "hub-ch-eng",
                        "name": "Engineering",
                        "projectId": "proj-1",
                        "memberRole": "member",
                        "historyVisibleFromSeq": 1
                    }]
                }))
            }),
        )
        .route(
            "/api/v1/collab/channels/{id}/messages",
            get(|| async {
                Json(json!({
                    "messages": [
                        { "id": "m1", "sequence": 10, "content": "Hello team" },
                        { "id": "m2", "sequence": 11, "content": "Ready for Q4" }
                    ]
                }))
            })
            .post(|| async { Json(json!({ "id": "m3", "sequence": 12, "ok": true })) }),
        )
        .route(
            "/api/v1/collab/delegations",
            post(|| async {
                Json(json!({ "delegationId": "hub-del-100", "status": "pending_acceptance" }))
            }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/decision",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/forward",
            post(|| async {
                Json(json!({ "delegationId": "hub-del-101", "status": "pending_acceptance" }))
            }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/deliver",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/acceptance",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/collab/auto-accept-policy",
            get(|| async { Json(json!({ "autoAcceptEnabled": true, "maxRiskLevel": "low" })) }),
        )
        .route(
            "/api/v1/collab/auto-accept-rules",
            put(|| async { Json(json!({ "hubRuleId": "hub-rule-1" })) }),
        )
        .route(
            "/api/v1/collab/handover-manifests/{outcome_ref}",
            put(
                move |AxumPath(oref): AxumPath<String>, Json(body): Json<Value>| {
                    let man = Arc::clone(&man_put);
                    async move {
                        man.lock().await.insert(oref, body);
                        Json(json!({ "ok": true }))
                    }
                },
            )
            .get(move |AxumPath(oref): AxumPath<String>| {
                let man = Arc::clone(&man_get);
                async move {
                    let v = man
                        .lock()
                        .await
                        .get(&oref)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    Json(v)
                }
            }),
        )
        .route(
            "/api/v1/collab/revocations/abort-ack",
            post(move |Json(body): Json<Value>| {
                let acks = Arc::clone(&acks_c);
                async move {
                    acks.lock().await.push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("fp079").await;
    let tmp = TempDir::new().unwrap();
    let state = make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-79",
        hub_url,
        Some("emp-a"),
        Some(pem),
    );
    let app = build_app(state);

    // 1. Directory sanitization: controllableBot=false, remote botId stripped, guest delegatable=false
    let dir_resp = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/enterprise/collab/directory",
            &kp,
            None,
            "ent-79",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(dir_resp.status(), StatusCode::OK);
    let dir_json = resp_json(dir_resp).await;
    let members = dir_json["members"].as_array().unwrap();
    assert_eq!(members[0]["controllableBot"], false);
    assert!(members[0].get("botId").is_none());
    assert_eq!(members[1]["delegatable"], false);

    // 2. Enterprise channel sync & send message (ZERO local channel_rounds created)
    let ch_list = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/enterprise/collab/channels",
            &kp,
            None,
            "ent-79",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(ch_list.status(), StatusCode::OK);

    let ch_sync = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/channels/hub-ch-eng/sync",
            &kp,
            None,
            "ent-79",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(ch_sync.status(), StatusCode::OK);
    assert_eq!(resp_json(ch_sync).await["binding"]["after_sequence"], 11);

    let ch_send = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/channels/hub-ch-eng/messages",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({ "content": "Synced update from emp-a" }),
        ))
        .await
        .unwrap();
    assert_eq!(ch_send.status(), StatusCode::OK);
    let round_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channel_rounds")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        round_count, 0,
        "enterprise channel send must NEVER create local ChannelRound"
    );

    // 3. Create delegation & verify guest blocked
    let guest_blocked = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "recipientUserId": "guest-1",
                "recipientMemberType": "guest",
                "title": "Audit",
                "instructions": "Review"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(guest_blocked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(guest_blocked).await["error"]["code"],
        "guest_action_forbidden"
    );

    let del_create = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "recipientUserId": "emp-b",
                "title": "Review Q4 Ledger",
                "instructions": "Verify closing balances",
                "originOutcomeRef": "outcome:q4-close",
                "scopeCeiling": {
                    "projectId": "proj-1",
                    "allowedResources": ["ledger:q4", "doc:policy"],
                    "maxForwardDepth": 2
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(del_create.status(), StatusCode::CREATED);

    // 4. Forwarding with OriginChain enforcement (emp-b forwards to emp-c with narrowed scope; cycle/escalation rejected)
    let bad_fwd = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/forward",
            &kp,
            None,
            "ent-79",
            "emp-b",
            json!({
                "nextRecipientUserId": "emp-c",
                "requestedScope": {
                    "projectId": "proj-1",
                    "allowedResources": ["secret:payroll"]
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(bad_fwd.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(bad_fwd).await["error"]["code"],
        "delegation_scope_exceeded"
    );

    let ok_fwd = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/forward",
            &kp,
            None,
            "ent-79",
            "emp-b",
            json!({
                "nextRecipientUserId": "emp-c",
                "requestedScope": {
                    "projectId": "proj-1",
                    "allowedResources": ["ledger:q4"]
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(ok_fwd.status(), StatusCode::CREATED);
    assert_eq!(resp_json(ok_fwd).await["originChain"]["hopCount"], 1);

    // 5. Accept -> Outbound sanitizer blocks private leak -> Clean deliver -> Optimistic lock acceptance
    let accept_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/decision",
            &kp,
            None,
            "ent-79",
            "emp-b",
            json!({ "decision": "accept" }),
        ))
        .await
        .unwrap();
    assert_eq!(accept_resp.status(), StatusCode::OK);

    let leak_deliver = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/deliver",
            &kp,
            None,
            "ent-79",
            "emp-b",
            json!({
                "summaryText": "Leaked from personal_private with key sk-proj-1234567890abcdef123456"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(leak_deliver.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp_json(leak_deliver).await["error"]["code"],
        "outbound_privacy_violation"
    );

    let clean_deliver = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/deliver",
            &kp,
            None,
            "ent-79",
            "emp-b",
            json!({
                "summaryText": "Q4 ledger verified with zero discrepancies.",
                "authorizedEvidenceRefs": [{
                    "evidenceId": "ev-1",
                    "title": "Ledger Report",
                    "summary": "Balanced",
                    "sourceType": "deterministic_check"
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(clean_deliver.status(), StatusCode::OK);
    let del_lock_ver = resp_json(clean_deliver).await["delegation"]["acceptance_lock_version"]
        .as_i64()
        .unwrap();

    // Stale lock version rejected
    let stale_acc = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/acceptance",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "decision": "accept",
                "expectedAcceptanceLockVersion": del_lock_ver - 1
            }),
        ))
        .await
        .unwrap();
    assert_eq!(stale_acc.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(stale_acc).await["error"]["code"],
        "delegation_late_receipt_rejected"
    );

    // Valid lock version succeeds -> terminal verified_accepted
    let ok_acc = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-100/acceptance",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "decision": "accept",
                "expectedAcceptanceLockVersion": del_lock_ver
            }),
        ))
        .await
        .unwrap();
    assert_eq!(ok_acc.status(), StatusCode::OK);
    assert_eq!(
        resp_json(ok_acc).await["delegation"]["status"],
        "verified_accepted"
    );

    // 6. Low-risk auto-accept rule + idempotent inbound event deduplication
    let rule_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/auto-accept-rules",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "name": "Trusted Low Risk",
                "allowedSenderUserIds": ["emp-b"],
                "allowedProjectIds": ["proj-1"],
                "maxRiskLevel": "low"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(rule_resp.status(), StatusCode::CREATED);

    let inbound_ev = json!({
        "events": [{
            "hubEventId": "hub-ev-9001",
            "eventType": "delegation.received",
            "hubDelegationId": "hub-del-auto-1",
            "payload": {
                "senderUserId": "emp-b",
                "recipientUserId": "emp-a",
                "riskLevel": "low",
                "originChain": {
                    "originInitiatorUserId": "emp-b",
                    "originOutcomeRef": "outcome:auto",
                    "originScopeCeiling": { "projectId": "proj-1", "allowedResources": [] }
                }
            }
        }]
    });
    let ev1 = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            inbound_ev.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(ev1.status(), StatusCode::OK);
    let ev1_json = resp_json(ev1).await;
    assert_eq!(ev1_json["processed"], 1);
    assert_eq!(ev1_json["autoAccepted"], json!(["hub-del-auto-1"]));

    // Duplicate hubEventId deduplicated by (direction, enterprise_id, dedupe_key)
    let ev2 = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            inbound_ev,
        ))
        .await
        .unwrap();
    assert_eq!(ev2.status(), StatusCode::OK);
    assert_eq!(resp_json(ev2).await["deduplicated"], 1);

    // 7. Revocation cascades abort & sends abort-ack to Mock Hub
    let rev = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/revocations",
            json!({
                "revocationId": "rev-001",
                "revocationType": "member.revoked",
                "targetUserId": "emp-b",
                "reason": "offboarded"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(rev.status(), StatusCode::OK);
    let rev_json = resp_json(rev).await;
    assert_eq!(rev_json["ackSent"], true);
    assert!(!abort_acks.lock().await.is_empty());

    // 8. Minimal handover manifest sync & offline successor resume
    let put_man = app
        .clone()
        .oneshot(signed_req(
            Method::PUT,
            "/api/enterprise/collab/outcomes/outcome:q4-close/handover-manifest",
            &kp,
            None,
            "ent-79",
            "emp-a",
            json!({
                "summaryText": "Ready for successor takeover of Q4 close.",
                "openDelegationIds": ["hub-del-101"]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(put_man.status(), StatusCode::OK);

    let resume_man = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/handover-manifests/outcome:q4-close/resume",
            &kp,
            None,
            "ent-79",
            "emp-b",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(resume_man.status(), StatusCode::OK);
    assert_eq!(resp_json(resume_man).await["resumed"], true);
}

// ============================================================================
// Test 3: FP-080 Real Two-User Two-Phase Offboarding Handover (Employee A -> Manager B),
//         Rollback, Group Detach, Retired Tombstone, Former Session & Outcome Acceptance Block
// ============================================================================

#[tokio::test]
async fn fp080_two_user_two_phase_handover_rollback_group_detach_and_outcome_guard() {
    let (kp, pem) = gen_ed25519();
    let registered_bots = Arc::new(Mutex::new(Vec::<Value>::new()));
    let authority_state = Arc::new(Mutex::new(HashMap::<String, Value>::new()));
    let reconcile_bots = Arc::new(Mutex::new(Vec::<Value>::new()));

    let reg_c = Arc::clone(&registered_bots);
    let auth_c = Arc::clone(&authority_state);
    let rec_c = Arc::clone(&reconcile_bots);
    let mock_hub = Router::new()
        .route(
            "/api/v1/internal/handovers/bots/register",
            post(move |Json(body): Json<Value>| {
                let reg = Arc::clone(&reg_c);
                async move {
                    reg.lock().await.push(body);
                    Json(json!({ "registered": true }))
                }
            }),
        )
        .route(
            "/api/v1/internal/handovers/{id}/authority",
            get(move |AxumPath(hid): AxumPath<String>| {
                let auth = Arc::clone(&auth_c);
                async move {
                    let v = auth
                        .lock()
                        .await
                        .get(&hid)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    Json(v)
                }
            }),
        )
        .route(
            "/api/v1/internal/handovers/reconcile-ownership",
            post(move || {
                let rec = Arc::clone(&rec_c);
                async move {
                    let bots = rec.lock().await.clone();
                    Json(json!({ "authoritativeBots": bots }))
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    // Two isolated enterprise instances: Departing Employee A & Successor Manager B
    let pool_a = isolated_pool("ho_a").await;
    let pool_b = isolated_pool("ho_b").await;
    let tmp_a = TempDir::new().unwrap();
    let tmp_b = TempDir::new().unwrap();
    let state_a = make_enterprise_state(
        pool_a.clone(),
        &tmp_a,
        "ent-80",
        hub_url.clone(),
        Some("emp-alice"),
        Some(pem.clone()),
    );
    let state_b = make_enterprise_state(
        pool_b.clone(),
        &tmp_b,
        "ent-80",
        hub_url.clone(),
        Some("mgr-bob"),
        Some(pem),
    );
    let app_a = build_app(state_a.clone());
    let app_b = build_app(state_b.clone());

    // 1. Departing Employee A creates enterprise Bot -> registered with Hub!
    let create_resp = app_a
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/v0/bots",
            &kp,
            None,
            "ent-80",
            "emp-alice",
            json!({
                "name": "TreasuryBot",
                "title": "Treasury Assistant",
                "instructions": "Prepare daily cashflow reports using standard GAAP rules."
            }),
        ))
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let create_json = resp_json(create_resp).await;
    assert_eq!(create_json["hubRegistered"], true);
    let bot_id = Uuid::parse_str(create_json["bot"]["id"].as_str().unwrap()).unwrap();
    assert_eq!(registered_bots.lock().await.len(), 1);

    // Seed mixed business + private data on Instance A:
    // - business_approved memory (MUST transfer)
    // - personal_private memory (MUST NOT transfer)
    // - process_secret (MUST NOT transfer)
    // - group channel membership + open group task (MUST detach & release on finalize!)
    // - enabled routine (MUST pause on freeze and export enabled=false)
    // - active run + pending_verify side effect + bitwarden approval_request
    // - Outcome owned by emp-alice (Manager B MUST get 403 outcome_acceptance_forbidden!)
    let mem_repo = Spec005MemoryRepo::new(pool_a.clone());
    mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "emp-alice".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Note,
            visibility_class: MemoryVisibility::BusinessApproved,
            fact: "GAAP reconciliation runs every Friday.".to_owned(),
            logical_id: Some("gaap-friday".to_owned()),
            importance: 0.9,
            origin: "owner".to_owned(),
            source: "owner".to_owned(),
            run_id: None,
            actor_user_id: Some("emp-alice".to_owned()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();
    mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "emp-alice".to_owned(),
            scope: MemoryScope::User,
            tier: MemoryTier::Note,
            visibility_class: MemoryVisibility::PersonalPrivate,
            fact: "Alice personal salary expectations and private notes.".to_owned(),
            logical_id: Some("alice-private".to_owned()),
            importance: 0.9,
            origin: "owner".to_owned(),
            source: "owner".to_owned(),
            run_id: None,
            actor_user_id: Some("emp-alice".to_owned()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();

    let plugin_repo_a = PluginRepo::new(pool_a.clone());
    let enc_sec = encrypt_secret(&state_a.config.auth_secret, b"super-secret-value").unwrap();
    plugin_repo_a
        .upsert_process_secret(&ProcessSecret {
            owner_key: "emp-alice".to_owned(),
            name: "ERP_KEY".to_owned(),
            bot_id: Some(bot_id),
            protected: true,
            secret_enc: enc_sec,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();

    // Group channel + member + open group task
    let group_ch_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, group_mode) VALUES ($1, 'group', 'Finance Group', 'coordinated')",
    )
    .bind(group_ch_id)
    .execute(&pool_a)
    .await
    .unwrap();
    sqlx::query("INSERT INTO channel_members (channel_id, bot_id, ordinal) VALUES ($1, $2, 0)")
        .bind(group_ch_id)
        .bind(bot_id)
        .execute(&pool_a)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO group_tasks (id, channel_id, number, title_key, title, status, assignee_bot_id, revision) VALUES ($1, $2, 1, 'prepare-q4-sheet', 'Prepare Q4 sheet', 'in_progress', $3, 1)",
    )
    .bind(new_uuid_v7())
    .bind(group_ch_id)
    .bind(bot_id)
    .execute(&pool_a)
    .await
    .unwrap();

    // Enabled routine
    let rt_repo = Spec005RoutineRepo::new(pool_a.clone());
    let _routine = rt_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(bot_id),
            channel_id: None,
            executor_bot_id: Some(bot_id),
            slug: "daily-cashflow".to_owned(),
            name: "Daily Cashflow".to_owned(),
            prompt: "Summarize daily cashflow.".to_owned(),
            schedule_kind: botseat_core::enums::RoutineScheduleKind::Interval,
            cron_expression: None,
            interval_seconds: Some(3600),
            timezone_mode: "user".to_owned(),
            timezone: Some("UTC".to_owned()),
            trigger_config: json!({}),
            enabled: true,
            next_run_at: Some(Utc::now()),
        })
        .await
        .unwrap();

    // Active run + pending_verify side effect + bitwarden approval_request
    let run_id = new_uuid_v7();
    let runtime_repo_a = RuntimeRepo::new(pool_a.clone());
    runtime_repo_a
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
            ownership_epoch: 1,
            target_computer_id: None,
            required_isolation_rank: 0,
            desktop_required: false,
            working_directory: None,
            external_side_effect_state: SideEffectState::PendingVerify,
            pause_reason_code: None,
            request_progress: None,
            request_next_check_at: None,
            memory_review_pending: false,
            background_work_pending: false,
            inference_provider: None,
            inference_model: None,
            inference_fallback: None,
            result_summary: None,
            error: None,
            started_at: Some(Utc::now()),
            completed_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();
    sqlx::query(
        r#"
        INSERT INTO run_side_effects (id, action_id, run_id, bot_id, action_type, classification, target_summary, state)
        VALUES ($1, 'call-erp-post-1', $2, $3, 'erp_post', 'external_write', 'Posted draft journal', 'pending_verify')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(run_id)
    .bind(bot_id)
    .execute(&pool_a)
    .await
    .unwrap();
    plugin_repo_a
        .insert_approval_request(&ApprovalRequest {
            id: new_uuid_v7(),
            kind: ApprovalKind::BitwardenRead,
            owner_user_id: "emp-alice".to_owned(),
            bot_id: Some(bot_id),
            run_id: Some(run_id),
            channel_id: None,
            message_id: None,
            source_call_id: Some("bw-call-1".to_owned()),
            status: ApprovalStatus::ApprovalPending,
            policy_version: Some(1),
            read_lease_digest: None,
            request_payload: json!({}),
            decision_payload: None,
            expires_at: None,
            decided_at: None,
            consumed_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();

    // Export BEFORE freeze MUST fail (`409 bot_not_frozen`)
    let pre_freeze_exp = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/export",
            json!({
                "handoverId": "ho-early",
                "botId": bot_id,
                "targetOwnerUserId": "mgr-bob",
                "expectedSourceEpoch": 1,
                "targetEpoch": 2
            }),
        ))
        .await
        .unwrap();
    assert_eq!(pre_freeze_exp.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(pre_freeze_exp).await["error"]["code"],
        "bot_not_frozen"
    );

    // 2. Freeze on Instance A -> cancels runs, pauses routines, expires approvals, scans uncertain side effects
    let freeze_resp = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/freeze",
            json!({ "botId": bot_id, "reason": "employee_offboarding" }),
        ))
        .await
        .unwrap();
    assert_eq!(freeze_resp.status(), StatusCode::OK);
    let freeze_json = resp_json(freeze_resp).await;
    assert_eq!(freeze_json["freeze"]["cancelledRuns"], 1);
    assert_eq!(freeze_json["freeze"]["pausedRoutines"], 1);
    assert_eq!(freeze_json["freeze"]["expiredApprovals"], 1);
    assert_eq!(
        freeze_json["freeze"]["uncertainSideEffects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 3. Test Rollback path: export -> rollback-export -> stage-import -> cleanup-staged
    let exp_rb = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/export",
            json!({
                "handoverId": "ho-rollback-1",
                "botId": bot_id,
                "targetOwnerUserId": "mgr-bob",
                "expectedSourceEpoch": 1,
                "targetEpoch": 2
            }),
        ))
        .await
        .unwrap();
    assert_eq!(exp_rb.status(), StatusCode::OK);
    let rb_bundle = resp_json(exp_rb).await["bundle"].clone();

    let rb_stage = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/stage-import",
            json!({ "bundle": rb_bundle }),
        ))
        .await
        .unwrap();
    assert_eq!(rb_stage.status(), StatusCode::OK);

    let rb_src = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/rollback-export",
            json!({ "handoverId": "ho-rollback-1", "botId": bot_id }),
        ))
        .await
        .unwrap();
    assert_eq!(rb_src.status(), StatusCode::OK);
    assert_eq!(resp_json(rb_src).await["enterpriseLifecycle"], "frozen");

    let rb_dst = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/cleanup-staged",
            json!({ "handoverId": "ho-rollback-1", "botId": bot_id }),
        ))
        .await
        .unwrap();
    assert_eq!(rb_dst.status(), StatusCode::OK);
    assert_eq!(resp_json(rb_dst).await["cleaned"], true);

    // 4. Full Commit path: export -> idempotent stage-import -> activate -> finalize-source-cleanup
    let exp_ok = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/export",
            json!({
                "handoverId": "ho-commit-2",
                "botId": bot_id,
                "targetOwnerUserId": "mgr-bob",
                "expectedSourceEpoch": 1,
                "targetEpoch": 2
            }),
        ))
        .await
        .unwrap();
    assert_eq!(exp_ok.status(), StatusCode::OK);
    let bundle = resp_json(exp_ok).await["bundle"].clone();
    // Privacy assertions: only 1 business_approved memory, zero personal_private, routine paused
    let mems = bundle["businessMemories"].as_array().unwrap();
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0]["fact"], "GAAP reconciliation runs every Friday.");
    assert!(!bundle.to_string().contains("salary expectations"));
    assert!(!bundle.to_string().contains("super-secret-value"));
    assert_eq!(bundle["pausedRoutines"][0]["enabled"], false);

    // P2-4: stage-import without explicit target owner on an unconfigured instance MUST reject (no self-attestation)
    let tmp_unowned = TempDir::new().unwrap();
    let unowned_state = make_enterprise_state(
        pool_b.clone(),
        &tmp_unowned,
        "ent-80",
        hub_url.clone(),
        None,
        None,
    );
    let unowned_app = build_app(unowned_state);
    let self_attest_rejected = unowned_app
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/stage-import",
            json!({ "bundle": bundle }),
        ))
        .await
        .unwrap();
    assert_eq!(self_attest_rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp_json(self_attest_rejected).await["error"]["code"],
        "handover_assignee_invalid"
    );

    // Idempotent stage-import (called twice)
    for _ in 0..2 {
        let st = app_b
            .clone()
            .oneshot(internal_req(
                Method::POST,
                "/api/internal/handover/stage-import",
                json!({ "bundle": bundle }),
            ))
            .await
            .unwrap();
        assert_eq!(st.status(), StatusCode::OK);
        assert_eq!(resp_json(st).await["status"], "staged");
    }

    // Uncommitted receipt rejected
    let bad_act = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/activate",
            json!({
                "authorityReceipt": {
                    "handoverId": "ho-commit-2",
                    "botId": bot_id,
                    "enterpriseId": "ent-80",
                    "status": "pending",
                    "authoritativeOwnerUserId": "mgr-bob",
                    "authoritativeEpoch": 2
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(bad_act.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(bad_act).await["error"]["code"],
        "authority_unverified"
    );

    // Committed Hub authority receipt activates Bot for Manager B at epoch 2!
    let receipt = json!({
        "handoverId": "ho-commit-2",
        "botId": bot_id,
        "enterpriseId": "ent-80",
        "status": "committed",
        "authoritativeOwnerUserId": "mgr-bob",
        "authoritativeEpoch": 2
    });
    authority_state
        .lock()
        .await
        .insert("ho-commit-2".to_owned(), receipt.clone());

    let act_ok = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/activate",
            json!({ "authorityReceipt": receipt }),
        ))
        .await
        .unwrap();
    assert_eq!(act_ok.status(), StatusCode::OK);
    let act_json = resp_json(act_ok).await;
    assert_eq!(act_json["ownerUserId"], "mgr-bob");
    assert_eq!(act_json["ownershipEpoch"], 2);
    assert_eq!(act_json["lifecycleStatus"], "active");

    // Manager B can now exclusively access the handed-over Bot at epoch 2
    let mut bob_get = signed_req(
        Method::GET,
        &format!("/api/v0/bots/{bot_id}"),
        &kp,
        None,
        "ent-80",
        "mgr-bob",
        Value::Null,
    );
    bob_get
        .headers_mut()
        .insert("x-botseat-ownership-epoch", "2".parse().unwrap());
    let bob_resp = app_b.clone().oneshot(bob_get).await.unwrap();
    assert_eq!(bob_resp.status(), StatusCode::OK);

    // Stale epoch 1 on Instance B is rejected (`409 ownership_epoch_stale`)
    let mut stale_epoch_req = signed_req(
        Method::GET,
        &format!("/api/v0/bots/{bot_id}"),
        &kp,
        None,
        "ent-80",
        "mgr-bob",
        Value::Null,
    );
    stale_epoch_req
        .headers_mut()
        .insert("x-botseat-ownership-epoch", "1".parse().unwrap());
    let stale_resp = app_b.clone().oneshot(stale_epoch_req).await.unwrap();
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(stale_resp).await["error"]["code"],
        "ownership_epoch_stale"
    );

    // 5. Finalize source cleanup on Instance A:
    //    - Bot marked transferred
    //    - Irreversible `31 retired_agents` tombstone written
    //    - Detached from original group `channel_members` and `group_tasks` released!
    let fin = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/finalize-source-cleanup",
            json!({
                "handoverId": "ho-commit-2",
                "botId": bot_id,
                "targetEpoch": 2
            }),
        ))
        .await
        .unwrap();
    assert_eq!(fin.status(), StatusCode::OK);
    let fin_json = resp_json(fin).await;
    assert_eq!(fin_json["lifecycleStatus"], "transferred");
    assert_eq!(
        fin_json["detachedGroupChannelIds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        fin_json["releasedGroupTaskChannelIds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let ho_repo_a = Spec011HandoverRepo::new(pool_a.clone());
    let tombstone = ho_repo_a.get_retired_agent(bot_id).await.unwrap().unwrap();
    assert_eq!(tombstone.target_epoch, 2);
    let remaining_group_members: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_members WHERE channel_id = $1 AND bot_id = $2",
    )
    .bind(group_ch_id)
    .bind(bot_id)
    .fetch_one(&pool_a)
    .await
    .unwrap();
    assert_eq!(remaining_group_members, 0);

    // 6. Former owner Alice is permanently blocked on Instance A + audit event recorded
    let alice_blocked = app_a
        .clone()
        .oneshot(signed_req(
            Method::GET,
            &format!("/api/v0/bots/{bot_id}"),
            &kp,
            None,
            "ent-80",
            "emp-alice",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(alice_blocked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(alice_blocked).await["error"]["code"],
        "bot_transferred"
    );
    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE topic = 'bot.ownership.denied'")
            .fetch_one(&pool_a)
            .await
            .unwrap();
    assert!(audit_count >= 1);

    // 7. Spec 006 cross-check: Manager B owns the handed-over Bot, but CANNOT accept Alice's historical Outcome!
    let outcome_id = new_uuid_v7();
    let outcome_repo_b = OutcomeRepo::new(pool_b.clone());
    outcome_repo_b
        .insert_outcome(&Outcome {
            id: outcome_id,
            owner_id: "emp-alice".to_owned(),
            owner_user_id: Some("emp-alice".to_owned()),
            enterprise_id: Some("ent-80".to_owned()),
            kind: OutcomeKind::Standard,
            status: "review_ready".to_owned(),
            urgency: "normal".to_owned(),
            executor: "agent".to_owned(),
            lead_bot_id: Some(bot_id),
            channel_id: None,
            title: "Alice Historical Q3 Report".to_owned(),
            summary: None,
            revision: 1,
            current_contract_revision: 1,
            due_at: None,
            brief_cache: None,
            metadata: json!({}),
            accepted_at: None,
            archived_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();
    let bob_accept_alice_outcome = app_b
        .clone()
        .oneshot(signed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/acceptance"),
            &kp,
            None,
            "ent-80",
            "mgr-bob",
            json!({
                "clientRequestId": "req-bob-accept-alice-1",
                "decision": "approve",
                "expectedRevision": 1
            }),
        ))
        .await
        .unwrap();
    assert_eq!(bob_accept_alice_outcome.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(bob_accept_alice_outcome).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    // 8. Startup ownership reconciliation fences stale local bots BEFORE worker queues open
    reconcile_bots.lock().await.push(json!({
        "botId": bot_id,
        "ownerUserId": "mgr-charlie",
        "ownershipEpoch": 3,
        "lifecycle": "transferred"
    }));
    let rec_report = reconcile_enterprise_ownership_on_startup(
        &pool_b,
        &EnterpriseSyncConfig {
            enterprise_id: "ent-80".to_owned(),
            hub_url,
            hub_instance_token: Some("hub-inst-secret-token".to_owned()),
            instance_id: Some("inst-mgr-bob".to_owned()),
            owner_user_id: Some("mgr-bob".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(rec_report.transferred_bots, vec![bot_id]);
    let lifecycle_after: String =
        sqlx::query_scalar("SELECT enterprise_lifecycle FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_one(&pool_b)
            .await
            .unwrap();
    assert_eq!(lifecycle_after, EnterpriseLifecycle::Transferred.as_str());
}

// ============================================================================
// Test 4: FP-081 & FP-082 Templates, Skills, Unknown Mandatory Fail-Closed,
//         Enterprise Plugin Default-Deny, Pathway 3 Private .zip & Pathway 4 Intranet HTTP-MCP
// ============================================================================

#[tokio::test]
async fn fp081_fp082_templates_skills_policy_fail_closed_and_enterprise_plugins_e2e() {
    let (kp, pem) = gen_ed25519();

    // 1. Real local intranet HTTP-MCP JSON-RPC server (Pathway 4)
    let mcp_calls = Arc::new(AtomicUsize::new(0));
    let mcp_calls_c = Arc::clone(&mcp_calls);
    let mock_intranet_mcp = Router::new().route(
        "/mcp",
        post(
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let calls = Arc::clone(&mcp_calls_c);
                async move {
                    assert_eq!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                        Some("Bearer emp-personal-erp-token")
                    );
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": body["id"],
                        "result": { "ok": true, "tool": body["params"]["name"], "invoiceCount": 42 }
                    }))
                }
            },
        ),
    );
    let mcp_base = start_mock_http(mock_intranet_mcp).await;
    let mcp_endpoint = format!("{mcp_base}/mcp");

    // 2. Build valid Pathway 3 private .zip plugin package
    let manifest_bytes =
        br#"{"pluginKey":"corp-private-zip","version":"1.5.0","name":"Corp Private Zip"}"#;
    let zip_bytes = build_stored_zip_bytes(&[
        ("plugin.json", manifest_bytes),
        ("instructions.md", b"Private enterprise workflow plugin"),
    ]);
    let good_zip_sha = sha256_hex(&zip_bytes);
    let skill_content = "# Enterprise Compliance Skill\nAlways cite GAAP sections.\n";
    let skill_sha = sha256_hex(skill_content.as_bytes());

    let allow_mcp_plugin = Arc::new(AtomicBool::new(true));
    let allow_mcp_c = Arc::clone(&allow_mcp_plugin);
    let zip_for_route = zip_bytes.clone();
    let zip_sha_for_pol = good_zip_sha.clone();
    let mcp_ep_for_pol = mcp_endpoint.clone();
    let skill_sha_c = skill_sha.clone();

    let mock_hub = Router::new()
        .route(
            "/api/v1/templates/submissions",
            post(|Json(body): Json<Value>| async move {
                Json(json!({ "submissionId": "sub-1", "digest": body["digest"] }))
            }),
        )
        .route(
            "/api/v1/templates/catalog/{id}",
            get(|AxumPath(id): AxumPath<String>| async move {
                Json(json!({
                    "id": id,
                    "name": "Compliance Officer Bot",
                    "instructions": "Audit enterprise policies.",
                    "digest": "abc123"
                }))
            }),
        )
        .route(
            "/api/v1/templates/{id}/versions/{v}/instantiation-check",
            post(|| async { Json(json!({ "allowed": true, "policyVersion": "pv-1" })) }),
        )
        .route(
            "/api/v1/templates/preflight-check",
            post(|| async { Json(json!({ "passed": true, "policyVersion": "pv-1" })) }),
        )
        .route(
            "/api/v1/templates/assets/{asset_id}/install-check",
            post(move |AxumPath(asset_id): AxumPath<String>| {
                let ssha = skill_sha_c.clone();
                async move {
                    if asset_id == "skill-bad-sha" {
                        Json(json!({
                            "decision": "ALLOW",
                            "slug": "bad-sha",
                            "name": "Bad SHA",
                            "version": "1.0.0",
                            "content": "tampered content",
                            "contentSha256": "0".repeat(64)
                        }))
                    } else {
                        Json(json!({
                            "decision": "ALLOW",
                            "slug": "gaap-compliance",
                            "name": "GAAP Compliance",
                            "version": "2.0.0",
                            "content": skill_content,
                            "contentSha256": ssha
                        }))
                    }
                }
            }),
        )
        .route(
            "/api/v1/internal/handovers/bots/register",
            post(|| async { Json(json!({ "registered": true })) }),
        )
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let allow_mcp = Arc::clone(&allow_mcp_c);
                let zsha = zip_sha_for_pol.clone();
                let mep = mcp_ep_for_pol.clone();
                async move {
                    let mut plugins = vec![json!({
                        "pluginKey": "corp-private-zip",
                        "name": "Corp Private Zip",
                        "sourceOrigin": "enterprise_custom",
                        "enabled": true,
                        "packageDownloadPath": "/api/v1/app-plugins/packages/corp-private-zip.zip",
                        "packageSha256": zsha
                    })];
                    if allow_mcp.load(Ordering::SeqCst) {
                        plugins.push(json!({
                            "pluginKey": "corp-erp-mcp",
                            "name": "Corp ERP MCP",
                            "displayNameZh": "企业内网 ERP MCP",
                            "sourceOrigin": "enterprise_mcp",
                            "enabled": true,
                            "mcpConfig": {
                                "endpoint": mep,
                                "transport": "http",
                                "auth": "token",
                                "headers": { "x-corp-env": "prod" }
                            }
                        }));
                    }
                    Json(json!({
                        "policyVersion": 10,
                        "allowCustomMcp": false,
                        "allowCustomPluginSources": false,
                        "allowedPlugins": plugins
                    }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/{key}/install-check",
            post(|AxumPath(key): AxumPath<String>| async move {
                if matches!(key.as_str(), "corp-private-zip" | "corp-erp-mcp") {
                    Json(json!({ "decision": "ALLOW" }))
                } else {
                    Json(json!({ "decision": "DENY" }))
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/packages/corp-private-zip.zip",
            get(move || {
                let data = zip_for_route.clone();
                async move { data }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("fp081_82").await;
    let tmp = TempDir::new().unwrap();
    let state = make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-81",
        hub_url,
        Some("emp-a"),
        Some(pem),
    );
    let app = build_app(state);

    // 1. Template sanitizer blocks cyclic DAG + secret + intranet IP, allows clean template
    let bad_sub = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/submissions",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "kind": "outcome_workflow",
                "payload": {
                    "description": "Call 10.0.0.5 with sk-proj-1234567890abcdef12345",
                    "tasks": [
                        { "planKey": "a", "dependsOn": ["b"] },
                        { "planKey": "b", "dependsOn": ["a"] }
                    ]
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(bad_sub.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp_json(bad_sub).await["error"]["code"],
        "template_sanitization_blocked"
    );

    let ok_sub = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/submissions",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "kind": "bot_role",
                "title": "Clean Role",
                "payload": { "name": "Auditor", "instructions": "Follow SOP." }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(ok_sub.status(), StatusCode::CREATED);

    // 2. Import independent Bot from role template & enforce mandatory reauth on workflow instantiation
    let imp_bot = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-role-1/import-bot",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "version": "1.0.0",
                "knowledgeMounts": [{ "fileId": "kf-1", "mountPath": "docs/sop.md" }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(imp_bot.status(), StatusCode::CREATED);
    let bot_id = resp_json(imp_bot).await["bot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let no_reauth = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-wf-1/instantiate-outcome",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "version": "1.0.0",
                "approvalConfirmed": false,
                "projectId": "proj-1",
                "executionEnvironmentId": "env-1",
                "roleSlotMappings": { "lead": bot_id }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(no_reauth.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(no_reauth).await["error"]["code"],
        "template_reauth_required"
    );

    let ok_wf = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-wf-1/instantiate-outcome",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "version": "1.0.0",
                "approvalConfirmed": true,
                "projectId": "proj-1",
                "executionEnvironmentId": "env-1",
                "roleSlotMappings": { "lead": bot_id }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(ok_wf.status(), StatusCode::CREATED);

    // 3. Enterprise skill install: bad SHA rejected, valid SHA installed & uninstalled
    let bad_skill = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/skills/skill-bad-sha/install",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(bad_skill.status(), StatusCode::CONFLICT);
    assert_eq!(
        resp_json(bad_skill).await["error"]["code"],
        "enterprise_skill_sha256_mismatch"
    );

    let ok_skill = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/skills/skill-gaap/install",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(ok_skill.status(), StatusCode::CREATED);

    // 4. Unknown mandatory policy directive immediately pauses assets (Fail-Closed), reauthorize restores
    let unk_dir = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-unknown-1",
                    "policyType": "future_unrecognized_dlp_gate_v9",
                    "enforcement": "mandatory",
                    "targetAssetKey": "tpl-role-1"
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(unk_dir.status(), StatusCode::OK);
    assert_eq!(resp_json(unk_dir).await["pausedAssets"], 1);

    let prov_paused = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            &format!("/api/enterprise/templates/provenance/bot/{bot_id}"),
            &kp,
            None,
            "ent-81",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(
        resp_json(prov_paused).await["provenance"]["policy_status"],
        "paused_by_policy"
    );

    let reauth = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            &format!("/api/enterprise/templates/provenance/bot/{bot_id}/reauthorize"),
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "approvalConfirmed": true }),
        ))
        .await
        .unwrap();
    assert_eq!(reauth.status(), StatusCode::OK);
    assert_eq!(
        resp_json(reauth).await["provenance"]["policy_status"],
        "active"
    );

    // 5. Enterprise Plugin Center (`FP-082`):
    //    - Default-Deny blocks codex-host, custom MCP, and custom plugin source
    let blocked_plugin = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/codex-host/install",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(blocked_plugin.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(blocked_plugin).await["error"]["code"],
        "enterprise_plugin_not_authorized"
    );

    let blocked_mcp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/custom-mcp",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "name": "rogue-mcp", "endpoint": "http://evil.local" }),
        ))
        .await
        .unwrap();
    assert_eq!(blocked_mcp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(blocked_mcp).await["error"]["code"],
        "enterprise_custom_mcp_blocked"
    );

    let blocked_src = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/sources",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "name": "rogue", "url": "https://evil.example/plugins.json" }),
        ))
        .await
        .unwrap();
    assert_eq!(blocked_src.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(blocked_src).await["error"]["code"],
        "enterprise_plugin_source_blocked"
    );

    //    - Pathway 3: Private .zip SHA-256 verified download & install
    let inst_zip = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-private-zip/install",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(inst_zip.status(), StatusCode::CREATED);
    assert_eq!(
        resp_json(inst_zip).await["installation"]["sha256"],
        good_zip_sha
    );

    //    - P1-4: Non-MCP plugin invoke without mounted runtime MUST return 501 `plugin_runtime_unavailable`
    //      and persist `failed` invocation audit (never fake `"status":"completed"`!)
    let non_mcp_invoke = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-private-zip/invoke",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "toolName": "run_workflow", "arguments": {} }),
        ))
        .await
        .unwrap();
    assert_eq!(non_mcp_invoke.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        resp_json(non_mcp_invoke).await["error"]["code"],
        "plugin_runtime_unavailable"
    );
    let (non_mcp_inv_status, non_mcp_inv_err): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM plugin_invocations WHERE tool_name = 'run_workflow' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(non_mcp_inv_status, "failed");
    assert!(
        non_mcp_inv_err
            .as_deref()
            .unwrap_or_default()
            .contains("No runtime execution host")
    );

    //    - Pathway 4: Intranet HTTP-MCP install, encrypted personal token connect, real JSON-RPC invoke!
    let inst_mcp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-erp-mcp/install",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({}),
        ))
        .await
        .unwrap();
    assert_eq!(inst_mcp.status(), StatusCode::CREATED);

    let conn_mcp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-erp-mcp/connections",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({
                "accountLabel": "emp-a-erp",
                "accessToken": "emp-personal-erp-token"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(conn_mcp.status(), StatusCode::CREATED);

    let invoke_ok = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-erp-mcp/invoke",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "toolName": "list_invoices", "arguments": { "quarter": "Q4" } }),
        ))
        .await
        .unwrap();
    assert_eq!(invoke_ok.status(), StatusCode::OK);
    let invoke_json = resp_json(invoke_ok).await;
    assert_eq!(invoke_json["transport"], "enterprise_mcp_http");
    assert_eq!(invoke_json["result"]["result"]["invoiceCount"], 42);
    assert_eq!(mcp_calls.load(Ordering::SeqCst), 1);

    //    - Real-time Hub revocation directive stops connection & blocks future calls with 403 enterprise_plugin_revoked
    allow_mcp_plugin.store(false, Ordering::SeqCst);
    let revoke_dir = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-revoke-mcp-1",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "enforcement": "mandatory",
                    "pluginKey": "corp-erp-mcp"
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(revoke_dir.status(), StatusCode::OK);
    assert_eq!(resp_json(revoke_dir).await["revokedPluginConnections"], 1);

    let invoke_revoked = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/plugins/corp-erp-mcp/invoke",
            &kp,
            None,
            "ent-81",
            "emp-a",
            json!({ "toolName": "list_invoices" }),
        ))
        .await
        .unwrap();
    assert_eq!(invoke_revoked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(invoke_revoked).await["error"]["code"],
        "enterprise_plugin_revoked"
    );

    //    - Uninstall remains ALWAYS permitted (`canUninstall = true`) even after revocation!
    let uninstall_ok = app
        .clone()
        .oneshot(signed_req(
            Method::DELETE,
            "/api/plugins/corp-erp-mcp",
            &kp,
            None,
            "ent-81",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(uninstall_ok.status(), StatusCode::OK);
    assert_eq!(resp_json(uninstall_ok).await["uninstalled"], true);
}

// ============================================================================
// Test 5: Round 1 P1-1, P1-3, P1-6 E2E — Startup Ownership Reconciliation Fail-Closed,
//         Worker Queue Blocking, Directive Poll Degradation & Bot Registration Atomicity
// ============================================================================

struct CountingJobHandler {
    handled: Arc<AtomicUsize>,
}

#[async_trait]
impl JobHandler for CountingJobHandler {
    async fn handle(&self, _job: &JobRecord) -> Result<(), DbError> {
        self.handled.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn p1_startup_reconcile_fail_closed_directive_degrade_and_bot_registration_atomicity() {
    let (kp, pem) = gen_ed25519();
    let reconcile_status = Arc::new(AtomicU16::new(503));
    let directive_status = Arc::new(AtomicU16::new(503));
    let register_status = Arc::new(AtomicU16::new(200));
    let register_hits = Arc::new(AtomicUsize::new(0));

    let rec_st = Arc::clone(&reconcile_status);
    let dir_st = Arc::clone(&directive_status);
    let reg_st = Arc::clone(&register_status);
    let reg_hits = Arc::clone(&register_hits);

    let mock_hub = Router::new()
        .route(
            "/api/v1/internal/handovers/reconcile-ownership",
            post(move || {
                let st = rec_st.load(Ordering::SeqCst);
                async move {
                    if st == 200 {
                        (StatusCode::OK, Json(json!({ "authoritativeBots": [] })))
                    } else {
                        (
                            StatusCode::from_u16(st).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                            Json(json!({ "error": "hub_down" })),
                        )
                    }
                }
            }),
        )
        .route(
            "/api/v1/templates/directives",
            get(move || {
                let st = dir_st.load(Ordering::SeqCst);
                async move {
                    if st == 200 {
                        (StatusCode::OK, Json(json!({ "directives": [] })))
                    } else {
                        (
                            StatusCode::from_u16(st).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                            Json(json!({ "error": "hub_down" })),
                        )
                    }
                }
            }),
        )
        .route(
            "/api/v1/internal/handovers/bots/register",
            post(move || {
                let st = reg_st.load(Ordering::SeqCst);
                let hits = Arc::clone(&reg_hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if st == 200 {
                        (StatusCode::OK, Json(json!({ "registered": true })))
                    } else {
                        (
                            StatusCode::from_u16(st).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                            Json(
                                json!({ "error": { "code": "hub_rejected", "message": "denied" } }),
                            ),
                        )
                    }
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("p1_fc").await;
    let tmp = TempDir::new().unwrap();
    let runtime_policy = Arc::new(EnterpriseRuntimePolicy::new(
        SpacePolicyState::Active,
        Vec::new(),
        true,
    ));
    let state = make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-fc",
        hub_url.clone(),
        Some("emp-alice"),
        Some(pem),
    )
    .with_enterprise_policy(Arc::clone(&runtime_policy));
    let app = build_app(state);

    let sync_cfg = EnterpriseSyncConfig {
        enterprise_id: "ent-fc".to_owned(),
        hub_url: hub_url.clone(),
        hub_instance_token: Some("hub-inst-secret-token".to_owned()),
        instance_id: Some("inst-emp-alice".to_owned()),
        owner_user_id: Some("emp-alice".to_owned()),
    };

    // --- P1-3: Enterprise Bot Creation + Hub Registration Atomicity ---
    // (a) Permanent Hub 403 rejection MUST roll back local Bot + DM channel (zero orphan rows!)
    register_status.store(403, Ordering::SeqCst);
    let rej_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/v0/bots",
            &kp,
            None,
            "ent-fc",
            "emp-alice",
            json!({
                "name": "RejectedBot",
                "title": "Should Rollback",
                "instructions": "Test rollback on 4xx."
            }),
        ))
        .await
        .unwrap();
    assert_eq!(rej_resp.status(), StatusCode::FORBIDDEN);
    let orphan_bots: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE name = 'RejectedBot'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(orphan_bots, 0, "4xx Hub reject must roll back bot row");
    let orphan_dms: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM channels WHERE kind = 'bot_dm' AND name = 'RejectedBot'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        orphan_dms, 0,
        "4xx Hub reject must roll back bot_dm channel"
    );

    // (b) Transient Hub 503 failure MUST persist Bot + enqueue retryable `handover.bot_register` outbox event
    register_status.store(503, Ordering::SeqCst);
    let def_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/v0/bots",
            &kp,
            None,
            "ent-fc",
            "emp-alice",
            json!({
                "name": "DeferredBot",
                "title": "Outbox Bot",
                "instructions": "Retry registration on Hub recovery."
            }),
        ))
        .await
        .unwrap();
    assert_eq!(def_resp.status(), StatusCode::CREATED);
    let def_json = resp_json(def_resp).await;
    assert_eq!(def_json["hubRegistered"], false);
    let bot_id = Uuid::parse_str(def_json["bot"]["id"].as_str().unwrap()).unwrap();
    let pending_outbox: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM enterprise_collab_events WHERE event_type = 'handover.bot_register' AND status = 'pending'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending_outbox, 1);

    // Hub recovers -> flush delivers outbox event and marks it processed!
    register_status.store(200, Ordering::SeqCst);
    let flushed = flush_enterprise_collab_outbox(&pool, &sync_cfg, 10)
        .await
        .unwrap();
    assert_eq!(flushed, 1);
    let processed_outbox: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM enterprise_collab_events WHERE event_type = 'handover.bot_register' AND status = 'processed'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(processed_outbox, 1);

    // --- P1-1: Startup Ownership Reconciliation Fail-Closed on Hub 503 ---
    // Seed a queued enterprise run and a queued job before startup reconciliation
    let runtime_repo = RuntimeRepo::new(pool.clone());
    let run_id = new_uuid_v7();
    runtime_repo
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
            status: RunStatus::Queued,
            runtime_turn_id: None,
            runtime_engine: "native".to_owned(),
            runtime_adapter_id: None,
            ownership_epoch: 1,
            target_computer_id: None,
            required_isolation_rank: 0,
            desktop_required: false,
            working_directory: None,
            external_side_effect_state: SideEffectState::None,
            pause_reason_code: None,
            request_progress: None,
            request_next_check_at: None,
            memory_review_pending: false,
            background_work_pending: false,
            inference_provider: None,
            inference_model: None,
            inference_fallback: None,
            result_summary: None,
            error: None,
            started_at: None,
            completed_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();
    JobQueueRepo::new(pool.clone())
        .enqueue(&EnqueueJob {
            queue_name: JobQueueName::BotWake,
            dedupe_key: None,
            priority: 0,
            payload: json!({ "botId": bot_id, "runId": run_id }),
            run_at: None,
            max_attempts: 3,
        })
        .await
        .unwrap();

    reconcile_status.store(503, Ordering::SeqCst);
    let rec_err = enforce_startup_ownership_reconciliation_fail_closed(
        &pool,
        &sync_cfg,
        &runtime_policy,
        2,
        Duration::from_millis(20),
    )
    .await
    .expect_err("503 Hub must fail-closed on startup ownership reconciliation");
    assert!(
        rec_err.to_string().contains("authority_unverified"),
        "expected authority_unverified error, got: {rec_err}"
    );
    assert_eq!(
        runtime_policy.policy_state(),
        SpacePolicyState::PausedUnverified
    );
    assert!(!runtime_policy.is_background_consumption_allowed(true));

    // Queued enterprise run MUST be interrupted with pause_reason_code = 'authority_unverified'
    let (run_status, pause_reason): (String, Option<String>) =
        sqlx::query_as("SELECT status, pause_reason_code FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(run_status, "interrupted");
    assert_eq!(pause_reason.as_deref(), Some("authority_unverified"));

    // Live HTTP `/api/auth/config` immediately reflects `paused_unverified`
    let auth_cfg = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let auth_cfg_json = resp_json(auth_cfg).await;
    assert_eq!(auth_cfg_json["space"]["policyState"], "paused_unverified");
    assert_eq!(
        auth_cfg_json["compatibility"]["policyState"],
        "paused_unverified"
    );

    // WorkerRuntime configured with the Fail-Closed runtime_policy MUST NOT consume queued jobs!
    let handled = Arc::new(AtomicUsize::new(0));
    let w_cfg = WorkerConfig {
        enterprise_id: Some("ent-fc".to_owned()),
        hub_url: Some(hub_url.clone()),
        hub_instance_token: Some("hub-inst-secret-token".to_owned()),
        ..WorkerConfig::default()
    };
    let mut worker = WorkerRuntime::new(pool.clone(), w_cfg, None, None, None);
    worker.set_enterprise_policy(Arc::clone(&runtime_policy));
    worker.register_handler(
        JobQueueName::BotWake,
        1,
        Arc::new(CountingJobHandler {
            handled: Arc::clone(&handled),
        }),
    );
    let cancel = CancellationToken::new();
    let handle = Arc::new(worker).start(cancel.clone());
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        handled.load(Ordering::SeqCst),
        0,
        "Worker MUST NOT claim or execute jobs while enterprise ownership is unverified"
    );
    cancel.cancel();
    handle.wait_drained(Duration::from_secs(5)).await;

    // --- P1-6: Consecutive Directive Poll Failures Auto-Degrade Active Policy to PausedUnverified ---
    let poll_policy = EnterpriseRuntimePolicy::new(SpacePolicyState::Active, Vec::new(), true);
    directive_status.store(503, Ordering::SeqCst);
    for _ in 0..DIRECTIVE_POLL_DEGRADE_THRESHOLD {
        let res = poll_enterprise_policy_directives(&pool, &sync_cfg, Some(&poll_policy)).await;
        assert!(
            res.is_err(),
            "directive poll 503 must return Err (never swallow)"
        );
    }
    assert_eq!(
        poll_policy.policy_state(),
        SpacePolicyState::PausedUnverified,
        "consecutive directive poll failures must degrade policyState to paused_unverified"
    );
}

#[tokio::test]
async fn fp079_cross_instance_outbound_delegation_hub_callback_e2e() {
    let (kp, pem) = gen_ed25519();
    let mock_hub = Router::new()
        .route(
            "/api/v1/collab/delegations",
            post(|| async {
                Json(json!({
                    "delegationId": "hub-del-cross-1",
                    "status": "pending_acceptance",
                    "acceptanceLockVersion": 1
                }))
            }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/acceptance",
            post(|| async {
                Json(json!({
                    "status": "verified_accepted",
                    "accepted": true
                }))
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;
    let pool = isolated_pool("fp079_cb").await;
    let tmp = TempDir::new().unwrap();
    let state = make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-011",
        hub_url,
        Some("emp-a"),
        Some(pem),
    );
    let app = build_app(state);

    // 1. Employee A creates an outbound delegation to Employee B (on another instance)
    let create_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations",
            &kp,
            None,
            "ent-011",
            "emp-a",
            json!({
                "recipientUserId": "emp-b",
                "title": "Q4 cost summary",
                "instructions": "Prepare department cost breakdown",
                "originOutcomeRef": "outcome:q4-cost",
                "scopeCeiling": { "projectId": "proj-fin", "allowedResources": ["budget-q4"] }
            }),
        ))
        .await
        .unwrap();
    let status = create_resp.status();
    let created = resp_json(create_resp).await;
    assert_eq!(status, StatusCode::CREATED, "create outbound: {created}");
    assert_eq!(created["delegation"]["status"], "pending_acceptance");
    assert_eq!(
        created["delegation"]["hub_delegation_id"],
        "hub-del-cross-1"
    );

    // 2. Hub pushes recipient's accepted -> progress -> delivered lifecycle callbacks to Instance A
    let ev_resp = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            json!({
                "events": [
                    {
                        "hubEventId": "ev-cross-1",
                        "eventType": "delegation.accepted",
                        "hubDelegationId": "hub-del-cross-1",
                        "payload": { "acceptanceLockVersion": 2, "executorBotId": "bot-b" }
                    },
                    {
                        "hubEventId": "ev-cross-2",
                        "eventType": "delegation.progress",
                        "hubDelegationId": "hub-del-cross-1",
                        "payload": { "progressSummary": "Gathering cost tables", "percentComplete": 60 }
                    },
                    {
                        "hubEventId": "ev-cross-3",
                        "eventType": "delegation.delivered",
                        "hubDelegationId": "hub-del-cross-1",
                        "payload": {
                            "acceptanceLockVersion": 4,
                            "deliverySummary": "Q4 breakdown ready for verification",
                            "authorizedEvidenceRefs": [{ "evidenceType": "report", "title": "Q4.pdf" }]
                        }
                    }
                ]
            }),
        ))
        .await
        .unwrap();
    let status = ev_resp.status();
    let ev_body = resp_json(ev_resp).await;
    assert_eq!(status, StatusCode::OK, "ingest lifecycle events: {ev_body}");
    assert_eq!(ev_body["processed"], 3);
    assert_eq!(ev_body["updatedDelegations"].as_array().unwrap().len(), 3);

    // 3. Employee A lists delegations and sees status == delivered + lock version == 4
    let list_resp = app
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/enterprise/collab/delegations?direction=outbound",
            &kp,
            None,
            "ent-011",
            "emp-a",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = resp_json(list_resp).await;
    let del = &list_body["delegations"][0];
    assert_eq!(del["status"], "delivered");
    assert_eq!(del["acceptance_lock_version"], 4);
    assert_eq!(
        del["payload"]["deliverySummary"],
        "Q4 breakdown ready for verification"
    );

    // 4. Employee A accepts the delivered delegation using optimistic lock version 4
    let accept_resp = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/collab/delegations/hub-del-cross-1/acceptance",
            &kp,
            None,
            "ent-011",
            "emp-a",
            json!({
                "decision": "accept",
                "expectedAcceptanceLockVersion": 4,
                "comment": "Verified and approved"
            }),
        ))
        .await
        .unwrap();
    let status = accept_resp.status();
    let accept_body = resp_json(accept_resp).await;
    assert_eq!(status, StatusCode::OK, "acceptance: {accept_body}");
    assert_eq!(accept_body["delegation"]["status"], "verified_accepted");

    // 5. Late non-terminal event after verified_accepted is safely recorded as late receipt without regressing status
    let late_resp = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-cross-late",
                "eventType": "delegation.progress",
                "hubDelegationId": "hub-del-cross-1",
                "payload": { "progressSummary": "Stale progress packet" }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(late_resp.status(), StatusCode::OK);
    let late_body = resp_json(late_resp).await;
    assert_eq!(late_body["lateReceipts"].as_array().unwrap().len(), 1);
}
