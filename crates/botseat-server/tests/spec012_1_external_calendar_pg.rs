//! Spec 012.1 Req 6: Goals calendar Google Calendar read-only overlay against a fake Google API.
//!
//! Covers calendar listing, event mapping (timed / all-day / busy-only), `invalid_range`,
//! `invalid_request`, not-ready / foreign / expired connections degrading to `unavailable`,
//! and the `google-calendar` connection test probe.

mod common;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use botseat_core::enums::{PasswordAlgo, PluginConnectionStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, User};
use botseat_db::{IdentityRepo, Spec010PluginRepo};
use chrono::Utc;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::net::TcpListener;
use uuid::Uuid;

const TOKEN: &str = "cal-access-token";

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {TOKEN}"))
}

async fn start_fake_google() -> String {
    let app = Router::new()
        .route(
            "/calendar/v3/users/me/calendarList",
            get(|headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                axum::Json(json!({
                    "items": [
                        {"id": "me@example.com", "summary": "Me", "primary": true},
                        {"id": "team@group.calendar.google.com", "summary": "Team"},
                        {"summary": "no id"}
                    ]
                }))
                .into_response()
            }),
        )
        .route(
            "/calendar/v3/calendars/{cal}/events",
            get(
                |Path(cal): Path<String>,
                 Query(q): Query<HashMap<String, String>>,
                 headers: HeaderMap| async move {
                    if !authorized(&headers) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    if cal != "me@example.com"
                        || !q.contains_key("timeMin")
                        || !q.contains_key("timeMax")
                        || q.get("singleEvents").map(String::as_str) != Some("true")
                    {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    if q.get("pageToken").map(String::as_str) == Some("p2") {
                        return axum::Json(json!({
                            "items": [{
                                "id": "ev-allday",
                                "summary": "Holiday",
                                "start": {"date": "2026-12-25"},
                                "end": {"date": "2026-12-26"}
                            }]
                        }))
                        .into_response();
                    }
                    axum::Json(json!({
                        "nextPageToken": "p2",
                        "items": [
                            {
                                "id": "ev-timed",
                                "summary": "Dentist",
                                "updated": "2026-12-20T08:00:00Z",
                                "start": {"dateTime": "2026-12-24T09:00:00+08:00"},
                                "end": {"dateTime": "2026-12-24T10:00:00+08:00"}
                            },
                            {
                                "id": "ev-cancelled",
                                "status": "cancelled",
                                "start": {"dateTime": "2026-12-24T11:00:00+08:00"},
                                "end": {"dateTime": "2026-12-24T12:00:00+08:00"}
                            }
                        ]
                    }))
                    .into_response()
                },
            ),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn get_req(uri: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

async fn login(app: &TestApp, user_id: &str, username: &str) -> String {
    let now = Utc::now();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: user_id.to_owned(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: Some(format!("{username}@example.com")),
            account_source: "local".to_owned(),
            password_hash: Some(botseat_db::hash_password_argon2id("StrongPassword123!").unwrap()),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(
                        &json!({"username": username, "password": "StrongPassword123!"}),
                    )
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK, "login failed");
    resp.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn insert_calendar_connection(
    app: &TestApp,
    owner: &str,
    api_base: &str,
    status: PluginConnectionStatus,
    token: &str,
) -> Uuid {
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let id = new_uuid_v7();
    let now = Utc::now();
    repo.insert_connection(&PluginConnection {
        id,
        plugin_key: "google-calendar".into(),
        account_label: "Google".into(),
        status,
        config: json!({
            "ownerUserId": owner,
            "allowPrivateEndpoint": true,
            "values": { "GOOGLE_CALENDAR_API_BASE": api_base }
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let expires = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    repo.set_connection_secrets(
        id,
        &app.state.config.auth_secret,
        &json!({"oauth": {"accessToken": token, "expiresAt": expires}}),
    )
    .await
    .unwrap();
    id
}

fn events_uri(conn: Uuid, from: &str, to: &str, busy_only: bool) -> String {
    format!(
        "/api/schedule/external?connectionId={conn}&calendarId=me%40example.com&from={}&to={}&busyOnly={busy_only}",
        urlencoding(from),
        urlencoding(to)
    )
}

fn urlencoding(s: &str) -> String {
    s.replace('+', "%2B").replace(':', "%3A")
}

#[tokio::test]
async fn spec012_1_google_calendar_overlay_lists_calendars_and_maps_events() {
    let app = TestApp::new_personal().await;
    let base = start_fake_google().await;
    let cookie = login(&app, "owner-spec0121-cal", "cal_owner").await;
    let conn = insert_calendar_connection(
        &app,
        "owner-spec0121-cal",
        &base,
        PluginConnectionStatus::Ready,
        TOKEN,
    )
    .await;

    // Calendar list
    let resp = app
        .send(get_req(
            &format!("/api/schedule/external/calendars?connectionId={conn}"),
            &cookie,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert!(body.get("unavailable").is_none(), "{body}");
    let cals = body["calendars"].as_array().unwrap();
    assert_eq!(cals.len(), 2);
    assert_eq!(
        cals[0],
        json!({"id": "me@example.com", "name": "Me", "primary": true})
    );
    assert_eq!(cals[1]["primary"], false);

    // Events with titles, pagination followed, cancelled dropped
    let from = "2026-12-20T00:00:00+08:00";
    let to = "2027-01-03T00:00:00+08:00";
    let body = response_json(
        app.send(get_req(&events_uri(conn, from, to, false), &cookie))
            .await,
    )
    .await;
    assert_eq!(body["readOnly"], true);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{body}");
    let timed = &items[0];
    assert_eq!(
        timed["id"],
        format!("external_event:{conn}:me@example.com:ev-timed").as_str()
    );
    assert_eq!(timed["kind"], "external_event");
    assert_eq!(timed["title"], "Dentist");
    assert_eq!(timed["start"], "2026-12-24T09:00:00+08:00");
    assert_eq!(timed["allDay"], false);
    assert_eq!(timed["editable"], false);
    assert_eq!(timed["owner"], "external");
    assert_eq!(timed["updatedAt"], "2026-12-20T08:00:00Z");
    let all_day = &items[1];
    assert_eq!(all_day["allDay"], true);
    assert!(all_day["start"].is_null());
    assert_eq!(all_day["end"], "2026-12-26");
    assert_eq!(all_day["startDate"], "2026-12-25");
    assert!(timed.get("startDate").is_none());

    // Busy-only hides titles
    let body = response_json(
        app.send(get_req(&events_uri(conn, from, to, true), &cookie))
            .await,
    )
    .await;
    assert!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["title"] == "Busy")
    );

    // Invalid range: reversed, > 93 days, no offset
    for (f, t) in [
        (to, from),
        ("2026-01-01T00:00:00Z", "2026-06-01T00:00:00Z"),
        ("2026-12-20", "2026-12-21T00:00:00Z"),
    ] {
        let resp = app
            .send(get_req(&events_uri(conn, f, t, false), &cookie))
            .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body: Value = response_json(resp).await;
        assert_eq!(body["error"]["code"], "invalid_range", "{body}");
    }

    // Missing / malformed connection id
    let resp = app
        .send(get_req(
            "/api/schedule/external/calendars?connectionId=nope",
            &cookie,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = app
        .send(get_req(
            &format!("/api/schedule/external?connectionId={conn}&from={from}&to={to}"),
            &cookie,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Connection test probe succeeds against the fake API
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/plugin-connections/{conn}/test"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["ok"], true);
}

#[tokio::test]
async fn spec012_1_google_calendar_overlay_degrades_to_unavailable() {
    let app = TestApp::new_personal().await;
    let base = start_fake_google().await;
    let cookie = login(&app, "owner-spec0121-cal2", "cal_owner2").await;
    let from = "2026-12-20T00:00:00Z";
    let to = "2026-12-27T00:00:00Z";

    // Not ready
    let needs_auth = insert_calendar_connection(
        &app,
        "owner-spec0121-cal2",
        &base,
        PluginConnectionStatus::NeedsAuth,
        TOKEN,
    )
    .await;
    let body = response_json(
        app.send(get_req(
            &format!("/api/schedule/external/calendars?connectionId={needs_auth}"),
            &cookie,
        ))
        .await,
    )
    .await;
    assert_eq!(body["calendars"], json!([]));
    assert_eq!(body["unavailable"]["code"], "external_calendar_unavailable");

    // Someone else's connection is never readable
    let foreign = insert_calendar_connection(
        &app,
        "someone-else",
        &base,
        PluginConnectionStatus::Ready,
        TOKEN,
    )
    .await;
    let body = response_json(
        app.send(get_req(&events_uri(foreign, from, to, false), &cookie))
            .await,
    )
    .await;
    assert_eq!(body["items"], json!([]));
    assert!(body["unavailable"]["code"].is_string(), "{body}");

    // Unknown id
    let body = response_json(
        app.send(get_req(
            &events_uri(Uuid::new_v4(), from, to, false),
            &cookie,
        ))
        .await,
    )
    .await;
    assert_eq!(body["unavailable"]["code"], "external_calendar_unavailable");

    // Upstream rejects the token
    let revoked = insert_calendar_connection(
        &app,
        "owner-spec0121-cal2",
        &base,
        PluginConnectionStatus::Ready,
        "wrong-token",
    )
    .await;
    let body = response_json(
        app.send(get_req(&events_uri(revoked, from, to, false), &cookie))
            .await,
    )
    .await;
    assert_eq!(body["items"], json!([]));
    assert_eq!(
        body["unavailable"]["code"],
        "external_calendar_auth_expired"
    );
}
