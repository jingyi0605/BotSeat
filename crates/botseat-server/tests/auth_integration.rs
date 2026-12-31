mod common;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::enums::PasswordAlgo;
use botseat_core::ids::new_id_string;
use botseat_core::models::User;
use botseat_db::{IdentityRepo, hash_password_legacy_scrypt};
use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use chrono::{Duration, Utc};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use std::net::SocketAddr;
use tokio_util::sync::CancellationToken;

fn local_request(path: &str) -> axum::http::request::Builder {
    Request::builder()
        .uri(path)
        .header(header::HOST, "127.0.0.1:5175")
        .extension(ConnectInfo(
            "127.0.0.1:43210".parse::<SocketAddr>().unwrap(),
        ))
}

#[tokio::test]
async fn first_owner_is_local_only_and_signs_in_exactly_once() {
    let app = TestApp::new_personal().await;
    let config = || {
        local_request("/api/auth/config")
            .body(Body::empty())
            .unwrap()
    };
    let setup = |username: &str| {
        local_request("/api/auth/setup")
            .method(Method::POST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "http://127.0.0.1:5175")
            .body(Body::from(
                json!({"username": username, "password": "example-pass"}).to_string(),
            ))
            .unwrap()
    };

    assert_eq!(
        response_json(app.send(config()).await).await["ownerSetup"],
        "local"
    );
    let mut remote = config();
    remote.extensions_mut().insert(ConnectInfo(
        "192.0.2.10:43210".parse::<SocketAddr>().unwrap(),
    ));
    assert_eq!(
        response_json(app.send(remote).await).await["ownerSetup"],
        "local"
    );
    let mut cross_site = setup("cross-site");
    cross_site
        .headers_mut()
        .insert(header::ORIGIN, "https://example.com".parse().unwrap());
    assert_eq!(app.send(cross_site).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(app.send(setup("a")).await.status(), StatusCode::BAD_REQUEST);

    // Remote and local concurrent first-owner creation: strictly one succeeds, the other gets 409.
    let mut remote_alice = setup("alice");
    remote_alice.extensions_mut().insert(ConnectInfo(
        "192.0.2.10:43210".parse::<SocketAddr>().unwrap(),
    ));
    let (a, b) = tokio::join!(app.send(remote_alice), app.send(setup("bravo")));
    let (created, rejected) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(created.status(), StatusCode::OK);
    assert!(created.headers().contains_key(header::SET_COOKIE));
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(rejected).await["error"]["code"],
        "owner_already_exists"
    );
    assert!(
        response_json(app.send(config()).await)
            .await
            .get("ownerSetup")
            .is_none()
    );
    let session = response_json(created).await;
    let bearer = format!("Bearer {}", session["token"].as_str().unwrap());
    let bootstrap = || {
        Request::builder()
            .uri("/api/v0/client-bootstrap")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap()
    };
    let snap = response_json(app.send(bootstrap()).await).await;
    assert_eq!(snap["workspace"]["username"], session["user"]["username"]);
    assert_eq!(snap["bots"], json!([]));
    let bot = app
        .send(
            Request::post("/api/v0/bots")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"name":"Atlas"}).to_string()))
                .unwrap(),
        )
        .await;
    assert!(bot.status().is_success());
    assert_eq!(
        response_json(app.send(bootstrap()).await).await["bots"][0]["name"],
        "Atlas"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        1
    );

    let enterprise = TestApp::new_enterprise("corp", None).await;
    assert!(
        response_json(enterprise.send(config()).await)
            .await
            .get("ownerSetup")
            .is_none()
    );
    assert_eq!(
        enterprise.send(setup("alice")).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn login_scrypt_transparent_upgrade_rate_limit_origin_signout_and_owner_credentials() {
    let app = TestApp::new_personal().await;

    // 1. Unauthenticated protected route -> 401
    let resp = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Public auth config -> 200
    let resp = app
        .send(
            Request::builder()
                .uri("/api/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cfg = response_json(resp).await;
    assert_eq!(cfg["mode"], "required");
    assert_eq!(cfg["serverKind"], "personal");
    assert_eq!(cfg["space"]["spaceKind"], "personal");

    // 3. Disabled direct auth path -> 404
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/sign-in/username")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 4. Seed legacy scrypt user and verify transparent upgrade to Argon2id on first login
    let user_id = new_id_string();
    let legacy_hash = hash_password_legacy_scrypt("OldSecretPass123!").unwrap();
    let repo = IdentityRepo::new(app.pool.clone());
    repo.upsert_user(&User {
        id: user_id.clone(),
        username: Some("owner".to_owned()),
        display_name: Some("Owner".to_owned()),
        email: None,
        account_source: "local".to_owned(),
        password_hash: Some(legacy_hash),
        password_algo: PasswordAlgo::Scrypt,
        is_shadow: false,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    })
    .await
    .unwrap();

    // Invalid Origin rejected with 403 invalid_origin
    let bad_origin = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "https://evil.example.com")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "owner", "password": "OldSecretPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_origin).await["error"]["code"],
        "invalid_origin"
    );

    // Valid login upgrades scrypt -> Argon2id and issues Bearer + HttpOnly Cookie
    let login_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "http://127.0.0.1:8787")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "owner", "password": "OldSecretPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let set_cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("botseat_session="));
    assert!(set_cookie.contains("HttpOnly"));
    let login_json = response_json(login_resp).await;
    let bearer_token = login_json["token"].as_str().unwrap().to_owned();

    // Confirm DB user password was transparently upgraded to Argon2id
    let upgraded_user = repo.get_user(&user_id).await.unwrap().unwrap();
    assert_eq!(upgraded_user.password_algo, PasswordAlgo::Argon2id);
    assert!(
        upgraded_user
            .password_hash
            .as_deref()
            .unwrap()
            .starts_with("$argon2id$")
    );

    // Successful logins clear the per-IP rate-limit bucket so multi-tab / NAT users are not 429'd
    let valid_repeat = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "owner", "password": "OldSecretPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(valid_repeat.status(), StatusCode::OK);

    // Rate limit: 3 consecutive wrong-password attempts return 401, 4th within 10s returns 429
    for _ in 0..3 {
        let r = app
            .send(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"username": "owner", "password": "wrong-password"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    let limited = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "owner", "password": "wrong-password"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response_json(limited).await["error"]["code"],
        "rate_limited"
    );

    // Authenticated request succeeds with Bearer
    let authed = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(authed.status(), StatusCode::OK);

    // Register a live VNC stream token, push device, presence, and sign out -> full cascade revocation
    let session_id: String = sqlx::query_scalar("SELECT id FROM sessions LIMIT 1")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    let vnc_cancel = CancellationToken::new();
    app.state
        .live_sessions
        .register(&session_id, vnc_cancel.clone());

    let reg_dev = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/notification-devices")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "installationId": "ios-install-0001",
                        "platform": "ios",
                        "pushToken": "a".repeat(64),
                        "provider": "apns",
                        "apnsEnvironment": "development",
                        "apnsTopic": "com.botseat.ios",
                        "notificationScope": "b".repeat(64),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(reg_dev.status(), StatusCode::CREATED);

    let pres = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/notification-presence")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "clientId": "mac-client-1",
                        "sequence": 1,
                        "platform": "macos",
                        "active": true,
                        "idleSeconds": 0,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(pres.status(), StatusCode::OK);

    // Cross-site Origin on sign-out MUST be rejected with 403 invalid_origin and keep session active
    let bad_signout = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/sign-out")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "https://evil.example.com")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_signout.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_signout).await["error"]["code"],
        "invalid_origin"
    );
    assert!(
        !vnc_cancel.is_cancelled(),
        "rejected cross-site sign-out must NOT revoke active session"
    );

    // Same-origin sign-out succeeds with 200 and cascades revocation
    let signout = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/sign-out")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "http://127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(signout.status(), StatusCode::OK);
    assert!(
        vnc_cancel.is_cancelled(),
        "live VNC/screen stream must be cancelled on sign-out"
    );

    let active_devices: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_devices WHERE active = true")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(active_devices, 0);

    let active_presences: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification_presences WHERE active = true")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(active_presences, 0);

    // Token is now 401
    let after_signout = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(after_signout.status(), StatusCode::UNAUTHORIZED);

    // 5. owner-credentials update clears ALL sessions, disables push_devices, and expires notification_presences atomically (P1-8)
    app.state.login_rate_limiter.clear("127.0.0.1");
    let login2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "owner", "password": "OldSecretPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login2.status(), StatusCode::OK);
    let token2 = response_json(login2).await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Register a new push device + active presence under session 2 before password rotation
    let reg_dev2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/notification-devices")
                .header(header::AUTHORIZATION, format!("Bearer {token2}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "installationId": "ios-install-0002",
                        "platform": "ios",
                        "pushToken": "c".repeat(64),
                        "provider": "apns",
                        "apnsEnvironment": "development",
                        "apnsTopic": "com.botseat.ios",
                        "notificationScope": "d".repeat(64),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(reg_dev2.status(), StatusCode::CREATED);

    let pres2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/notification-presence")
                .header(header::AUTHORIZATION, format!("Bearer {token2}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "clientId": "mac-client-2",
                        "sequence": 1,
                        "platform": "macos",
                        "active": true,
                        "idleSeconds": 0,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(pres2.status(), StatusCode::OK);

    let out = execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Update,
            username: Some("owner_new".to_owned()),
            password: Some("NewStrongPass999!".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(out.username, "owner_new");

    let active_devices_after_pw: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_devices WHERE active = true")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        active_devices_after_pw, 0,
        "password update must disable all push_devices in the same transaction"
    );
    let active_presences_after_pw: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification_presences WHERE active = true")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        active_presences_after_pw, 0,
        "password update must expire all notification_presences"
    );

    let after_pw_change = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header(header::AUTHORIZATION, format!("Bearer {token2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(after_pw_change.status(), StatusCode::UNAUTHORIZED);

    // P2-13: unrequested template/webhook paths must NOT bypass auth
    for blocked in ["/api/v0/templates/abc", "/api/v0/webhooks/xyz"] {
        let r = app
            .send(Request::builder().uri(blocked).body(Body::empty()).unwrap())
            .await;
        assert_eq!(
            r.status(),
            StatusCode::UNAUTHORIZED,
            "{blocked} must require auth"
        );
    }

    // 6. Internal control token constant-time guard & P1-1 unset control_token fail-closed check
    let bad_internal = app
        .send(
            Request::builder()
                .uri("/api/internal/busy-bots")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_internal.status(), StatusCode::UNAUTHORIZED);

    let ok_internal = app
        .send(
            Request::builder()
                .uri("/api/internal/busy-bots")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ok_internal.status(), StatusCode::OK);

    // Verify control_token = None rejects even any guessed token with 401
    let tmp_unset = tempfile::TempDir::new().unwrap();
    let mut cfg_unset = botseat_server::ServerConfig::for_tests(tmp_unset.path().to_path_buf());
    cfg_unset.control_token = None;
    let app_unset = TestApp::with_config(cfg_unset, tmp_unset).await;
    let unset_internal = app_unset
        .send(
            Request::builder()
                .uri("/api/internal/busy-bots")
                .header(header::AUTHORIZATION, "Bearer botseat-dev-control-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(unset_internal.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn enterprise_hub_proxy_canonical_prefix_ed25519_shadow_session_and_426_gate() {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-corp-01", Some(pem)).await;

    let ctx = HubProxyContext {
        enterprise_id: "ent-corp-01".to_owned(),
        member_id: "hub_emp_alice".to_owned(),
        session_id: "hub_sess_001".to_owned(),
        auth_version: Some(json!(1)),
        member_type: Some("employee".to_owned()),
        trace_id: Some("trace-abc".to_owned()),
        issued_at: Utc::now().to_rfc3339(),
        username: Some("alice".to_owned()),
        display_name: Some("Alice Wang".to_owned()),
        email: Some("alice@acme.example".to_owned()),
        client_type: Some("desktop".to_owned()),
    };
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    // 1. Missing client capabilities -> 426 enterprise_capability_missing
    let missing_caps = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(missing_caps.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(
        response_json(missing_caps).await["error"]["code"],
        "enterprise_capability_missing"
    );

    // 2. Legacy x-outcomego-client-capabilities is no longer recognized -> 426
    let legacy_caps = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header("x-outcomego-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(legacy_caps.status(), StatusCode::UPGRADE_REQUIRED);

    // 3. Valid x-botseat-hub-* succeeds and persists Shadow Session (users.is_shadow=true, sessions.source='hub_shadow')
    let ok_bs = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ok_bs.status(), StatusCode::OK);

    let shadow_user: (bool, String) =
        sqlx::query_as("SELECT is_shadow, account_source FROM users WHERE id = 'hub_emp_alice'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(shadow_user.0);
    assert_eq!(shadow_user.1, "hub_shadow");

    let shadow_sess: String =
        sqlx::query_scalar("SELECT source FROM sessions WHERE id = 'hub_sess_001'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(shadow_sess, "hub_shadow");

    // 4. Regression: carrying ONLY legacy x-outcomego-hub-* is NOT recognized as valid Hub proxy auth -> 401
    let legacy_only = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-outcomego-hub-context", &ctx_b64)
                .header("x-outcomego-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(legacy_only.status(), StatusCode::UNAUTHORIZED);

    // 5. Expired timestamp (> 5 min skew) -> 401
    let mut old_ctx = ctx.clone();
    old_ctx.issued_at = (Utc::now() - Duration::minutes(7)).to_rfc3339();
    let old_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&old_ctx).unwrap());
    let old_sig = URL_SAFE_NO_PAD.encode(kp.sign(old_b64.as_bytes()).as_ref());
    let expired = app
        .send(
            Request::builder()
                .uri("/api/v0/settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &old_b64)
                .header("x-botseat-hub-signature", &old_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
}

fn remote_setup_request(path: &str, body: serde_json::Value) -> Request<Body> {
    Request::post(path)
        .extension(ConnectInfo(
            "192.0.2.14:4235".parse::<SocketAddr>().unwrap(),
        ))
        .header(header::HOST, "personal.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn setup_code(app: &TestApp) -> String {
    let response = app
        .send(
            local_request("/api/auth/setup/code")
                .method(Method::POST)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    response_json(response).await["setupCode"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn remote_setup_requires_single_use_local_authorization() {
    let app = TestApp::new_personal().await;
    let issue = "/api/auth/setup/code";
    assert_eq!(
        app.send(remote_setup_request(issue, json!({})))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let old = setup_code(&app).await;
    let code = setup_code(&app).await;
    let create = |code: &str| {
        remote_setup_request(
            "/api/auth/setup",
            json!({"username":"alice","password":"test-pass-123","setupCode":code}),
        )
    };
    assert_eq!(app.send(create(&old)).await.status(), StatusCode::FORBIDDEN);
    let (one, two) = tokio::join!(app.send(create(&code)), app.send(create(&code)));
    assert_ne!(one.status().is_success(), two.status().is_success());
    assert_eq!(
        app.send(create(&code)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.send(
            local_request(issue)
                .method(Method::POST)
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let enterprise = TestApp::new_enterprise("corp", None).await;
    assert_eq!(
        enterprise
            .send(
                local_request(issue)
                    .method(Method::POST)
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn remote_setup_imports_outcomego_then_signs_in_with_original_password() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = botseat_server::ServerConfig::for_tests(tmp.path().join("assets"));
    let app = TestApp::with_config(cfg, tmp).await;
    let config = response_json(
        app.send(
            Request::get("/api/auth/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(config["setupVersion"], 1);
    let prepare = |code: &str| {
        remote_setup_request(
            "/api/auth/setup/prepare",
            json!({"setupCode":code,"copyWorkspace":true}),
        )
    };
    let upload = |ticket: &str, bytes: Vec<u8>| {
        Request::post("/api/auth/setup/import")
            .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
            .body(Body::from(bytes))
            .unwrap()
    };
    let code = setup_code(&app).await;
    let grant = response_json(app.send(prepare(&code)).await).await;
    let ticket = grant["ticket"].as_str().unwrap();
    assert_eq!(
        app.send(prepare(&code)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.send(upload(ticket, vec![0])).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.send(upload(ticket, vec![])).await.status(),
        StatusCode::FORBIDDEN
    );
    let source = common::create_isolated_test_pool().await;
    sqlx::raw_sql(r#"CREATE TABLE botseat_user (id text PRIMARY KEY, name text, email text, username text, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_account (id text PRIMARY KEY, "userId" text, password text);
        INSERT INTO botseat_user(id,name,email,username) VALUES ('owner-id','Alice','alice@example.com','alice');"#).execute(&source).await.unwrap();
    sqlx::query("INSERT INTO botseat_account VALUES ('a','owner-id',$1)")
        .bind(hash_password_legacy_scrypt("OldSecretPass123!").unwrap())
        .execute(&source)
        .await
        .unwrap();
    let stage = tempfile::tempdir().unwrap();
    let archive = stage.path().join("archive");
    let workspace = stage.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("notes.txt"), "my workspace").unwrap();
    let target_note = app._tmp_dir.path().join("os-sandbox/notes.txt");
    let other = tempfile::tempdir().unwrap();
    let competitor = TestApp::with_config(
        botseat_server::ServerConfig::for_tests(other.path().join("assets")),
        other,
    )
    .await;
    for case in ["tampered", "conflict", "race", "success"] {
        let app = if case == "race" { &competitor } else { &app };
        std::fs::write(workspace.join("notes.txt"), "my workspace").unwrap();
        let code = setup_code(app).await;
        let grant = response_json(app.send(prepare(&code)).await).await;
        let ticket = grant["ticket"].as_str().unwrap();
        botseat_db::archive::legacy_v1::export_for_transfer(
            &source,
            &archive,
            &botseat_db::ExportOptions {
                auth_secret: b"source-only-secret-012345678901234".to_vec(),
                control_token: None,
                asset_root: None,
                agent_data_root: None,
                pi_agent_dir: None,
                workspace_root: Some(workspace.clone()),
                companion_volumes: vec![],
            },
            ticket.as_bytes(),
        )
        .await
        .unwrap();
        if case == "tampered" {
            std::fs::write(workspace.join("notes.txt"), "changed").unwrap();
        }
        if case == "conflict" {
            std::fs::create_dir_all(target_note.parent().unwrap()).unwrap();
            std::fs::write(&target_note, "original").unwrap();
        }
        let mut tar = tar::Builder::new(Vec::new());
        tar.append_dir_all("archive", &archive).unwrap();
        tar.append_dir_all("workspace", &workspace).unwrap();
        let request = upload(ticket, tar.into_inner().unwrap());
        if case == "race" {
            let create = local_request("/api/auth/setup")
                .method(Method::POST)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username":"newowner","password":"fresh-pass-123"}).to_string(),
                ))
                .unwrap();
            let (import, fresh) = tokio::join!(app.send(request), app.send(create));
            assert_ne!(import.status().is_success(), fresh.status().is_success());
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users")
                    .fetch_one(&app.pool)
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(
                app._tmp_dir.path().join("os-sandbox/notes.txt").exists(),
                import.status().is_success()
            );
            continue;
        }
        let result = app.send(request).await;
        let status = result.status();
        let body = response_json(result).await;
        if case != "success" {
            if case == "tampered" {
                assert_eq!(status, StatusCode::BAD_REQUEST);
            } else {
                assert_eq!(status, StatusCode::CONFLICT, "{body}");
                assert_eq!(std::fs::read_to_string(&target_note).unwrap(), "original");
                std::fs::remove_file(&target_note).unwrap();
            }
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users")
                    .fetch_one(&app.pool)
                    .await
                    .unwrap(),
                0
            );
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["username"], "alice");
        assert_eq!(body["migrationSummary"]["workspaceFilesCopied"], 1);
        assert_eq!(
            std::fs::read_to_string(app._tmp_dir.path().join("os-sandbox/notes.txt")).unwrap(),
            "my workspace"
        );
        assert_eq!(
            app.send(upload(ticket, vec![])).await.status(),
            StatusCode::CONFLICT
        );
    }
    let login = app
        .send(remote_setup_request(
            "/api/auth/login",
            json!({"username":"alice","password":"OldSecretPass123!"}),
        ))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
}

#[tokio::test]
async fn async_outcomego_import_reports_progress_and_survives_session_revocation() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = botseat_server::ServerConfig::for_tests(tmp.path().join("assets"));
    let app = TestApp::with_config(cfg, tmp).await;

    let created = app
        .send(
            local_request("/api/auth/setup")
                .method(Method::POST)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username":"bob","password":"bob-pass-12345"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let bearer = format!(
        "Bearer {}",
        response_json(created).await["token"].as_str().unwrap()
    );

    let grant = response_json(
        app.send(
            Request::post("/api/v0/system/outcomego-import/prepare")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::from(json!({"copyWorkspace":true}).to_string()))
                .unwrap(),
        )
        .await,
    )
    .await;
    let ticket = grant["ticket"].as_str().unwrap().to_owned();

    let source = common::create_isolated_test_pool().await;
    sqlx::raw_sql(
        r#"CREATE TABLE botseat_user (id text PRIMARY KEY, name text, email text, username text, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_account (id text PRIMARY KEY, "userId" text, password text);
        INSERT INTO botseat_user(id,name,email,username) VALUES ('owner-id','Alice','alice@example.com','alice');"#,
    )
    .execute(&source)
    .await
    .unwrap();
    sqlx::query("INSERT INTO botseat_account VALUES ('a','owner-id',$1)")
        .bind(hash_password_legacy_scrypt("OldSecretPass123!").unwrap())
        .execute(&source)
        .await
        .unwrap();
    let stage = tempfile::tempdir().unwrap();
    let workspace = stage.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("notes.txt"), "async workspace").unwrap();
    let archive = stage.path().join("archive");
    botseat_db::archive::legacy_v1::export_for_transfer(
        &source,
        &archive,
        &botseat_db::ExportOptions {
            auth_secret: b"source-only-secret-012345678901234".to_vec(),
            control_token: None,
            asset_root: None,
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: Some(workspace.clone()),
            companion_volumes: vec![],
        },
        ticket.as_bytes(),
    )
    .await
    .unwrap();
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_dir_all("archive", &archive).unwrap();
    tar.append_dir_all("workspace", &workspace).unwrap();

    let accepted = app
        .send(
            Request::post("/api/auth/setup/import")
                .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
                .header("x-botseat-async-import", "1")
                .body(Body::from(tar.into_inner().unwrap()))
                .unwrap(),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let accepted_body = response_json(accepted).await;
    let job_id = accepted_body["jobId"].as_str().unwrap().to_owned();
    assert_eq!(job_id.len(), 32);

    // Wrong ticket must be rejected even without a logged-in session.
    let bad_poll = app
        .send(
            Request::get(format!("/api/auth/setup/import/{job_id}"))
                .header(header::AUTHORIZATION, "Bearer wrong-ticket")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_poll.status(), StatusCode::FORBIDDEN);

    // Poll with the one-time ticket until completed — succeeds even after `revoke_all()`.
    let mut final_body = json!({});
    for _ in 0..100 {
        let poll = app
            .send(
                Request::get(format!("/api/auth/setup/import/{job_id}"))
                    .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(poll.status(), StatusCode::OK);
        let body = response_json(poll).await;
        if body["status"] == "completed" {
            final_body = body;
            break;
        }
        assert_ne!(body["status"], "failed", "async import failed: {body}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(final_body["status"], "completed");
    assert_eq!(final_body["result"]["username"], "alice");
    assert_eq!(
        final_body["result"]["migrationSummary"]["workspaceFilesCopied"],
        1
    );

    // Previous owner session was revoked, yet the status endpoint still responds with the result.
    let old_boot = app
        .send(
            Request::get("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(old_boot.status(), StatusCode::UNAUTHORIZED);
    let post_revoke_poll = app
        .send(
            Request::get(format!("/api/auth/setup/import/{job_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(post_revoke_poll.status(), StatusCode::OK);
}

#[tokio::test]
async fn owner_replaces_initialized_server_with_outcomego_import() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = botseat_server::ServerConfig::for_tests(tmp.path().join("assets"));
    let app = TestApp::with_config(cfg, tmp).await;
    let root = app._tmp_dir.path().to_owned();
    let created = app
        .send(
            local_request("/api/auth/setup")
                .method(Method::POST)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username":"bob","password":"bob-pass-12345"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let bearer = format!(
        "Bearer {}",
        response_json(created).await["token"].as_str().unwrap()
    );
    // Previous server files: workspace and a content-addressed asset shard are replaced, while
    // non-shard entries in the asset root (auth secret, caches) must survive.
    std::fs::create_dir_all(root.join("os-sandbox/bot-old")).unwrap();
    std::fs::write(root.join("os-sandbox/bot-old/old.txt"), "old").unwrap();
    std::fs::create_dir_all(root.join("assets/ab")).unwrap();
    std::fs::write(root.join("assets/ab/abcdef"), "old asset").unwrap();
    std::fs::write(root.join("assets/.keep-secret"), "secret").unwrap();

    let prepare = |auth: Option<&str>| {
        let mut req = Request::post("/api/v0/system/outcomego-import/prepare")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(auth) = auth {
            req = req.header(header::AUTHORIZATION, auth);
        }
        req.body(Body::from(json!({"copyWorkspace":true}).to_string()))
            .unwrap()
    };
    assert_eq!(
        app.send(prepare(None)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    // Initialized servers keep rejecting the anonymous setup path.
    assert_eq!(
        app.send(remote_setup_request(
            "/api/auth/setup/prepare",
            json!({"copyWorkspace":true})
        ))
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Seed a target-server cloud computer owned by the initial owner (`bob`) before replace import.
    let target_computer_id = uuid::Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO computers (
            id, owner_user_id, name, role, lifecycle_state, base_url,
            capabilities, browser_profile_mode
        )
        VALUES (
            $1, (SELECT id FROM users WHERE username = 'bob' LIMIT 1),
            'Target Cloud Computer', 'default', 'ready', 'http://10.255.0.75:8790',
            '{"autoSeeded": true}'::jsonb, 'shared'
        )
        "#,
    )
    .bind(target_computer_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let source = common::create_isolated_test_pool().await;
    let visible_bot_id = uuid::Uuid::new_v4();
    let hidden_bot_id = uuid::Uuid::new_v4();
    let dm_chan_id = uuid::Uuid::new_v4();
    let subagent_id = uuid::Uuid::new_v4();
    let sched_outcome_id = uuid::Uuid::new_v4();
    let todo_outcome_id = uuid::Uuid::new_v4();
    let source_comp_id = uuid::Uuid::new_v4();
    let tiny_png: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde";
    sqlx::raw_sql(
        r#"
        CREATE TABLE botseat_user (id text PRIMARY KEY, name text, email text, username text, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_account (id text PRIMARY KEY, "userId" text, password text);
        CREATE TABLE botseat_computer (id uuid PRIMARY KEY, name text NOT NULL, status text NOT NULL, "endpointUrl" text NOT NULL, role text NOT NULL DEFAULT 'default', "lifecycleState" text NOT NULL DEFAULT 'ready', "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_bot (id uuid PRIMARY KEY, "ownerUserId" text, name text NOT NULL, title text, description text, instructions text NOT NULL DEFAULT '', icon text, color text, "avatarPath" text, "hiddenFromSidebar" boolean NOT NULL DEFAULT false, status text NOT NULL DEFAULT 'active', "onboardingStatus" text NOT NULL DEFAULT 'completed', "spaceType" text NOT NULL DEFAULT 'personal', "environmentMode" text NOT NULL DEFAULT 'cloud_computer', "assignedComputerId" uuid, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_subagent (id uuid PRIMARY KEY, "parentBotId" uuid NOT NULL, "childBotId" uuid NOT NULL, "parentRunId" uuid NOT NULL, "launchCallId" text NOT NULL, "subagentType" text NOT NULL, status text NOT NULL DEFAULT 'completed', prompt text NOT NULL DEFAULT '', "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_channel (id uuid PRIMARY KEY, kind text NOT NULL, "hiddenFromSidebar" boolean NOT NULL DEFAULT false, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_channel_member ("channelId" uuid NOT NULL, "botId" uuid NOT NULL, ordinal int NOT NULL DEFAULT 0, "createdAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_channel_message (id uuid PRIMARY KEY, sequence bigint NOT NULL, "channelId" uuid NOT NULL, sender text NOT NULL, "senderBotId" uuid, content text NOT NULL, metadata jsonb NOT NULL DEFAULT '{}'::jsonb, "createdAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_conversation (id uuid PRIMARY KEY, "botId" uuid NOT NULL, continuity text NOT NULL DEFAULT 'attached', "compactionEpoch" int NOT NULL DEFAULT 0, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_message (id uuid PRIMARY KEY, "botId" uuid NOT NULL, "conversationId" uuid NOT NULL, "runId" uuid, role text NOT NULL, content text NOT NULL, status text NOT NULL DEFAULT 'completed', "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_outcome (id uuid PRIMARY KEY, "ownerId" text NOT NULL, "botId" uuid, kind text NOT NULL, title text NOT NULL, description text, status text NOT NULL, "dueAt" timestamptz, "scheduledAt" timestamptz, "followUpAt" timestamptz, revision int NOT NULL DEFAULT 1, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        INSERT INTO botseat_user(id,name,email,username) VALUES ('owner-id','Alice','alice@example.com','alice');
        "#,
    )
    .execute(&source)
    .await
    .unwrap();
    sqlx::query("INSERT INTO botseat_account VALUES ('a','owner-id',$1)")
        .bind(hash_password_legacy_scrypt("OldSecretPass123!").unwrap())
        .execute(&source)
        .await
        .unwrap();
    sqlx::query("INSERT INTO botseat_computer (id, name, status, \"endpointUrl\") VALUES ($1, 'aiTeamOS computer', 'ready', 'http://computer:8790')")
        .bind(source_comp_id)
        .execute(&source)
        .await
        .unwrap();
    let avatar_container_path = format!("/home/box/agent-data/agents/{visible_bot_id}/avatar.png");
    sqlx::query(
        r#"INSERT INTO botseat_bot (id, "ownerUserId", name, icon, color, "avatarPath", "hiddenFromSidebar", "assignedComputerId")
           VALUES ($1, 'owner-id', 'Dodo', 'classic', '#ff7a1a', $2, false, $3),
                  ($4, 'owner-id', 'Subagent Task', 'chip', '#27baae', NULL, true, $3)"#,
    )
    .bind(visible_bot_id)
    .bind(&avatar_container_path)
    .bind(source_comp_id)
    .bind(hidden_bot_id)
    .execute(&source)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO botseat_subagent (id, "parentBotId", "childBotId", "parentRunId", "launchCallId", "subagentType")
           VALUES ($1, $2, $3, $4, 'call-1', 'executor')"#,
    )
    .bind(subagent_id)
    .bind(visible_bot_id)
    .bind(hidden_bot_id)
    .bind(uuid::Uuid::new_v4())
    .execute(&source)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO botseat_channel (id, kind) VALUES ($1, 'bot_dm')"#)
        .bind(dm_chan_id)
        .execute(&source)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO botseat_channel_member ("channelId", "botId", ordinal) VALUES ($1, $2, 0)"#,
    )
    .bind(dm_chan_id)
    .bind(visible_bot_id)
    .execute(&source)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO botseat_channel_message (id, sequence, "channelId", sender, content)
           VALUES ($1, 1, $2, 'user', 'Hello Dodo')"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(dm_chan_id)
    .execute(&source)
    .await
    .unwrap();
    let conv_id = uuid::Uuid::new_v4();
    sqlx::query(r#"INSERT INTO botseat_conversation (id, "botId") VALUES ($1, $2)"#)
        .bind(conv_id)
        .bind(visible_bot_id)
        .execute(&source)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO botseat_message (id, "botId", "conversationId", role, content)
           VALUES ($1, $2, $3, 'user', '<timestamp>Tue</timestamp><user_query>[SANDHIDDENPROMPT][A background task just completed] internal routine</user_query>')"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(visible_bot_id)
    .bind(conv_id)
    .execute(&source)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO botseat_outcome (id, "ownerId", "botId", kind, title, status, "scheduledAt", "followUpAt")
           VALUES ($1, 'owner-id', $2, 'scheduled_once', 'Scheduled Dec Event', 'scheduled', '2026-12-23T01:00:00Z'::timestamptz, NULL),
                  ($3, 'owner-id', $2, 'todo', 'Waiting Follow-Up Todo', 'waiting', NULL, '2026-12-21T01:00:00Z'::timestamptz)"#,
    )
    .bind(sched_outcome_id)
    .bind(visible_bot_id)
    .bind(todo_outcome_id)
    .execute(&source)
    .await
    .unwrap();

    let stage = tempfile::tempdir().unwrap();
    let workspace = stage.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("notes.txt"), "my workspace").unwrap();
    let agent_data = stage.path().join("agent-data");
    std::fs::create_dir_all(agent_data.join("agents").join(visible_bot_id.to_string())).unwrap();
    std::fs::write(
        agent_data
            .join("agents")
            .join(visible_bot_id.to_string())
            .join("avatar.png"),
        tiny_png,
    )
    .unwrap();
    std::fs::write(
        agent_data.join("settings.json"),
        serde_json::to_vec(&json!({
            "pinnedAgentIds": [visible_bot_id],
            "sidebarSections": [
                {"id": "sec-ops", "name": "Ops", "agentIds": [visible_bot_id], "isCollapsed": false},
                {"id": "__agents__", "name": "Unassigned", "agentIds": [], "isCollapsed": false}
            ],
            "sidebarMeta": {"revision": 5, "updatedAt": "2026-12-21T03:17:00.448Z"}
        }))
        .unwrap(),
    )
    .unwrap();
    let users = || async {
        sqlx::query_scalar::<_, String>("SELECT username FROM users ORDER BY username")
            .fetch_all(&app.pool)
            .await
            .unwrap()
    };

    for case in ["tampered", "success"] {
        let grant = response_json(app.send(prepare(Some(&bearer))).await).await;
        let ticket = grant["ticket"].as_str().unwrap().to_owned();
        let archive = stage.path().join(format!("archive-{case}"));
        let agent_digest = botseat_db::archive::hash_directory_tree(&agent_data)
            .await
            .unwrap();
        botseat_db::archive::legacy_v1::export_for_transfer(
            &source,
            &archive,
            &botseat_db::ExportOptions {
                auth_secret: b"source-only-secret-012345678901234".to_vec(),
                control_token: None,
                asset_root: None,
                agent_data_root: Some(agent_data.clone()),
                pi_agent_dir: None,
                workspace_root: Some(workspace.clone()),
                companion_volumes: vec![botseat_core::models::CompanionVolume {
                    name: "agent-data".to_owned(),
                    container_path: "/home/box/agent-data".to_owned(),
                    layer: 1,
                    sha256: Some(agent_digest),
                }],
            },
            ticket.as_bytes(),
        )
        .await
        .unwrap();
        if case == "tampered" {
            std::fs::write(workspace.join("notes.txt"), "changed").unwrap();
        }
        let mut tar = tar::Builder::new(Vec::new());
        tar.append_dir_all("archive", &archive).unwrap();
        tar.append_dir_all("workspace", &workspace).unwrap();
        tar.append_dir_all("agent-data", &agent_data).unwrap();
        let result = app
            .send(
                Request::post("/api/auth/setup/import")
                    .header(header::AUTHORIZATION, format!("Bearer {ticket}"))
                    .body(Body::from(tar.into_inner().unwrap()))
                    .unwrap(),
            )
            .await;
        let status = result.status();
        let body = response_json(result).await;
        if case == "tampered" {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(users().await, ["bob"]);
            assert!(root.join("os-sandbox/bot-old/old.txt").exists());
            assert!(root.join("assets/ab/abcdef").exists());
            std::fs::write(workspace.join("notes.txt"), "my workspace").unwrap();
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["username"], "alice");
        assert_eq!(body["migrationSummary"]["workspaceFilesCopied"], 1);
    }

    assert_eq!(users().await, ["alice"]);
    // Issue #6: Target server's cloud computer is preserved and re-owned to imported owner (`owner-id`),
    // while source's `http://computer:8790` is NOT imported and stale `target_computer_id` is cleared.
    let preserved_computers: Vec<(uuid::Uuid, String, String)> =
        sqlx::query_as("SELECT id, owner_user_id, base_url FROM computers ORDER BY created_at ASC")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        preserved_computers,
        vec![(
            target_computer_id,
            "owner-id".to_owned(),
            "http://10.255.0.75:8790".to_owned(),
        )]
    );
    let bot_target_comp: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT target_computer_id FROM bots WHERE id = $1")
            .bind(visible_bot_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(bot_target_comp, None);
    // Issue #3: Internal `[SANDHIDDENPROMPT]` legacy `outcomego_message` was NOT added to `channel_messages`.
    let chan_contents: Vec<String> = sqlx::query_scalar(
        "SELECT content FROM channel_messages WHERE channel_id = $1 ORDER BY sequence ASC",
    )
    .bind(dm_chan_id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(chan_contents, vec!["Hello Dodo"]);
    assert_eq!(
        std::fs::read_to_string(root.join("os-sandbox/notes.txt")).unwrap(),
        "my workspace"
    );
    assert!(!root.join("os-sandbox/bot-old").exists());
    assert!(!root.join("assets/ab").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("assets/.keep-secret")).unwrap(),
        "secret"
    );
    // Previous files are deleted in the background once the import commits.
    let leftovers = || {
        ["os-sandbox", "assets"].iter().any(|dir| {
            std::fs::read_dir(root.join(dir)).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".outcomego-replaced-")
            })
        })
    };
    for _ in 0..50 {
        if !leftovers() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!leftovers());
    // The previous owner's session no longer exists; the OutcomeGo account signs in.
    let bootstrap = app
        .send(
            Request::get("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bootstrap.status(), StatusCode::UNAUTHORIZED);
    let login = app
        .send(remote_setup_request(
            "/api/auth/login",
            json!({"username":"alice","password":"OldSecretPass123!"}),
        ))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let alice = format!(
        "Bearer {}",
        response_json(login).await["token"].as_str().unwrap()
    );
    // Issue #1 & #4: Bootstrap returns ONLY the visible bot (hiding the subagent), with custom
    // avatar URL and canonical `robot-v1-*` icon + valid palette color.
    let alice_boot = response_json(
        app.send(
            Request::get("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, &alice)
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let boot_bots = alice_boot["bots"].as_array().unwrap();
    assert_eq!(
        boot_bots.len(),
        1,
        "subagent bot must be hidden from sidebar"
    );
    assert_eq!(boot_bots[0]["id"], visible_bot_id.to_string());
    assert_eq!(boot_bots[0]["hasAvatar"], true);
    assert!(
        boot_bots[0]["icon"]
            .as_str()
            .is_some_and(|s| s.starts_with("robot-v1-"))
    );
    assert_eq!(boot_bots[0]["color"], "amber");
    // Issue #4: Avatar HTTP endpoint serves the imported PNG bytes.
    let avatar_resp = app
        .send(
            Request::get(format!("/api/v0/bots/{visible_bot_id}/avatar"))
                .header(header::AUTHORIZATION, &alice)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(avatar_resp.status(), StatusCode::OK);
    let avatar_bytes = axum::body::to_bytes(avatar_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(avatar_bytes.as_ref(), tiny_png);
    // Issue #2: Sidebar pinned bots & sections imported from agent-data/settings.json.
    let sidebar = response_json(
        app.send(
            Request::get("/api/v0/settings/sidebar")
                .header(header::AUTHORIZATION, &alice)
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(sidebar["pinnedIds"], json!([visible_bot_id]));
    assert_eq!(sidebar["sections"].as_array().unwrap().len(), 1);
    assert_eq!(sidebar["sections"][0]["name"], "Ops");
    assert_eq!(
        sidebar["sectionByChannel"][visible_bot_id.to_string()],
        "sec-ops"
    );
    // Issue #5: Outcomes carry camelCase `scheduledAt` and promoted `dueAt` for Calendar display.
    let outcomes_body = response_json(
        app.send(
            Request::get("/api/v0/outcomes")
                .header(header::AUTHORIZATION, &alice)
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let outcome_items = outcomes_body["items"].as_array().unwrap();
    let sched_item = outcome_items
        .iter()
        .find(|it| it["id"] == sched_outcome_id.to_string())
        .expect("scheduled_once outcome present");
    assert!(
        sched_item["scheduledAt"]
            .as_str()
            .is_some_and(|s| s.starts_with("2026-12-23")),
        "expected camelCase scheduledAt, got {sched_item}"
    );
    let todo_item = outcome_items
        .iter()
        .find(|it| it["id"] == todo_outcome_id.to_string())
        .expect("todo outcome present");
    assert!(
        todo_item["dueAt"]
            .as_str()
            .is_some_and(|s| s.starts_with("2026-12-21")),
        "expected followUpAt promoted to dueAt for waiting todo, got {todo_item}"
    );
    assert_eq!(
        app.send(prepare(Some(&alice))).await.status(),
        StatusCode::OK
    );
    let enterprise = TestApp::new_enterprise("corp", None).await;
    assert_ne!(
        enterprise.send(prepare(Some(&bearer))).await.status(),
        StatusCode::OK
    );
}

/// Run via scripts/test-db.sh after building the CLI. The source fixture is disposable too.
#[tokio::test]
#[ignore = "needs a built BotSeat CLI, Docker and a loopback HTTP listener"]
async fn live_outcomego_push() {
    use std::process::Command;
    let cli = std::env::var("BOTSEAT_TEST_SETUP_CLI").expect("absolute path to the built CLI");
    let tmp = tempfile::tempdir().unwrap();
    let app = TestApp::with_config(
        botseat_server::ServerConfig::for_tests(tmp.path().join("assets")),
        tmp,
    )
    .await;
    let project = format!("bssetup{}", uuid::Uuid::new_v4().simple());
    let pg = format!("{project}_botseat_postgres");
    let ws = format!("{project}_botseat_workspace");
    struct Fixture(String, String, String);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
            let _ = Command::new("docker")
                .args(["volume", "rm", &self.1, &self.2])
                .output();
        }
    }
    let _fixture = Fixture(project.clone(), pg.clone(), ws.clone());
    let docker = |args: &[&str]| {
        let r = Command::new("docker").args(args).output().unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        String::from_utf8(r.stdout).unwrap().trim().to_owned()
    };
    docker(&[
        "run",
        "--rm",
        "-d",
        "--name",
        &project,
        "--label",
        &format!("com.docker.compose.project={project}"),
        "--label",
        "com.docker.compose.service=postgres",
        "-v",
        &format!("{pg}:/var/lib/postgresql/data"),
        "-v",
        &format!("{ws}:/workspace"),
        "-e",
        "POSTGRES_USER=botseat_test",
        "-e",
        "POSTGRES_PASSWORD=botseat_test",
        "-p",
        "127.0.0.1::5432",
        "postgres:17-alpine",
    ]);
    let address = docker(&["port", &project, "5432/tcp"]);
    let db = format!("postgres://botseat_test:botseat_test@{address}/botseat_test");
    botseat_db::validate_test_database_url(&db).unwrap();
    docker(&[
        "exec",
        &project,
        "sh",
        "-c",
        "echo live > /workspace/test.txt; for i in $(seq 1 100); do pg_isready -h 127.0.0.1 -U botseat_test && exit 0; sleep .2; done; exit 1",
    ]);
    let source = botseat_db::PgPoolFactory::connect_test(&db).await.unwrap();
    sqlx::raw_sql(r#"CREATE TABLE botseat_user (id text PRIMARY KEY, name text, email text, username text, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now());
        CREATE TABLE botseat_account (id text PRIMARY KEY, "userId" text, password text);
        INSERT INTO botseat_user(id,name,email,username) VALUES ('owner-id','Alice','alice@example.com','alice');"#).execute(&source).await.unwrap();
    sqlx::query("INSERT INTO botseat_account VALUES ('a','owner-id',$1)")
        .bind(hash_password_legacy_scrypt("OldSecretPass123!").unwrap())
        .execute(&source)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"),format!("COMPOSE_PROJECT_NAME={project}\nPOSTGRES_USER=botseat_test\nPOSTGRES_DB=botseat_test\nPOSTGRES_PASSWORD=botseat_test\nBOTSEAT_AUTH_SECRET=test-only-source-secret-123456789\n")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = botseat_server::build_api_router(app.state.clone());
    // No trusted loopback ConnectInfo on this listener, so requests must use the remote code.
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let code = setup_code(&app).await;
    let mut migration = json!({"sourceKind":"local","installDir":dir.path(),"composeProject":project,"stopSourceServices":true});
    // An optional, isolated loopback SSH fixture can expose the same test Docker daemon.
    if let Ok(port) = std::env::var("BOTSEAT_TEST_SOURCE_SSH_PORT") {
        migration["sourceKind"] = "ssh".into();
        migration["ssh"] = json!({
            "host":"127.0.0.1", "username":"fixture", "port":port.parse::<u16>().unwrap(),
            "auth":{"kind":"key","keyPath":std::env::var("BOTSEAT_TEST_SOURCE_SSH_KEY").unwrap()},
            "remoteDir":dir.path()
        });
    }
    let local = TestApp::new_personal().await;
    let mut db = url::Url::parse(&std::env::var("TEST_DATABASE_URL").unwrap()).unwrap();
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&local.pool)
        .await
        .unwrap();
    db.set_path(&name);
    botseat_db::validate_test_database_url(db.as_str()).unwrap();
    let root = local._tmp_dir.path();
    let workspace = root.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let existing = workspace.join("test.txt");
    std::fs::write(&existing, "keep").unwrap();
    let run = async |args: &[&str], payload: &serde_json::Value, success: bool| {
        use tokio::io::AsyncWriteExt;
        let mut child = tokio::process::Command::new(&cli)
            .args(["--dir", root.to_str().unwrap(), "migrate"])
            .args(args)
            .env_remove("DATABASE_URL")
            .env(
                "BOTSEAT_AUTH_SECRET",
                std::str::from_utf8(&local.state.config.auth_secret).unwrap(),
            )
            .env("NO_PROXY", "127.0.0.1")
            .env_remove("BOTSEAT_HOME")
            .env_remove("OUTCOMEGO_HOME")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(120),
            child.wait_with_output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.success(), success, "{stdout} {stderr}");
        for output in [&stdout[..], &stderr[..]] {
            assert!(!output.contains(&code) && !output.contains("test-only-source-secret"));
        }
        stdout
    };
    let pull = [
        "pull",
        "--database-url",
        db.as_str(),
        "--workspace-root",
        workspace.to_str().unwrap(),
        "--json-progress",
    ];
    run(&pull, &migration, false).await;
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep");
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&local.pool)
        .await
        .unwrap();
    assert_eq!(users, 0);
    std::fs::remove_file(&existing).unwrap();
    run(&pull, &migration, true).await;
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "live\n");
    let owner: String = sqlx::query_scalar("SELECT username FROM users")
        .fetch_one(&local.pool)
        .await
        .unwrap();
    assert_eq!(owner, "alice");

    let payload = json!({"targetUrl":url,"setupCode":code,"migration":migration});
    let stdout = run(&["push"], &payload, true).await;
    let last: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"]["username"], "alice");
    assert_eq!(last["result"]["url"], url);
    assert_eq!(
        std::fs::read_to_string(app._tmp_dir.path().join("os-sandbox/test.txt")).unwrap(),
        "live\n"
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let login = client
        .post(format!("{url}/api/auth/login"))
        .json(&json!({"username":"alice","password":"OldSecretPass123!"}))
        .send()
        .await
        .unwrap();
    assert!(login.status().is_success());

    // Settings import: the signed-in owner replaces the now-initialized server's data.
    let alice = login.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(app._tmp_dir.path().join("os-sandbox/stale.txt"), "old").unwrap();
    let grant = client
        .post(format!("{url}/api/system/outcomego-import/prepare"))
        .bearer_auth(&alice)
        .json(&json!({"copyWorkspace":true}))
        .send()
        .await
        .unwrap();
    let status = grant.status();
    let grant = grant.json::<serde_json::Value>().await.unwrap();
    assert!(status.is_success(), "{status} {grant}");
    let ticket = grant["ticket"].as_str().unwrap().to_owned();
    let payload = json!({"targetUrl":url,"uploadTicket":ticket,"migration":migration});
    let stdout = run(&["push"], &payload, true).await;
    assert!(!stdout.contains(&ticket));
    let last: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"]["username"], "alice");
    assert!(!app._tmp_dir.path().join("os-sandbox/stale.txt").exists());
    assert_eq!(
        std::fs::read_to_string(app._tmp_dir.path().join("os-sandbox/test.txt")).unwrap(),
        "live\n"
    );
    let stale = client
        .get(format!("{url}/api/client-bootstrap"))
        .bearer_auth(&alice)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), reqwest::StatusCode::UNAUTHORIZED);
    let relogin = client
        .post(format!("{url}/api/auth/login"))
        .json(&json!({"username":"alice","password":"OldSecretPass123!"}))
        .send()
        .await
        .unwrap();
    assert!(relogin.status().is_success());
    task.abort();

    // Recreate the synthetic source without a published port to exercise bridge recovery.
    source.close().await;
    docker(&["stop", &project]);
    docker(&[
        "run",
        "--rm",
        "-d",
        "--name",
        &project,
        "--label",
        &format!("com.docker.compose.project={project}"),
        "--label",
        "com.docker.compose.service=postgres",
        "-v",
        &format!("{pg}:/var/lib/postgresql/data"),
        "postgres:17-alpine",
    ]);
    // A non-executable daemon fixture forces startup to fail *after* import.
    let install = tempfile::tempdir().unwrap();
    let daemon = install.path().join("test-daemon");
    std::fs::write(&daemon, b"not an executable").unwrap();
    let pool = common::create_isolated_test_pool().await;
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    db.set_path(&name);
    botseat_db::validate_test_database_url(db.as_str()).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let command = || {
        let mut cmd = tokio::process::Command::new(&cli);
        cmd.arg("--dir")
            .arg(install.path())
            .env("DATABASE_URL", db.as_str())
            .env("BOTSEAT_DB_MODE", "external")
            .env("BOTSEAT_SERVER_KIND", "personal")
            .env("BOTSEAT_DAEMON_BIN", &daemon)
            .env_remove("BOTSEAT_HOME")
            .env_remove("OUTCOMEGO_HOME")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        cmd
    };
    let mut child = command()
        .args([
            "bootstrap",
            "--json-progress",
            "--engine",
            "native",
            "--sandbox",
            "none",
            "--api-port",
            &port,
        ])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use tokio::io::AsyncWriteExt;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!({"schemaVersion":1,"migration":migration})
                .to_string()
                .as_bytes(),
        )
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    let logs = String::from_utf8(output.stdout).unwrap();
    assert!(!output.status.success());
    assert!(logs.contains("Migration committed"), "{logs}");
    if !cfg!(target_os = "linux") || migration["sourceKind"] == "local" {
        assert!(
            logs.contains("source_stopped") && logs.contains("postgres"),
            "{logs}"
        );
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(install.path().join("installation.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["ownerUsername"], "alice");
    assert!(install.path().join(".env").is_file());
    assert_eq!(
        std::fs::read_to_string(install.path().join("data/os-sandbox/test.txt")).unwrap(),
        "live\n"
    );
    let retry = command().arg("start").output().await.unwrap();
    assert!(
        String::from_utf8_lossy(&retry.stderr).contains("Failed to spawn native"),
        "{:?}",
        retry
    );
}
