mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::NewEvent;
use botseat_core::{SandboxProviderKind, event_topics};
use botseat_db::EventLogRepo;
use botseat_server::{
    OwnerCredentialsInput, OwnerCredentialsOperation, ServerConfig, execute_owner_credentials,
};
use common::{TestApp, response_json};
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn health_chaos_version_update_auth_and_single_snapshot_bootstrap() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.computer_base_url = Some("http://mock-computer:8790".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;

    // 1. Healthy -> 200 ready on both /health and /api/v0/health
    for uri in ["/health", "/api/v0/health"] {
        let resp = app
            .send(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let j = response_json(resp).await;
        assert_eq!(j["status"], "ready");
        assert_eq!(j["runtime"]["database"], "ready");
        assert_eq!(j["runtime"]["computer"], "ready");
    }

    // 2. Simulate computer outage -> invalidate cache -> 503 degraded -> recover -> 200 ready
    app.computer.set_healthy(false);
    app.state.health.invalidate().await;
    let degraded = app
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(degraded.status(), StatusCode::SERVICE_UNAVAILABLE);
    let dj = response_json(degraded).await;
    assert_eq!(dj["status"], "degraded");
    assert_eq!(dj["runtime"]["computer"], "unavailable");

    app.computer.set_healthy(true);
    app.state.health.invalidate().await;
    let recovered = app
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(recovered.status(), StatusCode::OK);

    // 3. System version (unauthenticated)
    let ver = app
        .send(
            Request::builder()
                .uri("/api/v0/system/version")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ver.status(), StatusCode::OK);
    let vj = response_json(ver).await;
    assert_eq!(vj["serverKind"], "personal");
    assert_eq!(vj["instanceCapabilities"].as_array().unwrap().len(), 0);

    // Setup owner & login to obtain both Cookie and Bearer token
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("admin".to_owned()),
            password: Some("AdminPass123!".to_owned()),
        },
    )
    .await
    .unwrap();

    let login = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "admin", "password": "AdminPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let bearer = response_json(login).await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 4. Update channel & server update: cookie-only MUST fail with 403 update_auth_required
    let cookie_update = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/system/update")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cookie_update.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(cookie_update).await["error"]["code"],
        "update_auth_required"
    );

    // Invalid channel -> 400 invalid_channel
    let bad_chan = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/system/update-channel")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"channel": "nightly"}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(bad_chan.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_chan).await["error"]["code"],
        "invalid_channel"
    );

    // Valid Bearer channel switch & update queue + internal UpdateAgent heartbeat
    let ok_chan = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/system/update-channel")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"channel": "beta"}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(ok_chan.status(), StatusCode::OK);
    assert_eq!(response_json(ok_chan).await["updateChannel"], "beta");

    let queued = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/system/update")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(queued.status(), StatusCode::ACCEPTED);
    let qj = response_json(queued).await;
    let req_id = qj["request"]["requestId"].as_str().unwrap().to_owned();

    let hb = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/system/update-agent")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "requestId": req_id,
                        "status": "running",
                        "phase": "pulling",
                        "message": "Pulling worker image",
                        "jobId": "job-99"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(hb.status(), StatusCode::OK);
    let hbj = response_json(hb).await;
    assert_eq!(hbj["request"]["phase"], "pulling");

    // 5. Append events then fetch single-snapshot client-bootstrap with Server-Timing header
    let ev_repo = EventLogRepo::new(app.pool.clone());
    let last = ev_repo
        .append(&NewEvent {
            topic: event_topics::BOT_CREATED.to_owned(),
            entity_id: Some(new_uuid_v7().to_string()),
            payload: json!({"name": "Alpha"}),
        })
        .await
        .unwrap();

    let boot = app
        .send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(boot.status(), StatusCode::OK);
    let timing = boot
        .headers()
        .get("server-timing")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(timing.starts_with("bootstrap;dur="));
    let bj = response_json(boot).await;
    assert_eq!(bj["cursor"], last.sequence.to_string());
    assert!(bj["notificationRouting"].is_object());
    assert!(bj["runtime"].is_object());
    assert!(bj["spaceContext"].is_object());

    // 6. Internal machines register/observe/preferred & authorize-step 503 when Hub unconfigured
    let owner_id: String = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode)
        VALUES ($1, $2, 'Helper', 'active', 'done', 'personal', 'active', 'default_shared')
        "#,
    )
    .bind(bot_id)
    .bind(&owner_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let machine_id = new_uuid_v7();
    let reg_m = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/machines/register")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "ownerUserId": owner_id,
                        "machineId": machine_id,
                        "deviceKind": "desktop",
                        "hardwareFingerprint": "hw-fp-001",
                        "displayName": "Mac Studio",
                        "transport": "ws",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(reg_m.status(), StatusCode::OK);

    let pref_m = app
        .send(
            Request::builder()
                .uri(format!("/api/internal/machines/preferred?botId={bot_id}"))
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(pref_m.status(), StatusCode::OK);
    assert_eq!(
        response_json(pref_m).await["machine"]["machineId"],
        machine_id.to_string()
    );

    let auth_step = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/models/authorize-step")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"step": 1}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(auth_step.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response_json(auth_step).await["error"]["code"],
        "enterprise_hub_not_configured"
    );
}

#[tokio::test]
async fn health_adapts_to_none_and_cloud_sandbox_providers_and_acp_proxy_route_guards() {
    // 1. SandboxProviderKind::None -> 200 ready with runtime.computer == "disabled" even if mock computer is unhealthy
    let tmp_none = TempDir::new().unwrap();
    let mut cfg_none = ServerConfig::for_tests(tmp_none.path().to_path_buf());
    cfg_none.space_env.sandbox_provider = SandboxProviderKind::None;
    cfg_none.computer_base_url = Some("http://unreachable-computer:8790".to_owned());
    let app_none = TestApp::with_config(cfg_none, tmp_none).await;
    app_none.computer.set_healthy(false);

    let resp_none = app_none
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_none.status(), StatusCode::OK);
    let body_none = response_json(resp_none).await;
    assert_eq!(body_none["status"], "ready");
    assert_eq!(body_none["runtime"]["computer"], "disabled");

    // 2. Cloud / LocalVm sandbox provider reports `200 ready` + `on_demand` both when no endpoint is set
    //    AND when an explicit endpoint is configured but hibernated/unreachable (P2-1).
    for (provider, explicit_url) in [
        (SandboxProviderKind::Wuying, None),
        (
            SandboxProviderKind::Wuying,
            Some("http://hibernated-wuying:8790".to_owned()),
        ),
        (
            SandboxProviderKind::E2b,
            Some("http://hibernated-e2b:8790".to_owned()),
        ),
        (SandboxProviderKind::LocalVm, None),
    ] {
        let tmp_cloud = TempDir::new().unwrap();
        let mut cfg_cloud = ServerConfig::for_tests(tmp_cloud.path().to_path_buf());
        cfg_cloud.space_env.sandbox_provider = provider;
        cfg_cloud.computer_base_url = explicit_url;
        let app_cloud = TestApp::with_config(cfg_cloud, tmp_cloud).await;
        app_cloud.computer.set_healthy(false);

        let resp_cloud = app_cloud
            .send(
                Request::builder()
                    .uri("/api/v0/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(
            resp_cloud.status(),
            StatusCode::OK,
            "sandbox provider {provider} should report 200 ready even when hibernated"
        );
        let body_cloud = response_json(resp_cloud).await;
        assert_eq!(body_cloud["status"], "ready");
        assert_eq!(body_cloud["runtime"]["computer"], "on_demand");
    }

    // 3. Internal ACP model proxy route: 401 unauthorized without token, 503 acp_model_proxy_not_configured with valid token
    let unauth_acp = app_none
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(unauth_acp.status(), StatusCode::UNAUTHORIZED);

    let unconfigured_acp = app_none
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/acp-model-proxy/v1/chat/completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(unconfigured_acp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response_json(unconfigured_acp).await["error"]["code"],
        "acp_model_proxy_not_configured"
    );
}
