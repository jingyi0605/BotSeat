//! Per-user sidebar layout (pinned bots, user-defined sections and bot-to-section assignments)
//! persisted in `system_settings` (`namespace = 'sidebar_layout'`, keyed by user id).
//!
//! Uses a versioned sidebar layout contract so every client (desktop, hosted web, mobile)
//! shows the same layout:
//! - `GET /api/v0/settings/sidebar` returns `{ version: 2, pinnedIds, sections, sectionByChannel,
//!   revision, updatedAt }` (revision `0` when the user never saved a layout).
//! - `PATCH /api/v0/settings/sidebar` with `baseRevision`/`baseUpdatedAt` replaces the layout only
//!   when the base matches the stored version, otherwise it answers
//!   `409 sidebar_layout_conflict` with `details.current` carrying the server layout.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ApiResult};

const NAMESPACE: &str = "sidebar_layout";
const INITIAL_UPDATED_AT: &str = "1970-01-01T00:00:00.000Z";
const MAX_SECTION_NAME_CHARS: usize = 48;
pub const SIDEBAR_LAYOUT_CONFLICT_CODE: &str = "sidebar_layout_conflict";

/// Stored layout plus its server-assigned version.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarLayout {
    pub pinned_ids: Vec<String>,
    pub sections: Vec<SidebarSection>,
    pub section_by_channel: Map<String, Value>,
    pub revision: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SidebarSection {
    pub id: String,
    pub name: String,
    pub collapsed: bool,
}

impl SidebarLayout {
    fn empty() -> Self {
        Self {
            pinned_ids: Vec::new(),
            sections: Vec::new(),
            section_by_channel: Map::new(),
            revision: 0,
            updated_at: INITIAL_UPDATED_AT.to_owned(),
        }
    }

    /// Section a bot or group channel is filed under, keyed by its id as stored in
    /// `sectionByChannel` (bot DM entries use the bot id).
    pub fn section_of(&self, id: &str) -> Option<&SidebarSection> {
        let section_id = self.section_by_channel.get(id)?.as_str()?;
        self.sections.iter().find(|s| s.id == section_id)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "version": 2,
            "pinnedIds": self.pinned_ids,
            "sections": self.sections.iter().map(|s| json!({
                "id": s.id,
                "name": s.name,
                "collapsed": s.collapsed,
            })).collect::<Vec<_>>(),
            "sectionByChannel": Value::Object(self.section_by_channel.clone()),
            "revision": self.revision,
            "updatedAt": self.updated_at,
        })
    }

    /// Lenient decode of a stored entry; unknown or malformed parts fall back to empty.
    fn from_stored(value: &Value) -> Self {
        let mut layout = parse_layout_body(value).unwrap_or_else(|_| Self::empty());
        layout.revision = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
        layout.updated_at = value
            .get("updatedAt")
            .and_then(Value::as_str)
            .unwrap_or(INITIAL_UPDATED_AT)
            .to_owned();
        layout
    }
}

fn invalid(message: &str) -> ApiError {
    ApiError::bad_request("invalid_sidebar_preferences", message)
}

fn unique_strings(value: Option<&Value>, label: &str) -> ApiResult<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let arr = value
        .as_array()
        .ok_or_else(|| invalid(&format!("{label} must be a string array")))?;
    let mut out: Vec<String> = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| invalid(&format!("{label} must be a string array")))?;
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_owned());
        }
    }
    Ok(out)
}

/// Parses the layout part (`pinnedIds`, `sections`, `sectionByChannel`) of a request or stored
/// entry. Assignments to unknown sections are dropped.
fn parse_layout_body(body: &Value) -> ApiResult<SidebarLayout> {
    let obj = body
        .as_object()
        .ok_or_else(|| invalid("Sidebar preferences must be a non-array JSON object"))?;

    let pinned_ids = unique_strings(obj.get("pinnedIds"), "pinnedIds")?;

    let mut sections: Vec<SidebarSection> = Vec::new();
    if let Some(raw) = obj.get("sections") {
        let arr = raw
            .as_array()
            .ok_or_else(|| invalid("sections must be an array"))?;
        for item in arr {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid("sidebar section requires a string id"))?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("sidebar section requires a string name"))?;
            let name: String = name.trim().chars().take(MAX_SECTION_NAME_CHARS).collect();
            let collapsed = item
                .get("collapsed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !sections.iter().any(|s| s.id == id) {
                sections.push(SidebarSection {
                    id: id.to_owned(),
                    name,
                    collapsed,
                });
            }
        }
    }

    let mut section_by_channel = Map::new();
    if let Some(raw) = obj.get("sectionByChannel") {
        let map = raw
            .as_object()
            .ok_or_else(|| invalid("sectionByChannel must be an object"))?;
        for (channel_id, section_id) in map {
            let section_id = section_id
                .as_str()
                .ok_or_else(|| invalid("sectionByChannel values must be strings"))?;
            if sections.iter().any(|s| s.id == section_id) {
                section_by_channel.insert(channel_id.clone(), Value::String(section_id.to_owned()));
            }
        }
    }

    Ok(SidebarLayout {
        pinned_ids,
        sections,
        section_by_channel,
        revision: 0,
        updated_at: INITIAL_UPDATED_AT.to_owned(),
    })
}

/// True when the PATCH body is a versioned layout write rather than a legacy key merge.
pub fn is_layout_write(body: &Value) -> bool {
    body.get("baseRevision").is_some()
}

fn next_updated_at(previous: &str) -> String {
    let now = Utc::now();
    let next = DateTime::parse_from_rfc3339(previous)
        .map(|prev| prev.with_timezone(&Utc) + Duration::milliseconds(1))
        .map_or(now, |min| now.max(min));
    next.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn lock_root(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> ApiResult<Map<String, Value>> {
    sqlx::query(
        "INSERT INTO system_settings (namespace, value) VALUES ($1, '{}'::jsonb) \
         ON CONFLICT (namespace) DO NOTHING",
    )
    .bind(NAMESPACE)
    .execute(&mut **tx)
    .await?;
    let value: Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1 FOR UPDATE")
            .bind(NAMESPACE)
            .fetch_one(&mut **tx)
            .await?;
    Ok(value.as_object().cloned().unwrap_or_default())
}

/// Loads the caller's layout (empty layout at revision 0 when never saved).
pub async fn load_layout(pool: &sqlx::PgPool, user_id: &str) -> ApiResult<SidebarLayout> {
    let value: Option<Value> =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
            .bind(NAMESPACE)
            .fetch_optional(pool)
            .await?;
    Ok(value
        .as_ref()
        .and_then(|v| v.get(user_id))
        .map_or_else(SidebarLayout::empty, SidebarLayout::from_stored))
}

/// Replaces the caller's layout when `baseRevision`/`baseUpdatedAt` match the stored version.
pub async fn write_layout(
    pool: &sqlx::PgPool,
    user_id: &str,
    body: &Value,
) -> ApiResult<SidebarLayout> {
    let mut incoming = parse_layout_body(body)?;
    let base_revision = body.get("baseRevision").and_then(Value::as_i64);
    let base_updated_at = body.get("baseUpdatedAt").and_then(Value::as_str);

    let mut tx = pool.begin().await?;
    let mut root = lock_root(&mut tx).await?;
    let current = root
        .get(user_id)
        .map_or_else(SidebarLayout::empty, SidebarLayout::from_stored);

    let base_matches = base_revision == Some(current.revision)
        && base_updated_at.is_some_and(|ts| same_instant(ts, &current.updated_at));
    if !base_matches {
        tx.rollback().await?;
        return Err(ApiError::conflict(
            SIDEBAR_LAYOUT_CONFLICT_CODE,
            "The sidebar layout changed on the server. Pull the latest layout before editing it.",
        )
        .with_details(json!({ "current": current.to_json() })));
    }

    incoming.revision = current.revision + 1;
    incoming.updated_at = next_updated_at(&current.updated_at);
    root.insert(user_id.to_owned(), incoming.to_json());

    sqlx::query(
        "UPDATE system_settings SET value = $2, version = version + 1, updated_at = now() \
         WHERE namespace = $1",
    )
    .bind(NAMESPACE)
    .bind(Value::Object(root))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(incoming)
}

fn same_instant(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (
        DateTime::parse_from_rfc3339(a),
        DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_drops_assignments_to_unknown_sections_and_dedupes() {
        let layout = parse_layout_body(&json!({
            "pinnedIds": ["a", "a", "b"],
            "sections": [
                {"id": "s1", "name": "  Work  ", "collapsed": true},
                {"id": "s1", "name": "dup", "collapsed": false}
            ],
            "sectionByChannel": {"c1": "s1", "c2": "missing"}
        }))
        .unwrap();
        assert_eq!(layout.pinned_ids, vec!["a", "b"]);
        assert_eq!(layout.sections.len(), 1);
        assert_eq!(layout.sections[0].name, "Work");
        assert!(layout.sections[0].collapsed);
        assert_eq!(layout.section_by_channel.len(), 1);
        assert_eq!(layout.section_by_channel["c1"], "s1");
    }

    #[test]
    fn parse_rejects_malformed_fields() {
        assert!(parse_layout_body(&json!({"pinnedIds": [1]})).is_err());
        assert!(parse_layout_body(&json!({"sections": [{"name": "x"}]})).is_err());
        assert!(parse_layout_body(&json!([])).is_err());
    }

    #[test]
    fn next_updated_at_strictly_increases() {
        let future = "2999-01-01T00:00:00.000Z";
        assert_eq!(next_updated_at(future), "2999-01-01T00:00:00.001Z");
        assert!(next_updated_at(INITIAL_UPDATED_AT).as_str() > INITIAL_UPDATED_AT);
    }

    #[test]
    fn stored_round_trip_keeps_version() {
        let mut layout = parse_layout_body(&json!({"pinnedIds": ["x"]})).unwrap();
        layout.revision = 3;
        layout.updated_at = "2026-12-23T00:00:00.000Z".into();
        assert_eq!(SidebarLayout::from_stored(&layout.to_json()), layout);
    }
}
