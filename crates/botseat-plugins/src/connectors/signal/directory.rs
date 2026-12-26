//! Bounded pagination helper for Signal contacts and groups directories (`Spec 010.7`).
//!
//! Ensures deterministic ordering (correctly skipping explicit JSON `null` fields emitted by
//! Jackson in `signal-cli`) and caps serialized directory pages at 70,000 characters.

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
            "offset must be a non-negative integer and limit must be between 1 and 100.",
        ));
    }
    let Some(arr) = value.as_array() else {
        return Err(CoreError::unavailable(
            "signal_invalid_directory",
            "Signal returned a non-array directory response.",
        ));
    };
    if arr.iter().any(|row| !row.is_object()) {
        return Err(CoreError::unavailable(
            "signal_invalid_directory",
            "Signal returned a malformed directory entry.",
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
        let serialized_chars = serde_json::to_string(&candidate)
            .map(|s| s.chars().count())
            .unwrap_or(usize::MAX);
        if serialized_chars > MAX_DIRECTORY_PAGE_CHARS {
            selected.pop();
            if selected.is_empty() {
                return Err(CoreError::validation(
                    "signal_directory_entry_too_large",
                    "A single directory record exceeds the 70,000-character page budget; request specific IDs instead.",
                ));
            }
            break;
        }
    }

    Ok(build_page(kind, &selected, offset, total))
}

fn sort_key(row: &Value) -> String {
    for field in ["uuid", "id", "number"] {
        if let Some(s) = row.get(field).and_then(Value::as_str)
            && !s.is_empty()
        {
            return s.to_owned();
        }
    }
    String::new()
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
    fn sorts_deterministically_and_handles_explicit_jackson_nulls() {
        let rows = json!([
            {"uuid": null, "id": null, "number": "+15550003333", "name": "Charlie"},
            {"uuid": "u-1", "id": null, "number": "+15550001111", "name": "Alice"},
            {"uuid": null, "id": null, "number": "+15550002222", "name": "Bob"}
        ]);
        let p1 = directory_page("contacts", rows.clone(), Some(0), Some(2)).unwrap();
        assert_eq!(p1["total"], json!(3));
        assert_eq!(p1["nextOffset"], json!(2));
        // "+15550002222" < "+15550003333" < "u-1"
        assert_eq!(p1["contacts"][0]["name"], json!("Bob"));
        assert_eq!(p1["contacts"][1]["name"], json!("Charlie"));

        let p2 = directory_page("contacts", rows, Some(2), Some(2)).unwrap();
        assert_eq!(p2["nextOffset"], Value::Null);
        assert_eq!(p2["contacts"].as_array().unwrap().len(), 1);
        assert_eq!(p2["contacts"][0]["uuid"], json!("u-1"));

        // Groups with explicit null uuid fall back to id
        let groups = json!([
            {"uuid": null, "id": "grp-b==", "name": "Beta"},
            {"uuid": null, "id": "grp-a==", "name": "Alpha"}
        ]);
        let gp = directory_page("groups", groups, Some(0), Some(10)).unwrap();
        assert_eq!(gp["groups"][0]["id"], json!("grp-a=="));
        assert_eq!(gp["groups"][1]["id"], json!("grp-b=="));
    }

    #[test]
    fn enforces_70000_char_page_cap_using_character_count() {
        let big_note = "测".repeat(40_000);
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
