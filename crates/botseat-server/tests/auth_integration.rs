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
    let mut remote_setup = setup("remote");
    for req in [&mut remote, &mut remote_setup] {
        req.extensions_mut().insert(ConnectInfo(
            "192.0.2.10:43210".parse::<SocketAddr>().unwrap(),
        ));
    }
    assert_eq!(
        response_json(app.send(remote).await).await["ownerSetup"],
        "remote"
    );
    assert_eq!(app.send(remote_setup).await.status(), StatusCode::FORBIDDEN);
    let mut forwarded = setup("forwarded");
    forwarded
        .headers_mut()
        .insert("x-forwarded-for", "192.0.2.10".parse().unwrap());
    assert_eq!(app.send(forwarded).await.status(), StatusCode::FORBIDDEN);
    let mut cross_site = setup("cross-site");
    cross_site
        .headers_mut()
        .insert(header::ORIGIN, "https://example.com".parse().unwrap());
    assert_eq!(app.send(cross_site).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(app.send(setup("a")).await.status(), StatusCode::BAD_REQUEST);

    let (a, b) = tokio::join!(app.send(setup("alice")), app.send(setup("bravo")));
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
