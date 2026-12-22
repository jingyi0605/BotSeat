mod common;

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::NewEvent;
use botseat_db::EventLogRepo;
use botseat_server::{OwnerCredentialsInput, OwnerCredentialsOperation, execute_owner_credentials};
use common::{TestApp, response_json};
use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;

async fn setup_bearer(app: &TestApp) -> String {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("evuser".to_owned()),
            password: Some("EventPass123!".to_owned()),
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
                    json!({"username": "evuser", "password": "EventPass123!"}).to_string(),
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
async fn event_stream_500_concurrent_outcome_filtering_snapshot_required_and_wakeup_fallback() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let repo = EventLogRepo::new(app.pool.clone());

    // 1. Write 500 events concurrently (Spec requirement) mixing public and internal `outcome.*` events
    let mut handles = Vec::with_capacity(500);
    for i in 0..500 {
        let r = repo.clone();
        handles.push(tokio::spawn(async move {
            let topic = if i % 4 == 0 {
                event_topics::OUTCOME_PROGRESS_UPDATED
            } else {
                event_topics::CHANNEL_MESSAGE_CREATED
            };
            r.append(&NewEvent {
                topic: topic.to_owned(),
                entity_id: Some(format!("ent-{i}")),
                payload: json!({ "idx": i }),
            })
            .await
            .unwrap()
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // 2. Poll batches from cursor=0: strictly monotonic, max 64 per batch, ZERO `outcome.*` topics
    let mut cursor: i64 = 0;
    let mut total_public = 0usize;
    loop {
        let resp = app
            .send(
                Request::builder()
                    .uri(format!("/api/v0/events/poll?after={cursor}&waitMs=0"))
                    .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let j = response_json(resp).await;
        let events = j["events"].as_array().unwrap();
        assert!(events.len() <= 64, "batch must never exceed 64 events");
        if events.is_empty() {
            break;
        }
        for ev in events {
            let seq: i64 = ev["sequence"].as_str().unwrap().parse().unwrap();
            let topic = ev["topic"].as_str().unwrap();
            assert!(seq > cursor, "event sequence must strictly increase");
            assert!(
                !topic.starts_with("outcome."),
                "internal outcome.* topic must be filtered out: {topic}"
            );
            cursor = seq;
            total_public += 1;
        }
    }
    assert_eq!(
        total_public, 375,
        "500 total - 125 filtered outcome.* = 375 public events"
    );

    // 3. Invalid cursor & waitMs bounds
    let bad_cur = app
        .send(
            Request::builder()
                .uri("/api/v0/events/poll?after=notanumber")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_cur.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_cur).await["error"]["code"],
        "invalid_cursor"
    );

    let bad_wait = app
        .send(
            Request::builder()
                .uri("/api/v0/events/poll?after=0&waitMs=30000")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_wait.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_wait).await["error"]["code"],
        "invalid_query_parameter"
    );

    // 4. Cursor ahead -> `snapshot.required` with reason `cursor_ahead`
    let ahead = app
        .send(
            Request::builder()
                .uri("/api/v0/events/poll?after=999999&waitMs=0")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ahead.status(), StatusCode::OK);
    let aj = response_json(ahead).await;
    assert_eq!(aj["events"].as_array().unwrap().len(), 1);
    assert_eq!(aj["events"][0]["topic"], "snapshot.required");
    assert_eq!(aj["events"][0]["payload"]["reason"], "cursor_ahead");

    // 5. Retention prune (keep latest 50) while exempting unaccepted outcome evidence events,
    //    AND P2-2: retained internal `outcome.*` seq=1 must NOT mask `cursor_expired` for public clients!
    let open_outcome_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outcomes (id, owner_id, kind, status, title)
        VALUES ($1, 'evuser', 'standard', 'running', 'Active Outcome')
        "#,
    )
    .bind(open_outcome_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE events SET topic = 'outcome.output.recorded', entity_id = $1 WHERE sequence = 1",
    )
    .bind(open_outcome_id.to_string())
    .execute(&app.pool)
    .await
    .unwrap();

    let pruned = repo.prune_events(50).await.unwrap();
    assert!(pruned >= 440);
    let exempt_still_present: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM events WHERE sequence = 1)")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(
        exempt_still_present,
        "unaccepted outcome evidence event must be exempt from pruning"
    );

    // Even WITH seq=1 retained (internal `outcome.*`), after=5 MUST return `cursor_expired`!
    let expired = app
        .send(
            Request::builder()
                .uri("/api/v0/events/poll?after=5&waitMs=0")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let ej = response_json(expired).await;
    assert_eq!(ej["events"][0]["topic"], "snapshot.required");
    assert_eq!(ej["events"][0]["payload"]["reason"], "cursor_expired");

    // 6. SSE stream check (`: connected\n\n`, `X-Accel-Buffering: no`, `event: product`)
    let sse_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/events?after=490")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp
            .headers()
            .get("x-accel-buffering")
            .unwrap()
            .to_str()
            .unwrap(),
        "no"
    );
    let mut body_stream = sse_resp.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(2), body_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.as_ref(), b": connected\n\n");

    let second = tokio::time::timeout(Duration::from_secs(2), body_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let second_str = String::from_utf8_lossy(&second);
    assert!(second_str.contains("event: product"));
    assert!(second_str.contains("data: "));

    // 7. Real `pg_terminate_backend` on PG `LISTEN botseat_events` connection (P1-9 + P2-3):
    //    kill the real PostgreSQL listener backend, write directly to DB without in-process notify,
    //    and confirm poll receives the event via reconnect/fallback AND listener self-heals!
    let listener_cancel = CancellationToken::new();
    let listener_task = app
        .state
        .wakeup
        .spawn_pg_listener(app.pool.clone(), listener_cancel.clone());

    for _ in 0..40 {
        if app.state.wakeup.is_listen_healthy() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        app.state.wakeup.is_listen_healthy(),
        "PG LISTEN botseat_events must become healthy"
    );

    let latest = repo.current_sequence().await.unwrap();
    // Terminate the PostgreSQL backend executing LISTEN botseat_events in this test DB.
    // Keep pg_terminate_backend(pid) in the SELECT list (not WHERE) so Postgres applies
    // WHERE filters before invoking the side-effecting function.
    let terminated: i64 = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(CASE WHEN pg_terminate_backend(pid) THEN 1 ELSE 0 END), 0)::bigint
        FROM pg_stat_activity
        WHERE datname = current_database()
          AND pid <> pg_backend_pid()
          AND state = 'idle'
          AND query ILIKE 'LISTEN%botseat_events%'
        "#,
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(
        terminated >= 1,
        "must have terminated at least 1 real PG LISTEN backend"
    );

    let repo_bg = repo.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        repo_bg
            .append(&NewEvent {
                topic: event_topics::TODO_UPDATED.to_owned(),
                entity_id: Some("pg-terminate-recovery".to_owned()),
                payload: json!({"recovered": true}),
            })
            .await
            .unwrap();
    });

    let t0 = Instant::now();
    let poll_after_kill = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/events/poll?after={latest}&waitMs=5000"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let elapsed = t0.elapsed();
    assert_eq!(poll_after_kill.status(), StatusCode::OK);
    let fj = response_json(poll_after_kill).await;
    assert_eq!(fj["events"][0]["topic"], "todo.updated");
    assert_eq!(fj["events"][0]["entityId"], "pg-terminate-recovery");
    assert!(
        elapsed < Duration::from_secs(3),
        "event after pg_terminate_backend must arrive via reconnect/fallback within <3s, took {elapsed:?}"
    );

    // Wait briefly and verify listener reconnected and is healthy again
    for _ in 0..40 {
        if app.state.wakeup.is_listen_healthy() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        app.state.wakeup.is_listen_healthy(),
        "PG LISTEN must auto-reconnect after backend termination"
    );

    listener_cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), listener_task).await;
}

#[tokio::test]
async fn hundred_concurrent_sse_clients_in_process_wakeup_p99_under_50ms() {
    let app = TestApp::new_personal().await;
    let bearer = setup_bearer(&app).await;
    let repo = EventLogRepo::new(app.pool.clone());

    // Ensure LISTEN healthy flag is true so all 100 SSE clients await in-process broadcast wakeup
    app.state.wakeup.set_listen_healthy(true);

    // Connect 100 concurrent SSE subscribers at cursor=0 and consume their initial `: connected\n\n` frame
    let mut streams = Vec::with_capacity(100);
    for _ in 0..100 {
        let resp = app
            .send(
                Request::builder()
                    .uri("/api/v0/events?after=0")
                    .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let mut s = resp.into_body().into_data_stream();
        let connected = tokio::time::timeout(Duration::from_secs(2), s.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(connected.as_ref(), b": connected\n\n");
        streams.push(s);
    }

    // Spawn 100 reader tasks waiting for the live event frame, then append 1 event and wake all 100
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(101));
    let mut reader_handles = Vec::with_capacity(100);
    for mut s in streams {
        let b = barrier.clone();
        reader_handles.push(tokio::spawn(async move {
            b.wait().await;
            let frame = tokio::time::timeout(Duration::from_secs(2), s.next())
                .await
                .expect("SSE frame timeout")
                .expect("SSE stream ended early")
                .expect("SSE stream error");
            let delivered_at = Instant::now();
            let text = String::from_utf8_lossy(&frame).into_owned();
            assert!(text.contains("bot.state.updated"));
            delivered_at
        }));
    }

    barrier.wait().await;
    // Give readers 10ms to park on `wakeup.wait_change`
    tokio::time::sleep(Duration::from_millis(10)).await;

    repo.append(&NewEvent {
        topic: event_topics::BOT_STATE_UPDATED.to_owned(),
        entity_id: Some("bench-100".to_owned()),
        payload: json!({"status": "ready"}),
    })
    .await
    .unwrap();
    let notified_at = Instant::now();
    app.state.wakeup.notify();

    let mut latencies_ms = Vec::with_capacity(100);
    for h in reader_handles {
        let delivered_at = h.await.unwrap();
        let ms = delivered_at
            .saturating_duration_since(notified_at)
            .as_secs_f64()
            * 1000.0;
        latencies_ms.push(ms);
    }

    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p99 = latencies_ms[98];
    let max_ms = *latencies_ms.last().unwrap();
    eprintln!(
        "[sse-bench] 100 concurrent SSE clients: p50={:.2}ms p99={:.2}ms max={:.2}ms",
        latencies_ms[49], p99, max_ms
    );
    assert!(
        p99 < 50.0,
        "100-client SSE P99 wakeup latency must be < 50ms, measured p99={p99:.2}ms"
    );

    // Cleanly cancel shutdown token so all SSE streams drop cleanly
    app.state.shutdown.cancel();
}
