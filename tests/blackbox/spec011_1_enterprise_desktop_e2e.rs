//! Spec 011.1 blackbox acceptance for the enterprise desktop collaboration UI contract.
//!
//! Real ephemeral PostgreSQL 17 (`TEST_DATABASE_URL`, run via `bash scripts/test-db.sh`), a real local
//! HTTP mock Hub and the real Axum router. Verifies:
//! - the two Spec 011.1 additions (`POST /api/enterprise/templates/{id}/preflight`,
//!   `GET /api/enterprise/handover/incoming`): personal-space gating, zero side effects, receiver-only visibility;
//! - the **actual JSON shapes** the desktop client normalizes (records are `snake_case`, requests `camelCase`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::extract::Path as AxumPath;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enums::SpaceType;
use botseat_core::ids::sha256_hex;
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::{PgPoolFactory, run_migrations, validate_test_database_url};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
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
const CONTROL_TOKEN: &str = "test-control-token-secret";

async fn isolated_pool(prefix: &str) -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s111_{prefix}_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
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
    Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-client-capabilities", ENT_CAPS)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header(header::CONTENT_TYPE, "application/json")
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap()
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
    static_pub_pem: String,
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
    cfg.hub_public_key_pem = Some(static_pub_pem);
    cfg.instance_id = Some(format!("inst-{}", owner_user_id.unwrap_or("generic")));
    cfg.enterprise_owner_user_id = owner_user_id.map(str::to_owned);
    AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
}

// ============================================================================
// Test 1: template preflight is gated by space and has zero local side effects
// ============================================================================

#[tokio::test]
async fn template_preflight_is_space_gated_and_side_effect_free() {
    let (kp, pem) = gen_ed25519();
    let check_calls = Arc::new(AtomicUsize::new(0));
    let preflight_calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&check_calls);
    let pc = Arc::clone(&preflight_calls);
    let mock_hub = Router::new()
        .route(
            "/api/v1/templates/{id}/versions/{v}/instantiation-check",
            post(move |AxumPath((id, _v)): AxumPath<(String, String)>| {
                let cc = Arc::clone(&cc);
                async move {
                    cc.fetch_add(1, Ordering::SeqCst);
                    if id == "tpl-blocked" {
                        Json(json!({ "allowed": false, "reason": "Template revoked by policy" }))
                    } else {
                        Json(json!({ "allowed": true, "policyVersion": "pv-7" }))
                    }
                }
            }),
        )
        .route(
            "/api/v1/templates/preflight-check",
            post(move |Json(body): Json<Value>| {
                let pc = Arc::clone(&pc);
                async move {
                    pc.fetch_add(1, Ordering::SeqCst);
                    if body["executionEnvironmentId"] == "env-bad" {
                        Json(json!({ "passed": false, "reason": "Execution environment is not allowed" }))
                    } else {
                        Json(json!({ "passed": true, "policyVersion": "pv-8" }))
                    }
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("pre").await;
    let tmp = TempDir::new().unwrap();
    let app = build_app(make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-111",
        hub_url,
        Some("emp-a"),
        pem,
    ));

    // Role template: allowed
    let r = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-ok/preflight",
            &kp,
            "ent-111",
            "emp-a",
            json!({ "version": "1.0.0", "kind": "bot_role" }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let j = resp_json(r).await;
    assert_eq!(j["allowed"], true);
    assert_eq!(j["passed"], true);
    assert_eq!(j["policyVersion"], "pv-7");
    assert_eq!(
        preflight_calls.load(Ordering::SeqCst),
        0,
        "role preflight must not call Hub preflight-check"
    );

    // Kind defaults to bot_role when omitted
    let r = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-ok/preflight",
            &kp,
            "ent-111",
            "emp-a",
            json!({ "version": "1.0.0" }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // Hub denies instantiation: still 200 with allowed=false so the UI can show the reason
    let r = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-blocked/preflight",
            &kp,
            "ent-111",
            "emp-a",
            json!({ "version": "2.0.0", "kind": "outcome_workflow", "projectId": "p1" }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let j = resp_json(r).await;
    assert_eq!(j["allowed"], false);
    assert_eq!(j["passed"], false);
    assert_eq!(j["reason"], "Template revoked by policy");

    // Workflow: allowed but preflight fails on the environment
    let r = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-wf/preflight",
            &kp,
            "ent-111",
            "emp-a",
            json!({
                "version": "1.0.0",
                "kind": "outcome_workflow",
                "projectId": "p1",
                "executionEnvironmentId": "env-bad",
                "authorizedPlugins": ["github"]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let j = resp_json(r).await;
    assert_eq!(j["allowed"], true);
    assert_eq!(j["passed"], false);
    assert_eq!(j["reason"], "Execution environment is not allowed");

    // Workflow: fully passes
    let r = app
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/enterprise/templates/tpl-wf/preflight",
            &kp,
            "ent-111",
            "emp-a",
            json!({
                "version": "1.0.0",
                "kind": "outcome_workflow",
                "projectId": "p1",
                "executionEnvironmentId": "env-good"
            }),
        ))
        .await
        .unwrap();
    let j = resp_json(r).await;
    assert_eq!(j["passed"], true);
    assert_eq!(j["policyVersion"], "pv-8");
    assert_eq!(check_calls.load(Ordering::SeqCst), 5);
    assert_eq!(preflight_calls.load(Ordering::SeqCst), 2);

    // Zero local side effects
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM bots").await, 0);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM outcomes").await, 0);
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM enterprise_assets").await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM events WHERE topic LIKE 'enterprise.template%'"
        )
        .await,
        0
    );

    // Personal space: 403 on both new endpoints, no Hub traffic
    let before = check_calls.load(Ordering::SeqCst);
    let tmp_p = TempDir::new().unwrap();
    let mut p_cfg = ServerConfig::for_tests(tmp_p.path().to_path_buf());
    p_cfg.space_env.auth_mode = AuthMode::Disabled;
    let p_app = build_app(AppState::new(
        pool,
        p_cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    ));
    let r = p_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/enterprise/templates/tpl-ok/preflight")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "version": "1.0.0" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(r).await["error"]["code"],
        "enterprise_templates_disabled"
    );
    let r = p_app
        .oneshot(
            Request::builder()
                .uri("/api/enterprise/handover/incoming")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp_json(r).await["error"]["code"],
        "enterprise_collab_disabled"
    );
    assert_eq!(check_calls.load(Ordering::SeqCst), before);
}

// ============================================================================
// Test 2: receiver-only handover status through the real two-phase protocol
// ============================================================================

#[tokio::test]
async fn incoming_handover_status_is_visible_to_receiver_only() {
    let (kp, pem) = gen_ed25519();
    let mock_hub = Router::new().route(
        "/api/v1/internal/handovers/bots/register",
        post(|| async { Json(json!({ "registered": true })) }),
    );
    let hub_url = start_mock_http(mock_hub).await;

    let pool_a = isolated_pool("ho_a").await;
    let pool_b = isolated_pool("ho_b").await;
    let tmp_a = TempDir::new().unwrap();
    let tmp_b = TempDir::new().unwrap();
    let app_a = build_app(make_enterprise_state(
        pool_a,
        &tmp_a,
        "ent-111",
        hub_url.clone(),
        Some("emp-alice"),
        pem.clone(),
    ));
    let app_b = build_app(make_enterprise_state(
        pool_b,
        &tmp_b,
        "ent-111",
        hub_url,
        Some("mgr-bob"),
        pem,
    ));

    // Alice creates a bot, then Hub drives freeze -> export -> stage-import (to Bob)
    let created = app_a
        .clone()
        .oneshot(signed_req(
            Method::POST,
            "/api/v0/bots",
            &kp,
            "ent-111",
            "emp-alice",
            json!({ "name": "TreasuryBot", "instructions": "Prepare cashflow reports." }),
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let bot_id = resp_json(created).await["bot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Before any handover: Bob sees an empty list (not an error)
    let r = app_b
        .clone()
        .oneshot(signed_req(
            Method::GET,
            "/api/enterprise/handover/incoming",
            &kp,
            "ent-111",
            "mgr-bob",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(resp_json(r).await["handovers"], json!([]));

    let freeze = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/freeze",
            json!({ "botId": bot_id, "reason": "employee_offboarding" }),
        ))
        .await
        .unwrap();
    assert_eq!(freeze.status(), StatusCode::OK);
    let export = app_a
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/export",
            json!({
                "handoverId": "ho-111",
                "botId": bot_id,
                "targetOwnerUserId": "mgr-bob",
                "expectedSourceEpoch": 1,
                "targetEpoch": 2
            }),
        ))
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    let bundle = resp_json(export).await["bundle"].clone();
    let stage = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/stage-import",
            json!({ "bundle": bundle }),
        ))
        .await
        .unwrap();
    assert_eq!(stage.status(), StatusCode::OK);

    // Bob (receiver) sees a staged handover and an unusable bot
    macro_rules! incoming {
        ($app:expr, $user:expr) => {
            $app.clone()
                .oneshot(signed_req(
                    Method::GET,
                    "/api/enterprise/handover/incoming",
                    &kp,
                    "ent-111",
                    $user,
                    Value::Null,
                ))
                .await
                .unwrap()
        };
    }
    let r = incoming!(app_b, "mgr-bob");
    assert_eq!(r.status(), StatusCode::OK);
    let j = resp_json(r).await;
    let list = j["handovers"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    let h = &list[0];
    assert_eq!(h["handoverId"], "ho-111");
    assert_eq!(h["botId"], bot_id);
    assert_eq!(h["botName"], "TreasuryBot");
    assert_eq!(h["status"], "staged");
    assert_eq!(h["sourceOwnerUserId"], "emp-alice");
    assert_eq!(h["sourceEpoch"], 1);
    assert_eq!(h["targetEpoch"], 2);
    assert_eq!(h["botLifecycle"], "handover_pending");
    assert!(
        !j.to_string().contains("bundleSha256") && !j.to_string().contains("bundle_sha256"),
        "bundle digest must not be exposed"
    );

    // The source instance (Alice) is not the target owner: she sees nothing
    let r = incoming!(app_a, "emp-alice");
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(resp_json(r).await["handovers"], json!([]));

    // Activation with a committed Hub receipt -> status activated, bot lifecycle active
    let act = app_b
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/handover/activate",
            json!({
                "authorityReceipt": {
                    "handoverId": "ho-111",
                    "botId": bot_id,
                    "enterpriseId": "ent-111",
                    "status": "committed",
                    "authoritativeOwnerUserId": "mgr-bob",
                    "authoritativeEpoch": 2
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(act.status(), StatusCode::OK);
    let r = incoming!(app_b, "mgr-bob");
    let j = resp_json(r).await;
    assert_eq!(j["handovers"][0]["status"], "activated");
    assert_eq!(j["handovers"][0]["botLifecycle"], "active");
}

// ============================================================================
// Test 3: the exact JSON shapes the desktop client depends on
// ============================================================================

#[tokio::test]
async fn desktop_contract_shapes_for_delegations_rules_skills_and_channels() {
    let (kp, pem) = gen_ed25519();
    let skill_content = "# Compliance\nCite policy sections.\n";
    let skill_sha = sha256_hex(skill_content.as_bytes());
    let skill_sha_c = skill_sha.clone();

    let mock_hub = Router::new()
        .route(
            "/api/v1/collab/delegations",
            post(|| async {
                Json(json!({ "delegationId": "hub-del-1", "status": "pending_acceptance" }))
            }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/decision",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/api/v1/collab/delegations/{id}/progress",
            post(|| async { Json(json!({ "ok": true })) }),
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
            get(|| async { Json(json!({ "autoAcceptEnabled": true })) }),
        )
        .route(
            "/api/v1/collab/auto-accept-rules",
            put(|| async { Json(json!({ "hubRuleId": "hub-rule-1" })) }),
        )
        .route(
            "/api/v1/collab/channels",
            get(|| async {
                Json(json!({
                    "channels": [{
                        "id": "hub-ch-1",
                        "name": "Engineering",
                        "projectId": "proj-1",
                        "memberRole": "member",
                        "permissions": { "canPost": true },
                        "historyVisibleFromSeq": 1
                    }]
                }))
            }),
        )
        .route(
            "/api/v1/templates/assets",
            get(|| async { Json(json!({ "items": [{ "id": "skill-1", "name": "Compliance" }] })) }),
        )
        .route(
            "/api/v1/templates/assets/{asset_id}/install-check",
            post(move || {
                let sha = skill_sha_c.clone();
                async move {
                    Json(json!({
                        "decision": "ALLOW",
                        "slug": "compliance",
                        "name": "Compliance",
                        "version": "1.2.0",
                        "content": "# Compliance\nCite policy sections.\n",
                        "contentSha256": sha
                    }))
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let pool = isolated_pool("shape").await;
    let tmp = TempDir::new().unwrap();
    let app = build_app(make_enterprise_state(
        pool.clone(),
        &tmp,
        "ent-111",
        hub_url,
        Some("emp-a"),
        pem,
    ));
    let call = |method: Method, uri: &str, body: Value| {
        let req = signed_req(method, uri, &kp, "ent-111", "emp-a", body);
        let app = app.clone();
        async move {
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            (status, resp_json(resp).await)
        }
    };

    // Outbound delegation: record is snake_case, request is camelCase
    let (st, created) = call(
        Method::POST,
        "/api/enterprise/collab/delegations",
        json!({
            "recipientUserId": "emp-b",
            "title": "Prepare Q4 deck",
            "instructions": "Use the approved template.",
            "riskLevel": "low",
            "scopeCeiling": { "projectId": "proj-1", "allowedResources": ["doc:q4"], "maxForwardDepth": 2 },
            "idempotencyKey": "idem-shape-1"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let d = &created["delegation"];
    for key in [
        "id",
        "hub_delegation_id",
        "direction",
        "sender_user_id",
        "recipient_user_id",
        "status",
        "acceptance_lock_version",
        "origin_initiator_user_id",
        "origin_outcome_ref",
        "origin_scope_ceiling",
        "payload",
        "created_at",
        "updated_at",
    ] {
        assert!(
            d.get(key).is_some(),
            "delegation record missing `{key}`: {d}"
        );
    }
    assert_eq!(d["direction"], "outbound");
    assert_eq!(d["status"], "pending_acceptance");
    assert_eq!(d["payload"]["title"], "Prepare Q4 deck");
    assert_eq!(
        d["origin_scope_ceiling"]["originScopeCeiling"]["projectId"],
        "proj-1"
    );
    assert_eq!(d["origin_scope_ceiling"]["hopCount"], 0);
    let outbound_id = d["id"].as_str().unwrap().to_owned();

    // Sender cancels (decision = cancel)
    let (st, cancelled) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{outbound_id}/decision"),
        json!({ "decision": "cancel" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cancelled["delegation"]["status"], "cancelled");

    // Inbound delegation arrives from Hub
    let ingest = app
        .clone()
        .oneshot(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            json!({
                "events": [{
                    "hubEventId": "evt-in-1",
                    "eventType": "delegation.received",
                    "hubDelegationId": "hub-in-del-1",
                    "payload": {
                        "senderUserId": "emp-b",
                        "recipientUserId": "emp-a",
                        "riskLevel": "medium",
                        "title": "Review contract",
                        "instructions": "Check clause 4",
                        "originChain": {
                            "originInitiatorUserId": "emp-b",
                            "originOutcomeRef": "outcome:abc",
                            "originScopeCeiling": { "projectId": "proj-9", "allowedResources": ["doc:c1"], "maxForwardDepth": 3 },
                            "hopCount": 0,
                            "visitedUserIds": ["emp-b", "emp-a"]
                        }
                    }
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(ingest.status(), StatusCode::OK);

    let (st, listed) = call(
        Method::GET,
        "/api/enterprise/collab/delegations?direction=inbound",
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let inbound = &listed["delegations"][0];
    assert_eq!(inbound["direction"], "inbound");
    assert_eq!(inbound["status"], "pending_acceptance");
    // Inbound content lives under payload.raw (title / instructions / riskLevel)
    assert_eq!(inbound["payload"]["raw"]["title"], "Review contract");
    assert_eq!(inbound["payload"]["raw"]["riskLevel"], "medium");
    assert_eq!(
        inbound["origin_scope_ceiling"]["originScopeCeiling"]["projectId"],
        "proj-9"
    );
    let inbound_id = inbound["id"].as_str().unwrap().to_owned();

    // Accept -> progress (summaryText required) -> deliver
    let (st, acc) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{inbound_id}/decision"),
        json!({ "decision": "accept" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc["delegation"]["status"], "accepted");

    let (st, bad_progress) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{inbound_id}/progress"),
        json!({ "progressMilestone": "halfway" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_progress}");

    let (st, prog) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{inbound_id}/progress"),
        json!({ "summaryText": "Clause 4 reviewed", "progressMilestone": "halfway" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prog["delegation"]["status"], "in_progress");

    // Forbidden delivery keys surface as 400 outbound_privacy_violation
    let (st, viol) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{inbound_id}/deliver"),
        json!({ "summaryText": "done", "transcript": "secret chat" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(viol["error"]["code"], "outbound_privacy_violation");

    let (st, delivered) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{inbound_id}/deliver"),
        json!({
            "summaryText": "Clause 4 is fine",
            "authorizedEvidenceRefs": [{ "evidenceId": "ev-1", "title": "Clause", "summary": "Section 4", "sourceType": "outcome_artifact" }],
            "uncoveredGaps": ["Clause 9 not reviewed"],
            "needsVerification": false
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(delivered["delegation"]["status"], "delivered");
    assert_eq!(delivered["delivery"]["summaryText"], "Clause 4 is fine");

    // Sender-side acceptance with the optimistic lock (force the outbound row to `delivered`
    // because the recipient lives on another instance in production)
    let (st, created2) = call(
        Method::POST,
        "/api/enterprise/collab/delegations",
        json!({ "recipientUserId": "emp-c", "title": "Draft memo", "instructions": "One page", "riskLevel": "low" }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let out2 = created2["delegation"]["id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE enterprise_delegations SET status = 'delivered' WHERE id = $1::uuid")
        .bind(&out2)
        .execute(&pool)
        .await
        .unwrap();
    let (st, stale) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{out2}/acceptance"),
        json!({ "decision": "accept", "expectedAcceptanceLockVersion": 99 }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(stale["error"]["code"], "delegation_late_receipt_rejected");
    // The client always sends the lock version it last read from the list
    let (_, outbound_list) = call(
        Method::GET,
        "/api/enterprise/collab/delegations?direction=outbound",
        Value::Null,
    )
    .await;
    let current_lock = outbound_list["delegations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == out2.as_str())
        .unwrap()["acceptance_lock_version"]
        .as_i64()
        .unwrap();
    let (st, ok) = call(
        Method::POST,
        &format!("/api/enterprise/collab/delegations/{out2}/acceptance"),
        json!({ "decision": "accept", "expectedAcceptanceLockVersion": current_lock }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok}");
    assert_eq!(ok["delegation"]["status"], "verified_accepted");

    // Auto-accept rule record shape (snake_case)
    let (st, rule) = call(
        Method::POST,
        "/api/enterprise/collab/auto-accept-rules",
        json!({ "name": "Trusted peers", "allowedSenderUserIds": ["emp-b"], "allowedProjectIds": ["proj-1"] }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let r = &rule["rule"];
    for key in [
        "id",
        "name",
        "allowed_sender_user_ids",
        "allowed_project_ids",
        "max_risk_level",
        "enabled",
        "match_count",
        "last_matched_at",
        "expires_at",
        "executor_bot_id",
    ] {
        assert!(r.get(key).is_some(), "rule record missing `{key}`: {r}");
    }
    assert_eq!(r["max_risk_level"], "low");
    let (st, listed_rules) = call(
        Method::GET,
        "/api/enterprise/collab/auto-accept-rules",
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed_rules["rules"].as_array().unwrap().len(), 1);

    // Channel binding shape
    let (st, chans) = call(Method::GET, "/api/enterprise/collab/channels", Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    let c = &chans["channels"][0];
    for key in [
        "hub_channel_id",
        "project_id",
        "after_sequence",
        "member_role",
        "permissions",
    ] {
        assert!(c.get(key).is_some(), "channel binding missing `{key}`: {c}");
    }
    assert_eq!(c["hub_channel_id"], "hub-ch-1");
    assert_eq!(c["name"], "Engineering", "list adds Hub name for the UI");

    // Enterprise skill: catalog shape, install (workspace), uninstall
    let (st, cat) = call(Method::GET, "/api/enterprise/skills/catalog", Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat.get("catalog").is_some() && cat["installed"].as_array().unwrap().is_empty());
    let (st, inst) = call(
        Method::POST,
        "/api/enterprise/skills/skill-1/install",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let s = &inst["skill"];
    assert_eq!(s["asset_key"], "skill-1");
    assert_eq!(s["asset_version"], "1.2.0");
    assert_eq!(s["policy_status"], "active");
    assert_eq!(s["asset_kind"], "enterprise_skill");
    assert_eq!(s["metadata"]["slug"], "compliance");
    let (_, cat2) = call(Method::GET, "/api/enterprise/skills/catalog", Value::Null).await;
    assert_eq!(cat2["installed"].as_array().unwrap().len(), 1);
    let (st, un) = call(
        Method::DELETE,
        "/api/enterprise/skills/skill-1/install",
        Value::Null,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(un["uninstalled"], true);
    assert_eq!(un["assetId"], "skill-1");
}
