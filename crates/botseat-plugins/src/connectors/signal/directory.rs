//! Bounded pagination helper for Signal contacts and groups directories (`Spec 010.7`).
//!
//! Ensures deterministic ordering and caps serialized directory pages at 70,000 characters
//! (leaving headroom below the connector's 75,000-character MCP response cap).

use botseat_core::CoreError;
use serde_json::{Map, Value, json};

pub const MAX_DIRECTORY_PAGE_CHARS: usize = 70_000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Paginate a raw JSON array of contact or group objects returned by `signal-cli`.
pub fn directory_page(
    kind: &str,
    value: Value,
    offset: Option<u64>,
    limit: Option<u64>,
) -> Result<Value, CoreError> {
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(25);
    if offset > MAX_SAFE_INTEGER || !(1..=100).contains(&limit) {
        return Err(CoreError::validation(
            "signal_invalid_page",
            "offset must be a non-negative integer and limit must be between 1 and 100",
        ));
    }
    let Some(arr) = value.as_array() else {
        return Err(CoreError::unavailable(
            "signal_invalid_directory",
            "Signal returned a non-array directory response",
        ));
    };
    if arr.iter().any(|row| !row.is_object()) {
        return Err(CoreError::unavailable(
            "signal_invalid_directory",
            "Signal returned a malformed directory entry",
        ));
    }

    let mut records: Vec<Value> = arr.clone();
    records.sort_by_key(sort_key);

    let total = records.len();
    let start = usize::try_from(offset).unwrap_or(usize::MAX).min(total);
    let max_take = usize::try_from(limit).unwrap_or(100);
    let end = start.saturating_add(max_take).min(total);

    let mut selected: Vec<Value> = Vec::new();
    for row in &records[start..end] {
        selected.push(row.clone());
        let candidate = build_page(kind, &selected, offset, total);
        let serialized_len = serde_json::to_string(&candidate)
            .map(|s| s.len())
            .unwrap_or(usize::MAX);
        if serialized_len > MAX_DIRECTORY_PAGE_CHARS {
            selected.pop();
            if selected.is_empty() {
                return Err(CoreError::validation(
                    "signal_directory_entry_too_large",
                    "A single directory record exceeds the 70,000-character page limit; use a targeted lookup.",
                ));
            }
            break;
        }
    }

    Ok(build_page(kind, &selected, offset, total))
}

fn sort_key(row: &Value) -> String {
    row.get("uuid")
        .or_else(|| row.get("id"))
        .or_else(|| row.get("number"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn build_page(kind: &str, selected: &[Value], offset: u64, total: usize) -> Value {
    let next_offset = if (offset as usize).saturating_add(selected.len()) < total {
        Value::Number(((offset as usize) + selected.len()).into())
    } else {
        Value::Null
    };
    let mut map = Map::new();
    map.insert(kind.to_owned(), Value::Array(selected.to_vec()));
    map.insert("offset".to_owned(), json!(offset));
    map.insert("nextOffset".to_owned(), next_offset);
    map.insert("total".to_owned(), json!(total));
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_deterministically_and_paginates_within_size_budget() {
        let rows = json!([
            {"uuid": "u-3", "name": "Charlie"},
            {"uuid": "u-1", "name": "Alice"},
            {"uuid": "u-2", "name": "Bob"}
        ]);
        let p1 = directory_page("contacts", rows.clone(), Some(0), Some(2)).unwrap();
        assert_eq!(p1["total"], json!(3));
        assert_eq!(p1["nextOffset"], json!(2));
        assert_eq!(p1["contacts"][0]["uuid"], json!("u-1"));
        assert_eq!(p1["contacts"][1]["uuid"], json!("u-2"));

        let p2 = directory_page("contacts", rows, Some(2), Some(2)).unwrap();
        assert_eq!(p2["nextOffset"], Value::Null);
        assert_eq!(p2["contacts"].as_array().unwrap().len(), 1);
        assert_eq!(p2["contacts"][0]["uuid"], json!("u-3"));
    }

    #[test]
    fn enforces_70000_char_page_cap() {
        let big_note = "x".repeat(40_000);
        let rows = json!([
            {"id": "g-1", "description": big_note},
            {"id": "g-2", "description": big_note}
        ]);
        let p = directory_page("groups", rows, Some(0), Some(10)).unwrap();
        assert_eq!(p["groups"].as_array().unwrap().len(), 1);
        assert_eq!(p["nextOffset"], json!(1));

        let huge = json!([{"id": "g-huge", "description": "y".repeat(75_000)}]);
        assert!(directory_page("groups", huge, Some(0), Some(10)).is_err());
    }
}
