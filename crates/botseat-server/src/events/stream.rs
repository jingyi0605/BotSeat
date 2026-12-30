//! Pull-driven backpressure SSE (`GET /api/v0/events`) and Long-Poll (`GET /api/v0/events/poll`)
//! endpoints with strict `snapshot.required` gap recovery and internal `outcome.*` filtering.

use std::convert::Infallible;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::event_topics::SNAPSHOT_REQUIRED_TOPIC;
use botseat_core::models::ProductEvent;
use botseat_db::{EventLogRepo, PublicEventWindow};
use bytes::Bytes;
use chrono::Utc;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::AuthContext;
use crate::auth::session::LiveSessionStreamGuard;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Maximum events emitted per SSE batch or Long-Poll response (Spec 004 `FP-020`).
pub const EVENT_BATCH_LIMIT: i64 = 64;
/// Idle keepalive interval for SSE streams.
pub const SSE_KEEPALIVE_SECS: u64 = 15;
/// Backoff duration after emitting a `stream-error` SSE frame.
pub const SSE_ERROR_BACKOFF_MS: u64 = 1_500;
/// Maximum and default Long-Poll wait duration in milliseconds.
pub const MAX_POLL_WAIT_MS: u64 = 25_000;

/// Wire representation of a `ProductEvent` matching `docs/api-contracts.md` §3 (`sequence` as decimal string).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireProductEvent {
    pub sequence: String,
    pub topic: String,
    pub entity_id: Option<String>,
    pub payload: Value,
    pub created_at: String,
}

impl From<ProductEvent> for WireProductEvent {
    fn from(ev: ProductEvent) -> Self {
        Self {
            sequence: ev.sequence.to_string(),
            topic: ev.topic,
            entity_id: ev.entity_id,
            payload: ev.payload,
            created_at: ev.created_at.to_rfc3339(),
        }
    }
}

/// Construct synthetic `snapshot.required` event for `cursor_expired` or `cursor_ahead`.
pub fn build_snapshot_required(
    reason: &'static str,
    oldest_available: Option<i64>,
    latest_available: Option<i64>,
) -> WireProductEvent {
    WireProductEvent {
        sequence: latest_available.unwrap_or(0).to_string(),
        topic: SNAPSHOT_REQUIRED_TOPIC.to_owned(),
        entity_id: None,
        payload: json!({
            "reason": reason,
            "oldestAvailable": oldest_available.map(|v| v.to_string()),
            "latestAvailable": latest_available.map(|v| v.to_string()),
        }),
        created_at: Utc::now().to_rfc3339(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventStreamQuery {
    pub after: Option<String>,
    pub capabilities: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPollQuery {
    pub after: Option<String>,
    pub wait_ms: Option<String>,
    pub capabilities: Option<String>,
}

/// Parse non-negative decimal integer cursor from query `after` or `Last-Event-ID` header.
pub fn parse_cursor(query_after: Option<&str>, headers: &HeaderMap) -> ApiResult<i64> {
    let raw = query_after
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let Some(s) = raw else {
        return Ok(0);
    };

    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::bad_request(
            "invalid_cursor",
            "Cursor 'after' must be a non-negative decimal integer",
        ));
    }

    s.parse::<i64>().map_err(|_| {
        ApiError::bad_request(
            "invalid_cursor",
            "Cursor 'after' exceeds supported integer range",
        )
    })
}

/// Parse `waitMs` integer in `0..=25000` (defaults to `25000`).
pub fn parse_wait_ms(raw: Option<&str>) -> ApiResult<u64> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(MAX_POLL_WAIT_MS);
    };
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::bad_request(
            "invalid_query_parameter",
            "waitMs must be an integer between 0 and 25000",
        ));
    }
    let val = s.parse::<u64>().map_err(|_| {
        ApiError::bad_request(
            "invalid_query_parameter",
            "waitMs must be an integer between 0 and 25000",
        )
    })?;
    if val > MAX_POLL_WAIT_MS {
        return Err(ApiError::bad_request(
            "invalid_query_parameter",
            "waitMs must not exceed 25000",
        ));
    }
    Ok(val)
}

fn visible_to(event: &ProductEvent, user_id: &str) -> bool {
    use botseat_core::event_topics::*;
    !matches!(
        event.topic.as_str(),
        SETTINGS_TIME_ZONE_UPDATED
            | SETTINGS_PREFERENCES_UPDATED
            | NOTIFICATION_PRESENCE_CHANGED
            | NOTIFICATION_DELIVER
    ) || event.entity_id.as_deref() == Some(user_id)
}

fn is_spec023_topic(topic: &str) -> bool {
    use botseat_core::event_topics::*;
    matches!(
        topic,
        BOT_TASK_UPDATED | SIDE_CHAT_CREATED | SIDE_CHAT_UPDATED | SIDE_CHAT_DELETED
    )
}

fn extract_event_channel_id(ev: &ProductEvent) -> Option<uuid::Uuid> {
    ev.payload
        .get("channelId")
        .or_else(|| ev.payload.get("originChannelId"))
        .and_then(Value::as_str)
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .or_else(|| {
            if ev.topic.starts_with("channel.") {
                ev.entity_id
                    .as_deref()
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
            } else {
                None
            }
        })
}

/// Filter a batch of public events for a specific user/space/capability level.
/// - Legacy clients (`!supports_parallel_tasks`) never receive `bot_task.*`, `side_chat.*`, or
///   `channel.*` events emitted for `bot_side_chat` channels.
/// - Enterprise spaces restrict `bot_task.*`, `side_chat.*`, and `bot_side_chat` channel events
///   to the bot's current owner and active ownership epoch.
async fn filter_events_for_client(
    state: &AppState,
    user_id: &str,
    supports_parallel_tasks: bool,
    device_filter: Option<&str>,
    events: Vec<ProductEvent>,
) -> Vec<ProductEvent> {
    use std::collections::HashSet;

    let is_enterprise = state.config.is_enterprise();
    let mut candidate_channel_ids: Vec<uuid::Uuid> = Vec::new();
    let mut candidate_bot_ids: Vec<uuid::Uuid> = Vec::new();

    for ev in &events {
        if !supports_parallel_tasks
            && ev.topic.starts_with("channel.")
            && ev.payload.get("channelKind").and_then(Value::as_str) != Some("bot_side_chat")
            && let Some(cid) = extract_event_channel_id(ev)
        {
            candidate_channel_ids.push(cid);
        }
        if is_enterprise
            && (is_spec023_topic(&ev.topic) || ev.topic.starts_with("channel."))
            && let Some(bid) = ev
                .payload
                .get("botId")
                .and_then(Value::as_str)
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
        {
            candidate_bot_ids.push(bid);
        }
    }

    let visible_legacy_channel_ids: HashSet<uuid::Uuid> = if !candidate_channel_ids.is_empty() {
        candidate_channel_ids.sort();
        candidate_channel_ids.dedup();
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT id FROM channels WHERE id = ANY($1) AND kind <> 'bot_side_chat'",
        )
        .bind(&candidate_channel_ids)
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect()
    } else {
        HashSet::new()
    };

    let owned_bots: std::collections::HashMap<uuid::Uuid, i32> = if is_enterprise
        && !candidate_bot_ids.is_empty()
    {
        candidate_bot_ids.sort();
        candidate_bot_ids.dedup();
        sqlx::query_as::<_, (uuid::Uuid, i32)>(
            "SELECT id, ownership_epoch FROM bots WHERE id = ANY($1) AND owner_user_id = $2 AND enterprise_lifecycle = 'active' AND archived_at IS NULL",
        )
        .bind(&candidate_bot_ids)
        .bind(user_id)
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect()
    } else {
        std::collections::HashMap::new()
    };

    events
        .into_iter()
        .filter(|ev| {
            if !matches_device_filter(ev, user_id, device_filter) {
                return false;
            }
            if !supports_parallel_tasks {
                if is_spec023_topic(&ev.topic) {
                    return false;
                }
                if ev.payload.get("channelKind").and_then(Value::as_str) == Some("bot_side_chat") {
                    return false;
                }
                if ev.topic.starts_with("channel.")
                    && ev.topic != botseat_core::event_topics::CHANNEL_DELETED
                    && let Some(cid) = extract_event_channel_id(ev)
                    && !visible_legacy_channel_ids.contains(&cid)
                {
                    return false;
                }
            }
            if is_enterprise && is_spec023_topic(&ev.topic) {
                if let Some(owner) = ev.payload.get("ownerUserId").and_then(Value::as_str)
                    && owner != user_id
                {
                    return false;
                }
                if let Some(bid) = ev
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| uuid::Uuid::parse_str(s).ok())
                {
                    let Some(&cur_epoch) = owned_bots.get(&bid) else {
                        return false;
                    };
                    if let Some(ev_epoch) = ev.payload.get("ownershipEpoch").and_then(Value::as_i64)
                        && ev_epoch as i32 != cur_epoch
                    {
                        return false;
                    }
                }
            }
            true
        })
        .collect()
}

/// `GET /api/v0/events/poll?after=<seq>&waitMs=<0..=25000>`.
pub async fn poll_events(
    Extension(auth): Extension<AuthContext>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventPollQuery>,
) -> ApiResult<Json<Value>> {
    let mut cursor = parse_cursor(query.after.as_deref(), &headers)?;
    let wait_ms = parse_wait_ms(query.wait_ms.as_deref())?;
    let supports_parallel_tasks =
        crate::spec023::client_supports_parallel_tasks(&headers, query.capabilities.as_deref());
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let repo = EventLogRepo::new(state.pool.clone());

    loop {
        let observed = state.wakeup.version();
        match repo.read_public_after(cursor, EVENT_BATCH_LIMIT).await? {
            PublicEventWindow::CursorExpired {
                oldest_available,
                latest_available,
            } => {
                let ev =
                    build_snapshot_required("cursor_expired", oldest_available, latest_available);
                return Ok(Json(json!({ "events": [ev] })));
            }
            PublicEventWindow::CursorAhead {
                oldest_available,
                latest_available,
            } => {
                let ev =
                    build_snapshot_required("cursor_ahead", oldest_available, latest_available);
                return Ok(Json(json!({ "events": [ev] })));
            }
            PublicEventWindow::Events {
                events,
                scanned_through,
            } => {
                let full_batch = events.len() == EVENT_BATCH_LIMIT as usize;
                let events = filter_events_for_client(
                    &state,
                    &auth.user_id,
                    supports_parallel_tasks,
                    None,
                    events,
                )
                .await;
                if !events.is_empty() {
                    let wire: Vec<WireProductEvent> = events.into_iter().map(Into::into).collect();
                    return Ok(Json(json!({ "events": wire })));
                }
                if scanned_through > cursor {
                    cursor = scanned_through;
                    if full_batch {
                        continue;
                    }
                }
            }
        }

        let now = Instant::now();
        if now >= deadline || state.shutdown.is_cancelled() {
            return Ok(Json(json!({ "events": [] })));
        }

        let remaining = deadline - now;
        tokio::select! {
            _ = state.shutdown.cancelled() => return Ok(Json(json!({ "events": [] }))),
            _ = state.wakeup.wait_change(observed, remaining) => {}
        }
    }
}

struct SseLoopState {
    user_id: String,
    state: AppState,
    repo: EventLogRepo,
    cursor: i64,
    sent_connected: bool,
    shutdown: CancellationToken,
    supports_parallel_tasks: bool,
    /// `Some(installationId)` restricts the stream to `notification.deliver` events for one device.
    device_filter: Option<String>,
    _session_guard: Option<LiveSessionStreamGuard>,
}

/// `GET /api/v0/events?after=<seq>` — pull-driven backpressure SSE stream.
/// Only fetches the next batch of up to 64 events when the downstream HTTP socket pulls
/// the next chunk, preventing unbounded memory growth under slow consumers.
/// Registers a child cancellation token in `LiveSessionRegistry` so sign-out immediately closes it.
pub async fn stream_events(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Query(query): Query<EventStreamQuery>,
) -> ApiResult<Response> {
    let cursor = parse_cursor(query.after.as_deref(), &headers)?;
    let supports_parallel_tasks =
        crate::spec023::client_supports_parallel_tasks(&headers, query.capabilities.as_deref());
    Ok(sse_response(
        state,
        auth,
        cursor,
        None,
        supports_parallel_tasks,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationStreamQuery {
    pub installation_id: String,
    pub cursor: Option<String>,
}

/// `GET /api/notification-stream?installationId=&cursor=` — SSE of `notification.deliver`
/// events for one `local_stream` device (Spec 014.1). Without a cursor the stream starts at
/// the current head so old notifications are not replayed.
pub async fn stream_notifications(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Query(query): Query<NotificationStreamQuery>,
) -> ApiResult<Response> {
    let installation_id = query.installation_id.trim().to_owned();
    if installation_id.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "installationId is required",
        ));
    }
    let has_cursor = query
        .cursor
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty())
        || headers.contains_key("last-event-id");
    let cursor = if has_cursor {
        parse_cursor(query.cursor.as_deref(), &headers)?
    } else {
        sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(sequence), 0) FROM events")
            .fetch_one(&state.pool)
            .await?
    };
    Ok(sse_response(
        state,
        auth,
        cursor,
        Some(installation_id),
        true,
    ))
}

fn matches_device_filter(ev: &ProductEvent, user_id: &str, filter: Option<&str>) -> bool {
    match filter {
        None => visible_to(ev, user_id),
        Some(installation_id) => {
            ev.topic == botseat_core::event_topics::NOTIFICATION_DELIVER
                && ev.entity_id.as_deref() == Some(user_id)
                && ev.payload.get("installationId").and_then(Value::as_str) == Some(installation_id)
        }
    }
}

fn sse_response(
    state: AppState,
    auth: AuthContext,
    cursor: i64,
    device_filter: Option<String>,
    supports_parallel_tasks: bool,
) -> Response {
    let repo = EventLogRepo::new(state.pool.clone());
    let shutdown = state.shutdown.child_token();
    let session_guard = auth
        .session_id
        .as_deref()
        .map(|sid| state.live_sessions.register_scoped(sid, shutdown.clone()));

    let init = SseLoopState {
        user_id: auth.user_id,
        state,
        repo,
        cursor,
        sent_connected: false,
        shutdown,
        supports_parallel_tasks,
        device_filter,
        _session_guard: session_guard,
    };

    let body_stream = stream::unfold(init, |mut ctx| async move {
        if !ctx.sent_connected {
            ctx.sent_connected = true;
            return Some((
                Ok::<Bytes, Infallible>(Bytes::from_static(b": connected\n\n")),
                ctx,
            ));
        }

        let keepalive_deadline = Instant::now() + Duration::from_secs(SSE_KEEPALIVE_SECS);

        loop {
            if ctx.shutdown.is_cancelled() {
                return None;
            }

            let observed = ctx.state.wakeup.version();
            match ctx
                .repo
                .read_public_after(ctx.cursor, EVENT_BATCH_LIMIT)
                .await
            {
                Ok(PublicEventWindow::CursorExpired {
                    oldest_available,
                    latest_available,
                }) => {
                    let ev = build_snapshot_required(
                        "cursor_expired",
                        oldest_available,
                        latest_available,
                    );
                    ctx.cursor = latest_available.unwrap_or(0);
                    let frame = format_sse_product_frame(&ev);
                    return Some((Ok(Bytes::from(frame)), ctx));
                }
                Ok(PublicEventWindow::CursorAhead {
                    oldest_available,
                    latest_available,
                }) => {
                    let ev =
                        build_snapshot_required("cursor_ahead", oldest_available, latest_available);
                    ctx.cursor = latest_available.unwrap_or(0);
                    let frame = format_sse_product_frame(&ev);
                    return Some((Ok(Bytes::from(frame)), ctx));
                }
                Ok(PublicEventWindow::Events {
                    events,
                    scanned_through,
                }) => {
                    let full_batch = events.len() == EVENT_BATCH_LIMIT as usize;
                    let events = filter_events_for_client(
                        &ctx.state,
                        &ctx.user_id,
                        ctx.supports_parallel_tasks,
                        ctx.device_filter.as_deref(),
                        events,
                    )
                    .await;
                    if !events.is_empty() {
                        let mut buf = String::with_capacity(events.len() * 256);
                        for ev in events {
                            ctx.cursor = ev.sequence;
                            let wire = WireProductEvent::from(ev);
                            buf.push_str(&format_sse_product_frame(&wire));
                        }
                        if scanned_through > ctx.cursor {
                            ctx.cursor = scanned_through;
                        }
                        return Some((Ok(Bytes::from(buf)), ctx));
                    }
                    if scanned_through > ctx.cursor {
                        ctx.cursor = scanned_through;
                        if full_batch {
                            continue;
                        }
                    }
                }
                Err(err) => {
                    let msg = err.to_core_error().message().to_owned();
                    let payload = json!({ "message": msg }).to_string();
                    let frame = format!("event: stream-error\ndata: {payload}\n\n");
                    tokio::select! {
                        _ = ctx.shutdown.cancelled() => return None,
                        _ = tokio::time::sleep(Duration::from_millis(SSE_ERROR_BACKOFF_MS)) => {}
                    }
                    return Some((Ok(Bytes::from(frame)), ctx));
                }
            }

            let now = Instant::now();
            if now >= keepalive_deadline {
                return Some((Ok(Bytes::from_static(b": keepalive\n\n")), ctx));
            }
            let remaining = keepalive_deadline - now;
            let woke = tokio::select! {
                _ = ctx.shutdown.cancelled() => return None,
                w = ctx.state.wakeup.wait_change(observed, remaining) => w,
            };
            if !woke && Instant::now() >= keepalive_deadline {
                return Some((Ok(Bytes::from_static(b": keepalive\n\n")), ctx));
            }
        }
    });

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::CONNECTION, "keep-alive")
        .header(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        )
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    // Ensure Content-Length is not set for chunked streaming
    resp.headers_mut().remove(header::CONTENT_LENGTH);
    resp
}

fn format_sse_product_frame(ev: &WireProductEvent) -> String {
    let data = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_owned());
    format!("id: {}\nevent: product\ndata: {}\n\n", ev.sequence, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_stream_filter_only_matches_own_device() {
        let ev = |topic: &str, entity: &str, install: &str| ProductEvent {
            sequence: 1,
            topic: topic.to_owned(),
            entity_id: Some(entity.to_owned()),
            payload: json!({ "installationId": install }),
            created_at: Utc::now(),
        };
        let deliver = botseat_core::event_topics::NOTIFICATION_DELIVER;
        assert!(matches_device_filter(
            &ev(deliver, "u1", "d1"),
            "u1",
            Some("d1")
        ));
        assert!(!matches_device_filter(
            &ev(deliver, "u1", "d2"),
            "u1",
            Some("d1")
        ));
        assert!(!matches_device_filter(
            &ev(deliver, "u2", "d1"),
            "u1",
            Some("d1")
        ));
        assert!(!matches_device_filter(
            &ev("channel.message.created", "u1", "d1"),
            "u1",
            Some("d1")
        ));
        // Generic stream: notification.deliver only visible to its user.
        assert!(matches_device_filter(&ev(deliver, "u1", "d1"), "u1", None));
        assert!(!matches_device_filter(&ev(deliver, "u2", "d1"), "u1", None));
    }

    #[test]
    fn parses_valid_and_rejects_invalid_cursor_and_wait_ms() {
        assert_eq!(parse_cursor(None, &HeaderMap::new()).unwrap(), 0);
        assert_eq!(parse_cursor(Some("42"), &HeaderMap::new()).unwrap(), 42);

        let mut h = HeaderMap::new();
        h.insert("last-event-id", HeaderValue::from_static("99"));
        assert_eq!(parse_cursor(None, &h).unwrap(), 99);
        assert_eq!(parse_cursor(Some("10"), &h).unwrap(), 10);

        assert!(parse_cursor(Some("-1"), &HeaderMap::new()).is_err());
        assert!(parse_cursor(Some("abc"), &HeaderMap::new()).is_err());

        assert_eq!(parse_wait_ms(None).unwrap(), 25_000);
        assert_eq!(parse_wait_ms(Some("0")).unwrap(), 0);
        assert_eq!(parse_wait_ms(Some("25000")).unwrap(), 25_000);
        assert!(parse_wait_ms(Some("25001")).is_err());
        assert!(parse_wait_ms(Some("-5")).is_err());
    }
}
