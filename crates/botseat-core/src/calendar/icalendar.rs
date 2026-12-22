//! RFC 5545 iCalendar serializer/parser with 75-octet UTF-8-safe folding, escaping,
//! ETag/CTag hashing, and ≤16 KiB client-extras round-tripping (`FP-037`).

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::calendar::time_item::{TimeItem, stable_ical_uid};
use crate::error::CoreError;

pub const CLIENT_EXTRAS_MAX_BYTES: usize = 16_384;

/// Supported client-only extra properties preserved per CalDAV sync account (`design.md` §3.2.5).
const CLIENT_EXTRA_PROP_PREFIXES: &[&str] = &[
    "LOCATION",
    "DESCRIPTION",
    "CATEGORIES",
    "TRANSP",
    "X-APPLE-",
];

/// Escape text according to RFC 5545 §3.3.11.
pub fn escape_ical_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out
}

/// Unescape RFC 5545 §3.3.11 text.
pub fn unescape_ical_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(';') => out.push(';'),
                Some(',') => out.push(','),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Fold a single logical iCalendar content line at 75 UTF-8 octets (`\r\n ` continuation).
pub fn fold_ical_line(line: &str) -> String {
    if line.len() <= 75 {
        return line.to_owned();
    }
    let mut result = String::with_capacity(line.len() + 8);
    let mut line_bytes = 0usize;
    let mut first_segment = true;
    for ch in line.chars() {
        let ch_len = ch.len_utf8();
        let limit = if first_segment { 75 } else { 74 };
        if line_bytes + ch_len > limit && line_bytes > 0 {
            result.push_str("\r\n ");
            line_bytes = 0;
            first_segment = false;
        }
        result.push(ch);
        line_bytes += ch_len;
    }
    result
}

/// Unfold RFC 5545 CRLF/LF + single space/tab continuations into logical lines.
pub fn unfold_ical_lines(raw: &str) -> Vec<String> {
    let normalized = raw.replace("\r\n", "\n");
    let mut lines: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    lines
}

/// Render a full RFC 5545 VCALENDAR stream of `VEVENT`s for the read-only ICS subscription feed.
pub fn render_icalendar_feed(
    calendar_name: &str,
    items: &[TimeItem],
    include_links: bool,
) -> String {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//BotSeat//Calendar//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
        "METHOD:PUBLISH".to_owned(),
        format!("X-WR-CALNAME:{}", escape_ical_text(calendar_name)),
    ];

    for item in items {
        if !item.kind.is_exposed_to_ics_or_caldav() {
            continue;
        }
        append_vevent_lines(&mut lines, item, None, include_links, None);
    }

    lines.push("END:VCALENDAR".to_owned());
    lines
        .into_iter()
        .map(|l| fold_ical_line(&l))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

/// Render a single canonical VCALENDAR containing either a `VEVENT` or a `VTODO`
/// for CalDAV `GET` / `REPORT` and deterministic ETag calculation.
pub fn render_single_component_ics(
    item: &TimeItem,
    as_vtodo: bool,
    client_uid: Option<&str>,
    include_links: bool,
    client_extras: Option<&Value>,
) -> String {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//BotSeat//CalDAV//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
    ];

    if as_vtodo {
        append_vtodo_lines(&mut lines, item, client_uid, include_links, client_extras);
    } else {
        append_vevent_lines(&mut lines, item, client_uid, include_links, client_extras);
    }

    lines.push("END:VCALENDAR".to_owned());
    lines
        .into_iter()
        .map(|l| fold_ical_line(&l))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

fn append_vevent_lines(
    lines: &mut Vec<String>,
    item: &TimeItem,
    client_uid: Option<&str>,
    include_links: bool,
    client_extras: Option<&Value>,
) {
    let uid = client_uid
        .map(str::to_owned)
        .unwrap_or_else(|| stable_ical_uid(&item.id));
    lines.push("BEGIN:VEVENT".to_owned());
    lines.push(format!("UID:{uid}"));
    lines.push(format!(
        "DTSTAMP:{}",
        item.updated_at.format("%Y%m%dT%H%M%SZ")
    ));
    if item.all_day {
        let start_date = item.start_at.date_naive();
        let end_date = item
            .end_at
            .map(|e| e.date_naive())
            .filter(|&ed| ed > start_date)
            .unwrap_or_else(|| start_date + Duration::days(1));
        lines.push(format!(
            "DTSTART;VALUE=DATE:{}",
            start_date.format("%Y%m%d")
        ));
        lines.push(format!("DTEND;VALUE=DATE:{}", end_date.format("%Y%m%d")));
    } else {
        let end = item
            .end_at
            .unwrap_or_else(|| item.start_at + Duration::minutes(30));
        lines.push(format!(
            "DTSTART:{}",
            item.start_at.format("%Y%m%dT%H%M%SZ")
        ));
        lines.push(format!("DTEND:{}", end.format("%Y%m%dT%H%M%SZ")));
    }
    lines.push(format!("SUMMARY:{}", escape_ical_text(&item.title)));
    if let Some(desc) = item.description.as_deref()
        && !desc.trim().is_empty()
        && !extras_has_prop(client_extras, "DESCRIPTION")
    {
        lines.push(format!("DESCRIPTION:{}", escape_ical_text(desc)));
    }
    if include_links && let Some(link) = item.deep_link.as_deref() {
        lines.push(format!("URL:{link}"));
    }
    lines.push(format!("X-BOTSEAT-ITEM-ID:{}", item.id));
    if let Some(rev) = item.source_revision {
        lines.push(format!("SEQUENCE:{rev}"));
    }
    append_client_extras(lines, client_extras);
    lines.push("END:VEVENT".to_owned());
}

fn append_vtodo_lines(
    lines: &mut Vec<String>,
    item: &TimeItem,
    client_uid: Option<&str>,
    include_links: bool,
    client_extras: Option<&Value>,
) {
    let uid = client_uid
        .map(str::to_owned)
        .unwrap_or_else(|| stable_ical_uid(&item.id));
    lines.push("BEGIN:VTODO".to_owned());
    lines.push(format!("UID:{uid}"));
    lines.push(format!(
        "DTSTAMP:{}",
        item.updated_at.format("%Y%m%dT%H%M%SZ")
    ));
    if item.all_day {
        lines.push(format!(
            "DUE;VALUE=DATE:{}",
            item.start_at.date_naive().format("%Y%m%d")
        ));
    } else {
        lines.push(format!("DUE:{}", item.start_at.format("%Y%m%dT%H%M%SZ")));
    }
    lines.push(format!("SUMMARY:{}", escape_ical_text(&item.title)));
    let vtodo_status = match item.status.as_str() {
        "completed" | "accepted" | "done" => "COMPLETED",
        "cancelled" => "CANCELLED",
        _ => "NEEDS-ACTION",
    };
    lines.push(format!("STATUS:{vtodo_status}"));
    if include_links && let Some(link) = item.deep_link.as_deref() {
        lines.push(format!("URL:{link}"));
    }
    lines.push(format!("X-BOTSEAT-ITEM-ID:{}", item.id));
    if let Some(rev) = item.source_revision {
        lines.push(format!("SEQUENCE:{rev}"));
    }
    append_client_extras(lines, client_extras);
    lines.push("END:VTODO".to_owned());
}

fn extras_has_prop(extras: Option<&Value>, prop_name: &str) -> bool {
    extras
        .and_then(|v| v.get("properties"))
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|line| line.to_ascii_uppercase().starts_with(prop_name))
        })
}

fn append_client_extras(lines: &mut Vec<String>, extras: Option<&Value>) {
    let Some(obj) = extras.and_then(Value::as_object) else {
        return;
    };
    if let Some(props) = obj.get("properties").and_then(Value::as_array) {
        for p in props {
            if let Some(line) = p.as_str() {
                lines.push(line.to_owned());
            }
        }
    }
    if let Some(alarms) = obj.get("alarms").and_then(Value::as_array) {
        for alarm in alarms {
            if let Some(alarm_lines) = alarm.as_array() {
                lines.push("BEGIN:VALARM".to_owned());
                for al in alarm_lines {
                    if let Some(line) = al.as_str() {
                        lines.push(line.to_owned());
                    }
                }
                lines.push("END:VALARM".to_owned());
            }
        }
    }
}

/// Compute 16-byte SHA-256 hex ETag (quoted per HTTP/WebDAV RFC 7232) from canonical ICS bytes.
pub fn compute_resource_etag(canonical_ics: &str) -> String {
    let digest = Sha256::digest(canonical_ics.as_bytes());
    format!("\"{}\"", hex::encode(&digest[..16]))
}

/// Compute collection CTag over sorted `(uid, etag)` pairs.
pub fn compute_collection_ctag(entries: &[(String, String)]) -> String {
    let mut sorted = entries.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    for (uid, etag) in &sorted {
        hasher.update(uid.as_bytes());
        hasher.update(b":");
        hasher.update(etag.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(&hasher.finalize()[..16])
}

/// Parsed iCalendar date/time value preserving UTC, explicit IANA TZID, floating local time,
/// or all-day `VALUE=DATE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParsedIcalTime {
    Utc(DateTime<Utc>),
    WithTzId { tzid: String, local: NaiveDateTime },
    Floating(NaiveDateTime),
    AllDay(NaiveDate),
}

/// Parsed `VEVENT` or `VTODO` component from a CalDAV `PUT` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCalendarComponent {
    pub component_type: String, // "VEVENT" or "VTODO"
    pub uid: Option<String>,
    pub summary: Option<String>,
    pub dtstart: Option<ParsedIcalTime>,
    pub dtend: Option<ParsedIcalTime>,
    pub due: Option<ParsedIcalTime>,
    pub status: Option<String>,
    pub has_unsupported_recurrence_or_attendees: bool,
    pub unsupported_reason: Option<String>,
    pub client_extras: Value,
}

/// Parse an iCalendar payload (first `VEVENT` or `VTODO`) and extract client-only extra properties.
pub fn parse_icalendar(raw: &str) -> Result<ParsedCalendarComponent, CoreError> {
    let lines = unfold_ical_lines(raw);
    if !lines
        .iter()
        .any(|l| l.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        return Err(CoreError::validation(
            "invalid_icalendar",
            "Missing BEGIN:VCALENDAR",
        ));
    }

    let mut in_component: Option<String> = None;
    let mut in_valarm = false;
    let mut current_alarm: Vec<String> = Vec::new();
    let mut alarms: Vec<Value> = Vec::new();
    let mut extra_props: Vec<Value> = Vec::new();

    let mut uid = None;
    let mut summary = None;
    let mut dtstart = None;
    let mut dtend = None;
    let mut due = None;
    let mut status = None;
    let mut unsupported_reason: Option<String> = None;

    for line in &lines {
        let upper = line.to_ascii_uppercase();
        if in_component.is_none() {
            if upper == "BEGIN:VEVENT" {
                in_component = Some("VEVENT".to_owned());
            } else if upper == "BEGIN:VTODO" {
                in_component = Some("VTODO".to_owned());
            }
            continue;
        }

        if upper == "BEGIN:VALARM" {
            in_valarm = true;
            current_alarm.clear();
            continue;
        }
        if upper == "END:VALARM" {
            in_valarm = false;
            alarms.push(Value::Array(
                current_alarm.iter().cloned().map(Value::String).collect(),
            ));
            continue;
        }
        if in_valarm {
            current_alarm.push(line.clone());
            continue;
        }

        if upper == "END:VEVENT" || upper == "END:VTODO" {
            break;
        }

        let Some((lhs, rhs)) = line.split_once(':') else {
            continue;
        };
        let mut lhs_parts = lhs.split(';');
        let prop_name = lhs_parts.next().unwrap_or_default().to_ascii_uppercase();
        let params: Vec<&str> = lhs_parts.collect();

        match prop_name.as_str() {
            "UID" => uid = Some(rhs.trim().to_owned()),
            "SUMMARY" => summary = Some(unescape_ical_text(rhs)),
            "DTSTART" => dtstart = Some(parse_ical_time_value(&params, rhs)?),
            "DTEND" => dtend = Some(parse_ical_time_value(&params, rhs)?),
            "DUE" => due = Some(parse_ical_time_value(&params, rhs)?),
            "STATUS" => status = Some(rhs.trim().to_ascii_uppercase()),
            "RRULE" | "RDATE" | "EXDATE" | "RECURRENCE-ID" | "ATTENDEE" | "ORGANIZER" => {
                if unsupported_reason.is_none() {
                    unsupported_reason = Some(format!("Unsupported property {prop_name}"));
                }
            }
            other => {
                if CLIENT_EXTRA_PROP_PREFIXES
                    .iter()
                    .any(|p| other == *p || other.starts_with(p))
                {
                    extra_props.push(Value::String(line.clone()));
                }
            }
        }
    }

    let component_type = in_component.ok_or_else(|| {
        CoreError::validation("invalid_icalendar", "Missing VEVENT or VTODO component")
    })?;

    let client_extras = extract_client_extras(extra_props, alarms)?;

    Ok(ParsedCalendarComponent {
        component_type,
        uid,
        summary,
        dtstart,
        dtend,
        due,
        status,
        has_unsupported_recurrence_or_attendees: unsupported_reason.is_some(),
        unsupported_reason,
        client_extras,
    })
}

/// Package client-only extras and enforce the 16 KiB per-resource ceiling (`design.md` §3.2.5).
pub fn extract_client_extras(
    properties: Vec<Value>,
    alarms: Vec<Value>,
) -> Result<Value, CoreError> {
    let mut map = Map::new();
    if !properties.is_empty() {
        map.insert("properties".to_owned(), Value::Array(properties));
    }
    if !alarms.is_empty() {
        map.insert("alarms".to_owned(), Value::Array(alarms));
    }
    let val = Value::Object(map);
    let byte_len = serde_json::to_vec(&val).map(|v| v.len()).unwrap_or(0);
    if byte_len > CLIENT_EXTRAS_MAX_BYTES {
        return Err(CoreError::validation(
            "client_extras_too_large",
            format!(
                "Client extra properties exceed maximum size of {CLIENT_EXTRAS_MAX_BYTES} bytes"
            ),
        ));
    }
    Ok(val)
}

fn parse_ical_time_value(params: &[&str], raw_val: &str) -> Result<ParsedIcalTime, CoreError> {
    let val = raw_val.trim();
    let mut value_is_date = false;
    let mut tzid: Option<String> = None;

    for p in params {
        if let Some((k, v)) = p.split_once('=') {
            if k.eq_ignore_ascii_case("VALUE") && v.eq_ignore_ascii_case("DATE") {
                value_is_date = true;
            } else if k.eq_ignore_ascii_case("TZID") {
                tzid = Some(v.trim_matches('"').to_owned());
            }
        }
    }

    if value_is_date || (val.len() == 8 && val.bytes().all(|b| b.is_ascii_digit())) {
        let date = NaiveDate::parse_from_str(val, "%Y%m%d").map_err(|e| {
            CoreError::validation("invalid_icalendar", format!("Invalid DATE '{val}': {e}"))
        })?;
        return Ok(ParsedIcalTime::AllDay(date));
    }

    if let Some(utc_core) = val.strip_suffix('Z') {
        let naive = NaiveDateTime::parse_from_str(utc_core, "%Y%m%dT%H%M%S").map_err(|e| {
            CoreError::validation(
                "invalid_icalendar",
                format!("Invalid UTC DATETIME '{val}': {e}"),
            )
        })?;
        return Ok(ParsedIcalTime::Utc(DateTime::from_naive_utc_and_offset(
            naive, Utc,
        )));
    }

    let naive = NaiveDateTime::parse_from_str(val, "%Y%m%dT%H%M%S").map_err(|e| {
        CoreError::validation(
            "invalid_icalendar",
            format!("Invalid DATETIME '{val}': {e}"),
        )
    })?;
    if let Some(tz) = tzid {
        Ok(ParsedIcalTime::WithTzId {
            tzid: tz,
            local: naive,
        })
    } else {
        Ok(ParsedIcalTime::Floating(naive))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::time_item::TimeItemKind;

    #[test]
    fn round_trips_folding_escaping_and_client_extras() {
        let long_summary = format!(
            "Meeting, with; commas\\slashes and {}",
            "中文标题".repeat(25)
        );
        let escaped = escape_ical_text(&long_summary);
        let folded = fold_ical_line(&format!("SUMMARY:{escaped}"));
        for seg in folded.split("\r\n") {
            assert!(
                seg.len() <= 75,
                "folded segment exceeded 75 bytes: {}",
                seg.len()
            );
        }
        let unfolded = unfold_ical_lines(&folded);
        assert_eq!(unfolded.len(), 1);
        let recovered = unescape_ical_text(unfolded[0].strip_prefix("SUMMARY:").unwrap());
        assert_eq!(recovered, long_summary);

        let now = Utc::now();
        let item = TimeItem {
            id: "todo:123".to_owned(),
            kind: TimeItemKind::Todo,
            title: "Ship release".to_owned(),
            description: Some("Check CI".to_owned()),
            start_at: now,
            end_at: Some(now + Duration::minutes(45)),
            all_day: false,
            editable: true,
            status: "active".to_owned(),
            bot_id: None,
            outcome_id: None,
            source_revision: Some(1),
            deep_link: Some("botseat://outcome/123".to_owned()),
            updated_at: now,
        };
        let ics = render_single_component_ics(&item, false, None, true, None);
        let etag = compute_resource_etag(&ics);
        assert_eq!(etag.len(), 34); // '"' + 32 hex + '"'

        let parsed = parse_icalendar(&ics).unwrap();
        assert_eq!(parsed.component_type, "VEVENT");
        assert_eq!(parsed.summary.as_deref(), Some("Ship release"));
        assert!(!parsed.has_unsupported_recurrence_or_attendees);
    }
}
