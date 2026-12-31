mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::ids::new_uuid_v7;
use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
use botseat_server::{
    OwnerCredentialsInput, OwnerCredentialsOperation, ServerConfig, execute_owner_credentials,
};
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use tempfile::TempDir;

async fn setup_bearer(app: &TestApp) -> String {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("setuser".to_owned()),
            password: Some("SettingsPass1!".to_owned()),
        },
    )
    .await
    .unwrap();
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "setuser", "password": "SettingsPass1!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    response_json(resp).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn time_zone_location_optimistic_lock_signout_clear_and_sidebar() {
    // Part A: location disabled returns 404 location_disabled
    let tmp_off = TempDir::new().unwrap();
    let mut cfg_off = ServerConfig::for_tests(tmp_off.path().to_path_buf());
    cfg_off.location_enabled = false;
    let app_off = TestApp::with_config(cfg_off, tmp_off).await;
    let bearer_off = setup_bearer(&app_off).await;

    let loc_off = app_off
        .send(
            Request::builder()
                .uri("/api/v0/location")
                .header(header::AUTHORIZATION, format!("Bearer {bearer_off}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(loc_off.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response_json(loc_off).await["error"]["code"],
        "location_disabled"
    );

    // Part B: location enabled + time-zone + sidebar + active-agent
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    // 1. Time zone fallback: default UTC -> detected -> override -> clear override
    let tz0 = response_json(
        app.send(
            Request::builder()
                .uri("/api/v0/time-zone")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(tz0["timeZone"], "UTC");

    let tz1 = response_json(
        app.send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/time-zone")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"detectedTimeZone": "Asia/Shanghai", "overrideTimeZone": "America/New_York"}).to_string(),
                ))
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(tz1["timeZone"], "America/New_York");

    let tz2 = response_json(
        app.send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/time-zone")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"overrideTimeZone": null}).to_string()))
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(tz2["timeZone"], "Asia/Shanghai");

    // 2. Location sharing optimistic lock & sign-out clear
    let loc0 = response_json(
        app.send(
            Request::builder()
                .uri("/api/v0/location")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let rev0 = loc0["sharing"]["revision"].as_str().unwrap().to_owned();
    assert_eq!(loc0["sharing"]["enabled"], false);

    // Writing fix while disabled -> 409 location_sharing_changed
    let put_disabled = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "fix": {"latitude": 31.23, "longitude": 121.47, "capturedAt": Utc::now().to_rfc3339(), "device": "phone"},
                        "sharingRevision": rev0
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(put_disabled.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(put_disabled).await["error"]["code"],
        "location_sharing_changed"
    );

    // Enable sharing with matching expectedRevision -> rotates revision
    let enabled = response_json(
        app.send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location/sharing")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"enabled": true, "expectedRevision": rev0}).to_string(),
                ))
                .unwrap(),
        )
        .await,
    )
    .await;
    let rev1 = enabled["sharing"]["revision"].as_str().unwrap().to_owned();
    assert_ne!(rev0, rev1);

    // Stale revision fails with 409; current revision succeeds
    let stale_put = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "fix": {"latitude": 31.23, "longitude": 121.47, "capturedAt": Utc::now().to_rfc3339(), "device": "phone"},
                        "sharingRevision": rev0
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(stale_put.status(), StatusCode::CONFLICT);

    let ok_put = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "fix": {"latitude": 31.23, "longitude": 121.47, "capturedAt": Utc::now().to_rfc3339(), "device": "phone"},
                        "sharingRevision": rev1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(ok_put.status(), StatusCode::OK);
    assert_eq!(response_json(ok_put).await["location"]["latitude"], 31.23);

    // 3. Sidebar array rejected with 400 invalid_sidebar_preferences; object succeeds
    let bad_sb = app
        .send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/settings/sidebar")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!(["not", "an", "object"]).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(bad_sb.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_sb).await["error"]["code"],
        "invalid_sidebar_preferences"
    );

    let agent_id = new_uuid_v7().to_string();
    let set_agent = app
        .send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/active-agent")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"activeAgentId": agent_id}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(set_agent.status(), StatusCode::OK);
    assert_eq!(response_json(set_agent).await["activeAgentId"], agent_id);

    // 4. Sign out clears location & rotates revision!
    let so = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/sign-out")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(so.status(), StatusCode::OK);

    let raw_loc: serde_json::Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'user_location'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let user_entry = raw_loc.as_object().unwrap().values().next().unwrap();
    assert_eq!(user_entry["sharing"]["enabled"], false);
    assert!(user_entry["location"].is_null());
    assert_ne!(user_entry["sharing"]["revision"].as_str().unwrap(), rev1);
}

#[tokio::test]
async fn enterprise_feature_settings_redacts_models_and_blocks_model_writes_with_403() {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-settings", Some(pem)).await;

    let ctx = HubProxyContext {
        enterprise_id: "ent-settings".to_owned(),
        member_id: "emp-1".to_owned(),
        session_id: "sess-1".to_owned(),
        auth_version: None,
        member_type: None,
        trace_id: None,
        issued_at: Utc::now().to_rfc3339(),
        username: Some("emp-1".to_owned()),
        display_name: None,
        email: None,
        client_type: None,
    };
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let local = app
        .send(
            Request::builder()
                .uri("/api/v0/inference-provider-presets/local")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(local.status(), StatusCode::OK);
    assert_eq!(response_json(local).await, json!([]));

    // GET /api/v0/feature-settings redacts all model override fields
    let get_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/feature-settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let fj = response_json(get_resp).await;
    assert!(fj.get("plannerModel").is_none());
    assert!(fj.get("reviewerModel").is_none());
    assert!(fj.get("utilityModel").is_none());
    assert!(fj.get("routineModel").is_none());

    // PATCH model override in enterprise space -> 403 enterprise_model_managed_by_hub
    let bad_patch = app
        .send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/feature-settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"plannerModel": "gpt-4o"}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(bad_patch.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_patch).await["error"]["code"],
        "enterprise_model_managed_by_hub"
    );

    // Non-model feature setting update still succeeds
    let ok_patch = app
        .send(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/feature-settings")
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header("x-botseat-hub-context", &ctx_b64)
                .header("x-botseat-hub-signature", &sig_b64)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"streamBotReplies": false}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(ok_patch.status(), StatusCode::OK);
    assert_eq!(response_json(ok_patch).await["streamBotReplies"], false);
}

#[tokio::test]
async fn provider_setup_persists_keys_and_preserves_existing_service_on_rejection() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let post = |uri: &str, body: serde_json::Value| {
        app.send(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let start = post(
        "/api/v0/inference-providers/openai/auth-sessions",
        json!({"method":"api_key"}),
    )
    .await;
    assert_eq!(start.status(), StatusCode::CREATED);
    let session = response_json(start).await;
    let sid = session["sessionId"].as_str().unwrap();
    let finish = post(
        &format!("/api/v0/inference-provider-auth-sessions/{sid}/respond"),
        json!({"value":"fixture-key"}),
    )
    .await;
    let result = response_json(finish).await;
    assert_eq!(result["status"], "connected");
    assert!(!result.to_string().contains("fixture-key"));
    let repo = botseat_db::InferenceProviderRepo::new(app.pool.clone());
    assert!(
        repo.get("openai")
            .await
            .unwrap()
            .unwrap()
            .credentials_enc
            .is_some()
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let router = axum::Router::new()
          .route("/v1/chat/completions",axum::routing::post(|axum::Json(body): axum::Json<serde_json::Value>| async move {
              let response = match body["model"].as_str().unwrap() {
                  "empty" => "data: [DONE]\n\n",
                  "partial-usage" => "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\n",
                  "truncated" => "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                  _ => "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n",
              };
              ([(header::CONTENT_TYPE,"text/event-stream")],response)
          }))
          .fallback(|| async { StatusCode::UNAUTHORIZED });
        axum::serve(listener, router).await.unwrap();
    });
    let mut payload =
        json!({"name":"Fixture","apiKey":"first","baseUrl":base,"skipDiscovery":true});
    let added = response_json(post("/api/v0/inference-providers", payload.clone()).await).await;
    let id = added["id"].as_str().unwrap();
    let before = repo
        .get(id)
        .await
        .unwrap()
        .unwrap()
        .credentials_enc
        .unwrap();
    payload["apiKey"] = json!("second");
    payload["skipDiscovery"] = json!(false);
    let refused = post("/api/v0/inference-providers", payload).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(refused).await["error"]["code"],
        "provider_key_rejected"
    );
    assert_eq!(
        repo.get(id)
            .await
            .unwrap()
            .unwrap()
            .credentials_enc
            .unwrap(),
        before
    );

    let start = post(
        &format!("/api/v0/inference-providers/{id}/auth-sessions"),
        json!({"method":"api_key"}),
    )
    .await;
    let session = response_json(start).await;
    let sid = session["sessionId"].as_str().unwrap();
    let path = format!("/api/v0/inference-provider-auth-sessions/{sid}");
    let failed = post(
        &format!("{path}/respond"),
        json!({"value":"rejected","discoverModels":true}),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    let status = app
        .send(
            Request::builder()
                .uri(path)
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response_json(status).await["status"], "failed");
    for (model, expected) in [
        ("empty", false),
        ("truncated", false),
        ("partial-usage", false),
        ("valid", true),
    ] {
        let res = post(
            "/api/v0/server-settings/inference/test",
            json!({"providerId":id,"modelId":model}),
        )
        .await;
        let value = response_json(res).await;
        assert_eq!(value["ok"], expected, "{model} {value}");
    }
    server.abort();
}

#[tokio::test]
async fn sidebar_layout_persists_pins_and_sections_with_version_conflicts() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;

    let get_layout = || {
        Request::builder()
            .uri("/api/v0/settings/sidebar")
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::empty())
            .unwrap()
    };
    let patch = |body: serde_json::Value| {
        Request::builder()
            .method(Method::PATCH)
            .uri("/api/v0/settings/sidebar")
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    // 1. Fresh server: empty layout at revision 0.
    let initial = response_json(app.send(get_layout()).await).await;
    assert_eq!(initial["revision"], 0);
    assert_eq!(initial["pinnedIds"], json!([]));
    let initial_updated_at = initial["updatedAt"].as_str().unwrap().to_owned();

    // 2. First write from revision 0 stores pins, sections and assignments.
    let saved = app
        .send(patch(json!({
            "version": 2,
            "pinnedIds": ["bot-a"],
            "sections": [{"id": "sec-1", "name": "Work", "collapsed": false}],
            "sectionByChannel": {"bot-b": "sec-1", "bot-c": "ghost"},
            "baseRevision": 0,
            "baseUpdatedAt": initial_updated_at,
        })))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = response_json(saved).await;
    assert_eq!(saved["revision"], 1);
    assert_eq!(saved["sectionByChannel"], json!({"bot-b": "sec-1"}));

    // 3. Another client reads exactly what was saved.
    let reread = response_json(app.send(get_layout()).await).await;
    assert_eq!(reread, saved);

    // 4. A stale write is refused with the current layout in details.
    let stale = app
        .send(patch(json!({
            "version": 2,
            "pinnedIds": [],
            "sections": [],
            "sectionByChannel": {},
            "baseRevision": 0,
            "baseUpdatedAt": initial_updated_at,
        })))
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let stale = response_json(stale).await;
    assert_eq!(stale["error"]["code"], "sidebar_layout_conflict");
    assert_eq!(stale["error"]["details"]["current"], saved);

    // 5. Writing from the latest version succeeds and bumps the revision.
    let next = response_json(
        app.send(patch(json!({
            "version": 2,
            "pinnedIds": [],
            "sections": [{"id": "sec-1", "name": "Work", "collapsed": true}],
            "sectionByChannel": {"bot-a": "sec-1", "bot-b": "sec-1"},
            "baseRevision": saved["revision"],
            "baseUpdatedAt": saved["updatedAt"],
        })))
        .await,
    )
    .await;
    assert_eq!(next["revision"], 2);
    assert_eq!(next["sections"][0]["collapsed"], true);
    assert!(next["updatedAt"].as_str().unwrap() > saved["updatedAt"].as_str().unwrap());

    // 6. Legacy merge writes (no baseRevision) still go to the shared `sidebar` namespace.
    let legacy = app.send(patch(json!({"someFlag": true}))).await;
    assert_eq!(legacy.status(), StatusCode::OK);
    assert_eq!(response_json(legacy).await["sidebar"]["someFlag"], true);
    assert_eq!(
        response_json(app.send(get_layout()).await).await["revision"],
        2
    );
}

#[tokio::test]
async fn provider_profiles_keep_credentials_catalogs_and_selection_independent() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let request = |method: Method, uri: &str, body: serde_json::Value| {
        app.send(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let router = axum::Router::new()
            .route("/v1/models", axum::routing::get(|headers: axum::http::HeaderMap| async move {
                let model = match headers[header::AUTHORIZATION].to_str().unwrap() {
                    "Bearer key-a" => "model-a",
                    "Bearer key-b" => "model-b",
                    _ => "model-c",
                };
                axum::Json(json!({"data":[{"id":model}]}))
            }))
            .route("/v1/chat/completions",axum::routing::post(|headers: axum::http::HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| async move {
                assert_eq!(headers[header::AUTHORIZATION], "Bearer key-a");
                assert_eq!(body["model"], "model-a");
                ([(header::CONTENT_TYPE,"text/event-stream")],"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n")
            }))
            .route("/token",axum::routing::post(|| async {
                axum::Json(json!({"access_token":"fixture","refresh_token":"fixture","expires_in":3600}))
            }));
        axum::serve(listener, router).await.unwrap();
    });
    let path = "/api/v0/inference-providers";
    let payload = |key: &str| json!({"name":"Studio","presetId":"magpie-local","apiKey":key,"baseUrl":format!("{base}/v1")});
    let a = response_json(request(Method::POST, path, payload("key-a")).await).await;
    let b = response_json(request(Method::POST, path, payload("key-b")).await).await;
    assert_eq!(a["presetId"], "magpie-local", "{a}");
    assert_ne!(a["id"], b["id"]);
    assert_eq!(a["models"][0]["id"], "model-a", "{a}");
    assert_eq!(b["models"][0]["id"], "model-b");
    let aid = a["id"].as_str().unwrap();
    let bid = b["id"].as_str().unwrap();
    for (id, model) in [(bid, "model-b"), (aid, "model-a")] {
        let selection = json!({"providerId":id,"modelId":model,"reasoning":"off"});
        let saved = response_json(
            request(
                Method::PATCH,
                "/api/v0/server-settings/inference",
                selection,
            )
            .await,
        )
        .await;
        assert_eq!(saved["providerId"], id, "{saved}");
    }
    let mut edit = payload("key-c");
    edit["providerId"] = json!(bid);
    let changed = response_json(request(Method::POST, path, edit).await).await;
    assert_eq!(changed["id"], bid);
    let view = response_json(
        request(
            Method::GET,
            &format!("/api/v0/server-settings?provider={bid}"),
            json!(null),
        )
        .await,
    )
    .await;
    assert_eq!(view["inference"]["providerId"], aid);
    assert_eq!(view["models"][0]["id"], "model-c");
    assert_eq!(
        view["providers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["presetId"] == "magpie-local" && p["icon"] == "magpie")
            .count(),
        2
    );
    assert!(!view.to_string().contains("key-c"));
    let probe = response_json(
        request(
            Method::POST,
            "/api/v0/server-settings/inference/test",
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(probe["ok"], true, "{probe}");
    assert_eq!(
        request(Method::DELETE, &format!("{path}/{bid}"), json!(null))
            .await
            .status(),
        StatusCode::OK
    );
    let repo = botseat_db::InferenceProviderRepo::new(app.pool.clone());
    assert!(repo.get(bid).await.unwrap().is_none());
    assert!(repo.get(aid).await.unwrap().unwrap().enabled);

    let mut cfg = botseat_messaging::default_oauth_provider_config("openai-codex").unwrap();
    cfg.token_url = format!("{base}/token");
    app.state
        .model_gateway
        .auth_sessions
        .set_oauth_provider_override(cfg)
        .await;
    for (template, method) in [("openai", "api_key"), ("openai-codex", "oauth")] {
        let mut ids = std::collections::HashSet::new();
        for name in ["Office", "Home"] {
            let start = response_json(
                request(
                    Method::POST,
                    &format!("{path}/{template}/auth-sessions"),
                    json!({"method":method,"createProfile":true}),
                )
                .await,
            )
            .await;
            let sid = start["sessionId"].as_str().unwrap();
            let result = response_json(
                request(
                    Method::POST,
                    &format!("/api/v0/inference-provider-auth-sessions/{sid}/respond"),
                    json!({"value":"fixture","profileName":name}),
                )
                .await,
            )
            .await;
            assert_eq!(result["status"], "connected", "{result}");
            let id = result["providerId"].as_str().unwrap();
            assert_ne!(id, template);
            assert!(ids.insert(id.to_owned()));
            assert_eq!(repo.get(id).await.unwrap().unwrap().display_name, name);
        }
        assert!(repo.get(template).await.unwrap().is_none());
    }
    server.abort();
}

#[tokio::test]
#[ignore = "requires an existing Magpie /v1/models service on 127.0.0.1:3425"]
async fn discover_and_apply_running_magpie_in_ephemeral_workspace() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let request = |method: Method, uri: &str, body: serde_json::Value| {
        app.send(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let found = response_json(
        request(
            Method::GET,
            "/api/v0/inference-provider-presets/local",
            json!(null),
        )
        .await,
    )
    .await;
    let endpoint = found
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["presetIds"] == json!(["magpie-local"]))
        .expect("Magpie endpoint");
    assert_eq!(endpoint["baseUrl"], "http://127.0.0.1:3425/v1");
    let ids = endpoint["modelIds"].as_array().unwrap();
    assert!(!ids.is_empty());
    let repo = botseat_db::InferenceProviderRepo::new(app.pool.clone());
    assert!(repo.list().await.unwrap().is_empty());
    let profile = response_json(
        request(
            Method::POST,
            "/api/v0/inference-providers",
            json!({
                "presetId":"magpie-local","baseUrl":endpoint["baseUrl"],"noAuth":true
            }),
        )
        .await,
    )
    .await;
    let model = &profile["models"][0];
    assert_eq!(model["id"], ids[0]);
    let saved = request(
        Method::PATCH,
        "/api/v0/server-settings/inference",
        json!({
            "providerId":profile["id"],"modelId":model["id"],
            "reasoning":model["reasoningLevels"][0].as_str().unwrap_or("off")
        }),
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let view =
        response_json(request(Method::GET, "/api/v0/server-settings", json!(null)).await).await;
    assert_eq!(view["inference"]["providerId"], profile["id"]);
    assert_eq!(view["inference"]["modelId"], ids[0]);
    assert_eq!(view["models"].as_array().unwrap().len(), ids.len());
    println!(
        "Detected {} models and restored the selected profile",
        ids.len()
    );
}
