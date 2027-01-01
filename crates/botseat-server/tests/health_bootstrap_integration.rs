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

    // Bring host UpdateAgent online via initial heartbeat before queuing update
    let online_hb = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/system/update-agent")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(online_hb.status(), StatusCode::OK);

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

    // 2b. SandboxProviderKind::OsSandbox reports real OS probe status (`ready` on macOS/supported hosts)
    //     without needing an external :8790 computer endpoint.
    let tmp_os = TempDir::new().unwrap();
    let mut cfg_os = ServerConfig::for_tests(tmp_os.path().to_path_buf());
    cfg_os.space_env.sandbox_provider = SandboxProviderKind::OsSandbox;
    cfg_os.computer_base_url = None;
    let app_os = TestApp::with_config(cfg_os, tmp_os).await;
    app_os.computer.set_healthy(false);

    let resp_os = app_os
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let body_os = response_json(resp_os).await;
    let expected_os_computer = if botseat_os_sandbox::probe_os_sandbox().available {
        "ready"
    } else {
        "unavailable"
    };
    assert_eq!(body_os["runtime"]["computer"], expected_os_computer);
    if expected_os_computer == "ready" {
        assert_eq!(body_os["status"], "ready");
    }

    // 2c. Enterprise employee instance with SandboxProviderKind::Docker MUST remain `200 ready`
    //     (`runtime.computer == "on_demand"`) while its companion cloud computer is hibernated,
    //     while personal spaces still report `503 degraded` (`unavailable`) when their Docker
    //     computer endpoint is down.
    let tmp_ent_docker = TempDir::new().unwrap();
    let mut cfg_ent_docker = ServerConfig::for_tests(tmp_ent_docker.path().to_path_buf());
    cfg_ent_docker.space_env.space_type = botseat_core::SpaceType::Enterprise;
    cfg_ent_docker.space_env.sandbox_provider = SandboxProviderKind::Docker;
    cfg_ent_docker.computer_base_url =
        Some("http://bs-c-inst-hibernated.botseat-hub.svc.cluster.local:8790".to_owned());
    let app_ent_docker = TestApp::with_config(cfg_ent_docker, tmp_ent_docker).await;
    app_ent_docker.computer.set_healthy(false);

    let resp_ent_hibernated = app_ent_docker
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_ent_hibernated.status(), StatusCode::OK);
    let body_ent_hibernated = response_json(resp_ent_hibernated).await;
    assert_eq!(body_ent_hibernated["status"], "ready");
    assert_eq!(body_ent_hibernated["runtime"]["computer"], "on_demand");

    app_ent_docker.computer.set_healthy(true);
    app_ent_docker.state.health.invalidate().await;
    let resp_ent_awake = app_ent_docker
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_ent_awake.status(), StatusCode::OK);
    let body_ent_awake = response_json(resp_ent_awake).await;
    assert_eq!(body_ent_awake["status"], "ready");
    assert_eq!(body_ent_awake["runtime"]["computer"], "ready");

    let tmp_personal_docker = TempDir::new().unwrap();
    let mut cfg_personal_docker = ServerConfig::for_tests(tmp_personal_docker.path().to_path_buf());
    cfg_personal_docker.space_env.space_type = botseat_core::SpaceType::Personal;
    cfg_personal_docker.space_env.sandbox_provider = SandboxProviderKind::Docker;
    cfg_personal_docker.computer_base_url = Some("http://personal-computer-down:8790".to_owned());
    let app_personal_docker = TestApp::with_config(cfg_personal_docker, tmp_personal_docker).await;
    app_personal_docker.computer.set_healthy(false);

    let resp_personal_down = app_personal_docker
        .send(
            Request::builder()
                .uri("/api/v0/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_personal_down.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body_personal_down = response_json(resp_personal_down).await;
    assert_eq!(body_personal_down["status"], "degraded");
    assert_eq!(body_personal_down["runtime"]["computer"], "unavailable");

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

#[tokio::test]
async fn client_bootstrap_returns_authoritative_dm_channel_and_excludes_agent_dm() {
    let tmp = TempDir::new().unwrap();
    let cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    let app = TestApp::with_config(cfg, tmp).await;

    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("bootstrap-dm-owner".to_owned()),
            password: Some("SuperSecretPass123!".to_owned()),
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
                    json!({
                        "username": "bootstrap-dm-owner",
                        "password": "SuperSecretPass123!"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let bearer = response_json(login).await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let owner_id: String = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
        .bind("bootstrap-dm-owner")
        .fetch_one(&app.pool)
        .await
        .unwrap();

    let primary_bot_id = new_uuid_v7();
    let fitness_bot_id = new_uuid_v7();
    for (bid, name, primary) in [
        (primary_bot_id, "雪兔", true),
        (fitness_bot_id, "铁力", false),
    ] {
        sqlx::query(
            r#"
            INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode, is_primary)
            VALUES ($1, $2, $3, 'active', 'ready', 'personal', 'active', 'default_shared', $4)
            "#,
        )
        .bind(bid)
        .bind(&owner_id)
        .bind(name)
        .bind(primary)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let bot_dm_id = new_uuid_v7();
    let agent_dm_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channels (id, kind, name, direct_key, group_mode)
        VALUES ($1, 'bot_dm', '铁力', $2, 'relay'),
               ($3, 'agent_dm', 'Agent DM', $4, 'relay')
        "#,
    )
    .bind(bot_dm_id)
    .bind(format!("bot_dm:{owner_id}:{fitness_bot_id}"))
    .bind(agent_dm_id)
    .bind(format!("agent_dm:{primary_bot_id}:{fitness_bot_id}"))
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO channel_members (channel_id, bot_id, ordinal)
        VALUES ($1, $2, 0), ($3, $4, 0), ($3, $2, 1)
        "#,
    )
    .bind(bot_dm_id)
    .bind(fitness_bot_id)
    .bind(agent_dm_id)
    .bind(primary_bot_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // User's message is latest in bot_dm (sender_bot_id IS NULL), while agent_dm has a bot message
    sqlx::query(
        r#"
        INSERT INTO channel_messages (id, channel_id, sender_kind, sender_bot_id, content)
        VALUES ($1, $2, 'agent', $3, '收到，雪兔。'),
               ($4, $5, 'user', NULL, '我想要大力水手的')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(agent_dm_id)
    .bind(fitness_bot_id)
    .bind(new_uuid_v7())
    .bind(bot_dm_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let resp = app
        .send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;

    let bots = body["bots"].as_array().unwrap();
    let fitness_bot = bots
        .iter()
        .find(|b| b["id"].as_str() == Some(&fitness_bot_id.to_string()))
        .expect("fitness bot present in bootstrap");
    assert_eq!(
        fitness_bot["dmChannelId"].as_str(),
        Some(bot_dm_id.to_string().as_str())
    );

    let channels = body["channels"].as_array().unwrap();
    assert!(
        channels
            .iter()
            .any(|c| c["id"].as_str() == Some(&bot_dm_id.to_string())),
        "bot_dm must be included"
    );
    assert!(
        !channels
            .iter()
            .any(|c| c["id"].as_str() == Some(&agent_dm_id.to_string())
                || c["kind"].as_str() == Some("agent_dm")),
        "internal agent_dm must be excluded from bootstrap channels"
    );

    let latest = body["latestMessages"].as_array().unwrap();
    assert!(
        latest
            .iter()
            .any(|m| m["channelId"].as_str() == Some(&bot_dm_id.to_string())),
        "bot_dm latest user message must be included"
    );
    assert!(
        !latest
            .iter()
            .any(|m| m["channelId"].as_str() == Some(&agent_dm_id.to_string())),
        "agent_dm messages must be excluded from bootstrap latestMessages"
    );

    // GET /api/v0/channels must also exclude internal agent_dm channels
    let ch_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/channels")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ch_resp.status(), StatusCode::OK);
    let ch_body = response_json(ch_resp).await;
    let listed_channels = ch_body["channels"].as_array().unwrap();
    assert!(
        listed_channels
            .iter()
            .any(|c| c["id"].as_str() == Some(&bot_dm_id.to_string())),
        "bot_dm must remain visible in /api/v0/channels"
    );
    assert!(
        !listed_channels
            .iter()
            .any(|c| c["id"].as_str() == Some(&agent_dm_id.to_string())
                || c["kind"].as_str() == Some("agent_dm")),
        "internal agent_dm must be excluded from /api/v0/channels"
    );

    // send_agent_dm_message must tag the agent_dm event itself with `a2a: true`
    let group_repo = botseat_db::Spec005GroupRepo::new(app.pool.clone());
    let (emitted_a2a_cid, _) = group_repo
        .send_agent_dm_message(
            &owner_id,
            primary_bot_id,
            fitness_bot_id,
            None,
            "同步健身目标",
            &[],
        )
        .await
        .unwrap();
    let a2a_flag: Option<bool> = sqlx::query_scalar(
        r#"
        SELECT (payload->>'a2a')::boolean
        FROM events
        WHERE topic = 'channel.message.created'
          AND entity_id = $1
          AND payload->>'kind' = 'agent_dm'
        ORDER BY sequence DESC
        LIMIT 1
        "#,
    )
    .bind(emitted_a2a_cid.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(a2a_flag, Some(true));
}
