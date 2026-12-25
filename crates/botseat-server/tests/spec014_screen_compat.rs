//! Ephemeral PG17 integration tests for the Spec 014 mobile screen compatibility endpoints
//! (requirement 10.1): `GET /screen`, `/screen/frame`, `/screen/stream`, `POST /screen/actions`,
//! `/screen/pause`, plus the takeover / clipboard compatibility of the original mobile apps.
//!
//! Run with `bash scripts/test-db.sh -p botseat-server --test spec014_screen_compat`.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::PasswordAlgo;
use botseat_core::models::User;
use botseat_core::new_uuid_v7;
use botseat_db::{IdentityRepo, run_migrations};
use botseat_server::auth::session::issue_local_session;
use botseat_server::middleware::auth::ApiV0NormalizeService;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const BOUNDARY: &str = "botseat-frame";
const INTERNAL_FIELDS: [&str; 6] = [
    "viewerPassword",
    "rfbPort",
    "viewerPort",
    "browserDebugPort",
    "browserProfileDir",
    "slot",
];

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

fn request(method: &str, path: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn json_of(resp: axum::response::Response) -> Value {
    common::response_json(resp).await
}

/// A fake computer that mimics the real `ScreenSession` payload (including the internal fields
/// that must never leak) and answers `/stream` with exactly one MJPEG part per call.
struct MockComputer {
    url: String,
    stream_calls: Arc<AtomicUsize>,
}

fn mock_session(bot_id: &str, paused: bool) -> Value {
    json!({
        "botId": bot_id,
        "slot": 1,
        "display": ":101",
        "rfbPort": 5901,
        "viewerPort": 6201,
        "browserDebugPort": 9301,
        "viewerPassword": "secret48",
        "width": 1440,
        "height": 900,
        "browserProfileMode": "shared",
        "browserProfileDir": "/srv/profiles/slot-1",
        "agentPaused": paused,
        "liveX11": true,
        "rfbWsBridgeActive": true,
        "controlSession": { "id": null, "generation": 3, "active": false, "controlPending": false }
    })
}

async fn spawn_mock_computer() -> MockComputer {
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&stream_calls);
    let app = Router::new()
        .route(
            "/v1/screens/{bot_id}",
            get(|Path(bot_id): Path<String>| async move {
                axum::Json(mock_session(&bot_id, false))
            }),
        )
        .route(
            "/v1/screens/{bot_id}/frame",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    vec![0x89u8, b'P', b'N', b'G', 1, 2, 3],
                )
                    .into_response()
            }),
        )
        .route(
            "/v1/screens/{bot_id}/stream",
            get(move || {
                let calls = Arc::clone(&calls);
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    let jpeg = format!("jpeg-frame-{n}");
                    let part = format!(
                        "--{BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n{jpeg}\r\n",
                        jpeg.len()
                    );
                    (
                        [(
                            header::CONTENT_TYPE,
                            format!("multipart/x-mixed-replace; boundary={BOUNDARY}"),
                        )],
                        part,
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/v1/screens/{bot_id}/pause",
            post(
                |Path(bot_id): Path<String>, axum::Json(body): axum::Json<Value>| async move {
                    axum::Json(mock_session(&bot_id, body["paused"].as_bool().unwrap()))
                },
            ),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    MockComputer {
        url: format!("http://{addr}"),
        stream_calls,
    }
}

type App = ApiV0NormalizeService<Router>;

async fn app_with_computer(pool: &sqlx::PgPool, computer_url: &str, token: Option<&str>) -> App {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.keep());
    cfg.computer_base_url = Some(computer_url.to_owned());
    cfg.computer_control_token = token.map(str::to_owned);
    build_app(AppState::new(
        pool.clone(),
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    ))
}

async fn create_bot(app: &App, token: &str, name: &str) -> String {
    let resp = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v0/bots",
            token,
            Some(json!({ "name": name, "environmentMode": "box" })),
        ))
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "bot create failed: {}",
        resp.status()
    );
    json_of(resp).await["bot"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn screen_status_frame_stream_and_pause_compat_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_, owner) = seed_owner_and_token(&pool, "screen-owner").await;
    let (_, stranger) = seed_owner_and_token(&pool, "screen-stranger").await;
    let computer = spawn_mock_computer().await;
    let app = app_with_computer(&pool, &computer.url, None).await;
    let bot = create_bot(&app, &owner, "Viewer").await;

    // Status: mapped to the original ScreenStatusView subset, never leaking internals.
    let resp = app
        .clone()
        .oneshot(request(
            "GET",
            &format!("/api/v0/bots/{bot}/screen"),
            &owner,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let view = json_of(resp).await;
    for field in INTERNAL_FIELDS {
        assert!(view.get(field).is_none(), "{field} must not leak: {view}");
    }
    assert_eq!(view["botId"], bot.as_str());
    assert_eq!(view["state"], "ready");
    assert_eq!(view["display"], 101);
    assert_eq!(view["width"], 1440);
    assert_eq!(view["humanTakeover"], false);
    assert_eq!(view["controlSession"], Value::Null);
    assert_eq!(view["controlGeneration"], 3);
    assert_eq!(view["agentInputPaused"], false);
    assert_eq!(view["apps"], json!(["chromium", "thunar", "terminal"]));

    // Another user's bot is rejected before any upstream call.
    let resp = app
        .clone()
        .oneshot(request(
            "GET",
            &format!("/api/v0/bots/{bot}/screen"),
            &stranger,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Provisioning bots get the placeholder view.
    sqlx::query("UPDATE bots SET status = 'provisioning' WHERE id = $1::uuid")
        .bind(&bot)
        .execute(&pool)
        .await
        .unwrap();
    let pending = json_of(
        app.clone()
            .oneshot(request(
                "GET",
                &format!("/api/v0/bots/{bot}/screen"),
                &owner,
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(pending["state"], "starting");
    assert_eq!(pending["display"], -1);
    sqlx::query("UPDATE bots SET status = 'active' WHERE id = $1::uuid")
        .bind(&bot)
        .execute(&pool)
        .await
        .unwrap();

    // Frame: bytes and content type forwarded, never cached.
    let resp = app
        .clone()
        .oneshot(request(
            "GET",
            &format!("/api/v0/bots/{bot}/screen/frame"),
            &owner,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store, max-age=0");
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(&bytes[..4], &[0x89, b'P', b'N', b'G']);

    // Stream: one connection keeps receiving parts; dropping it stops upstream polling.
    let resp = app
        .clone()
        .oneshot(request(
            "GET",
            &format!("/api/v0/bots/{bot}/screen/stream"),
            &owner,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        format!("multipart/x-mixed-replace; boundary={BOUNDARY}").as_str()
    );
    assert_eq!(resp.headers()["x-accel-buffering"], "no");
    let mut body = resp.into_body().into_data_stream();
    let mut received = String::new();
    while received.matches(&format!("--{BOUNDARY}")).count() < 3 {
        let chunk = tokio::time::timeout(Duration::from_secs(5), body.next())
            .await
            .expect("stream stalled")
            .expect("stream ended early")
            .unwrap();
        received.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(received.contains("jpeg-frame-0"));
    assert!(received.contains("jpeg-frame-1"));
    assert!(received.contains("jpeg-frame-2"));
    drop(body);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let after_drop = computer.stream_calls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        computer.stream_calls.load(Ordering::SeqCst),
        after_drop,
        "upstream polling must stop once the client disconnects"
    );

    // Pause: returns the status view with the new flag.
    let resp = app
        .clone()
        .oneshot(request(
            "POST",
            &format!("/api/v0/bots/{bot}/screen/pause"),
            &owner,
            Some(json!({ "paused": true })),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let paused = json_of(resp).await;
    assert_eq!(paused["agentInputPaused"], true);
    assert!(paused.get("viewerPassword").is_none());
}

#[tokio::test]
async fn screen_actions_takeover_and_clipboard_against_real_computer_pg17() {
    // Keep the in-process computer on simulated desktops even where Xvfb is installed.
    // SAFETY: set before any computer state is created; this test binary has no other readers.
    unsafe { std::env::set_var("BOTSEAT_DESKTOP_PROCESS_MODE", "disabled") };
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_, owner) = seed_owner_and_token(&pool, "lease-owner").await;

    let comp_tmp = tempfile::tempdir().unwrap();
    let comp_token = "comp-screen-tok";
    let comp_state = ComputerAppState::initialize(
        comp_token.to_owned(),
        comp_tmp.path().join("workspace"),
        comp_tmp.path().join("state"),
        comp_tmp.path().join("box-store"),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, build_computer_router(comp_state))
            .await
            .unwrap();
    });
    let app = app_with_computer(&pool, &format!("http://{addr}"), Some(comp_token)).await;
    let bot = create_bot(&app, &owner, "Operator").await;
    let post_json = |path: String, body: Value| {
        let app = app.clone();
        let owner = owner.clone();
        async move {
            let resp = app
                .oneshot(request("POST", &path, &owner, Some(body)))
                .await
                .unwrap();
            let status = resp.status();
            (status, json_of(resp).await)
        }
    };
    let actions = format!("/api/v0/bots/{bot}/screen/actions");
    let takeover = format!("/api/v0/bots/{bot}/screen/takeover");

    // No lease at all: a human action is refused instead of being sent as agent input.
    let (status, body) = post_json(actions.clone(), json!({ "action": "wait", "waitMs": 1 })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "screen_control_required");

    // Modern takeover: response carries both the desktop lease view and the mobile status view.
    let (status, taken) = post_json(
        takeover.clone(),
        json!({ "active": true, "controlId": "ctl-mobile-a", "force": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{taken}");
    assert_eq!(taken["humanTakeover"], true);
    assert_eq!(taken["ignored"], false);
    assert_eq!(taken["controlSession"]["id"], "ctl-mobile-a");
    assert!(taken.get("viewerPassword").is_none());
    let generation = taken["controlSession"]["generation"].as_u64().unwrap();

    let (status, body) = post_json(
        actions.clone(),
        json!({ "action": "wait", "waitMs": 1, "controlId": "ctl-mobile-a", "generation": generation }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = post_json(
        actions.clone(),
        json!({ "action": "wait", "waitMs": 1, "controlId": "ctl-mobile-a", "generation": generation + 7 }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "stale_control_generation");

    let (status, body) = post_json(
        actions.clone(),
        json!({ "action": "wait", "waitMs": 1, "controlId": "ctl-someone-else", "generation": generation }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let (status, body) = post_json(
        actions.clone(),
        json!({ "action": "wait", "controlId": "ctl-mobile-a" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = post_json(actions.clone(), json!({ "action": "wait", "waitMs": 1 })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "screen_control_required");

    // Release, then the original mobile flow: takeover without controlId, actions without lease.
    let (status, released) = post_json(
        takeover.clone(),
        json!({ "active": false, "controlId": "ctl-mobile-a", "generation": generation }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{released}");
    assert_eq!(released["humanTakeover"], false);

    let (status, legacy) = post_json(takeover.clone(), json!({ "active": true })).await;
    assert_eq!(status, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["humanTakeover"], true);
    let (status, body) = post_json(
        actions.clone(),
        json!({ "action": "open_app", "app": "terminal" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Original Android clipboard payload uses `action`; it must reach the computer as `operation`
    // (a missing-field rejection from the computer would surface as 422).
    let resp = app
        .clone()
        .oneshot(request(
            "POST",
            &format!("/api/v0/bots/{bot}/screen/clipboard"),
            &owner,
            Some(json!({ "action": "paste", "text": "hello" })),
        ))
        .await
        .unwrap();
    assert_ne!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Pause on the real computer persists on the session and is reported back.
    let (status, paused) = post_json(
        format!("/api/v0/bots/{bot}/screen/pause"),
        json!({ "paused": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["agentInputPaused"], true);
    let status_view = json_of(
        app.clone()
            .oneshot(request(
                "GET",
                &format!("/api/v0/bots/{bot}/screen"),
                &owner,
                None,
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status_view["agentInputPaused"], true);
    assert_eq!(status_view["humanTakeover"], true);
    for field in INTERNAL_FIELDS {
        assert!(status_view.get(field).is_none(), "{field} must not leak");
    }
}

/// Real-link acceptance against a live computer with X11 (the remote debug computer).
/// Opt-in: `BOTSEAT_REAL_COMPUTER_URL=… BOTSEAT_REAL_COMPUTER_TOKEN=… bash scripts/test-db.sh
/// -p botseat-server --test spec014_screen_compat -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "needs a live computer: set BOTSEAT_REAL_COMPUTER_URL and BOTSEAT_REAL_COMPUTER_TOKEN"]
async fn screen_endpoints_against_live_computer() {
    let base = std::env::var("BOTSEAT_REAL_COMPUTER_URL").expect("BOTSEAT_REAL_COMPUTER_URL");
    let token = std::env::var("BOTSEAT_REAL_COMPUTER_TOKEN").expect("BOTSEAT_REAL_COMPUTER_TOKEN");
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_, owner) = seed_owner_and_token(&pool, "live-owner").await;
    let app = app_with_computer(&pool, &base, Some(&token)).await;
    let bot = create_bot(&app, &owner, "Live").await;
    println!("[live] bot {bot} on {base}");
    let get = |path: String| {
        let app = app.clone();
        let owner = owner.clone();
        async move {
            app.oneshot(request("GET", &path, &owner, None))
                .await
                .unwrap()
        }
    };
    let post_json = |path: String, body: Value| {
        let app = app.clone();
        let owner = owner.clone();
        async move {
            let resp = app
                .oneshot(request("POST", &path, &owner, Some(body)))
                .await
                .unwrap();
            let status = resp.status();
            (status, json_of(resp).await)
        }
    };
    let screen = format!("/api/v0/bots/{bot}/screen");

    // 1. Status until the real X11 desktop is live.
    let mut view = Value::Null;
    for _ in 0..30 {
        let resp = get(screen.clone()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        view = json_of(resp).await;
        if view["state"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    println!("[live] status {view}");
    assert_eq!(
        view["state"], "ready",
        "live X11 desktop never became ready"
    );
    for field in INTERNAL_FIELDS {
        assert!(view.get(field).is_none(), "{field} leaked");
    }

    // 2. Real PNG frame.
    let resp = get(format!("{screen}/frame")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let png = axum::body::to_bytes(resp.into_body(), 64 << 20)
        .await
        .unwrap();
    assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
    println!("[live] frame {} bytes", png.len());

    // 3. Legacy takeover (original mobile flow) and a screen-changing action.
    let (status, legacy) = post_json(format!("{screen}/takeover"), json!({ "active": true })).await;
    assert_eq!(status, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["humanTakeover"], true);

    // 4. Continuous stream: several parts on one connection, and the picture changes.
    let resp = get(format!("{screen}/stream")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();
    let mut raw = Vec::new();
    let mut opened = false;
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(40) {
        let chunk = tokio::time::timeout(Duration::from_secs(20), body.next())
            .await
            .expect("stream stalled")
            .expect("stream ended early")
            .unwrap();
        raw.extend_from_slice(&chunk);
        let parts = String::from_utf8_lossy(&raw)
            .matches(&format!("--{BOUNDARY}"))
            .count();
        if parts >= 1 && !opened {
            let (status, body) = post_json(
                format!("{screen}/actions"),
                json!({ "action": "open_app", "app": "terminal" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            opened = true;
        }
        if parts >= 6 {
            break;
        }
    }
    drop(body);
    let text = String::from_utf8_lossy(&raw).into_owned();
    let marker = format!("--{BOUNDARY}");
    let payloads: Vec<&str> = text.split(&marker).filter(|p| !p.is_empty()).collect();
    let distinct: std::collections::HashSet<&str> = payloads.iter().copied().collect();
    println!(
        "[live] stream {} bytes, {} parts, {} distinct",
        raw.len(),
        payloads.len(),
        distinct.len()
    );
    assert!(
        payloads.len() >= 2,
        "expected several parts on one connection"
    );
    assert!(
        distinct.len() >= 2,
        "expected the picture to change between parts"
    );

    let (status, released) =
        post_json(format!("{screen}/takeover"), json!({ "active": false })).await;
    assert_eq!(status, StatusCode::OK, "{released}");

    // 5. Modern lease: valid, stale generation, wrong controller, no lease.
    let (status, taken) = post_json(
        format!("{screen}/takeover"),
        json!({ "active": true, "controlId": "ctl-live-a", "force": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{taken}");
    let generation = taken["controlSession"]["generation"].as_u64().unwrap();
    let cases = [
        (
            json!({ "action": "move", "x": 200, "y": 200, "controlId": "ctl-live-a", "generation": generation }),
            StatusCode::OK,
            None,
        ),
        (
            json!({ "action": "move", "x": 210, "y": 210, "controlId": "ctl-live-a", "generation": generation + 5 }),
            StatusCode::CONFLICT,
            Some("stale_control_generation"),
        ),
        (
            json!({ "action": "move", "x": 220, "y": 220, "controlId": "ctl-live-b", "generation": generation }),
            StatusCode::CONFLICT,
            Some("stale_control_generation"),
        ),
        (
            json!({ "action": "move", "x": 230, "y": 230 }),
            StatusCode::CONFLICT,
            Some("screen_control_required"),
        ),
    ];
    for (body, expected, code) in cases {
        let (status, resp) = post_json(format!("{screen}/actions"), body.clone()).await;
        println!("[live] action {body} -> {status} {resp}");
        assert_eq!(status, expected, "{resp}");
        if let Some(code) = code {
            assert_eq!(resp["error"]["code"], code);
        } else {
            assert_eq!(resp["executedOnX11"], true, "{resp}");
        }
    }

    // 6. Pause / resume persist on the live session.
    for paused in [true, false] {
        let (status, resp) =
            post_json(format!("{screen}/pause"), json!({ "paused": paused })).await;
        assert_eq!(status, StatusCode::OK, "{resp}");
        assert_eq!(resp["agentInputPaused"], paused);
        let current = json_of(get(screen.clone()).await).await;
        assert_eq!(current["agentInputPaused"], paused);
    }
    println!("[live] pause/resume ok");

    // Cleanup: release the lease and free the desktop slot on the shared debug computer.
    let _ = post_json(
        format!("{screen}/takeover"),
        json!({ "active": false, "controlId": "ctl-live-a", "generation": generation }),
    )
    .await;
    let _ = reqwest::Client::new()
        .delete(format!("{}/v1/screens/{bot}", base.trim_end_matches('/')))
        .bearer_auth(&token)
        .send()
        .await;
}
