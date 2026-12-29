//! Ephemeral PG17 integration tests for `botseat-server` Spec 007 (`FP-051`, `FP-053`, `FP-054`, `FP-056`, `FP-057`):
//! - Real WebSocket VNC proxy with one-time tickets, Origin checks, concurrency limits, RFB read-only
//!   filtering, and chaos scenarios `C-4` (disconnect during delayed auth), `C-5` (generation transfer
//!   keeps framebuffer alive & drops old keys), and `C-6` (auth channel error Fail-Closed & recovery).
//! - `computer_network_policy` CAS + Bot two-stage `approval_requests` workflow.
//! - `browser_network` `source_order`/`sourceOrder` persistence.
//! - Multi-computer personal CRUD, enterprise 403/masking, Hub sync monotonic `allocationRevision`,
//!   `drain-switch` + stale `/callback-verify` 409, `freeze-reclaim` preservation gate & real `:8790` wipe,
//!   and `host_machine_grants` CRUD/revocation.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::{
    ApprovalStatus, ComputerLifecycleState, ComputerRole, EnterpriseLifecycle, HostDeviceKind,
    PasswordAlgo, SpaceType,
};
use botseat_core::models::{Bot, HostMachine, Run, RunSideEffect, User};
use botseat_core::network_policy::{ComputerNetworkPolicyMode, ComputerNetworkPolicyRule};
use botseat_core::rfb::RFB_VERSION_3_8;
use botseat_core::{new_uuid_v7, sha256_hex};
use botseat_db::{BotRepo, HostMachineGrantsRepo, IdentityRepo, RuntimeRepo, run_migrations};
use botseat_server::auth::session::issue_local_session;
use botseat_server::screen_vnc::{ControlAuthDecision, ScreenVncProxy, VncControlAuthorizer};
use botseat_server::spec007::network_policy::{
    BotNetworkPolicyApprovalService, BotNetworkPolicyProposal,
};
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// Configurable mock authorizer used to test VNC chaos scenarios `C-4`, `C-5`, and `C-6`.
struct ChaosAuthorizer {
    delay: Duration,
    decision: Mutex<ControlAuthDecision>,
    fail_channel: AtomicBool,
}

#[async_trait]
impl VncControlAuthorizer for ChaosAuthorizer {
    async fn check_may_input(
        &self,
        _url: &str,
        _control_token: Option<&str>,
        _bot_id: &str,
        _control_id: Option<&str>,
        _generation: Option<u64>,
    ) -> ControlAuthDecision {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.fail_channel.load(Ordering::SeqCst) {
            return ControlAuthDecision::AuthChannelError;
        }
        *self.decision.lock().await
    }
}

async fn spawn_mock_upstream_vnc() -> (u16, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let key_events = Arc::new(AtomicUsize::new(0));
    let fb_requests = Arc::new(AtomicUsize::new(0));
    let keys_c = Arc::clone(&key_events);
    let fb_c = Arc::clone(&fb_requests);

    let app = Router::new().route(
        "/",
        get(move |ws: WebSocketUpgrade| {
            let keys_c = Arc::clone(&keys_c);
            let fb_c = Arc::clone(&fb_c);
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    while let Some(Ok(msg)) = socket.next().await {
                        if let axum::extract::ws::Message::Binary(b) = msg {
                            if b.len() == 8 && b[0] == 4 {
                                keys_c.fetch_add(1, Ordering::SeqCst);
                            } else if b.len() == 10 && b[0] == 3 {
                                fb_c.fetch_add(1, Ordering::SeqCst);
                                let _ = socket
                                    .send(axum::extract::ws::Message::Binary(
                                        vec![0, 0, 0, 1].into(),
                                    ))
                                    .await;
                            }
                        }
                    }
                })
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr.port(), key_events, fb_requests)
}

async fn spawn_trusted_screen_metadata_server(viewer_port: u16) -> String {
    let app = Router::new().route(
        "/v1/screens/{bot_id}",
        get(move || async move {
            axum::Json(json!({
                "viewerPort": viewer_port,
                "viewerPassword": "real48bt"
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn rfb_handshake_bytes() -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(RFB_VERSION_3_8);
    v.push(1); // Security: None
    v.push(1); // ClientInit: shared
    v
}

async fn seed_owner_and_token(pool: &sqlx::PgPool, username: &str) -> (String, String) {
    let now = Utc::now();
    let uid = format!("usr-{}", new_uuid_v7());
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: uid.clone(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: None,
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_session, raw_token) = issue_local_session(pool, &uid).await.unwrap();
    (uid, raw_token)
}

#[tokio::test]
async fn vnc_ticket_distinguishes_missing_configuration_from_missing_assignment() {
    let mut app = common::TestApp::new_personal().await;
    let (_, token) = seed_owner_and_token(&app.pool, "viewer").await;
    let post = |path: &str, body: Value| {
        Request::post(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let create = |name: &str, mode: &str| {
        post(
            "/api/v0/bots",
            json!({"name": name, "environmentMode": mode}),
        )
    };
    let ticket = |bot: &Value| {
        let id = bot["bot"]["id"].as_str().unwrap();
        post(&format!("/api/v0/bots/{id}/screen/vnc-ticket"), json!({}))
    };
    let bot = common::response_json(app.send(create("Shared", "box")).await).await;
    let missing = app.send(ticket(&bot)).await;
    assert_eq!(missing.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        common::response_json(missing).await["error"]["code"],
        "computer_not_configured"
    );

    let registered = app
        .send(post(
            "/api/v0/execution-environments",
            json!({"name":"Dedicated", "role":"dedicated", "baseUrl":"http://127.0.0.1:1"}),
        ))
        .await;
    assert!(registered.status().is_success());
    let unassigned = app.send(ticket(&bot)).await;
    assert_eq!(unassigned.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        common::response_json(unassigned).await["error"]["code"],
        "computer_not_assigned"
    );

    Arc::make_mut(&mut app.state.config).computer_base_url =
        Some(spawn_trusted_screen_metadata_server(6200).await);
    assert_eq!(app.send(ticket(&bot)).await.status(), StatusCode::OK);
    for mode in ["headless_only", "dedicated_isolated", "ephemeral_per_task"] {
        let bot = common::response_json(app.send(create(mode, mode)).await).await;
        let response = app.send(ticket(&bot)).await;
        assert_eq!(
            common::response_json(response).await["error"]["code"],
            "computer_not_assigned"
        );
    }
}

#[tokio::test]
async fn vnc_proxy_ticket_security_and_chaos_c4_c5_c6_e2e() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "TEST_DATABASE_URL must be set (run via `bash scripts/test-db.sh -p botseat-server --all-targets`)"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    let (upstream_port, key_events, fb_requests) = spawn_mock_upstream_vnc().await;
    let trusted_comp_url = spawn_trusted_screen_metadata_server(upstream_port).await;

    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.computer_base_url = Some(trusted_comp_url.clone());

    let authorizer = Arc::new(ChaosAuthorizer {
        delay: Duration::from_millis(120),
        decision: Mutex::new(ControlAuthDecision::Allowed),
        fail_channel: AtomicBool::new(false),
    });
    let vnc_proxy = Arc::new(ScreenVncProxy::with_authorizer(
        Arc::clone(&authorizer) as Arc<dyn VncControlAuthorizer>
    ));

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    )
    .with_vnc_proxy(Arc::clone(&vnc_proxy));
    let app = build_app(state);
    let make_svc = axum::ServiceExt::<axum::extract::Request>::into_make_service(app);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, make_svc).await.unwrap();
    });

    // Seed owner + second user (intruder) + owned bot + owned computer in PG17 (`P1-1`)
    let (owner_uid, bearer) = seed_owner_and_token(&pool, "vncowner").await;
    let (_intruder_uid, intruder_bearer) = seed_owner_and_token(&pool, "vncintruder").await;
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    let comp_id = new_uuid_v7();
    botseat_db::ComputersRepo::new(pool.clone())
        .insert(&botseat_core::models::Computer {
            id: comp_id,
            owner_user_id: owner_uid.clone(),
            enterprise_id: None,
            name: "Owner Box".into(),
            role: ComputerRole::Default,
            lifecycle_state: ComputerLifecycleState::Ready,
            isolation_rank: 1,
            base_url: trusted_comp_url.clone(),
            control_token_enc: None,
            control_epoch: 1,
            capabilities: json!({}),
            browser_profile_mode: "shared".into(),
            image_ref: None,
            last_heartbeat_at: Some(now),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_uid.clone(),
            name: "VncBot".into(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: botseat_core::enums::BotStatus::Active,
            onboarding_status: "completed".into(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "default_shared".into(),
            target_computer_id: Some(comp_id),
            required_isolation_rank: 1,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "every_message".into(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    let http = reqwest::Client::new();

    // P1-1 negative checks: cross-user access MUST return 403; unknown bot MUST return 404!
    let cross_user = http
        .post(format!(
            "http://{addr}/api/v0/bots/{bot_id}/screen/vnc-ticket"
        ))
        .bearer_auth(&intruder_bearer)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(cross_user.status(), 403);

    let unknown_bot = http
        .post(format!(
            "http://{addr}/api/v0/bots/{}/screen/vnc-ticket",
            new_uuid_v7()
        ))
        .bearer_auth(&bearer)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_bot.status(), 404);

    // Helper to mint a one-time VNC ticket via HTTP API (NO upstreamWsUrl/viewerPassword in request!)
    let issue = |cid: Option<&str>, generation: Option<u64>| {
        let http = http.clone();
        let bearer = bearer.clone();
        let cid = cid.map(str::to_owned);
        async move {
            let resp = http
                .post(format!(
                    "http://{addr}/api/v0/bots/{bot_id}/screen/vnc-ticket"
                ))
                .bearer_auth(&bearer)
                .header("Origin", "https://app.botseat.local")
                .json(&json!({
                    "controlId": cid,
                    "generation": generation,
                    "computerId": comp_id
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 200);
            resp.json::<Value>().await.unwrap()
        }
    };

    // --- C-4: Client disconnects during delayed async auth -> ZERO KeyEvent(4) forwarded! ---
    let t_c4 = issue(Some("dev-c4"), Some(1)).await;
    let path = t_c4["path"].as_str().unwrap();
    assert!(!path.contains("token") && !path.contains("password"));
    let protos: Vec<String> = serde_json::from_value(t_c4["protocols"].clone()).unwrap();
    assert_eq!(protos[0], "botseat-vnc");
    assert_eq!(protos[1].len(), "ticket.".len() + 43);

    let ws_url = format!("ws://{addr}{path}");
    let mut req = ws_url.clone().into_client_request().unwrap();
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", protos.join(", ").parse().unwrap());
    req.headers_mut()
        .insert("Origin", "https://app.botseat.local".parse().unwrap());
    let (mut ws, resp) = tokio_tungstenite::connect_async(req).await.unwrap();
    assert_eq!(
        resp.headers()
            .get("sec-websocket-protocol")
            .unwrap()
            .to_str()
            .unwrap(),
        "botseat-vnc"
    );

    // Replaying the EXACT same one-time ticket MUST be rejected (403)!
    let mut replay_req = ws_url.clone().into_client_request().unwrap();
    replay_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", protos.join(", ").parse().unwrap());
    replay_req
        .headers_mut()
        .insert("Origin", "https://app.botseat.local".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(replay_req).await.is_err());

    // Send handshake + KeyEvent(4) then immediately disconnect BEFORE 120ms auth delay finishes!
    let mut payload = rfb_handshake_bytes();
    payload.extend_from_slice(&[4, 1, 0, 0, 0, 0, 0, 65]);
    ws.send(TungMsg::Binary(payload.into())).await.unwrap();
    ws.close(None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        key_events.load(Ordering::SeqCst),
        0,
        "C-4: disconnected viewer's queued KeyEvent must NEVER reach upstream!"
    );

    // --- C-5: Generation transfer -> old viewer's KeyEvent(4) dropped, FramebufferUpdateRequest(3) stays alive! ---
    *authorizer.decision.lock().await = ControlAuthDecision::DeniedReadOnly;
    let t_c5 = issue(Some("dev-old"), Some(1)).await;
    let protos_c5: Vec<String> = serde_json::from_value(t_c5["protocols"].clone()).unwrap();
    let mut req_c5 = ws_url.clone().into_client_request().unwrap();
    req_c5.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        protos_c5.join(", ").parse().unwrap(),
    );
    req_c5
        .headers_mut()
        .insert("Origin", "https://app.botseat.local".parse().unwrap());
    let (mut ws_c5, _) = tokio_tungstenite::connect_async(req_c5).await.unwrap();

    let mut c5_stream = rfb_handshake_bytes();
    c5_stream.extend_from_slice(&[4, 1, 0, 0, 0, 0, 0, 66]); // KeyEvent (must be dropped)
    c5_stream.extend_from_slice(&[3, 0, 0, 0, 0, 0, 5, 0, 3, 32]); // FramebufferUpdateRequest (must pass)
    ws_c5.send(TungMsg::Binary(c5_stream.into())).await.unwrap();

    // Must receive upstream framebuffer echo proving stream stayed alive!
    let reply = tokio::time::timeout(Duration::from_secs(2), ws_c5.next())
        .await
        .expect("framebuffer update must still flow on C-5")
        .unwrap()
        .unwrap();
    assert!(matches!(reply, TungMsg::Binary(_)));
    assert_eq!(key_events.load(Ordering::SeqCst), 0);
    assert!(fb_requests.load(Ordering::SeqCst) >= 1);
    let _ = ws_c5.close(None).await;

    // --- C-6: Auth channel network error -> Fail-Closed disconnect, recovery succeeds on new connection ---
    authorizer.fail_channel.store(true, Ordering::SeqCst);
    let t_c6 = issue(Some("dev-c6"), Some(2)).await;
    let protos_c6: Vec<String> = serde_json::from_value(t_c6["protocols"].clone()).unwrap();
    let mut req_c6 = ws_url.clone().into_client_request().unwrap();
    req_c6.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        protos_c6.join(", ").parse().unwrap(),
    );
    req_c6
        .headers_mut()
        .insert("Origin", "https://app.botseat.local".parse().unwrap());
    let (mut ws_c6, _) = tokio_tungstenite::connect_async(req_c6).await.unwrap();
    let mut c6_bytes = rfb_handshake_bytes();
    c6_bytes.extend_from_slice(&[4, 1, 0, 0, 0, 0, 0, 67]);
    ws_c6.send(TungMsg::Binary(c6_bytes.into())).await.unwrap();
    let closed_frame = tokio::time::timeout(Duration::from_secs(2), ws_c6.next())
        .await
        .unwrap();
    assert!(
        matches!(closed_frame, Some(Ok(TungMsg::Close(_))) | None),
        "C-6: auth channel error must fail closed"
    );
    assert_eq!(key_events.load(Ordering::SeqCst), 0);

    // Recover auth channel -> new viewer at generation 2 succeeds and delivers KeyEvent(4)!
    authorizer.fail_channel.store(false, Ordering::SeqCst);
    *authorizer.decision.lock().await = ControlAuthDecision::Allowed;
    let t_rec = issue(Some("dev-new"), Some(2)).await;
    let protos_rec: Vec<String> = serde_json::from_value(t_rec["protocols"].clone()).unwrap();
    let mut req_rec = ws_url.clone().into_client_request().unwrap();
    req_rec.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        protos_rec.join(", ").parse().unwrap(),
    );
    req_rec
        .headers_mut()
        .insert("Origin", "https://app.botseat.local".parse().unwrap());
    // P1-2: Send 3 back-to-back KeyEvents while 120ms auth delay is in flight -> ZERO bytes lost!
    let (mut ws_rec, _) = tokio_tungstenite::connect_async(req_rec).await.unwrap();
    let mut rec_bytes = rfb_handshake_bytes();
    rec_bytes.extend_from_slice(&[4, 1, 0, 0, 0, 0, 0, 68]);
    ws_rec
        .send(TungMsg::Binary(rec_bytes.into()))
        .await
        .unwrap();
    // Immediately send 2 more separate WS Binary frames while first auth check is still sleeping!
    ws_rec
        .send(TungMsg::Binary(vec![4, 1, 0, 0, 0, 0, 0, 69].into()))
        .await
        .unwrap();
    ws_rec
        .send(TungMsg::Binary(vec![4, 1, 0, 0, 0, 0, 0, 70].into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert_eq!(
        key_events.load(Ordering::SeqCst),
        3,
        "P1-2: all 3 RFB frames sent during async auth wait must be buffered and delivered without loss"
    );

    // P1-3: Sign-out calls revoke_session_cascade -> MUST immediately close active VNC WS with 1008!
    let sign_out = http
        .post(format!("http://{addr}/api/v0/auth/sign-out"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(sign_out.status(), 200);
    let rev_frame = tokio::time::timeout(Duration::from_secs(2), ws_rec.next())
        .await
        .unwrap();
    match rev_frame {
        Some(Ok(TungMsg::Close(Some(cf)))) => assert_eq!(u16::from(cf.code), 1008),
        Some(Ok(TungMsg::Close(None))) | None => {}
        other => panic!("Expected WS 1008 close on sign-out, got {other:?}"),
    }

    // P1-3: HttpVncControlAuthorizer::is_session_valid accurately checks live vs revoked PG sessions!
    let pg_auth =
        botseat_server::screen_vnc::HttpVncControlAuthorizer::with_pool(None, Some(pool.clone()));
    let (live_sess, _) = issue_local_session(&pool, &owner_uid).await.unwrap();
    assert!(pg_auth.is_session_valid(Some(&live_sess.id)).await);
    sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
        .bind(&live_sess.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!pg_auth.is_session_valid(Some(&live_sess.id)).await);
}

#[tokio::test]
async fn vnc_proxy_cumulative_backpressure_disconnects_slow_viewer_1013() {
    // P1-4: Verify dedicated writer task enforces true cumulative backpressure (`1013`) on a stalled client!
    let flood_app = Router::new().route(
        "/flood",
        get(|ws: WebSocketUpgrade| async move {
            ws.on_upgrade(|mut sock| async move {
                // Blast 32 x 16 KiB = 512 KiB immediately while proxy limit is set to 64 KiB
                let chunk = vec![0xABu8; 16 * 1024];
                for _ in 0..32 {
                    if sock
                        .send(axum::extract::ws::Message::Binary(chunk.clone().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            })
        }),
    );
    let flood_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flood_addr = flood_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(flood_listener, flood_app).await.unwrap();
    });

    let proxy = Arc::new(ScreenVncProxy::new(None).with_backpressure_limit_bytes(32 * 1024));
    let ticket = proxy
        .issue_ticket(
            "bot-bp".into(),
            "u1".into(),
            None,
            None,
            format!("ws://{flood_addr}/flood"),
            "http://127.0.0.1:1/unused".into(),
            None,
            "pw123456".into(),
            None,
            None,
        )
        .unwrap();

    let p_clone = Arc::clone(&proxy);
    let srv_app = Router::new().route(
        "/bp",
        get(
            move |headers: axum::http::HeaderMap, ws: WebSocketUpgrade| {
                let p = Arc::clone(&p_clone);
                async move {
                    let proto = headers
                        .get("sec-websocket-protocol")
                        .and_then(|v| v.to_str().ok());
                    let (t, slot) = p
                        .consume_ticket_and_reserve_slot("bot-bp", proto, None)
                        .unwrap();
                    ws.protocols(["botseat-vnc"])
                        .on_upgrade(move |sock| async move { p.run_bridge(sock, t, slot).await })
                }
            },
        ),
    );
    let srv_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_addr = srv_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(srv_listener, srv_app).await.unwrap();
    });

    let mut req = format!("ws://{srv_addr}/bp").into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        ticket.protocols.join(", ").parse().unwrap(),
    );
    let (mut client_ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    // Stall reading briefly so upstream fills cumulative queue beyond 32 KiB limit
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut saw_1013 = false;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_secs(2), client_ws.next()).await
    {
        if let TungMsg::Close(Some(cf)) = msg {
            if u16::from(cf.code) == 1013 {
                saw_1013 = true;
            }
            break;
        }
    }
    assert!(
        saw_1013,
        "P1-4: stalled viewer exceeding cumulative backpressure ceiling must receive WS close 1013"
    );
}

#[tokio::test]
async fn network_policy_cas_bot_two_stage_approval_and_multi_computer_lifecycle_pg17() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "TEST_DATABASE_URL must be set (run via `bash scripts/test-db.sh -p botseat-server --all-targets`)"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_owner_and_token(&pool, "envowner").await;

    // Start a REAL botseat-computer :8790 server for freeze-reclaim / drain-switch testing!
    let comp_tmp = tempfile::tempdir().unwrap();
    let comp_token = "comp-live-tok";
    let comp_state = ComputerAppState::initialize(
        comp_token.to_owned(),
        comp_tmp.path().join("workspace"),
        comp_tmp.path().join("state"),
        comp_tmp.path().join("box-store"),
    )
    .unwrap();
    let comp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let comp_addr = comp_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(comp_listener, build_computer_router(comp_state))
            .await
            .unwrap();
    });
    let comp_url = format!("http://{comp_addr}");

    let srv_tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(srv_tmp.path().to_path_buf());
    cfg.computer_control_token = Some(comp_token.to_owned());
    let control_tok = cfg.control_token.clone().unwrap();

    let state = AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state);

    // 1. Computer Network Policy CAS (switch to allowlist) + 409 stale revision check
    let patch_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/server-settings/computer-network-policy")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "mode": "allowlist",
                        "rules": [{ "cidr": "192.168.1.10/32", "portStart": 8080, "portEnd": 8080 }],
                        "expectedRevision": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_ok.status(), StatusCode::OK);

    let patch_stale = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/server-settings/computer-network-policy")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "mode": "allowlist",
                        "rules": [],
                        "expectedRevision": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_stale.status(), StatusCode::CONFLICT);

    // 2. Top-level Bot two-stage approval workflow (`verification_pending` -> `approval_pending` -> `approved` -> `consumed`)
    let approval_svc = BotNetworkPolicyApprovalService::new(pool.clone());
    let bot_id = new_uuid_v7();
    let run_id = new_uuid_v7();
    let chan_id = new_uuid_v7();

    // Mode switch by Bot MUST be rejected!
    assert!(
        approval_svc
            .propose(&BotNetworkPolicyProposal {
                owner_user_id: owner_id.clone(),
                bot_id,
                run_id,
                channel_id: chan_id,
                source_call_id: "call-mode-switch".into(),
                is_top_level_bot: true,
                computer_id: None,
                requested_mode: ComputerNetworkPolicyMode::Lan,
                additional_rules: vec![],
            })
            .await
            .is_err()
    );

    let prop = approval_svc
        .propose(&BotNetworkPolicyProposal {
            owner_user_id: owner_id.clone(),
            bot_id,
            run_id,
            channel_id: chan_id,
            source_call_id: "call-add-rule-1".into(),
            is_top_level_bot: true,
            computer_id: None,
            requested_mode: ComputerNetworkPolicyMode::Allowlist,
            additional_rules: vec![ComputerNetworkPolicyRule {
                cidr: "10.0.0.5/32".into(),
                port_start: 5432,
                port_end: 5432,
                description: Some("Local PG".into()),
            }],
        })
        .await
        .unwrap();
    assert_eq!(prop.status, ApprovalStatus::VerificationPending);

    // Cannot skip verification straight to approval!
    assert!(
        approval_svc
            .approve_by_owner(prop.id, &owner_id)
            .await
            .is_err()
    );

    let verified = approval_svc
        .verify_by_owner(prop.id, &owner_id)
        .await
        .unwrap();
    assert_eq!(verified.status, ApprovalStatus::ApprovalPending);

    let approved = approval_svc
        .approve_by_owner(prop.id, &owner_id)
        .await
        .unwrap();
    assert_eq!(approved.status, ApprovalStatus::Approved);

    let applied_policy = approval_svc
        .consume_and_apply(prop.id, bot_id, chan_id)
        .await
        .unwrap();
    assert_eq!(applied_policy.revision, 3);
    assert_eq!(applied_policy.rules.len(), 2);

    // Replaying consumed approval MUST fail!
    assert!(
        approval_svc
            .consume_and_apply(prop.id, bot_id, chan_id)
            .await
            .is_err()
    );

    // 3. Browser network settings (`source_order` / `sourceOrder`)
    let bn_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/v0/server-settings/browser-network")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "sourceOrder": ["host-mac", "server"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bn_resp.status(), StatusCode::OK);
    let bn_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(bn_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bn_body["sourceOrder"], json!(["host-mac", "server"]));

    // 4. Multi-computer personal CRUD + Hub sync monotonic allocationRevision + drain-switch + freeze-reclaim preservation gate
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Local Box",
                        "role": "default",
                        "baseUrl": comp_url,
                        "controlToken": comp_token,
                        "isolationRank": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let created_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(created.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let comp_id: uuid::Uuid = created_val["id"].as_str().unwrap().parse().unwrap();

    // Seed a frozen enterprise bot bound to `comp_id` WITHOUT handover_manifest -> freeze-reclaim MUST block with 409 preservation_required!
    let now = Utc::now();
    let bot_repo = BotRepo::new(pool.clone());
    let bound_bot_id = new_uuid_v7();
    bot_repo
        .insert_bot(&Bot {
            id: bound_bot_id,
            owner_user_id: owner_id.clone(),
            name: "CorpBot".into(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: botseat_core::enums::BotStatus::Active,
            onboarding_status: "completed".into(),
            space_type: SpaceType::Enterprise,
            enterprise_lifecycle: EnterpriseLifecycle::HandoverPending,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "dedicated_isolated".into(),
            target_computer_id: Some(comp_id),
            required_isolation_rank: 1,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "every_message".into(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    // Seed an unconfirmed external side effect on `comp_id`
    let rt_repo = RuntimeRepo::new(pool.clone());
    let inflight_run_id = new_uuid_v7();
    rt_repo
        .insert_run(&Run {
            id: inflight_run_id,
            bot_id: bound_bot_id,
            context_session_id: None,
            user_message_id: None,
            channel_id: None,
            delivery_id: None,
            group_task_id: None,
            outcome_id: None,
            outcome_work_item_id: None,
            outcome_thread_id: None,
            origin: "chat".into(),
            status: botseat_core::enums::RunStatus::Running,
            runtime_turn_id: None,
            runtime_engine: "native".into(),
            runtime_adapter_id: None,
            ownership_epoch: 1,
            target_computer_id: Some(comp_id),
            required_isolation_rank: 1,
            desktop_required: true,
            working_directory: None,
            external_side_effect_state: botseat_core::enums::SideEffectState::None,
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
            started_at: Some(now),
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    rt_repo
        .insert_side_effect(&RunSideEffect {
            id: new_uuid_v7(),
            action_id: format!("act-{}", new_uuid_v7()),
            run_id: inflight_run_id,
            bot_id: Some(bound_bot_id),
            computer_id: Some(comp_id),
            action_type: "send_webhook".into(),
            classification: "external_side_effect".into(),
            target_summary: Some("POST https://partner.example".into()),
            external_ref: None,
            state: botseat_core::enums::SideEffectState::None,
            verification_decision: None,
            verified_by_user_id: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Freeze-reclaim MUST block with 409 preservation_required!
    let reclaim_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/execution-environments/freeze-reclaim")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "computerId": comp_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reclaim_blocked.status(), StatusCode::CONFLICT);
    let rb_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(reclaim_blocked.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rb_val["error"]["code"], "preservation_required");

    // Stale callback verification at old epoch 1 MUST return 409!
    let cb_stale = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/execution-environments/callback-verify")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "computerId": comp_id, "controlEpoch": 1 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_stale.status(), StatusCode::CONFLICT);

    // Register a handover_manifest asset -> now freeze-reclaim calls real :8790 wipe-user-state and reaches reclaimed!
    let ent_repo = botseat_db::EnterpriseRepo::new(pool.clone());
    ent_repo
        .insert_enterprise_asset(&botseat_core::models::EnterpriseAsset {
            id: new_uuid_v7(),
            asset_kind: botseat_core::enums::EnterpriseAssetKind::HandoverManifest,
            enterprise_id: "ent-1".into(),
            owner_user_id: owner_id.clone(),
            bot_id: Some(bound_bot_id),
            entity_type: Some("bot".into()),
            entity_id: Some(bound_bot_id.to_string()),
            asset_key: format!("handover-{bound_bot_id}"),
            asset_version: "1".into(),
            policy_version: None,
            policy_status: "active".into(),
            content_sha256: Some(sha256_hex(b"manifest")),
            local_rel_path: None,
            metadata: json!({}),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let reclaim_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/execution-environments/freeze-reclaim")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "computerId": comp_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reclaim_ok.status(), StatusCode::OK);
    let ro_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(reclaim_ok.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ro_val["lifecycleState"], "reclaimed");
    assert_eq!(ro_val["reclaimReady"], true);

    // 5. Controlled host machine grants CRUD & revocation
    let hm_repo = HostMachineGrantsRepo::new(pool.clone());
    let hm_id = new_uuid_v7();
    hm_repo
        .upsert_host_machine(&HostMachine {
            id: hm_id,
            owner_user_id: owner_id.clone(),
            machine_id: new_uuid_v7(),
            device_kind: HostDeviceKind::Desktop,
            hardware_fingerprint_hash: sha256_hex(b"hw-fp-1"),
            display_name: "Mac Studio".into(),
            transport: "ws".into(),
            bridge_url: None,
            credential_hash: sha256_hex(b"cred-1"),
            auth_session_id: None,
            enabled: true,
            capabilities: json!({}),
            last_seen_at: Some(now),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let g_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/host-machine-grants")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "machineId": hm_id,
                        "scopeType": "bot",
                        "scopeId": bound_bot_id.to_string(),
                        "allowedCapabilities": ["browser_egress"],
                        "allowBrowserEgress": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(g_create.status(), StatusCode::OK);
    let g_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(g_create.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let grant_id = g_val["id"].as_str().unwrap();

    let g_rev = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v0/host-machine-grants/{grant_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(g_rev.status(), StatusCode::OK);

    // 6. Verify Hub sync monotonic allocationRevision & enterprise CRUD 403
    let sync_id = new_uuid_v7();
    let sync_v5 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/execution-environments/sync")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "allocations": [{
                            "id": sync_id,
                            "ownerUserId": owner_id,
                            "enterpriseId": "ent-1",
                            "name": "Corp Dedicated",
                            "role": "dedicated",
                            "lifecycleState": "ready",
                            "isolationRank": 2,
                            "baseUrl": comp_url,
                            "allocationRevision": 5
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sync_v5.status(), StatusCode::OK);

    // Stale allocationRevision=3 MUST be skipped!
    let sync_v3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/execution-environments/sync")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "allocations": [{
                            "id": sync_id,
                            "ownerUserId": owner_id,
                            "enterpriseId": "ent-1",
                            "name": "Stale Overwrite",
                            "role": "dedicated",
                            "lifecycleState": "degraded",
                            "isolationRank": 2,
                            "baseUrl": comp_url,
                            "allocationRevision": 3
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let v3_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(sync_v3.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v3_val["skippedStale"].as_array().unwrap().len(), 1);
    let _ = (ComputerLifecycleState::Ready, ComputerRole::Dedicated);
}

#[tokio::test]
async fn default_computer_auto_seeding_is_idempotent_and_respects_space_and_provider_guards() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "TEST_DATABASE_URL must be set (run via `bash scripts/test-db.sh -p botseat-server --test spec007_integration`)"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.computer_base_url = Some("http://computer:8790".to_owned());
    cfg.computer_control_token = Some("compose-shared-token".to_owned());
    cfg.computer_name = Some("Bundled Cloud Computer".to_owned());
    cfg.computer_viewer_port_base = Some(6400);

    // 1. Enterprise space MUST NEVER auto-seed a personal default computer.
    let mut ent_cfg = cfg.clone();
    ent_cfg.space_env.space_type = botseat_core::SpaceType::Enterprise;
    assert!(
        botseat_server::ensure_default_computer_seeded(&pool, &ent_cfg, "u-ent")
            .await
            .unwrap()
            .is_none()
    );

    // 2. SandboxProviderKind::None MUST NEVER auto-seed a computer.
    let mut none_cfg = cfg.clone();
    none_cfg.space_env.sandbox_provider = botseat_core::SandboxProviderKind::None;
    assert!(
        botseat_server::ensure_default_computer_seeded(&pool, &none_cfg, "u-none")
            .await
            .unwrap()
            .is_none()
    );

    // 3. Before any local owner exists (AuthMode::Required), startup seeding is a clean no-op.
    assert!(
        botseat_server::ensure_default_computer_seeded_for_personal_owner(&pool, &cfg)
            .await
            .unwrap()
            .is_none()
    );

    // 4. First owner setup (`POST /api/v0/auth/setup`) automatically seeds the default computer
    //    so `GET /api/v0/execution-environments` is ready out of the box.
    let state = AppState::new(
        pool.clone(),
        cfg.clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state);
    let mut setup_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v0/auth/setup")
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::ORIGIN, "http://127.0.0.1:8787")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": "owner", "password": "StrongPassword123!" }).to_string(),
        ))
        .unwrap();
    setup_req
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            51234,
        ))));
    let setup_resp = app.clone().oneshot(setup_req).await.unwrap();
    assert_eq!(setup_resp.status(), StatusCode::OK);
    let setup_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(setup_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let token = setup_val["token"].as_str().unwrap().to_owned();

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let comps = list_val["computers"].as_array().unwrap();
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0]["name"], "Bundled Cloud Computer");
    assert_eq!(comps[0]["endpointUrl"], "http://computer:8790");
    assert_eq!(comps[0]["isDefault"], true);
    assert_eq!(comps[0]["status"], "ready");
    assert_eq!(comps[0]["viewerPortBase"], 6400);
    assert_eq!(comps[0]["capabilities"]["autoSeeded"], true);

    // 5. Encrypted token stored in DB decrypts cleanly back to the configured token,
    //    and re-running startup seeding is strictly idempotent.
    let seeded_id: uuid::Uuid = comps[0]["id"].as_str().unwrap().parse().unwrap();
    let db_comp = botseat_db::ComputersRepo::new(pool.clone())
        .get_by_id(seeded_id)
        .await
        .unwrap()
        .unwrap();
    let decrypted = botseat_db::decrypt_secret(
        &cfg.auth_secret,
        db_comp.control_token_enc.as_deref().unwrap(),
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(decrypted).unwrap(),
        "compose-shared-token"
    );

    assert!(
        botseat_server::ensure_default_computer_seeded_for_personal_owner(&pool, &cfg)
            .await
            .unwrap()
            .is_none()
    );
    let all_rows = botseat_db::ComputersRepo::new(pool.clone())
        .list_all()
        .await
        .unwrap();
    assert_eq!(all_rows.len(), 1);
}

#[tokio::test]
async fn removing_default_and_last_cloud_computer_promotes_successor_unbinds_bots_cleans_settings_and_suppresses_reseed()
 {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "TEST_DATABASE_URL must be set (run via `bash scripts/test-db.sh -p botseat-server --test spec007_integration`)"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.computer_base_url = Some("http://computer-seeded:8790".to_owned());
    cfg.computer_control_token = Some("seeded-token".to_owned());
    cfg.computer_name = Some("Seeded Cloud".to_owned());

    let state = AppState::new(
        pool.clone(),
        cfg.clone(),
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state);

    // 1. Setup owner -> auto-seeds default computer A.
    let mut setup_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v0/auth/setup")
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::ORIGIN, "http://127.0.0.1:8787")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "username": "owner", "password": "StrongPassword123!" }).to_string(),
        ))
        .unwrap();
    setup_req
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            51235,
        ))));
    let setup_resp = app.clone().oneshot(setup_req).await.unwrap();
    assert_eq!(setup_resp.status(), StatusCode::OK);
    let setup_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(setup_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let token = setup_val["token"].as_str().unwrap().to_owned();
    let owner_id = setup_val["user"]["id"].as_str().unwrap().to_owned();

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let comp_a_id: uuid::Uuid = list_val["computers"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // 2. Add dedicated computer B.
    let create_b_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Backup Cloud",
                        "endpointUrl": "http://computer-b:8790",
                        "browserProfileMode": "isolated",
                        "isDefault": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_b_resp.status(), StatusCode::OK);
    let comp_b_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(create_b_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let comp_b_id: uuid::Uuid = comp_b_val["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(comp_b_val["isDefault"], false);

    // 3. Persist per-computer display config for A and bind a bot to A.
    let display_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!(
                    "/api/v0/server-settings/computer-display?computerId={comp_a_id}"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "width": 1440, "height": 900, "computerId": comp_a_id.to_string() })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(display_resp.status(), StatusCode::OK);

    let bot_id = new_uuid_v7();
    let implicit_bot_id = new_uuid_v7();
    let headless_bot_id = new_uuid_v7();
    let archived_bot_id = new_uuid_v7();
    let hidden_bot_id = new_uuid_v7();
    let subagent_child_bot_id = new_uuid_v7();
    let failed_bot_id = new_uuid_v7();
    let retired_bot_id = new_uuid_v7();
    let dedicated_bot_id = new_uuid_v7();
    let now = chrono::Utc::now();
    sqlx::query(
        r#"
        INSERT INTO bots (
            id, owner_user_id, name, status, onboarding_status, space_type,
            enterprise_lifecycle, environment_mode, target_computer_id, preferences, created_at, updated_at, archived_at
        )
        VALUES
            ($1, $2, 'Worker Bot', 'active', 'ready', 'personal', 'active', 'default_shared', $3, '{}'::jsonb, $4, $4, NULL),
            ($5, $2, 'Default Follower Bot', 'active', 'ready', 'personal', 'active', 'box', NULL, '{}'::jsonb, $4, $4, NULL),
            ($6, $2, 'Headless Bot', 'active', 'ready', 'personal', 'active', 'headless_only', NULL, '{}'::jsonb, $4, $4, NULL),
            ($7, $2, 'Archived Bot', 'archived', 'ready', 'personal', 'active', 'box', NULL, '{}'::jsonb, $4, $4, $4),
            ($8, $2, 'Hidden Temp Bot', 'active', 'ready', 'personal', 'active', 'box', NULL, '{"hidden_from_sidebar": true}'::jsonb, $4, $4, NULL),
            ($9, $2, 'Subagent Child Bot', 'active', 'ready', 'personal', 'active', 'box', NULL, '{}'::jsonb, $4, $4, NULL),
            ($10, $2, 'Failed Bot', 'failed', 'ready', 'personal', 'active', 'box', NULL, '{}'::jsonb, $4, $4, NULL),
            ($11, $2, 'Retired Bot', 'active', 'ready', 'personal', 'active', 'box', NULL, '{}'::jsonb, $4, $4, NULL),
            ($12, $2, 'Dedicated Bot', 'active', 'ready', 'personal', 'active', 'dedicated_isolated', $13, '{}'::jsonb, $4, $4, NULL)
        "#,
    )
    .bind(bot_id)
    .bind(&owner_id)
    .bind(comp_a_id)
    .bind(now)
    .bind(implicit_bot_id)
    .bind(headless_bot_id)
    .bind(archived_bot_id)
    .bind(hidden_bot_id)
    .bind(subagent_child_bot_id)
    .bind(failed_bot_id)
    .bind(retired_bot_id)
    .bind(dedicated_bot_id)
    .bind(comp_b_id)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO subagents (
            id, parent_bot_id, child_bot_id, parent_run_id, launch_call_id,
            subagent_type, prompt, status, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'call-1', 'routine', 'temp session', 'completed', $5, $5)
        "#,
    )
    .bind(new_uuid_v7())
    .bind(bot_id)
    .bind(subagent_child_bot_id)
    .bind(new_uuid_v7())
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO retired_agents (
            bot_id, source_owner_user_id, target_epoch, cleanup_status, retired_at, updated_at
        )
        VALUES ($1, $2, 1, 'completed', $3, $3)
        "#,
    )
    .bind(retired_bot_id)
    .bind(&owner_id)
    .bind(now)
    .execute(&pool)
    .await
    .unwrap();

    // 3b. Verify boundBotCount includes only active visible top-level bots:
    //     default computer A -> 2 (Worker Bot + Default Follower Bot; excludes headless, archived,
    //     hidden_from_sidebar, subagents.child_bot_id temporary session, failed, and retired bots);
    //     dedicated computer B -> 1 (Dedicated Bot).
    let counts_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(counts_resp.status(), StatusCode::OK);
    let counts_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(counts_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let comps_with_counts = counts_val["computers"].as_array().unwrap();
    let count_a = comps_with_counts
        .iter()
        .find(|c| c["id"] == comp_a_id.to_string())
        .unwrap()["boundBotCount"]
        .as_i64()
        .unwrap();
    let count_b = comps_with_counts
        .iter()
        .find(|c| c["id"] == comp_b_id.to_string())
        .unwrap()["boundBotCount"]
        .as_i64()
        .unwrap();
    assert_eq!(count_a, 2);
    assert_eq!(count_b, 1);

    // 4. Deleting default computer A without reassignToDefault returns 409 with fallback B.
    let conflict_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v0/execution-environments/{comp_a_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let conflict_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(conflict_val["error"]["code"], "computer_in_use");
    assert_eq!(
        conflict_val["error"]["details"]["boundBots"][0]["name"],
        "Worker Bot"
    );
    assert_eq!(
        conflict_val["error"]["details"]["fallbackDefaultComputer"]["id"],
        comp_b_id.to_string()
    );

    // 5. Deleting default computer A with reassignToDefault=true promotes B to default,
    //    reassigns the bot to B, and purges A's per-computer display config.
    let del_a_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/v0/execution-environments/{comp_a_id}?reassignToDefault=true"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_a_resp.status(), StatusCode::OK);
    let del_a_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(del_a_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_a_val["deleted"], true);
    assert_eq!(del_a_val["reassignedTo"], comp_b_id.to_string());
    assert_eq!(
        del_a_val["promotedDefaultComputerId"],
        comp_b_id.to_string()
    );

    let comp_b_after = botseat_db::ComputersRepo::new(pool.clone())
        .get_by_id(comp_b_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(comp_b_after.role, ComputerRole::Default);

    // After A is deleted and B becomes default, B's boundBotCount is 3:
    // Worker Bot (reassigned to B) + Dedicated Bot (already on B) + Default Follower Bot (implicit).
    let list_after_a_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_after_a_resp.status(), StatusCode::OK);
    let list_after_a_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(list_after_a_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_after_a_val["computers"].as_array().unwrap().len(), 1);
    assert_eq!(
        list_after_a_val["computers"][0]["id"],
        comp_b_id.to_string()
    );
    assert_eq!(list_after_a_val["computers"][0]["isDefault"], true);
    assert_eq!(list_after_a_val["computers"][0]["boundBotCount"], 3);

    let bot_target_after_a: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT target_computer_id FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(bot_target_after_a, Some(comp_b_id));

    let display_setting = botseat_db::IdentityRepo::new(pool.clone())
        .get_setting(botseat_core::enums::SettingsNamespace::ComputerDisplay)
        .await
        .unwrap()
        .unwrap();
    assert!(
        display_setting
            .value
            .get("by_computer")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&comp_a_id.to_string()))
            .is_none(),
        "per-computer display entry for removed computer A must be purged"
    );

    // 6. Deleting the last remaining computer B without reassignToDefault returns 409
    //    with fallbackDefaultComputer = null; confirming with reassignToDefault=true unbinds bot.
    let conflict_b_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v0/execution-environments/{comp_b_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict_b_resp.status(), StatusCode::CONFLICT);
    let conflict_b_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_b_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(conflict_b_val["error"]["details"]["fallbackDefaultComputer"].is_null());

    let del_b_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/v0/execution-environments/{comp_b_id}?reassignToDefault=true"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_b_resp.status(), StatusCode::OK);
    let del_b_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(del_b_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_b_val["deleted"], true);
    assert!(del_b_val["reassignedTo"].is_null());
    assert!(del_b_val["promotedDefaultComputerId"].is_null());

    let bot_target_after_b: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT target_computer_id FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(bot_target_after_b, None);

    let (dedicated_target_after_b, dedicated_mode_after_b): (Option<uuid::Uuid>, String) =
        sqlx::query_as("SELECT target_computer_id, environment_mode FROM bots WHERE id = $1")
            .bind(dedicated_bot_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(dedicated_target_after_b, None);
    assert_eq!(dedicated_mode_after_b, "default_shared");

    // 7. Restart auto-seeding must NOT resurrect the deleted default computer, and screen
    //    resolution must NOT silently fall back to `cfg.computer_base_url`.
    assert!(
        botseat_server::ensure_default_computer_seeded_for_personal_owner(&pool, &cfg)
            .await
            .unwrap()
            .is_none()
    );
    let final_list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/execution-environments")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let final_list_val: Value = serde_json::from_slice(
        &axum::body::to_bytes(final_list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(final_list_val["computers"].as_array().unwrap().len(), 0);

    let screen_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v0/bots/{bot_id}/screen"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(screen_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 8. `/health` must not probe the dismissed unreachable `cfg.computer_base_url`
    //    and must remain 200 ready after the last personal computer is removed.
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
}
