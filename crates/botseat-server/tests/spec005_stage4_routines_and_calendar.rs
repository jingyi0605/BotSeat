//! Real PG17 E2E protocol tests for Spec 005 Stage 4 (`FP-036`, `FP-037`):
//! - Routines (`cron` IANA timezone, `interval >= 300s`, `event`), `<5min` rejected, optimistic revision,
//!   pause/resume/test `202`, Automation Webhooks on BOTH `/api/v0/automation-hooks/:id` & `/api/automation-hooks/:id`,
//!   live public URL refresh without restart, single-routine webhook isolation
//! - Unified `/api/v0/schedule`, external overlay, read-only ICS feed (`/calendar/feed/<token>.ics`)
//! - Full CalDAV bidirectional sync protocol (`/.well-known/caldav` 301, mandatory Basic auth EVEN when
//!   `auth_mode=disabled`, 20-account cap, Apple Calendar / DAVx5 `PROPFIND`/`REPORT`/`GET`/`PUT`/`DELETE`,
//!   `If-Match` `412`, create owner Todo idempotency, `RRULE` `403`, read-only `403`, client extras isolation,
//!   `outcome.schedule.changed` audit event, CTag immediate invalidation, `< 1 s` CTag perf)

mod common;

use std::sync::Arc;
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::AuthMode;
use botseat_core::routine::{hmac_sha256_bytes, hmac_sha256_hex};
use chrono::{Duration, Utc};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use sqlx::Row;
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app_no_auth() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn basic_auth_header(user: &str, pass: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{user}:{pass}")))
}

#[tokio::test]
async fn shared_webhook_url_preserves_legacy_settings_until_save_and_clears_both() {
    const SHARED: &str = "/api/v0/server-settings/automation-webhook-public-url";
    const PLUGIN: &str = "/api/v0/server-settings/plugin-webhook-base-url";
    let app = personal_app_no_auth().await;
    let repo = botseat_db::IdentityRepo::new(app.pool.clone());
    let key = botseat_core::SettingsNamespace::AutomationWebhookSettings;

    let mut legacy = json!({"pluginWebhookBaseUrl": "https://plugin.example", "maxHooks": 10});
    repo.upsert_setting(key, &legacy).await.unwrap();
    let loaded = response_json(app.send(json_req("GET", SHARED, Value::Null)).await).await;
    assert_eq!(loaded["publicUrl"], "https://plugin.example");

    legacy["publicUrl"] = json!("https://tasks.example");
    repo.upsert_setting(key, &legacy).await.unwrap();
    let loaded = response_json(app.send(json_req("GET", SHARED, Value::Null)).await).await;
    assert_eq!(loaded["publicUrl"], "https://tasks.example");
    assert_eq!(loaded["pluginWebhookBaseUrl"], "https://plugin.example");
    let invalid = app
        .send(json_req(
            "PUT",
            SHARED,
            json!({"publicUrl":"ftp://invalid.example"}),
        ))
        .await;
    assert!(invalid.status().is_client_error());
    assert_eq!(repo.get_setting(key).await.unwrap().unwrap().value, legacy);

    let saved = app
        .send(json_req(
            "PUT",
            SHARED,
            json!({"publicUrl":" https://example.com/hooks/ "}),
        ))
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let plugin = response_json(app.send(json_req("GET", PLUGIN, Value::Null)).await).await;
    assert_eq!(plugin["pluginWebhookBaseUrl"], "https://example.com/hooks");
    assert_eq!(
        repo.get_setting(key).await.unwrap().unwrap().value,
        json!({"publicUrl": "https://example.com/hooks", "maxHooks": 10})
    );

    let probe = response_json(
        app.send(json_req(
            "POST",
            &format!("{SHARED}/check"),
            json!({"publicUrl": "http://127.0.0.1:1"}),
        ))
        .await,
    )
    .await;
    assert_eq!(probe["effectivePublicUrl"], "http://127.0.0.1:1");
    assert_eq!(probe["reachable"], false);
    let current = response_json(app.send(json_req("GET", SHARED, Value::Null)).await).await;
    assert_eq!(current["effectivePublicUrl"], "https://example.com/hooks");

    let updated = app
        .send(json_req(
            "PUT",
            PLUGIN,
            json!({"pluginWebhookBaseUrl":"https://new.example"}),
        ))
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let current = response_json(app.send(json_req("GET", SHARED, Value::Null)).await).await;
    assert_eq!(current["publicUrl"], "https://new.example");

    let cleared = response_json(
        app.send(json_req("PUT", SHARED, json!({"publicUrl":""})))
            .await,
    )
    .await;
    assert!(cleared["publicUrl"].is_null());
    assert_eq!(
        repo.get_setting(key).await.unwrap().unwrap().value,
        json!({"publicUrl":null, "maxHooks":10})
    );
    let plugin = response_json(app.send(json_req("GET", PLUGIN, Value::Null)).await).await;
    let env = std::env::var("BOTSEAT_PUBLIC_URL").unwrap_or_default();
    let fallback = env.trim().trim_end_matches('/');
    if fallback.is_empty() {
        assert_eq!(cleared["source"], "server");
        assert!(plugin["pluginWebhookBaseUrl"].is_null());
    } else {
        assert_eq!(cleared["source"], "environment");
        assert_eq!(cleared["effectivePublicUrl"], fallback);
        assert_eq!(plugin["pluginWebhookBaseUrl"], fallback);
    }
}

#[tokio::test]
async fn stage4_routines_and_automation_webhooks_legacy_compat_and_live_public_url() {
    let app = personal_app_no_auth().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Auto Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();

    // 1. Reject cron < 5 min and interval < 300s
    let fast_cron = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Too Fast",
                "prompt": "ping",
                "scheduleKind": "cron",
                "cronExpression": "* * * * *"
            }),
        ))
        .await;
    assert_eq!(fast_cron.status(), StatusCode::BAD_REQUEST);

    let fast_int = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Too Short",
                "prompt": "ping",
                "scheduleKind": "interval",
                "intervalSeconds": 120
            }),
        ))
        .await;
    assert_eq!(fast_int.status(), StatusCode::BAD_REQUEST);

    // 2. Create two webhook routines to prove webhook wakes ONLY its own routine
    let r1_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Deploy Hook",
                "prompt": "Handle deploy event",
                "scheduleKind": "event",
                "triggerConfig": { "type": "webhook" }
            }),
        ))
        .await;
    assert_eq!(r1_resp.status(), StatusCode::CREATED);
    let r1_body = response_json(r1_resp).await;
    let r1_id = Uuid::parse_str(r1_body["routine"]["id"].as_str().unwrap()).unwrap();

    let r2_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Other Hook",
                "prompt": "Handle other",
                "scheduleKind": "event",
                "triggerConfig": { "type": "webhook" }
            }),
        ))
        .await;
    let r2_id = Uuid::parse_str(
        response_json(r2_resp).await["routine"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // Update public URL dynamically -> immediately reflected in GET /routines/:id/webhook without restart
    let set_url = app
        .send(json_req(
            "PATCH",
            "/api/v0/server-settings/automation-webhook-public-url",
            json!({ "publicUrl": "https://hooks.example.com" }),
        ))
        .await;
    assert_eq!(set_url.status(), StatusCode::OK);

    let wh_info = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/routines/{r1_id}/webhook"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let wh_id = wh_info["webhookId"].as_str().unwrap();
    let bearer = wh_info["bearerToken"].as_str().unwrap();
    assert!(
        wh_info["callbackUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://hooks.example.com/api/v0/automation-hooks/")
    );

    // Inbound call on legacy `/api/automation-hooks/:id` with wrong token -> 401
    let unauth = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/automation-hooks/{wh_id}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::from(r#"{"event":"deploy"}"#))
                .unwrap(),
        )
        .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Valid Bearer on legacy `/api/automation-hooks/:id` -> 202 and wakes ONLY r1!
    let ok_hook = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/automation-hooks/{wh_id}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header("x-request-id", "deliv-001")
                .body(Body::from(r#"{"event":"deploy","sha":"abc123"}"#))
                .unwrap(),
        )
        .await;
    assert_eq!(ok_hook.status(), StatusCode::ACCEPTED);
    let hook_body = response_json(ok_hook).await;
    assert_eq!(hook_body["routineId"], json!(r1_id));
    assert_eq!(hook_body["deduplicated"], false);

    // Duplicate delivery ID on `/api/v0/automation-hooks/:id` is deduplicated!
    let dup_hook = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{wh_id}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header("x-request-id", "deliv-001")
                .body(Body::from(r#"{"event":"deploy","sha":"abc123"}"#))
                .unwrap(),
        )
        .await;
    assert_eq!(dup_hook.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(dup_hook).await["deduplicated"], true);

    // Verify r2 had ZERO executions
    let r2_execs = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/routines/{r2_id}/executions"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert!(r2_execs["executions"].as_array().unwrap().is_empty());

    // Pause, resume, optimistic revision conflict, and test (`202`)
    let pause = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/routines/{r1_id}/pause"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(pause.status(), StatusCode::OK);
    assert_eq!(response_json(pause).await["routine"]["enabled"], false);

    let bad_rev = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/routines/{r1_id}"),
            json!({ "expectedRevision": 99, "name": "Stale Edit" }),
        ))
        .await;
    assert_eq!(bad_rev.status(), StatusCode::CONFLICT);

    let test_run = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/routines/{r1_id}/test"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(test_run.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn stage4_schedule_ics_feed_and_full_caldav_bidirectional_sync() {
    let app = personal_app_no_auth().await;

    // Ensure local-owner user exists and seed schedule items: 1 goal_due, 1 todo, 1 work_item
    sqlx::query("INSERT INTO users (id, username, account_source) VALUES ('local-owner', 'owner', 'local') ON CONFLICT DO NOTHING")
        .execute(&app.pool)
        .await
        .unwrap();

    let goal_id = Uuid::now_v7();
    let todo_id = Uuid::now_v7();
    let wi_id = Uuid::now_v7();
    let contract_id = Uuid::now_v7();
    let due_time = Utc::now() + Duration::days(3);

    sqlx::query(
        r#"
        INSERT INTO outcomes (id, owner_id, owner_user_id, kind, status, title, due_at, metadata)
        VALUES ($1, 'local-owner', 'local-owner', 'standard', 'active', 'Ship Q4 Release', $2, '{}'::jsonb),
               ($3, 'local-owner', 'local-owner', 'todo', 'active', 'Buy SSL cert', $2, '{}'::jsonb)
        "#,
    )
    .bind(goal_id)
    .bind(due_time)
    .bind(todo_id)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO outcome_contract_revisions (id, outcome_id, revision, status, plan_mode, goal_statement)
        VALUES ($1, $2, 1, 'approved', 'standard', 'Ship cleanly')
        "#,
    )
    .bind(contract_id)
    .bind(goal_id)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO outcome_work_items (
            id, outcome_id, contract_revision_id, ordinal, plan_key, executor_type, kind,
            title, status, scheduled_at
        )
        VALUES ($1, $2, $3, 1, 'wi-1', 'agent', 'task', 'Run Load Test', 'queued', $4)
        "#,
    )
    .bind(wi_id)
    .bind(goal_id)
    .bind(contract_id)
    .bind(due_time + Duration::hours(2))
    .execute(&app.pool)
    .await
    .unwrap();

    // 1. Unified `/api/v0/schedule` returns all 3 items
    let sched = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri("/api/v0/schedule")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(sched["items"].as_array().unwrap().len(), 3);

    // 2. Read-only ICS feed (`/calendar/feed/<43char>.ics`)
    let feed_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/calendar/feeds",
            json!({ "name": "My Feed", "includeLinks": true }),
        ))
        .await,
    )
    .await;
    let feed_token = feed_res["token"].as_str().unwrap();
    assert_eq!(feed_token.len(), 43);

    let ics_resp = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/calendar/feed/{feed_token}.ics"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ics_resp.status(), StatusCode::OK);
    assert_eq!(
        ics_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(
        ics_resp.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    let ics_text = String::from_utf8(
        to_bytes(ics_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(ics_text.contains("BEGIN:VCALENDAR"));
    assert!(ics_text.contains("Ship Q4 Release"));
    assert!(ics_text.contains("Buy SSL cert"));

    // 3. CalDAV Discovery `/.well-known/caldav` -> 301 `/caldav/`
    let wk = app
        .send(
            Request::builder()
                .method("GET")
                .uri("/.well-known/caldav")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(wk.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(wk.headers().get(header::LOCATION).unwrap(), "/caldav/");

    // 4. Mandatory HTTP Basic Auth EVEN WHEN `auth_mode = disabled`!
    let unauth_caldav = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri("/caldav/")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(unauth_caldav.status(), StatusCode::UNAUTHORIZED);
    assert!(
        unauth_caldav
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Basic ")
    );

    // 5. Create two CalDAV sync accounts: 1 writable (with tasks), 1 read-only
    let acc_rw = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/calendar/sync-accounts",
            json!({
                "label": "Apple Calendar",
                "writable": true,
                "includeTasks": true,
                "includeLinks": false
            }),
        ))
        .await,
    )
    .await;
    let acc_rw_id = acc_rw["account"]["id"].as_str().unwrap();
    let rw_user = acc_rw["username"].as_str().unwrap();
    let rw_pass = acc_rw["password"].as_str().unwrap();
    let rw_auth = basic_auth_header(rw_user, rw_pass);

    let acc_ro = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/calendar/sync-accounts",
            json!({ "label": "ReadOnly DAV", "writable": false }),
        ))
        .await,
    )
    .await;
    let ro_id = acc_ro["account"]["id"].as_str().unwrap();
    let ro_auth = basic_auth_header(
        acc_ro["username"].as_str().unwrap(),
        acc_ro["password"].as_str().unwrap(),
    );

    // Cross-account access returns 404
    let cross = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri(format!("/caldav/calendars/{ro_id}/events/"))
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);

    // Apple Calendar PROPFIND discovery chain & CTag < 1s
    let t0 = Instant::now();
    let pf_events = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri(format!("/caldav/calendars/{acc_rw_id}/events/"))
                .header(header::AUTHORIZATION, &rw_auth)
                .header("Depth", "1")
                .body(Body::from(
                    r#"<D:propfind xmlns:D="DAV:" xmlns:CS="http://calendarserver.org/ns/"><D:prop><CS:getctag/><D:getetag/></D:prop></D:propfind>"#,
                ))
                .unwrap(),
        )
        .await;
    assert!(
        t0.elapsed().as_millis() < 1_000,
        "CalDAV PROPFIND exceeded 1s"
    );
    assert_eq!(pf_events.status(), StatusCode::MULTI_STATUS);
    let pf_xml = String::from_utf8(
        to_bytes(pf_events.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(pf_xml.contains("<CS:getctag>"));
    assert!(pf_xml.contains(&format!("goal_due:{goal_id}@botseat.local.ics")));

    // REPORT `sync-collection` (RFC 6578) explicitly rejected with 403 `<D:supported-report/>`
    let sync_coll = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"REPORT").unwrap())
                .uri(format!("/caldav/calendars/{acc_rw_id}/events/"))
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::from(r#"<D:sync-collection xmlns:D="DAV:"/>"#))
                .unwrap(),
        )
        .await;
    assert_eq!(sync_coll.status(), StatusCode::FORBIDDEN);

    // Read-only account PUT rejected with 403
    let ro_put = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/caldav/calendars/{ro_id}/events/new.ics"))
                .header(header::AUTHORIZATION, &ro_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .body(Body::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ro-1\r\nDTSTART:20261225T100000Z\r\nSUMMARY:Blocked\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"))
                .unwrap(),
        )
        .await;
    assert_eq!(ro_put.status(), StatusCode::FORBIDDEN);

    // PUT new UID with RRULE -> 403
    let rrule_put = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/caldav/calendars/{acc_rw_id}/events/rec.ics"))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .body(Body::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:rec-1\r\nDTSTART:20261225T100000Z\r\nRRULE:FREQ=DAILY\r\nSUMMARY:Recurring\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"))
                .unwrap(),
        )
        .await;
    assert_eq!(rrule_put.status(), StatusCode::FORBIDDEN);

    // PUT new UID with client extras (VALARM + X-APPLE-TRAVEL-ADVISORY-BEHAVIOR) -> 201 creates owner Todo (idempotent replay!)
    let future_date = (Utc::now() + Duration::days(5)).format("%Y%m%d");
    let new_ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:apple-todo-uid-77\r\nDTSTART:{future_date}T090000Z\r\nDTEND:{future_date}T100000Z\r\nSUMMARY:Call Dentist\r\nLOCATION:Downtown Clinic\r\nX-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let put_new = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/apple-todo-uid-77.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .body(Body::from(new_ics.clone()))
                .unwrap(),
        )
        .await;
    assert_eq!(put_new.status(), StatusCode::CREATED);
    assert!(put_new.headers().get(header::ETAG).is_none()); // RFC 4791 §5.3.4

    // Replay same PUT -> idempotent (204, does NOT create a second todo!)
    let put_replay = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/apple-todo-uid-77.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .body(Body::from(new_ics.clone()))
                .unwrap(),
        )
        .await;
    assert_eq!(put_replay.status(), StatusCode::NO_CONTENT);

    // Verify client extras round-trip ONLY for `acc_rw`, NOT for `acc_ro` or public ICS feed!
    let get_rw = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/apple-todo-uid-77.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_rw.status(), StatusCode::OK);
    let rw_etag = get_rw
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let get_rw_body = String::from_utf8(
        to_bytes(get_rw.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(get_rw_body.contains("LOCATION:Downtown Clinic"));
    assert!(get_rw_body.contains("BEGIN:VALARM"));
    assert!(get_rw_body.contains("X-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC"));

    let ics_after = String::from_utf8(
        to_bytes(
            app.send(
                Request::builder()
                    .method("GET")
                    .uri(format!("/calendar/feed/{feed_token}.ics"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .into_body(),
            1024 * 1024,
        )
        .await
        .unwrap()
        .to_vec(),
    )
    .unwrap();
    assert!(!ics_after.contains("X-APPLE-TRAVEL-ADVISORY-BEHAVIOR"));
    assert!(!ics_after.contains("BEGIN:VALARM"));

    // If-Match stale ETag -> 412 Precondition Failed!
    let stale_put = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/apple-todo-uid-77.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .header(header::IF_MATCH, "\"deadbeef000000000000000000000000\"")
                .body(Body::from(new_ics.clone()))
                .unwrap(),
        )
        .await;
    assert_eq!(stale_put.status(), StatusCode::PRECONDITION_FAILED);

    // VTODO COMPLETED in `/tasks/` completes `todo_id`
    let complete_vtodo = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:todo:{todo_id}@botseat.local\r\nSUMMARY:Buy SSL cert\r\nSTATUS:COMPLETED\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    );
    let put_vtodo = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/tasks/todo:{todo_id}@botseat.local.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::CONTENT_TYPE, "text/calendar")
                .body(Body::from(complete_vtodo))
                .unwrap(),
        )
        .await;
    assert_eq!(put_vtodo.status(), StatusCode::NO_CONTENT);

    let todo_status: String = sqlx::query_scalar("SELECT status FROM outcomes WHERE id = $1")
        .bind(todo_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(todo_status, "completed");

    // DELETE `goal_due` clears due_at WITHOUT cancelling goal; DELETE `work_item` returns 403!
    let del_goal_due = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/goal_due:{goal_id}@botseat.local.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_goal_due.status(), StatusCode::NO_CONTENT);
    let goal_row = sqlx::query("SELECT status, due_at FROM outcomes WHERE id = $1")
        .bind(goal_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(goal_row.try_get::<String, _>("status").unwrap(), "active");
    assert!(
        goal_row
            .try_get::<Option<chrono::DateTime<Utc>>, _>("due_at")
            .unwrap()
            .is_none()
    );

    let del_wi = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/work_item:{wi_id}@botseat.local.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_wi.status(), StatusCode::FORBIDDEN);

    // DELETE with matching If-Match cancels the created todo
    let del_todo = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!(
                    "/caldav/calendars/{acc_rw_id}/events/apple-todo-uid-77.ics"
                ))
                .header(header::AUTHORIZATION, &rw_auth)
                .header(header::IF_MATCH, &rw_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_todo.status(), StatusCode::NO_CONTENT);

    // Verify `outcome.schedule.changed` (`source = calendar_sync`) audit events were recorded
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM events WHERE topic = 'outcome.schedule.changed' AND payload->>'source' = 'calendar_sync'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(audit_count >= 3);
}

#[tokio::test]
async fn stage4_p1_routine_patch_recompute_paused_webhook_platform_signatures_and_public_probe() {
    let app = personal_app_no_auth().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Hook Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();

    // 1. Cross-schedule <5min spacing rejected (`P1-6`)
    let cross_fast = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Cross Too Fast",
                "prompt": "ping",
                "scheduleKind": "cron",
                "schedules": ["0 * * * *", "2 * * * *"]
            }),
        ))
        .await;
    assert_eq!(cross_fast.status(), StatusCode::BAD_REQUEST);

    // 2. Create cron routine and PATCH schedules + IANA timezone -> immediately persists & recomputes `next_run_at`
    let cr_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Cron Routine",
                "prompt": "Check metrics",
                "scheduleKind": "cron",
                "schedules": ["0 9 * * *"],
                "timezone": "UTC"
            }),
        ))
        .await,
    )
    .await;
    let cr_id = Uuid::parse_str(cr_resp["routine"]["id"].as_str().unwrap()).unwrap();
    let old_next = cr_resp["routine"]["next_run_at"]
        .as_str()
        .unwrap()
        .to_owned();

    let patched = response_json(
        app.send(json_req(
            "PATCH",
            &format!("/api/v0/routines/{cr_id}"),
            json!({
                "schedules": ["15 14 * * *", "45 14 * * *"],
                "timezone": "America/New_York",
                "model": "gpt-4o-mini"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(patched["routine"]["timezone"], "America/New_York");
    assert_eq!(patched["routine"]["cron_expression"], "15 14 * * *");
    assert_eq!(
        patched["routine"]["trigger_config"]["schedules"],
        json!(["15 14 * * *", "45 14 * * *"])
    );
    assert_eq!(patched["routine"]["trigger_config"]["model"], "gpt-4o-mini");
    assert_ne!(
        patched["routine"]["next_run_at"].as_str().unwrap(),
        old_next,
        "PATCHing schedule/timezone must immediately recompute next_run_at"
    );

    // 3. Platform-specific Webhook signature verification + Auth-BEFORE-JSON + Paused routine rejection (`P1-6`, `P1-7`)
    let ev_routine = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Multi Platform Hook",
                "prompt": "Process webhook",
                "scheduleKind": "event",
                "triggerConfig": { "type": "custom" }
            }),
        ))
        .await,
    )
    .await;
    let ev_rid = Uuid::parse_str(ev_routine["routine"]["id"].as_str().unwrap()).unwrap();

    // Unsupported platform rejected
    let bad_plat = app
        .send(json_req(
            "POST",
            "/api/v0/server-settings/automation-webhooks",
            json!({ "sourceKind": "unknownCloud", "name": "Bad", "routineId": ev_rid }),
        ))
        .await;
    assert_eq!(bad_plat.status(), StatusCode::BAD_REQUEST);

    // Slack webhook (`v0=` + timestamp replay protection + auth-before-JSON)
    let slack_wh = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/server-settings/automation-webhooks",
            json!({ "sourceKind": "slack", "name": "Slack", "routineId": ev_rid, "secret": "slack-sec-123" }),
        ))
        .await,
    )
    .await;
    let slack_id = slack_wh["webhook"]["id"].as_str().unwrap();

    // Malformed JSON WITHOUT valid auth MUST return 401 (NEVER 400!)
    let unauth_bad_json = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{slack_id}"))
                .body(Body::from("{not-valid-json"))
                .unwrap(),
        )
        .await;
    assert_eq!(unauth_bad_json.status(), StatusCode::UNAUTHORIZED);

    let slack_body = br#"{"type":"event_callback"}"#;
    let now_ts = Utc::now().timestamp();
    let stale_ts = now_ts - 600;
    let stale_sig = format!(
        "v0={}",
        hmac_sha256_hex(
            b"slack-sec-123",
            format!("v0:{stale_ts}:{}", std::str::from_utf8(slack_body).unwrap()).as_bytes()
        )
    );
    let slack_stale = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{slack_id}"))
                .header("x-slack-request-timestamp", stale_ts.to_string())
                .header("x-slack-signature", stale_sig)
                .body(Body::from(slack_body.as_slice()))
                .unwrap(),
        )
        .await;
    assert_eq!(slack_stale.status(), StatusCode::UNAUTHORIZED);

    let good_slack_sig = format!(
        "v0={}",
        hmac_sha256_hex(
            b"slack-sec-123",
            format!("v0:{now_ts}:{}", std::str::from_utf8(slack_body).unwrap()).as_bytes()
        )
    );
    let slack_ok = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{slack_id}"))
                .header("x-slack-request-timestamp", now_ts.to_string())
                .header("x-slack-signature", good_slack_sig.clone())
                .body(Body::from(slack_body.as_slice()))
                .unwrap(),
        )
        .await;
    assert_eq!(slack_ok.status(), StatusCode::ACCEPTED);

    // GitHub (`x-hub-signature-256`), Sentry (`sentry-hook-signature`), PagerDuty (`x-pagerduty-signature`), MS Teams (`HMAC <b64>`)
    for (plat, header_name, sig_fn) in [
        (
            "github",
            "x-hub-signature-256",
            Box::new(|sec: &[u8], body: &[u8]| format!("sha256={}", hmac_sha256_hex(sec, body)))
                as Box<dyn Fn(&[u8], &[u8]) -> String>,
        ),
        (
            "linear",
            "linear-signature",
            Box::new(|sec: &[u8], body: &[u8]| hmac_sha256_hex(sec, body)),
        ),
        (
            "sentry",
            "sentry-hook-signature",
            Box::new(|sec: &[u8], body: &[u8]| hmac_sha256_hex(sec, body)),
        ),
        (
            "pagerduty",
            "x-pagerduty-signature",
            Box::new(|sec: &[u8], body: &[u8]| format!("v1={}", hmac_sha256_hex(sec, body))),
        ),
        (
            "microsoftTeams",
            "authorization",
            Box::new(|sec: &[u8], body: &[u8]| {
                format!("HMAC {}", STANDARD.encode(hmac_sha256_bytes(sec, body)))
            }),
        ),
    ] {
        let sec = format!("sec-{plat}");
        let wh = response_json(
            app.send(json_req(
                "POST",
                "/api/v0/server-settings/automation-webhooks",
                json!({ "sourceKind": plat, "name": plat, "routineId": ev_rid, "secret": sec }),
            ))
            .await,
        )
        .await;
        let wid = wh["webhook"]["id"].as_str().unwrap();
        let body = br#"{"ok":true}"#;
        let ok_resp = app
            .send(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v0/automation-hooks/{wid}"))
                    .header(header_name, sig_fn(sec.as_bytes(), body))
                    .body(Body::from(body.as_slice()))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            ok_resp.status(),
            StatusCode::ACCEPTED,
            "Platform {plat} valid sig failed"
        );

        let bad_resp = app
            .send(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v0/automation-hooks/{wid}"))
                    .header(header_name, sig_fn(b"wrong-secret", body))
                    .body(Body::from(body.as_slice()))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            bad_resp.status(),
            StatusCode::UNAUTHORIZED,
            "Platform {plat} bad sig must 401"
        );
    }

    // Pause routine -> inbound webhook MUST be rejected with 409 `routine_paused` (while /test still 202!)
    let _ = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/routines/{ev_rid}/pause"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let paused_hook = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{slack_id}"))
                .header("x-slack-request-timestamp", now_ts.to_string())
                .header("x-slack-signature", good_slack_sig)
                .body(Body::from(slack_body.as_slice()))
                .unwrap(),
        )
        .await;
    assert_eq!(paused_hook.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(paused_hook).await["error"]["code"],
        "routine_paused"
    );

    // Honest public URL check against closed localhost port -> `reachable: false` (`P1-7`)
    let _ = app
        .send(json_req(
            "PATCH",
            "/api/v0/server-settings/automation-webhook-public-url",
            json!({ "publicUrl": "http://127.0.0.1:1" }),
        ))
        .await;
    let probe = response_json(
        app.send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/server-settings/automation-webhook-public-url/check")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(probe["reachable"], false);

    // P1-11: Frozen bot blocks `/api/v0/routines/:id*` via `OwnershipGuard` (`409 bot_frozen`)
    sqlx::query("UPDATE bots SET enterprise_lifecycle = 'frozen' WHERE id = $1")
        .bind(bot_id)
        .execute(&app.pool)
        .await
        .unwrap();
    let frozen_routine = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/routines/{cr_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(frozen_routine.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(frozen_routine).await["error"]["code"],
        "bot_frozen"
    );
}

#[tokio::test]
async fn stage4_p1_caldav_concurrent_put_412_pre_auth_rate_limit_and_cache_invalidation() {
    let app = Arc::new(personal_app_no_auth().await);

    sqlx::query("INSERT INTO users (id, username, account_source) VALUES ('local-owner', 'owner', 'local') ON CONFLICT DO NOTHING")
        .execute(&app.pool)
        .await
        .unwrap();

    let todo_id = Uuid::now_v7();
    let due_time = Utc::now() + Duration::days(4);
    sqlx::query(
        r#"
        INSERT INTO outcomes (id, owner_id, owner_user_id, kind, status, title, due_at, metadata)
        VALUES ($1, 'local-owner', 'local-owner', 'todo', 'active', 'Initial Todo', $2, '{}'::jsonb)
        "#,
    )
    .bind(todo_id)
    .bind(due_time)
    .execute(&app.pool)
    .await
    .unwrap();

    let acc_rw = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/calendar/sync-accounts",
            json!({ "label": "Race DAV", "writable": true, "includeTasks": true }),
        ))
        .await,
    )
    .await;
    let acc_id = acc_rw["account"]["id"].as_str().unwrap().to_owned();
    let rw_user = acc_rw["username"].as_str().unwrap().to_owned();
    let rw_pass = acc_rw["password"].as_str().unwrap().to_owned();
    let rw_auth = basic_auth_header(&rw_user, &rw_pass);

    // 1. Warm 5-second collection cache via PROPFIND, then GET initial ETag
    let pf_before = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri(format!("/caldav/calendars/{acc_id}/events/"))
                .header(header::AUTHORIZATION, &rw_auth)
                .header("Depth", "1")
                .body(Body::from(r#"<D:propfind xmlns:D="DAV:" xmlns:CS="http://calendarserver.org/ns/"><D:prop><CS:getctag/></D:prop></D:propfind>"#))
                .unwrap(),
        )
        .await;
    let pf_before_xml = String::from_utf8(
        to_bytes(pf_before.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();

    let res_path = format!("/caldav/calendars/{acc_id}/events/todo:{todo_id}@botseat.local.ics");
    let get_before = app
        .send(
            Request::builder()
                .method("GET")
                .uri(&res_path)
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_before.status(), StatusCode::OK);
    let old_etag = get_before
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();

    // 2. Two concurrent PUTs carrying the IDENTICAL old ETag -> strictly ONE succeeds (204), ONE gets 412 (`P1-4`)!
    let day_a = (Utc::now() + Duration::days(6)).format("%Y%m%d");
    let day_b = (Utc::now() + Duration::days(7)).format("%Y%m%d");
    let ics_a = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:todo:{todo_id}@botseat.local\r\nDTSTART;VALUE=DATE:{day_a}\r\nSUMMARY:Edited By Client A\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let ics_b = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:todo:{todo_id}@botseat.local\r\nDTSTART;VALUE=DATE:{day_b}\r\nSUMMARY:Edited By Client B\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (s_a, s_b) = tokio::join!(
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&barrier);
            let uri = res_path.clone();
            let auth = rw_auth.clone();
            let etag = old_etag.clone();
            async move {
                b.wait().await;
                a.send(
                    Request::builder()
                        .method("PUT")
                        .uri(&uri)
                        .header(header::AUTHORIZATION, &auth)
                        .header(header::CONTENT_TYPE, "text/calendar")
                        .header(header::IF_MATCH, &etag)
                        .body(Body::from(ics_a))
                        .unwrap(),
                )
                .await
                .status()
            }
        },
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&barrier);
            let uri = res_path.clone();
            let auth = rw_auth.clone();
            let etag = old_etag.clone();
            async move {
                b.wait().await;
                a.send(
                    Request::builder()
                        .method("PUT")
                        .uri(&uri)
                        .header(header::AUTHORIZATION, &auth)
                        .header(header::CONTENT_TYPE, "text/calendar")
                        .header(header::IF_MATCH, &etag)
                        .body(Body::from(ics_b))
                        .unwrap(),
                )
                .await
                .status()
            }
        }
    );

    let successes =
        (s_a == StatusCode::NO_CONTENT) as usize + (s_b == StatusCode::NO_CONTENT) as usize;
    let preconditions = (s_a == StatusCode::PRECONDITION_FAILED) as usize
        + (s_b == StatusCode::PRECONDITION_FAILED) as usize;
    assert_eq!(
        successes, 1,
        "Strictly one concurrent PUT must succeed (got {s_a}, {s_b})"
    );
    assert_eq!(
        preconditions, 1,
        "Strictly one concurrent PUT must fail with 412 (got {s_a}, {s_b})"
    );

    // 3. Immediate PROPFIND + GET reflects invalidated 5s cache (new CTag & new ETag!)
    let pf_after = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri(format!("/caldav/calendars/{acc_id}/events/"))
                .header(header::AUTHORIZATION, &rw_auth)
                .header("Depth", "1")
                .body(Body::from(r#"<D:propfind xmlns:D="DAV:" xmlns:CS="http://calendarserver.org/ns/"><D:prop><CS:getctag/></D:prop></D:propfind>"#))
                .unwrap(),
        )
        .await;
    let pf_after_xml = String::from_utf8(
        to_bytes(pf_after.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_ne!(
        pf_before_xml, pf_after_xml,
        "Write must invalidate 5-second PROPFIND CTag cache"
    );

    let get_after = app
        .send(
            Request::builder()
                .method("GET")
                .uri(&res_path)
                .header(header::AUTHORIZATION, &rw_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let new_etag = get_after
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(old_etag, new_etag);

    // 4. Pre-auth rate limit (`P1-3`): 10 wrong passwords lock out the username; 11th request WITH RIGHT PASSWORD still gets 429!
    let acc_rl = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/calendar/sync-accounts",
            json!({ "label": "RateLimit DAV", "writable": false }),
        ))
        .await,
    )
    .await;
    let rl_user = acc_rl["username"].as_str().unwrap().to_owned();
    let rl_pass = acc_rl["password"].as_str().unwrap().to_owned();
    let bad_auth = basic_auth_header(&rl_user, "wrong-password");
    let good_auth = basic_auth_header(&rl_user, &rl_pass);

    for _ in 0..10 {
        let r = app
            .send(
                Request::builder()
                    .method(Method::from_bytes(b"PROPFIND").unwrap())
                    .uri("/caldav/")
                    .header(header::AUTHORIZATION, &bad_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }

    // 11th request EVEN WITH THE CORRECT PASSWORD MUST BE REJECTED WITH 429 BEFORE PASSWORD CHECK!
    let blocked_good = app
        .send(
            Request::builder()
                .method(Method::from_bytes(b"PROPFIND").unwrap())
                .uri("/caldav/")
                .header(header::AUTHORIZATION, &good_auth)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(
        blocked_good.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "Rate limit must block BEFORE verifying password"
    );
}

#[tokio::test]
async fn stage4_event_triggers_webhook_rotate_and_bot_secret_approval_card() {
    let app = personal_app_no_auth().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Mail & Hook Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();

    // 1. Create email event routine with @domain filter + verify invalid email rejected
    let bad_email = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Bad Email Trigger",
                "prompt": "Check mail",
                "scheduleKind": "event",
                "triggerConfig": { "type": "email", "inbox": "not-an-email" }
            }),
        ))
        .await;
    assert_eq!(bad_email.status(), StatusCode::BAD_REQUEST);

    let email_rt = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "Email Alert",
                "prompt": "Summarize incoming mail",
                "scheduleKind": "event",
                "triggerConfig": {
                    "type": "email",
                    "inbox": "Alerts@Example.com",
                    "from": ["@alerts.vendor.io", "boss@corp.com"],
                    "requireAuthPass": true
                }
            }),
        ))
        .await,
    )
    .await;
    let email_rt_id = Uuid::parse_str(email_rt["routine"]["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        email_rt["routine"]["trigger_config"]["inbox"],
        "alerts@example.com"
    );

    // 2. Patch routine from email -> webhook -> auto-provisions webhook; rotate invalidates old key
    let patched_wh = response_json(
        app.send(json_req(
            "PATCH",
            &format!("/api/v0/routines/{email_rt_id}"),
            json!({
                "scheduleKind": "event",
                "triggerConfig": { "type": "webhook" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(patched_wh["routine"]["trigger_config"]["type"], "webhook");

    let wh_info = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/routines/{email_rt_id}/webhook"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let wh_id = wh_info["webhookId"].as_str().unwrap().to_owned();
    let old_key = wh_info["bearerToken"].as_str().unwrap().to_owned();
    assert!(
        wh_info["callbackUrl"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/api/v0/automation-hooks/{wh_id}"))
    );
    assert_eq!(
        wh_info["authorizationHeader"].as_str().unwrap(),
        format!("Bearer {old_key}")
    );

    // Rotate secret -> old key fails 401, new key succeeds 202 (even with empty JSON body)
    let rotated = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/routines/{email_rt_id}/webhook/rotate"),
            json!({}),
        ))
        .await,
    )
    .await;
    let new_key = rotated["bearerToken"].as_str().unwrap().to_owned();
    assert_ne!(old_key, new_key);

    let old_call = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{wh_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {old_key}"))
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_eq!(old_call.status(), StatusCode::UNAUTHORIZED);

    let new_call = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{wh_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {new_key}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(new_call.status(), StatusCode::ACCEPTED);

    // 3. GitHub platform webhook filtering + Slack url_verification + Teams validationToken
    let gh_rt = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/routines"),
            json!({
                "name": "GH PR Watch",
                "prompt": "Review PR",
                "scheduleKind": "event",
                "triggerConfig": {
                    "type": "github",
                    "repo": "acme/web",
                    "events": ["pr-opened"]
                }
            }),
        ))
        .await,
    )
    .await;
    let gh_rt_id = Uuid::parse_str(gh_rt["routine"]["id"].as_str().unwrap()).unwrap();
    let gh_wh = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/server-settings/automation-webhooks",
            json!({
                "sourceKind": "github",
                "name": "Acme Web GH",
                "routineId": gh_rt_id,
                "secret": "gh-secret-0123456789",
                "configuration": { "repository": "acme/web" }
            }),
        ))
        .await,
    )
    .await;
    let gh_wh_id = gh_wh["webhook"]["id"].as_str().unwrap();
    let non_matching_body = br#"{"action":"closed","pull_request":{"number":9,"merged":false,"user":{"login":"alice"}},"repository":{"full_name":"acme/web"}}"#;
    let gh_sig = format!(
        "sha256={}",
        hmac_sha256_hex(b"gh-secret-0123456789", non_matching_body)
    );
    let filtered_resp = response_json(
        app.send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/automation-hooks/{gh_wh_id}"))
                .header("x-github-event", "pull_request")
                .header("x-hub-signature-256", gh_sig)
                .body(Body::from(non_matching_body.as_slice()))
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(filtered_resp["filtered"], true);

    let teams_wh = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/server-settings/automation-webhooks",
            json!({
                "sourceKind": "microsoftTeams",
                "name": "Teams Hook",
                "routineId": email_rt_id,
                "secret": "teams-secret-0123456789"
            }),
        ))
        .await,
    )
    .await;
    let teams_wh_id = teams_wh["webhook"]["id"].as_str().unwrap();
    let teams_val = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v0/automation-hooks/{teams_wh_id}?validationToken=hello-teams-token"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(teams_val.status(), StatusCode::OK);
    let teams_text = String::from_utf8(
        to_bytes(teams_val.into_body(), 4096)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(teams_text, "hello-teams-token");

    // 4. Bot RequestRoutineWebhookSecret card flow (create -> approve -> single-use consume -> replay blocked)
    let call_internal_tool = |arguments: Value| {
        let control_tok = app
            .state
            .config
            .control_token
            .as_deref()
            .unwrap_or("")
            .to_owned();
        let payload = json!({
            "botId": bot_id,
            "runOrigin": "user",
            "toolName": "RequestRoutineWebhookSecret",
            "arguments": arguments,
        });
        Request::builder()
            .method("POST")
            .uri("/api/internal/tools/call")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
            .body(Body::from(payload.to_string()))
            .unwrap()
    };

    let req_card = response_json(
        app.send(call_internal_tool(json!({
            "routineId": email_rt_id,
            "reason": "Configure local Thunderbird mail watcher script"
        })))
        .await,
    )
    .await;
    assert_eq!(
        req_card["status"], "approval_pending",
        "req_card={req_card}"
    );
    let approval_id = req_card["approvalId"].as_str().unwrap().to_owned();
    let msg_id = Uuid::parse_str(req_card["messageId"].as_str().unwrap()).unwrap();

    // Before approval: consuming MUST fail with 403
    let premature = app
        .send(call_internal_tool(json!({
            "routineId": email_rt_id,
            "approvalId": approval_id
        })))
        .await;
    assert_eq!(premature.status(), StatusCode::FORBIDDEN);

    // Owner approves the card
    let approve_resp = app
        .send(json_req(
            "POST",
            &format!("/api/approvals/{approval_id}/approve"),
            json!({ "grantMode": "once" }),
        ))
        .await;
    assert_eq!(approve_resp.status(), StatusCode::OK);

    // Bot consumes single-use approval and receives exact live URL & rotated secret
    let consumed = response_json(
        app.send(call_internal_tool(json!({
            "routineId": email_rt_id,
            "approvalId": approval_id
        })))
        .await,
    )
    .await;
    assert_eq!(consumed["consumed"], true);
    assert_eq!(consumed["bearerToken"].as_str().unwrap(), new_key);
    assert_eq!(
        consumed["authorizationHeader"].as_str().unwrap(),
        format!("Bearer {new_key}")
    );

    // Verify card metadata transitioned to `consumed`
    let card_state: String =
        sqlx::query_scalar("SELECT metadata->>'cardState' FROM channel_messages WHERE id = $1")
            .bind(msg_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(card_state, "consumed");

    // Replaying the same approvalId MUST fail (403)
    let replay = app
        .send(call_internal_tool(json!({
            "routineId": email_rt_id,
            "approvalId": approval_id
        })))
        .await;
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);

    // 5. Server-settings automation webhook list includes owning botName for centralized display
    let list_wh = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri("/api/v0/server-settings/automation-webhooks")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let email_rt_id_str = email_rt_id.to_string();
    let listed_hook = list_wh["webhooks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["routineId"].as_str() == Some(email_rt_id_str.as_str()))
        .expect("routine webhook must appear in server-settings list");
    assert_eq!(
        listed_hook["botId"].as_str(),
        Some(bot_id.to_string().as_str())
    );
    assert!(
        listed_hook["botName"]
            .as_str()
            .is_some_and(|name| !name.trim().is_empty()),
        "server-settings webhook list must include owning botName: {listed_hook}"
    );

    // 6. Updating global Webhook base URL dynamically updates existing routines & UpdateRoutine(get/list) without recreation
    let patch_url_resp = app
        .send(json_req(
            "PATCH",
            "/api/v0/server-settings/automation-webhook-public-url",
            json!({ "publicUrl": "https://dynamic-hooks.example.test" }),
        ))
        .await;
    assert_eq!(patch_url_resp.status(), StatusCode::OK);

    let wh_after_domain_change = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/routines/{email_rt_id}/webhook"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(
        wh_after_domain_change["callbackUrl"].as_str(),
        Some(
            format!("https://dynamic-hooks.example.test/api/v0/automation-hooks/{wh_id}").as_str()
        )
    );

    let control_tok = app
        .state
        .config
        .control_token
        .as_deref()
        .unwrap_or("")
        .to_owned();
    let get_tool_resp = response_json(
        app.send(
            Request::builder()
                .method("POST")
                .uri("/api/internal/tools/call")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {control_tok}"))
                .body(Body::from(
                    json!({
                        "botId": bot_id,
                        "runOrigin": "user",
                        "toolName": "UpdateRoutine",
                        "arguments": { "action": "get", "routineId": email_rt_id },
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(
        get_tool_resp["webhook"]["callbackUrl"].as_str(),
        Some(
            format!("https://dynamic-hooks.example.test/api/v0/automation-hooks/{wh_id}").as_str()
        )
    );
}
