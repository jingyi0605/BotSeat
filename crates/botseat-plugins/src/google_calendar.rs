//! Read-only Google Calendar v3 client used by the Goals calendar external overlay
//! (`GET /api/v0/schedule/external*`, Spec 012.1 Req 6).
//!
//! Only two read endpoints are used: `users/me/calendarList` and `calendars/{id}/events`.
//! Nothing is ever written back to Google.

use std::time::Duration;

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

pub const GOOGLE_CALENDAR_DEFAULT_API_BASE: &str = "https://www.googleapis.com";
/// OAuth scopes required by the overlay (calendar list + event read).
pub const GOOGLE_CALENDAR_SCOPES: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/calendar.events.readonly";
const MAX_PAGES: usize = 10;

/// A calendar visible to the connected Google account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCalendarSummary {
    pub id: String,
    pub name: String,
    pub primary: bool,
}

/// A single (expanded) calendar event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCalendarEvent {
    pub id: String,
    pub summary: Option<String>,
    /// RFC 3339 timestamp, or `YYYY-MM-DD` for all-day events.
    pub start: String,
    /// RFC 3339 timestamp, or `YYYY-MM-DD` (exclusive) for all-day events.
    pub end: String,
    pub all_day: bool,
    pub updated: Option<String>,
}

pub struct GoogleCalendarClient {
    api_base: String,
    access_token: String,
    client: reqwest::Client,
}

fn pct(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Extract `(value, all_day)` from a Google `EventDateTime` object.
fn event_time(v: Option<&Value>) -> Option<(String, bool)> {
    let v = v?;
    if let Some(dt) = str_field(v, "dateTime") {
        return Some((dt, false));
    }
    str_field(v, "date").map(|d| (d, true))
}

impl GoogleCalendarClient {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_api_base(GOOGLE_CALENDAR_DEFAULT_API_BASE, access_token)
    }

    pub fn with_api_base(
        api_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "external_calendar_auth_expired",
                "Google Calendar OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "external_calendar_unavailable",
                    format!("Google Calendar HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    fn map_http_err(status: reqwest::StatusCode, context: &str) -> CoreError {
        match status {
            reqwest::StatusCode::UNAUTHORIZED => CoreError::unauthorized(
                "external_calendar_auth_expired",
                format!("Google Calendar authorization expired during {context}"),
            ),
            reqwest::StatusCode::FORBIDDEN => CoreError::forbidden(
                "external_calendar_access_denied",
                format!("Google Calendar permission denied during {context}"),
            ),
            reqwest::StatusCode::NOT_FOUND => CoreError::not_found(
                "external_calendar_not_found",
                format!("Google Calendar not found during {context}"),
            ),
            _ => CoreError::unavailable(
                "external_calendar_unavailable",
                format!("Google Calendar {context} failed with HTTP {status}"),
            ),
        }
    }

    async fn get_json(&self, url: &str, context: &str) -> Result<Value, CoreError> {
        let resp = self
            .client
            .get(url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "external_calendar_unavailable",
                    format!("Google Calendar {context} request failed: {e}"),
                )
            })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(Self::map_http_err(status, context));
        }
        resp.json::<Value>().await.map_err(|e| {
            CoreError::unavailable(
                "external_calendar_unavailable",
                format!("Google Calendar {context} returned invalid JSON: {e}"),
            )
        })
    }

    /// List calendars of the connected account (`users/me/calendarList`).
    pub async fn list_calendars(&self) -> Result<Vec<GoogleCalendarSummary>, CoreError> {
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = format!(
                "{}/calendar/v3/users/me/calendarList?maxResults=100",
                self.api_base
            );
            if let Some(tok) = &page_token {
                url.push_str(&format!("&pageToken={}", pct(tok)));
            }
            let body = self.get_json(&url, "calendar list").await?;
            if let Some(items) = body.get("items").and_then(Value::as_array) {
                for row in items {
                    let Some(id) = str_field(row, "id") else {
                        continue;
                    };
                    let name = str_field(row, "summaryOverride")
                        .or_else(|| str_field(row, "summary"))
                        .unwrap_or_else(|| id.clone());
                    out.push(GoogleCalendarSummary {
                        primary: row.get("primary").and_then(Value::as_bool).unwrap_or(false),
                        id,
                        name,
                    });
                }
            }
            page_token = str_field(&body, "nextPageToken");
            if page_token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// List single (recurrence-expanded) events intersecting `[from, to)`; cancelled events are dropped.
    pub async fn list_events(
        &self,
        calendar_id: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<GoogleCalendarEvent>, CoreError> {
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut url = format!(
                "{}/calendar/v3/calendars/{}/events?singleEvents=true&orderBy=startTime&maxResults=250&timeMin={}&timeMax={}",
                self.api_base,
                pct(calendar_id),
                pct(&from.to_rfc3339()),
                pct(&to.to_rfc3339()),
            );
            if let Some(tok) = &page_token {
                url.push_str(&format!("&pageToken={}", pct(tok)));
            }
            let body = self.get_json(&url, "event list").await?;
            if let Some(items) = body.get("items").and_then(Value::as_array) {
                out.extend(items.iter().filter_map(parse_event));
            }
            page_token = str_field(&body, "nextPageToken");
            if page_token.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

fn parse_event(row: &Value) -> Option<GoogleCalendarEvent> {
    if row.get("status").and_then(Value::as_str) == Some("cancelled") {
        return None;
    }
    let id = str_field(row, "id")?;
    let (start, all_day) = event_time(row.get("start"))?;
    let (end, _) = event_time(row.get("end"))?;
    Some(GoogleCalendarEvent {
        id,
        summary: str_field(row, "summary"),
        start,
        end,
        all_day,
        updated: str_field(row, "updated"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_timed_all_day_and_cancelled_events() {
        let timed = parse_event(&json!({
            "id": "a", "summary": "Standup", "updated": "2026-12-20T00:00:00Z",
            "start": {"dateTime": "2026-12-24T09:00:00+08:00"},
            "end": {"dateTime": "2026-12-24T09:30:00+08:00"}
        }))
        .unwrap();
        assert!(!timed.all_day);
        assert_eq!(timed.start, "2026-12-24T09:00:00+08:00");

        let all_day = parse_event(&json!({
            "id": "b", "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}
        }))
        .unwrap();
        assert!(all_day.all_day);
        assert_eq!(all_day.summary, None);

        assert!(
            parse_event(&json!({
                "id": "c", "status": "cancelled",
                "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}
            }))
            .is_none()
        );
        assert!(parse_event(&json!({"id": "d"})).is_none());
    }

    #[test]
    fn rejects_empty_token() {
        assert!(GoogleCalendarClient::new("  ").is_err());
    }
}
