//! Full RFC 4918 / RFC 4791 CalDAV bidirectional synchronization service (`FP-037`):
//! - `/.well-known/caldav` (`301 -> /caldav/`)
//! - `/caldav/{,principals/:id/,calendars/:id/,calendars/:id/{events,tasks}/[<name>.ics]}`
//! - Mandatory constant-time HTTP Basic auth (EVEN when `auth_mode = disabled`)
//! - 3D rate limiter: 600/min per account, 20/min per IP, 10/min per username
//! - 5-second per-account window cache with immediate invalidation on writes
//! - `OPTIONS`, `PROPFIND` (Depth 0/1), `REPORT` (`calendar-query` / `calendar-multiget`),
//!   `GET`/`HEAD`, `PUT` (with `If-Match` `412` & full write-back matrix), `DELETE`
//! - `X-BotSeat-Truncated: true` when window exceeds 1,000 items

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::calendar::{
    CALDAV_MAX_WINDOW_ITEMS, CalDavCollectionKind, CalDavReportRequest, ICS_WINDOW_FUTURE_DAYS,
    ICS_WINDOW_PAST_DAYS, ParsedIcalTime, TimeItem, TimeItemKind, build_caldav_error_xml,
    build_multistatus_xml, compute_collection_ctag, compute_resource_etag, evaluate_caldav_delete,
    evaluate_caldav_put, parse_caldav_report, parse_icalendar, parse_propfind_request,
    render_single_component_ics, stable_ical_uid, xml_escape,
};
use botseat_core::ids::sha256_hex;
use botseat_core::models::CalendarSyncAccount;
use botseat_core::routine::constant_time_eq_bytes;
use botseat_db::{CalDavWriteBackPrecondition, DbError, ScheduleFilter, Spec005CalendarRepo};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use uuid::Uuid;

use crate::config::AccessMode;
use crate::spec005::calendar::SlidingRateLimiter;
use crate::state::AppState;

const CALDAV_CACHE_TTL: StdDuration = StdDuration::from_secs(5);
const CALDAV_RATE_ACCOUNT_PER_MIN: usize = 600;
const CALDAV_RATE_IP_PER_MIN: usize = 20;
const CALDAV_RATE_USER_PER_MIN: usize = 10;

#[derive(Clone)]
pub struct RenderedCalDavResource {
    pub item: TimeItem,
    pub uid: String,
    pub href_name: String,
    pub ics: String,
    pub etag: String,
}

#[derive(Clone)]
struct CachedCollectionWindow {
    computed_at: Instant,
    truncated: bool,
    ctag: String,
    resources: Vec<RenderedCalDavResource>,
}

/// Shared CalDAV protocol state (3D rate limiters + 5-second per-account collection cache).
pub struct CalDavState {
    rate_limiter: SlidingRateLimiter,
    cache: Mutex<HashMap<(Uuid, bool), CachedCollectionWindow>>,
}

impl Default for CalDavState {
    fn default() -> Self {
        Self::new()
    }
}

impl CalDavState {
    pub fn new() -> Self {
        Self {
            rate_limiter: SlidingRateLimiter::new(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn invalidate_account_cache(&self, account_id: Uuid) {
        let mut guard = self.cache.lock().unwrap();
        guard.remove(&(account_id, false));
        guard.remove(&(account_id, true));
    }

    fn get_cached(&self, account_id: Uuid, is_tasks: bool) -> Option<CachedCollectionWindow> {
        let guard = self.cache.lock().unwrap();
        guard
            .get(&(account_id, is_tasks))
            .filter(|c| c.computed_at.elapsed() < CALDAV_CACHE_TTL)
            .cloned()
    }

    fn put_cached(&self, account_id: Uuid, is_tasks: bool, entry: CachedCollectionWindow) {
        let mut guard = self.cache.lock().unwrap();
        guard.insert((account_id, is_tasks), entry);
    }
}

/// `GET` / `PROPFIND` `/.well-known/caldav` -> `301 Moved Permanently` to `/caldav/`.
pub async fn well_known_caldav_redirect() -> Response {
    let mut resp = StatusCode::MOVED_PERMANENTLY.into_response();
    resp.headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/caldav/"));
    resp
}

/// Dispatch `/caldav` (root).
pub async fn caldav_root_handler(State(state): State<AppState>, req: Request) -> Response {
    dispatch_caldav(state, String::new(), req).await
}

/// Dispatch `/caldav/{*path}`.
pub async fn caldav_subpath_handler(
    State(state): State<AppState>,
    Path(subpath): Path<String>,
    req: Request,
) -> Response {
    dispatch_caldav(state, subpath, req).await
}

async fn dispatch_caldav(state: AppState, subpath: String, req: Request) -> Response {
    // Spec 017: enforce `calendar.allow_caldav` & `calendar.allow_caldav_writeback` at runtime.
    let is_write = matches!(
        *req.method(),
        axum::http::Method::PUT | axum::http::Method::DELETE | axum::http::Method::POST
    );
    let cal_op = if is_write {
        botseat_core::enterprise::CalendarPolicyOp::CalDavWrite
    } else {
        botseat_core::enterprise::CalendarPolicyOp::CalDavRead
    };
    if state
        .enterprise_policy
        .check_calendar(state.config.is_enterprise(), cal_op)
        .is_err()
    {
        return caldav_xml_error(StatusCode::FORBIDDEN, "D:need-privileges");
    }
    let method = req.method().clone();
    let headers = req.headers().clone();

    // Handle CORS / DAV capability discovery `OPTIONS`
    if method == Method::OPTIONS {
        return options_response();
    }

    // 1. Mandatory HTTP Basic Auth (ALWAYS enforced even when `auth_mode = disabled`!)
    //    P1-3: Trust `X-Forwarded-For` ONLY when running behind a configured proxy/tailscale;
    //    default to connection peer IP (`ConnectInfo<SocketAddr>`).
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    let client_ip = if state.config.access_mode != AccessMode::Direct {
        headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or(peer_ip)
    } else {
        peer_ip
    };

    let ip_fail_key = format!("caldav:ip_fail:{client_ip}");

    // Check IP failure lockout BEFORE inspecting credentials or touching DB (`P1-3`)
    if state
        .spec005
        .caldav
        .rate_limiter
        .is_limited(&ip_fail_key, CALDAV_RATE_IP_PER_MIN)
    {
        return rate_limited_caldav_response();
    }

    let Some((username, password)) = parse_basic_auth(&headers) else {
        if state.spec005.caldav.rate_limiter.record(&ip_fail_key) > CALDAV_RATE_IP_PER_MIN {
            return rate_limited_caldav_response();
        }
        return unauthorized_caldav_response();
    };

    let user_fail_key = format!("caldav:user_fail:{username}");
    let user_req_key = format!("caldav:user_req:{username}");

    // Check username failure lockout AND 600/min account cap BEFORE verifying password (`P1-3`):
    // prevents brute-force bypass even if an attacker hits the right password after lockout!
    if state
        .spec005
        .caldav
        .rate_limiter
        .is_limited(&user_fail_key, CALDAV_RATE_USER_PER_MIN)
        || !state
            .spec005
            .caldav
            .rate_limiter
            .check_and_record(&user_req_key, CALDAV_RATE_ACCOUNT_PER_MIN)
    {
        return rate_limited_caldav_response();
    }

    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let candidate_hash = sha256_hex(password.as_bytes());
    let dummy_hash = sha256_hex(b"botseat-caldav-constant-time-dummy-secret");

    let account_opt = repo
        .find_sync_account_by_username(&username)
        .await
        .ok()
        .flatten();

    let (stored_hash, is_active) = match &account_opt {
        Some(acc) => (acc.secret_hash.as_str(), acc.revoked_at.is_none()),
        None => (dummy_hash.as_str(), false),
    };
    let hash_matches = constant_time_eq_bytes(candidate_hash.as_bytes(), stored_hash.as_bytes());
    if !is_active || !hash_matches {
        // Equal-time failure recording across IP (20/min) and username (10/min)
        let ip_cnt = state.spec005.caldav.rate_limiter.record(&ip_fail_key);
        let user_cnt = state.spec005.caldav.rate_limiter.record(&user_fail_key);
        if ip_cnt > CALDAV_RATE_IP_PER_MIN || user_cnt > CALDAV_RATE_USER_PER_MIN {
            return rate_limited_caldav_response();
        }
        return unauthorized_caldav_response();
    }

    let account = account_opt.unwrap();

    let _ = repo.touch_sync_account_used(account.id).await;

    // Parse body bytes (cap 512 KiB)
    let body_bytes = match axum::body::to_bytes(req.into_body(), 512 * 1024).await {
        Ok(b) => b,
        Err(_) => return caldav_xml_error(StatusCode::BAD_REQUEST, "D:bad-request"),
    };

    // Normalize path segments under `/caldav/`
    let clean = subpath.trim_matches('/');
    let segments: Vec<&str> = if clean.is_empty() {
        Vec::new()
    } else {
        clean.split('/').collect()
    };

    let depth = headers
        .get("depth")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("0")
        .trim()
        .to_owned();

    match segments.as_slice() {
        // `/caldav/` — service root discovery
        [] => match method.as_str() {
            "PROPFIND" => handle_propfind_root(&account, &body_bytes),
            _ => caldav_xml_error(StatusCode::METHOD_NOT_ALLOWED, "D:method-not-allowed"),
        },
        // `/caldav/principals/:id/`
        ["principals", id_str] => {
            if *id_str != account.id.to_string() {
                return StatusCode::NOT_FOUND.into_response();
            }
            match method.as_str() {
                "PROPFIND" => handle_propfind_principal(&account, &body_bytes),
                _ => caldav_xml_error(StatusCode::METHOD_NOT_ALLOWED, "D:method-not-allowed"),
            }
        }
        // `/caldav/calendars/:id/` — calendar home set
        ["calendars", id_str] => {
            if *id_str != account.id.to_string() {
                return StatusCode::NOT_FOUND.into_response();
            }
            match method.as_str() {
                "PROPFIND" => handle_propfind_home(&state, &account, &depth, &body_bytes).await,
                _ => caldav_xml_error(StatusCode::METHOD_NOT_ALLOWED, "D:method-not-allowed"),
            }
        }
        // `/caldav/calendars/:id/{events|tasks}/`
        ["calendars", id_str, coll_name] => {
            if *id_str != account.id.to_string() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let Some(coll) = parse_collection(&account, coll_name) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            match method.as_str() {
                "PROPFIND" => {
                    handle_propfind_collection(&state, &account, coll, &depth, &body_bytes).await
                }
                "REPORT" => handle_report_collection(&state, &account, coll, &body_bytes).await,
                _ => caldav_xml_error(StatusCode::METHOD_NOT_ALLOWED, "D:method-not-allowed"),
            }
        }
        // `/caldav/calendars/:id/{events|tasks}/<resource>.ics`
        ["calendars", id_str, coll_name, resource_name] => {
            if *id_str != account.id.to_string() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let Some(coll) = parse_collection(&account, coll_name) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            match method.as_str() {
                "GET" | "HEAD" => {
                    handle_get_resource(
                        &state,
                        &account,
                        coll,
                        resource_name,
                        method == Method::HEAD,
                    )
                    .await
                }
                "PUT" => {
                    handle_put_resource(
                        &state,
                        &account,
                        coll,
                        resource_name,
                        &headers,
                        &body_bytes,
                    )
                    .await
                }
                "DELETE" => {
                    handle_delete_resource(&state, &account, coll, resource_name, &headers).await
                }
                _ => caldav_xml_error(StatusCode::METHOD_NOT_ALLOWED, "D:method-not-allowed"),
            }
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

fn parse_collection(account: &CalendarSyncAccount, name: &str) -> Option<CalDavCollectionKind> {
    match name {
        "events" => Some(CalDavCollectionKind::Events),
        "tasks" => {
            let include_tasks = account
                .client_props
                .get("includeTasks")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if include_tasks {
                Some(CalDavCollectionKind::Tasks)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn collection_path(account: &CalendarSyncAccount, coll: CalDavCollectionKind) -> String {
    let seg = match coll {
        CalDavCollectionKind::Events => "events",
        CalDavCollectionKind::Tasks => "tasks",
    };
    format!("/caldav/calendars/{}/{seg}/", account.id)
}

async fn load_or_compute_collection(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
) -> CachedCollectionWindow {
    let is_tasks = coll == CalDavCollectionKind::Tasks;
    if let Some(cached) = state.spec005.caldav.get_cached(account.id, is_tasks) {
        return cached;
    }
    let window = compute_collection_uncached(state, account, coll).await;
    state
        .spec005
        .caldav
        .put_cached(account.id, is_tasks, window.clone());
    window
}

/// Compute a fresh collection snapshot directly from PG17 bypassing the 5-second read cache (`P1-4`).
async fn compute_collection_uncached(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
) -> CachedCollectionWindow {
    let is_tasks = coll == CalDavCollectionKind::Tasks;
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let configured_kinds: Option<BTreeSet<TimeItemKind>> = account
        .client_props
        .get("kinds")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(TimeItemKind::parse)
                .collect()
        });

    let kinds = if is_tasks {
        let mut s = BTreeSet::new();
        s.insert(TimeItemKind::Todo);
        Some(s)
    } else {
        configured_kinds
    };

    let include_links = account
        .client_props
        .get("includeLinks")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let now = Utc::now();
    let mut items = repo
        .aggregate_schedule(&ScheduleFilter {
            owner_id: account.owner_id.clone(),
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

    let truncated = items.len() > CALDAV_MAX_WINDOW_ITEMS;
    if truncated {
        items.truncate(CALDAV_MAX_WINDOW_ITEMS);
    }

    // Build lookup of per-account client extras and clientUid overrides
    let mut extras_by_item: HashMap<String, (Option<String>, Value)> = HashMap::new();
    if let Some(arr) = account.resources.as_array() {
        for entry in arr {
            if let Some(item_id) = entry.get("itemId").and_then(Value::as_str) {
                let cuid = entry
                    .get("clientUid")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let extras = entry.get("clientExtras").cloned().unwrap_or(Value::Null);
                extras_by_item.insert(item_id.to_owned(), (cuid, extras));
            }
        }
    }

    let mut resources = Vec::with_capacity(items.len());
    let mut ctag_pairs = Vec::with_capacity(items.len());
    for item in items {
        let (cuid_opt, extras_val) = extras_by_item
            .get(&item.id)
            .cloned()
            .unwrap_or((None, Value::Null));
        let uid = cuid_opt
            .clone()
            .unwrap_or_else(|| stable_ical_uid(&item.id));
        let extras_ref = if extras_val.is_object() {
            Some(&extras_val)
        } else {
            None
        };
        let ics =
            render_single_component_ics(&item, is_tasks, Some(&uid), include_links, extras_ref);
        let etag = compute_resource_etag(&ics);
        let href_name = format!("{}.ics", sanitize_href_filename(&uid));
        ctag_pairs.push((uid.clone(), etag.clone()));
        resources.push(RenderedCalDavResource {
            item,
            uid,
            href_name,
            ics,
            etag,
        });
    }

    let ctag = compute_collection_ctag(&ctag_pairs);
    CachedCollectionWindow {
        computed_at: Instant::now(),
        truncated,
        ctag,
        resources,
    }
}

fn sanitize_href_filename(uid: &str) -> String {
    uid.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | ':') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// ----------------------------------------------------------------------------
// PROPFIND & REPORT Handlers
// ----------------------------------------------------------------------------

fn handle_propfind_root(account: &CalendarSyncAccount, body: &Bytes) -> Response {
    let body_str = std::str::from_utf8(body).unwrap_or("");
    if parse_propfind_request(body_str).is_err() {
        return caldav_xml_error(StatusCode::BAD_REQUEST, "D:valid-propfind");
    }
    let principal = format!("/caldav/principals/{}/", account.id);
    let xml = build_multistatus_xml(&[format!(
        r#"  <D:response>
    <D:href>/caldav/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/></D:resourcetype>
        <D:current-user-principal><D:href>{principal}</D:href></D:current-user-principal>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#
    )]);
    multistatus_response(xml, false)
}

fn handle_propfind_principal(account: &CalendarSyncAccount, body: &Bytes) -> Response {
    let body_str = std::str::from_utf8(body).unwrap_or("");
    if parse_propfind_request(body_str).is_err() {
        return caldav_xml_error(StatusCode::BAD_REQUEST, "D:valid-propfind");
    }
    let principal = format!("/caldav/principals/{}/", account.id);
    let home = format!("/caldav/calendars/{}/", account.id);
    let display = xml_escape(account.label.as_deref().unwrap_or(&account.username));
    let xml = build_multistatus_xml(&[format!(
        r#"  <D:response>
    <D:href>{principal}</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:principal/></D:resourcetype>
        <D:displayname>{display}</D:displayname>
        <D:principal-url><D:href>{principal}</D:href></D:principal-url>
        <C:calendar-home-set><D:href>{home}</D:href></C:calendar-home-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#
    )]);
    multistatus_response(xml, false)
}

async fn handle_propfind_home(
    state: &AppState,
    account: &CalendarSyncAccount,
    depth: &str,
    body: &Bytes,
) -> Response {
    let body_str = std::str::from_utf8(body).unwrap_or("");
    if parse_propfind_request(body_str).is_err() {
        return caldav_xml_error(StatusCode::BAD_REQUEST, "D:valid-propfind");
    }
    let home = format!("/caldav/calendars/{}/", account.id);
    let mut responses = vec![format!(
        r#"  <D:response>
    <D:href>{home}</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/></D:resourcetype>
        <D:displayname>BotSeat Calendars</D:displayname>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#
    )];

    let mut truncated = false;
    if depth != "0" {
        let ev_win = load_or_compute_collection(state, account, CalDavCollectionKind::Events).await;
        truncated |= ev_win.truncated;
        responses.push(render_collection_propfind_entry(
            account,
            CalDavCollectionKind::Events,
            &ev_win.ctag,
        ));
        if account
            .client_props
            .get("includeTasks")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let task_win =
                load_or_compute_collection(state, account, CalDavCollectionKind::Tasks).await;
            truncated |= task_win.truncated;
            responses.push(render_collection_propfind_entry(
                account,
                CalDavCollectionKind::Tasks,
                &task_win.ctag,
            ));
        }
    }

    multistatus_response(build_multistatus_xml(&responses), truncated)
}

async fn handle_propfind_collection(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    depth: &str,
    body: &Bytes,
) -> Response {
    let body_str = std::str::from_utf8(body).unwrap_or("");
    if parse_propfind_request(body_str).is_err() {
        return caldav_xml_error(StatusCode::BAD_REQUEST, "D:valid-propfind");
    }

    let window = load_or_compute_collection(state, account, coll).await;
    let mut responses = vec![render_collection_propfind_entry(
        account,
        coll,
        &window.ctag,
    )];
    let base = collection_path(account, coll);

    if depth != "0" {
        for res in &window.resources {
            responses.push(format!(
                r#"  <D:response>
    <D:href>{base}{}</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>{}</D:getetag>
        <D:getcontenttype>text/calendar; charset=utf-8</D:getcontenttype>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#,
                xml_escape(&res.href_name),
                xml_escape(&res.etag),
            ));
        }
    }

    multistatus_response(build_multistatus_xml(&responses), window.truncated)
}

fn render_collection_propfind_entry(
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    ctag: &str,
) -> String {
    let href = collection_path(account, coll);
    let (display_name, comp_name) = match coll {
        CalDavCollectionKind::Events => ("BotSeat Schedule", "VEVENT"),
        CalDavCollectionKind::Tasks => ("BotSeat Tasks", "VTODO"),
    };
    let writable = account
        .client_props
        .get("writable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let privileges = if writable {
        "<D:privilege><D:read/></D:privilege><D:privilege><D:write/></D:privilege>"
    } else {
        "<D:privilege><D:read/></D:privilege>"
    };
    format!(
        r#"  <D:response>
    <D:href>{href}</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <D:displayname>{display_name}</D:displayname>
        <CS:getctag>{ctag}</CS:getctag>
        <C:supported-calendar-component-set><C:comp name="{comp_name}"/></C:supported-calendar-component-set>
        <D:supported-report-set>
          <D:supported-report><D:report><C:calendar-query/></D:report></D:supported-report>
          <D:supported-report><D:report><C:calendar-multiget/></D:report></D:supported-report>
        </D:supported-report-set>
        <D:current-user-privilege-set>{privileges}</D:current-user-privilege-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#
    )
}

async fn handle_report_collection(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    body: &Bytes,
) -> Response {
    let body_str = std::str::from_utf8(body).unwrap_or("");
    let report = match parse_caldav_report(body_str) {
        Ok(r) => r,
        Err(_) => return caldav_xml_error(StatusCode::BAD_REQUEST, "D:bad-request"),
    };

    let window = load_or_compute_collection(state, account, coll).await;
    let base = collection_path(account, coll);

    match report {
        CalDavReportRequest::Unsupported(_) => {
            caldav_xml_error(StatusCode::FORBIDDEN, "D:supported-report")
        }
        CalDavReportRequest::CalendarQuery {
            include_calendar_data,
        } => {
            let responses: Vec<String> = window
                .resources
                .iter()
                .map(|res| render_resource_report_entry(&base, res, include_calendar_data))
                .collect();
            multistatus_response(build_multistatus_xml(&responses), window.truncated)
        }
        CalDavReportRequest::CalendarMultiget {
            hrefs,
            include_calendar_data,
        } => {
            let mut responses = Vec::with_capacity(hrefs.len());
            for req_href in hrefs {
                let target_name = req_href.rsplit('/').next().unwrap_or(&req_href);
                if let Some(res) = window.resources.iter().find(|r| {
                    r.href_name == target_name || format!("{base}{}", r.href_name) == req_href
                }) {
                    responses.push(render_resource_report_entry(
                        &base,
                        res,
                        include_calendar_data,
                    ));
                } else {
                    responses.push(format!(
                        r#"  <D:response>
    <D:href>{}</D:href>
    <D:status>HTTP/1.1 404 Not Found</D:status>
  </D:response>"#,
                        xml_escape(&req_href),
                    ));
                }
            }
            multistatus_response(build_multistatus_xml(&responses), window.truncated)
        }
    }
}

fn render_resource_report_entry(
    base: &str,
    res: &RenderedCalDavResource,
    include_calendar_data: bool,
) -> String {
    let data_el = if include_calendar_data {
        format!(
            "\n        <C:calendar-data>{}</C:calendar-data>",
            xml_escape(&res.ics)
        )
    } else {
        String::new()
    };
    format!(
        r#"  <D:response>
    <D:href>{base}{}</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>{}</D:getetag>{data_el}
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>"#,
        xml_escape(&res.href_name),
        xml_escape(&res.etag),
    )
}

// ----------------------------------------------------------------------------
// GET / HEAD / PUT / DELETE Individual Resource Handlers
// ----------------------------------------------------------------------------

async fn handle_get_resource(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    resource_name: &str,
    is_head: bool,
) -> Response {
    let window = load_or_compute_collection(state, account, coll).await;
    let Some(res) = find_resource(&window.resources, resource_name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp = if is_head {
        StatusCode::OK.into_response()
    } else {
        (StatusCode::OK, res.ics.clone()).into_response()
    };
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/calendar; charset=utf-8"),
    );
    if let Ok(et) = HeaderValue::from_str(&res.etag) {
        headers.insert(header::ETAG, et);
    }
    resp
}

async fn handle_put_resource(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    resource_name: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    let writable = account
        .client_props
        .get("writable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !writable {
        return caldav_xml_error(StatusCode::FORBIDDEN, "D:need-privileges");
    }

    if let Some(ct) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        && !ct.to_ascii_lowercase().contains("text/calendar")
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }

    let raw_ics = match std::str::from_utf8(body) {
        Ok(s) => s,
        Err(_) => return caldav_xml_error(StatusCode::BAD_REQUEST, "C:valid-calendar-data"),
    };
    let parsed = match parse_icalendar(raw_ics) {
        Ok(p) => p,
        Err(_) => return caldav_xml_error(StatusCode::BAD_REQUEST, "C:valid-calendar-data"),
    };

    // P1-4: Bypass the 5-second read cache completely on PUT; authoritative ETag comparison
    // is re-checked INSIDE the `FOR UPDATE` write transaction in `execute_caldav_writeback`.
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let live_account = repo
        .find_sync_account_by_username(&account.username)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| account.clone());
    let window = compute_collection_uncached(state, &live_account, coll).await;
    let existing_res = find_resource(&window.resources, resource_name).or_else(|| {
        parsed
            .uid
            .as_deref()
            .and_then(|u| window.resources.iter().find(|r| r.uid == u))
    });

    let if_match_opt = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // Fast pre-check before heavy timezone/writeback evaluation (re-verified under `FOR UPDATE` lock!)
    if let Some(ref if_match) = if_match_opt {
        if if_match != "*" {
            let matches = existing_res.is_some_and(|r| r.etag == *if_match);
            if !matches {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
        } else if existing_res.is_none() {
            return StatusCode::PRECONDITION_FAILED.into_response();
        }
    }

    // Resolve `DTSTART`, `DTEND`, `DUE` using PG17 IANA timezone conversion
    let owner_tz = repo
        .effective_owner_time_zone(&account.owner_id)
        .await
        .unwrap_or_else(|_| "UTC".to_owned());

    let was_all_day = matches!(parsed.dtstart, Some(ParsedIcalTime::AllDay(_)))
        || matches!(parsed.due, Some(ParsedIcalTime::AllDay(_)));

    let resolved_start = match resolve_ical_time(&repo, parsed.dtstart.as_ref(), &owner_tz).await {
        Ok(t) => t,
        Err(_) => return caldav_xml_error(StatusCode::FORBIDDEN, "C:valid-calendar-data"),
    };
    let resolved_end = match resolve_ical_time(&repo, parsed.dtend.as_ref(), &owner_tz).await {
        Ok(t) => t,
        Err(_) => return caldav_xml_error(StatusCode::FORBIDDEN, "C:valid-calendar-data"),
    };
    let resolved_due = match resolve_ical_time(&repo, parsed.due.as_ref(), &owner_tz).await {
        Ok(t) => t,
        Err(_) => return caldav_xml_error(StatusCode::FORBIDDEN, "C:valid-calendar-data"),
    };

    let allows_todo = live_account
        .client_props
        .get("kinds")
        .and_then(Value::as_array)
        .is_none_or(|arr| arr.is_empty() || arr.iter().any(|v| v.as_str() == Some("todo")));
    let include_links = live_account
        .client_props
        .get("includeLinks")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let outcome = match evaluate_caldav_put(
        writable,
        allows_todo,
        coll == CalDavCollectionKind::Tasks,
        existing_res.map(|r| &r.item),
        &parsed,
        resolved_start,
        resolved_end,
        resolved_due,
        was_all_day,
        Utc::now(),
    ) {
        Ok(o) => o,
        Err(err) => {
            let status = StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::FORBIDDEN);
            return caldav_xml_error(status, "C:supported-calendar-data");
        }
    };

    let precondition = CalDavWriteBackPrecondition {
        if_match: if_match_opt.clone(),
        is_tasks: coll == CalDavCollectionKind::Tasks,
        include_links,
        target_item_id: existing_res.map(|r| r.item.id.clone()),
    };

    // Execute transactional row-locked write-back with live ETag verification (`P1-4`)
    let (affected_id, created_new) = match repo
        .execute_caldav_writeback(
            &live_account,
            &outcome.command,
            &parsed.client_extras,
            Some(&precondition),
        )
        .await
    {
        Ok(res) => res,
        Err(err) => return map_caldav_writeback_error(err, if_match_opt.is_some()),
    };

    // Even for NoOp on existing item, still persist per-account client extras (VALARM, LOCATION, etc.)
    if affected_id.is_none()
        && let Some(ex) = existing_res
        && let Err(err) = repo
            .upsert_sync_account_resource(live_account.id, &ex.item.id, None, &parsed.client_extras)
            .await
    {
        return map_caldav_writeback_error(err, if_match_opt.is_some());
    }

    // Immediately invalidate 5-second collection cache so next PROPFIND/GET sees fresh CTag & ETag!
    state.spec005.caldav.invalidate_account_cache(account.id);
    state.wakeup.notify();

    let status = if created_new {
        StatusCode::CREATED
    } else {
        StatusCode::NO_CONTENT
    };
    let mut resp = status.into_response();

    // RFC 4791 §5.3.4: ONLY attach ETag when no fields were ignored/coerced AND normalized matches
    if !outcome.omit_etag
        && let Some(ref item_id) = affected_id
    {
        let fresh_account = repo
            .find_sync_account_by_username(&account.username)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| account.clone());
        let fresh_window = compute_collection_uncached(state, &fresh_account, coll).await;
        if let Some(updated_res) = fresh_window
            .resources
            .iter()
            .find(|r| r.item.id == *item_id)
            && updated_res.ics.trim() == raw_ics.trim()
            && let Ok(et) = HeaderValue::from_str(&updated_res.etag)
        {
            resp.headers_mut().insert(header::ETAG, et);
        }
    }

    resp
}

async fn handle_delete_resource(
    state: &AppState,
    account: &CalendarSyncAccount,
    coll: CalDavCollectionKind,
    resource_name: &str,
    headers: &HeaderMap,
) -> Response {
    let writable = account
        .client_props
        .get("writable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !writable {
        return caldav_xml_error(StatusCode::FORBIDDEN, "D:need-privileges");
    }

    // P1-4: Bypass 5-second cache on DELETE and re-verify ETag + status inside `FOR UPDATE` tx
    let repo = Spec005CalendarRepo::new(state.pool.clone());
    let live_account = repo
        .find_sync_account_by_username(&account.username)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| account.clone());
    let window = compute_collection_uncached(state, &live_account, coll).await;
    let Some(existing_res) = find_resource(&window.resources, resource_name) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let if_match_opt = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Some(ref if_match) = if_match_opt
        && if_match != "*"
        && existing_res.etag != *if_match
    {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }

    let cmd = match evaluate_caldav_delete(writable, &existing_res.item, Utc::now()) {
        Ok(c) => c,
        Err(_) => return caldav_xml_error(StatusCode::FORBIDDEN, "D:need-privileges"),
    };

    let include_links = live_account
        .client_props
        .get("includeLinks")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let precondition = CalDavWriteBackPrecondition {
        if_match: if_match_opt.clone(),
        is_tasks: coll == CalDavCollectionKind::Tasks,
        include_links,
        target_item_id: Some(existing_res.item.id.clone()),
    };

    if let Err(err) = repo
        .execute_caldav_writeback(
            &live_account,
            &cmd,
            &serde_json::json!({}),
            Some(&precondition),
        )
        .await
    {
        return map_caldav_writeback_error(err, if_match_opt.is_some());
    }

    state.spec005.caldav.invalidate_account_cache(account.id);
    state.wakeup.notify();
    StatusCode::NO_CONTENT.into_response()
}

fn map_caldav_writeback_error(err: DbError, has_if_match: bool) -> Response {
    match err {
        DbError::Core(c) => {
            if c.code() == "caldav_precondition_failed" {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
            match c.http_status() {
                404 => {
                    if has_if_match {
                        StatusCode::PRECONDITION_FAILED.into_response()
                    } else {
                        StatusCode::NOT_FOUND.into_response()
                    }
                }
                403 => caldav_xml_error(StatusCode::FORBIDDEN, "D:need-privileges"),
                400 => caldav_xml_error(StatusCode::BAD_REQUEST, "C:valid-calendar-data"),
                409 => StatusCode::PRECONDITION_FAILED.into_response(),
                _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn find_resource<'a>(
    resources: &'a [RenderedCalDavResource],
    resource_name: &str,
) -> Option<&'a RenderedCalDavResource> {
    let stripped = resource_name.strip_suffix(".ics").unwrap_or(resource_name);
    resources
        .iter()
        .find(|r| r.href_name == resource_name || r.uid == stripped || r.item.id == stripped)
}

async fn resolve_ical_time(
    repo: &Spec005CalendarRepo,
    parsed: Option<&ParsedIcalTime>,
    owner_tz: &str,
) -> Result<Option<DateTime<Utc>>, String> {
    let Some(t) = parsed else {
        return Ok(None);
    };
    match t {
        ParsedIcalTime::Utc(dt) => Ok(Some(*dt)),
        ParsedIcalTime::WithTzId { tzid, local } => repo
            .local_naive_to_utc(*local, tzid)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
        ParsedIcalTime::Floating(local) => repo
            .local_naive_to_utc(*local, owner_tz)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
        ParsedIcalTime::AllDay(date) => repo
            .all_day_date_to_utc_midnight(*date, owner_tz)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
    }
}

fn parse_basic_auth(headers: &HeaderMap) -> Option<(String, String)> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))?;
    let decoded = STANDARD.decode(encoded.trim().as_bytes()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (user, pass) = text.split_once(':')?;
    if user.is_empty() {
        return None;
    }
    Some((user.to_owned(), pass.to_owned()))
}

fn options_response() -> Response {
    let mut resp = StatusCode::OK.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::HeaderName::from_static("dav"),
        HeaderValue::from_static("1, 2, calendar-access"),
    );
    h.insert(
        header::ALLOW,
        HeaderValue::from_static("OPTIONS, PROPFIND, REPORT, GET, HEAD, PUT, DELETE"),
    );
    resp
}

fn unauthorized_caldav_response() -> Response {
    let mut resp = StatusCode::UNAUTHORIZED.into_response();
    resp.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"BotSeat\", charset=\"UTF-8\""),
    );
    resp
}

fn rate_limited_caldav_response() -> Response {
    let mut resp = StatusCode::TOO_MANY_REQUESTS.into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    resp
}

fn multistatus_response(xml: String, truncated: bool) -> Response {
    let mut resp = (StatusCode::MULTI_STATUS, xml).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    h.insert(
        header::HeaderName::from_static("dav"),
        HeaderValue::from_static("1, 2, calendar-access"),
    );
    if truncated {
        h.insert(
            header::HeaderName::from_static("x-botseat-truncated"),
            HeaderValue::from_static("true"),
        );
    }
    resp
}

fn caldav_xml_error(status: StatusCode, precondition: &str) -> Response {
    let xml = build_caldav_error_xml(precondition);
    let mut resp = (status, xml).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    resp
}
