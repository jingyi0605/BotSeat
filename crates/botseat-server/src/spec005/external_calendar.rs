//! Read-only Google Calendar overlay for the Goals calendar (Spec 012.1 Req 6, parity with
//! OutcomeGo `ExternalCalendarService`).
//!
//! - `GET /api/v0/schedule/external/calendars?connectionId=` → `{calendars:[{id,name,primary}]}`
//! - `GET /api/v0/schedule/external?connectionId&calendarId&from&to&busyOnly` → `{items:[TimeItem]}`
//!
//! Upstream / connection failures never fail the request: they return an empty list plus
//! `unavailable:{code,message}` so the calendar keeps rendering BotSeat's own items. Only
//! malformed input (bad UUID, missing calendar, invalid range) is a `400`.

use axum::Json;
use axum::extract::{Extension, Query, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{PluginConnectionStatus, SpaceType};
use botseat_core::models::PluginConnection;
use botseat_db::Spec010PluginRepo;
use botseat_plugins::google_calendar::{GoogleCalendarClient, GoogleCalendarEvent};
use botseat_plugins::url_guard::validate_ssrf_safe_url_with_dns;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub const GOOGLE_CALENDAR_PLUGIN_KEY: &str = "google-calendar";
/// Maximum overlay range, same as the unified schedule (`SCHEDULE_RANGE_DAYS`).
pub const EXTERNAL_RANGE_MAX_DAYS: i64 = 93;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalScheduleQuery {
    pub connection_id: Option<String>,
    pub calendar_id: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub busy_only: Option<String>,
}

fn parse_connection_id(raw: Option<&str>) -> ApiResult<Uuid> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ApiError::bad_request("invalid_request", "Expected a connection ID"))
}

fn unavailable(err: &ApiError) -> Value {
    let (code, message) = match err {
        ApiError::Core(e) => (e.code().to_owned(), e.message().to_owned()),
        ApiError::Custom { code, message, .. } => (code.clone(), message.clone()),
        ApiError::RangeNotSatisfiable { .. } => (
            "external_calendar_unavailable".to_owned(),
            "Calendar data is unavailable".to_owned(),
        ),
    };
    let message: String = message.chars().take(300).collect();
    json!({ "code": code, "message": message })
}

/// Validate an overlay range: increasing, both with UTC offsets, at most 93 days.
pub fn parse_range(from: &str, to: &str) -> ApiResult<(DateTime<Utc>, DateTime<Utc>)> {
    let invalid = || {
        ApiError::bad_request(
            "invalid_range",
            "Use an increasing range of at most 93 days with UTC offsets",
        )
    };
    let from = DateTime::parse_from_rfc3339(from.trim())
        .map_err(|_| invalid())?
        .with_timezone(&Utc);
    let to = DateTime::parse_from_rfc3339(to.trim())
        .map_err(|_| invalid())?
        .with_timezone(&Utc);
    if from >= to || to - from > Duration::days(EXTERNAL_RANGE_MAX_DAYS) {
        return Err(invalid());
    }
    Ok((from, to))
}

/// Load a ready `google-calendar` connection owned by the caller.
async fn load_connection(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
) -> ApiResult<PluginConnection> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo
        .get_connection(id)
        .await?
        .filter(|c| c.plugin_key == GOOGLE_CALENDAR_PLUGIN_KEY)
        .ok_or_else(|| {
            ApiError::not_found(
                "external_calendar_unavailable",
                "Calendar connection not found",
            )
        })?;
    crate::plugins::ensure_connection_owner(&conn, auth)?;
    state
        .plugins
        .check_policy(auth, Some(&conn.plugin_key), PluginPolicyAction::InvokeTool)?;
    if conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "external_calendar_unavailable",
            conn.last_error
                .clone()
                .unwrap_or_else(|| "Calendar connection is unavailable".to_owned()),
        ));
    }
    Ok(conn)
}

/// Build the Google client from the connection's OAuth token and optional
/// `GOOGLE_CALENDAR_API_BASE` override (used by tests / private proxies).
pub async fn build_client(
    state: &AppState,
    conn: &PluginConnection,
    space_type: SpaceType,
) -> ApiResult<GoogleCalendarClient> {
    let token =
        crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id).await?;
    let api_base = conn
        .config
        .get("values")
        .and_then(|v| v.get("GOOGLE_CALENDAR_API_BASE"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let client = match api_base {
        Some(base) => {
            let allow_private = space_type == SpaceType::Personal
                && conn
                    .config
                    .get("allowPrivateEndpoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            validate_ssrf_safe_url_with_dns(&base, allow_private).await?;
            GoogleCalendarClient::with_api_base(base, token)
        }
        None => GoogleCalendarClient::new(token),
    };
    client.map_err(ApiError::from)
}

/// Probe used by `POST /plugin-connections/:id/test` for `google-calendar`.
pub async fn probe_connection(
    state: &AppState,
    conn: &PluginConnection,
    space_type: SpaceType,
) -> ApiResult<()> {
    let client = build_client(state, conn, space_type).await?;
    client.list_calendars().await.map_err(ApiError::from)?;
    Ok(())
}

async fn calendars_for(state: &AppState, auth: &AuthContext, id: Uuid) -> ApiResult<Vec<Value>> {
    let conn = load_connection(state, auth, id).await?;
    let client = build_client(state, &conn, auth.space_type).await?;
    let rows = client.list_calendars().await.map_err(ApiError::from)?;
    Ok(rows
        .into_iter()
        .map(|c| json!({ "id": c.id, "name": c.name, "primary": c.primary }))
        .collect())
}

pub async fn get_external_calendars(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ExternalScheduleQuery>,
) -> ApiResult<Json<Value>> {
    let id = parse_connection_id(q.connection_id.as_deref())?;
    Ok(Json(match calendars_for(&state, &auth, id).await {
        Ok(calendars) => json!({ "calendars": calendars }),
        Err(err) => json!({ "calendars": [], "unavailable": unavailable(&err) }),
    }))
}

/// Map a Google event to a read-only `TimeItem` (`kind = external_event`).
pub fn event_time_item(
    connection_id: Uuid,
    calendar_id: &str,
    ev: &GoogleCalendarEvent,
    busy_only: bool,
) -> Value {
    let title = if busy_only {
        "Busy".to_owned()
    } else {
        ev.summary.clone().unwrap_or_else(|| "Busy".to_owned())
    };
    let mut item = json!({
        "id": format!("external_event:{connection_id}:{calendar_id}:{}", ev.id),
        "kind": "external_event",
        "title": title,
        "start": if ev.all_day { Value::Null } else { Value::String(ev.start.clone()) },
        "end": ev.end,
        "allDay": ev.all_day,
        "timeBasis": "actual",
        "state": "scheduled",
        "overdue": false,
        "owner": "external",
        "link": { "type": "external", "id": ev.id },
        "editable": false,
        "updatedAt": ev.updated.clone().unwrap_or_else(|| Utc::now().to_rfc3339()),
    });
    // `start` is null for all-day items (TimeItem contract); keep the first day so clients can
    // place multi-day all-day events on every covered date.
    if ev.all_day {
        item["startDate"] = Value::String(ev.start.clone());
    }
    item
}

pub async fn get_external_schedule_events(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ExternalScheduleQuery>,
) -> ApiResult<Json<Value>> {
    let id = parse_connection_id(q.connection_id.as_deref())?;
    let calendar_id = q
        .calendar_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("invalid_request", "Calendar ID and date range are required")
        })?
        .to_owned();
    let (from, to) = match (q.from.as_deref(), q.to.as_deref()) {
        (Some(f), Some(t)) if !f.trim().is_empty() && !t.trim().is_empty() => parse_range(f, t)?,
        _ => {
            return Err(ApiError::bad_request(
                "invalid_request",
                "Calendar ID and date range are required",
            ));
        }
    };
    let busy_only = q.busy_only.as_deref() == Some("true");

    let result = async {
        let conn = load_connection(&state, &auth, id).await?;
        let client = build_client(&state, &conn, auth.space_type).await?;
        client
            .list_events(&calendar_id, from, to)
            .await
            .map_err(ApiError::from)
    }
    .await;

    Ok(Json(match result {
        Ok(events) => json!({
            "connectionId": id,
            "readOnly": true,
            "items": events
                .iter()
                .map(|ev| event_time_item(id, &calendar_id, ev, busy_only))
                .collect::<Vec<_>>(),
        }),
        Err(err) => json!({
            "connectionId": id,
            "readOnly": true,
            "items": [],
            "unavailable": unavailable(&err),
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_must_increase_and_fit_93_days() {
        assert!(parse_range("2026-12-01T00:00:00Z", "2026-12-31T00:00:00+08:00").is_ok());
        assert!(parse_range("2026-12-31T00:00:00Z", "2026-12-01T00:00:00Z").is_err());
        assert!(parse_range("2026-01-01T00:00:00Z", "2026-06-01T00:00:00Z").is_err());
        assert!(parse_range("2026-12-01", "2026-12-02T00:00:00Z").is_err());
    }

    #[test]
    fn busy_only_masks_titles_and_all_day_has_null_start() {
        let id = Uuid::nil();
        let ev = GoogleCalendarEvent {
            id: "e1".into(),
            summary: Some("Dentist".into()),
            start: "2026-12-25".into(),
            end: "2026-12-26".into(),
            all_day: true,
            updated: None,
        };
        let item = event_time_item(id, "primary", &ev, true);
        assert_eq!(item["title"], "Busy");
        assert!(item["start"].is_null());
        assert_eq!(item["startDate"], "2026-12-25");
        assert_eq!(item["allDay"], true);
        assert_eq!(item["editable"], false);
        assert_eq!(
            item["id"],
            format!("external_event:{id}:primary:e1").as_str()
        );
        assert_eq!(
            event_time_item(id, "primary", &ev, false)["title"],
            "Dentist"
        );
    }
}
