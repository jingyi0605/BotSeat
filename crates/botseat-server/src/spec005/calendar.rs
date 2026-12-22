//! HTTP handlers for `FP-037` Unified Schedule (`/api/v0/schedule`), Read-only External Calendar
//! overlay, Read-only ICS Feeds (`/api/v0/calendar/feeds*` & `/calendar/feed/<token>.ics`),
//! Capabilities, and CalDAV Sync Accounts (`/api/v0/calendar/sync-accounts*`).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::calendar::{
    ICS_WINDOW_FUTURE_DAYS, ICS_WINDOW_PAST_DAYS, TimeItemKind, render_icalendar_feed,
};
use botseat_core::ids::sha256_hex;
use botseat_db::{ScheduleFilter, Spec005CalendarRepo};
use chrono::{DateTime, Duration, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Simple sliding-window 60-second rate limiter with periodic bucket GC
/// for public ICS feeds and CalDAV endpoints (`P1-3`).
pub struct SlidingRateLimiter {
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
    ops: AtomicU64,
}

impl Default for SlidingRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl SlidingRateLimiter {
    pub fn new() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            ops: AtomicU64::new(0),
        }
    }

    fn maybe_sweep_locked(&self, guard: &mut HashMap<String, VecDeque<Instant>>, cutoff: Instant) {
        let count = self.ops.fetch_add(1, Ordering::Relaxed);
        if count % 128 == 0 || guard.len() > 256 {
            guard.retain(|_, q| {
                while q.front().is_some_and(|&ts| ts < cutoff) {
                    q.pop_front();
                }
                !q.is_empty()
            });
        }
    }

    /// Check whether `key` has already reached `max_per_minute` within the last 60 seconds
    /// without recording a new event.
    pub fn is_limited(&self, key: &str, max_per_minute: usize) -> bool {
        let now = Instant::now();
        let cutoff = now - std::time::Duration::from_secs(60);
        let mut guard = self.buckets.lock().unwrap();
        self.maybe_sweep_locked(&mut guard, cutoff);
        let Some(q) = guard.get_mut(key) else {
            return false;
        };
        while q.front().is_some_and(|&ts| ts < cutoff) {
            q.pop_front();
        }
        let limited = q.len() >= max_per_minute;
        if q.is_empty() {
            guard.remove(key);
        }
        limited
    }

    /// Record an event for `key` and return the current count in the 60-second window.
    pub fn record(&self, key: &str) -> usize {
        let now = Instant::now();
        let cutoff = now - std::time::Duration::from_secs(60);
        let mut guard = self.buckets.lock().unwrap();
        self.maybe_sweep_locked(&mut guard, cutoff);
        let q = guard.entry(key.to_owned()).or_default();
        while q.front().is_some_and(|&ts| ts < cutoff) {
            q.pop_front();
        }
        q.push_back(now);
        q.len()
    }

    pub fn check_and_record(&self, key: &str, max_per_minute: usize) -> bool {
        let now = Instant::now();
        let cutoff = now - std::time::Duration::from_secs(60);
        let mut guard = self.buckets.lock().unwrap();
        self.maybe_sweep_locked(&mut guard, cutoff);
        let q = guard.entry(key.to_owned()).or_default();
        while q.front().is_some_and(|&ts| ts < cutoff) {
            q.pop_front();
        }
        if q.len() >= max_per_minute {
            return false;
        }
        q.push_back(now);
        true
    }
}

/// Generate a 43-character URL-safe base64 token (32 CSPRNG random bytes, no padding).
/// Fails closed if OS CSPRNG returns an error (never produces an all-zero token) (`P1-3`).
pub fn generate_43_char_token() -> ApiResult<String> {
    let mut buf = [0u8; 32];
    SystemRandom::new().fill(&mut buf).map_err(|_| {
        ApiError::custom(
            StatusCode::INTERNAL_SERVER_ERROR,
            "csprng_failed",
            "Failed to generate cryptographically secure random token",
            false,
        )
    })?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn is_insecure_public_transport(headers: &HeaderMap) -> bool {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    if proto.eq_ignore_ascii_case("https") {
        return false;
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    let hostname = host.split(':').next().unwrap_or(host);
    let is_local_or_private = hostname == "localhost"
        || hostname == "127.0.0.1"
        || hostname == "::1"
        || hostname.starts_with("10.")
        || hostname.starts_with("192.168.")
        || hostname.starts_with("100.")
        || hostname.starts_with("172.16.")
        || hostname.ends_with(".local")
        || hostname.ends_with(".ts.net");
    !is_local_or_private
}

// ----------------------------------------------------------------------------
// Unified Schedule View (`GET /api/v0/schedule`) & External Overlay
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleQuery {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub kinds: Option<String>,
    pub bot_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    #[serde(default)]
    pub mine: bool,
    #[serde(default)]
    pub include_overdue: bool,
}

pub async fn get_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ScheduleQuery>,
) -> ApiResult<Json<Value>> {
    let now = Utc::now();
    let from = q.from.unwrap_or_else(|| now - Duration::days(7));
    let to = q.to.unwrap_or_else(|| now + Duration::days(30));

    let kinds = q.kinds.as_deref().map(|csv| {
        csv.split(',')
            .filter_map(TimeItemKind::parse)
            .collect::<BTreeSet<_>>()
    });

    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let items = repo
        .aggregate_schedule(&ScheduleFilter {
            owner_id: auth.user_id,
            from,
            to,
            kinds,
            bot_id: q.bot_id,
            outcome_id: q.outcome_id,
            mine_only: q.mine,
            include_overdue: q.include_overdue,
            for_external_export: false,
        })
        .await;

    Ok(Json(json!({
        "from": from,
        "to": to,
        "items": items,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalScheduleQuery {
    pub connection_id: Option<String>,
}

pub async fn get_external_calendars(
    Query(q): Query<ExternalScheduleQuery>,
) -> ApiResult<Json<Value>> {
    if let Some(ref cid) = q.connection_id
        && Uuid::parse_str(cid.trim()).is_err()
    {
        return Err(ApiError::bad_request(
            "invalid_connection_id",
            "connectionId must be a valid UUID",
        ));
    }
    Ok(Json(json!({ "calendars": [] })))
}

pub async fn get_external_schedule_events(
    Query(q): Query<ExternalScheduleQuery>,
) -> ApiResult<Json<Value>> {
    let cid = q
        .connection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("invalid_connection_id", "connectionId UUID is required")
        })?;
    if Uuid::parse_str(cid).is_err() {
        return Err(ApiError::bad_request(
            "invalid_connection_id",
            "connectionId must be a valid UUID",
        ));
    }
    // Read-only overlay; never written back or exported via ICS/CalDAV
    Ok(Json(json!({
        "connectionId": cid,
        "readOnly": true,
        "items": [],
    })))
}

// ----------------------------------------------------------------------------
// Read-Only ICS Feeds (`/api/v0/calendar/feeds*` & `/calendar/feed/<token>.ics`)
// ----------------------------------------------------------------------------

pub async fn list_calendar_feeds(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let feeds = repo.list_calendar_feeds(&auth.user_id).await?;
    Ok(Json(json!({ "feeds": feeds })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateCalendarFeedRequest {
    pub name: String,
    pub kinds: Option<Vec<String>>,
    #[serde(default)]
    pub include_links: bool,
}

pub async fn create_calendar_feed(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateCalendarFeedRequest>,
) -> ApiResult<Response> {
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Feed name is required",
        ));
    }
    let filtered_kinds: Vec<String> = req
        .kinds
        .unwrap_or_default()
        .into_iter()
        .filter(|k| k != "external_event" && k != "group_task")
        .collect();
    let scope = json!({
        "kinds": filtered_kinds,
        "includeLinks": req.include_links,
    });

    let token = generate_43_char_token()?;
    debug_assert_eq!(token.len(), 43);
    let token_hash = sha256_hex(token.as_bytes());

    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let feed = repo
        .create_calendar_feed(&auth.user_id, &req.name, &token_hash, &scope)
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "feed": feed,
            "token": token,
            "feedPath": format!("/calendar/feed/{token}.ics"),
        })),
    )
        .into_response())
}

pub async fn rotate_calendar_feed(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(feed_id): Path<Uuid>,
) -> ApiResult<Response> {
    let token = generate_43_char_token()?;
    let token_hash = sha256_hex(token.as_bytes());
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let feed = repo
        .rotate_calendar_feed(&auth.user_id, feed_id, &token_hash)
        .await?
        .ok_or_else(|| ApiError::not_found("calendar_feed_not_found", "Calendar feed not found"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "feed": feed,
            "token": token,
            "feedPath": format!("/calendar/feed/{token}.ics"),
        })),
    )
        .into_response())
}

pub async fn delete_calendar_feed(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(feed_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    if !repo.revoke_calendar_feed(&auth.user_id, feed_id).await? {
        return Err(ApiError::not_found(
            "calendar_feed_not_found",
            "Calendar feed not found",
        ));
    }
    Ok(Json(json!({ "ok": true, "id": feed_id })))
}

/// Public unauthenticated read-only ICS feed (`GET /calendar/feed/<43-char-token>.ics`).
/// Sets `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, enforces 429 rate limiting,
/// renders `-30d..+180d` window excluding `external_event` and `group_task`.
pub async fn get_public_ics_feed(
    State(state): State<AppState>,
    Path(token_ics): Path<String>,
) -> ApiResult<Response> {
    let token = token_ics
        .strip_suffix(".ics")
        .ok_or_else(|| ApiError::not_found("calendar_feed_not_found", "Calendar feed not found"))?;
    if token.len() != 43 {
        return Err(ApiError::not_found(
            "calendar_feed_not_found",
            "Calendar feed not found",
        ));
    }

    let token_hash = sha256_hex(token.as_bytes());
    if !state
        .spec005
        .ics_rate_limiter
        .check_and_record(&format!("ics:{token_hash}"), 60)
    {
        let mut resp = ApiError::rate_limited("ICS feed rate limit exceeded").into_response();
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        return Ok(resp);
    }

    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let feed = repo
        .find_active_feed_by_token_hash(&token_hash)
        .await?
        .ok_or_else(|| ApiError::not_found("calendar_feed_not_found", "Calendar feed not found"))?;

    let kinds: Option<BTreeSet<TimeItemKind>> = feed
        .scope
        .get("kinds")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(TimeItemKind::parse)
                .collect()
        });
    let include_links = feed
        .scope
        .get("includeLinks")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let now = Utc::now();
    let items = repo
        .aggregate_schedule(&ScheduleFilter {
            owner_id: feed.owner_id,
            from: now - Duration::days(ICS_WINDOW_PAST_DAYS),
            to: now + Duration::days(ICS_WINDOW_FUTURE_DAYS),
            kinds,
            bot_id: None,
            outcome_id: None,
            mine_only: false,
            include_overdue: true,
            for_external_export: true,
        })
        .await;

    let ics = render_icalendar_feed(&feed.name, &items, include_links);
    let mut resp = (StatusCode::OK, ics).into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/calendar; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(resp)
}

// ----------------------------------------------------------------------------
// Calendar Capabilities & CalDAV Sync Account Management (`FP-037`)
// ----------------------------------------------------------------------------

pub async fn get_calendar_capabilities() -> Json<Value> {
    Json(json!({
        "feeds": true,
        "syncAccounts": true,
        "writeBackKinds": [
            "goal_due",
            "work_item",
            "human_task",
            "todo",
            "scheduled_once"
        ],
    }))
}

pub async fn list_sync_accounts(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let accounts = repo.list_sync_accounts(&auth.user_id).await?;
    let insecure = is_insecure_public_transport(&headers);
    let views: Vec<Value> = accounts
        .into_iter()
        .map(|a| format_sync_account_view(&a, insecure))
        .collect();
    Ok(Json(json!({
        "accounts": views,
        "insecureTransport": insecure,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSyncAccountRequest {
    pub label: Option<String>,
    pub kinds: Option<Vec<String>>,
    #[serde(default)]
    pub include_tasks: bool,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub include_links: bool,
}

pub async fn create_sync_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<CreateSyncAccountRequest>,
) -> ApiResult<Response> {
    let username = format!("bs_{}", &Uuid::now_v7().simple().to_string()[..12]);
    let password = generate_43_char_token()?;
    let secret_hash = sha256_hex(password.as_bytes());

    let kinds: Vec<String> = req
        .kinds
        .unwrap_or_else(|| {
            vec![
                "goal_due".to_owned(),
                "work_item".to_owned(),
                "human_task".to_owned(),
                "todo".to_owned(),
                "scheduled_once".to_owned(),
                "routine_run".to_owned(),
            ]
        })
        .into_iter()
        .filter(|k| k != "external_event" && k != "group_task")
        .collect();

    let props = json!({
        "kinds": kinds,
        "includeTasks": req.include_tasks,
        "writable": req.writable,
        "includeLinks": req.include_links,
    });

    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let account = repo
        .create_sync_account(
            &auth.user_id,
            &username,
            &secret_hash,
            req.label.as_deref(),
            &props,
        )
        .await?;
    let insecure = is_insecure_public_transport(&headers);

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "account": format_sync_account_view(&account, insecure),
            "username": account.username,
            "password": password, // returned ONCE at creation
            "caldavUrl": "/caldav/",
            "insecureTransport": insecure,
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchSyncAccountRequest {
    pub label: Option<String>,
    pub kinds: Option<Vec<String>>,
    pub include_tasks: Option<bool>,
    pub writable: Option<bool>,
    pub include_links: Option<bool>,
}

pub async fn patch_sync_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(account_id): Path<Uuid>,
    Json(req): Json<PatchSyncAccountRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let existing = repo
        .list_sync_accounts(&auth.user_id)
        .await?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| {
            ApiError::not_found("sync_account_not_found", "CalDAV sync account not found")
        })?;

    let mut props = existing
        .client_props
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(kinds) = req.kinds {
        let filtered: Vec<String> = kinds
            .into_iter()
            .filter(|k| k != "external_event" && k != "group_task")
            .collect();
        props.insert("kinds".to_owned(), json!(filtered));
    }
    if let Some(it) = req.include_tasks {
        props.insert("includeTasks".to_owned(), json!(it));
    }
    if let Some(w) = req.writable {
        props.insert("writable".to_owned(), json!(w));
    }
    if let Some(il) = req.include_links {
        props.insert("includeLinks".to_owned(), json!(il));
    }

    let updated = repo
        .update_sync_account(
            &auth.user_id,
            account_id,
            req.label.as_deref(),
            Some(&Value::Object(props)),
        )
        .await?
        .ok_or_else(|| {
            ApiError::not_found("sync_account_not_found", "CalDAV sync account not found")
        })?;

    state.spec005.caldav.invalidate_account_cache(account_id);
    let insecure = is_insecure_public_transport(&headers);
    Ok(Json(json!({
        "account": format_sync_account_view(&updated, insecure),
    })))
}

pub async fn rotate_sync_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(account_id): Path<Uuid>,
) -> ApiResult<Response> {
    let new_password = generate_43_char_token()?;
    let new_hash = sha256_hex(new_password.as_bytes());
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let updated = repo
        .rotate_sync_account_secret(&auth.user_id, account_id, &new_hash)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("sync_account_not_found", "CalDAV sync account not found")
        })?;
    state.spec005.caldav.invalidate_account_cache(account_id);
    let insecure = is_insecure_public_transport(&headers);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "account": format_sync_account_view(&updated, insecure),
            "username": updated.username,
            "password": new_password, // returned ONCE at rotation
        })),
    )
        .into_response())
}

pub async fn delete_sync_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(account_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    if !repo.revoke_sync_account(&auth.user_id, account_id).await? {
        return Err(ApiError::not_found(
            "sync_account_not_found",
            "CalDAV sync account not found",
        ));
    }
    state.spec005.caldav.invalidate_account_cache(account_id);
    Ok(Json(json!({ "ok": true, "id": account_id })))
}

fn format_sync_account_view(
    account: &botseat_core::models::CalendarSyncAccount,
    insecure: bool,
) -> Value {
    json!({
        "id": account.id,
        "username": account.username,
        "label": account.label,
        "kinds": account.client_props.get("kinds").cloned().unwrap_or_else(|| json!([])),
        "includeTasks": account.client_props.get("includeTasks").and_then(Value::as_bool).unwrap_or(false),
        "writable": account.client_props.get("writable").and_then(Value::as_bool).unwrap_or(false),
        "includeLinks": account.client_props.get("includeLinks").and_then(Value::as_bool).unwrap_or(false),
        "lastUsedAt": account.last_used_at,
        "createdAt": account.created_at,
        "insecureTransport": insecure,
    })
}
