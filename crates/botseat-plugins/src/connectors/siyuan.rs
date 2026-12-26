//! Native Rust SiYuan Note connector exposing 40 workspace tools.
//!
//! Covers:
//! - System & Notebooks (6): `get_system_info`, `list_notebooks`, `get_notebook_conf`,
//!   `create_notebook`, `manage_notebook`, `remove_notebook`
//! - Documents & Daily Notes (9): `list_docs`, `resolve_doc_path`, `get_doc_markdown`,
//!   `create_doc`, `rename_doc`, `move_docs`, `remove_doc`, `get_daily_note`,
//!   `create_or_append_daily_note`
//! - Blocks (9): `get_block`, `get_child_blocks`, `insert_block`, `append_block`,
//!   `prepend_block`, `update_block`, `move_block`, `set_block_fold`, `delete_block`
//! - Search, Read-Only SQL, Tags, Backlinks & Attributes (6): `search_blocks`, `query_sql`,
//!   `list_tags`, `get_backlinks`, `get_block_attrs`, `set_block_attrs`
//! - Attribute Views (6): `search_attribute_views`, `get_attribute_view`,
//!   `add_attribute_view_rows`, `set_attribute_view_cells`, `add_attribute_view_column`,
//!   `remove_attribute_view_items`
//! - Assets (4): `upload_asset`, `list_assets`, `rename_asset`, `remove_unused_asset`

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use rand::Rng;
use reqwest::multipart::{Form, Part};
use serde_json::{Map, Value, json};

use crate::manifest::{PluginToolDef, ToolRisk};
use crate::redactor::redact_text;
use crate::url_guard::parse_service_url;

pub const DEFAULT_SQL_MAX_ROWS: usize = 100;
pub const MAX_SQL_MAX_ROWS: usize = 500;
pub const DEFAULT_EXPORT_MAX_CHARS: usize = 50_000;
pub const MAX_EXPORT_MAX_CHARS: usize = 200_000;
pub const DEFAULT_CHILD_BLOCKS_LIMIT: usize = 200;
pub const MAX_CHILD_BLOCKS_LIMIT: usize = 500;
pub const MAX_ASSET_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

const FORBIDDEN_SQL_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "REPLACE",
    "DROP",
    "ALTER",
    "CREATE",
    "TRUNCATE",
    "ATTACH",
    "DETACH",
    "PRAGMA",
    "VACUUM",
    "REINDEX",
    "ANALYZE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "RELEASE",
    "EXPLAIN",
    "GRANT",
    "REVOKE",
    "MERGE",
    "CALL",
    "EXEC",
    "EXECUTE",
    "LOAD_EXTENSION",
];

const AV_KEY_TYPES: &[&str] = &[
    "text", "number", "date", "select", "mSelect", "url", "email", "phone", "checkbox", "mAsset",
    "relation", "rollup", "template",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum SqlTokenKind {
    Word,
    Number,
    Punct,
    Quoted,
}

#[derive(Debug, Clone)]
struct SqlToken {
    kind: SqlTokenKind,
    upper: String,
    raw: String,
    start: usize,
    end: usize,
    depth: usize,
}

fn tokenize_sql(stmt: &str) -> Result<Vec<SqlToken>, CoreError> {
    let bytes = stmt.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut tokens = Vec::new();

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Reject SQL comments to prevent keyword smuggling or hidden statements
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            return Err(CoreError::forbidden(
                "siyuan_sql_forbidden",
                "SQL comments (--) are not allowed in query_sql. Send a clean read-only SELECT or WITH query.",
            ));
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            return Err(CoreError::forbidden(
                "siyuan_sql_forbidden",
                "SQL block comments (/* ... */) are not allowed in query_sql. Send a clean read-only SELECT or WITH query.",
            ));
        }

        // Quoted strings / identifiers
        if matches!(b, b'\'' | b'"' | b'`' | b'[') {
            let close_byte = if b == b'[' { b']' } else { b };
            let start = i;
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == close_byte {
                    if close_byte != b']' && i + 1 < len && bytes[i + 1] == close_byte {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(CoreError::validation(
                    "siyuan_sql_forbidden",
                    "Unterminated quoted string or identifier in SQL.",
                ));
            }
            let raw = stmt[start..i].to_owned();
            tokens.push(SqlToken {
                kind: SqlTokenKind::Quoted,
                upper: String::new(),
                raw,
                start,
                end: i,
                depth,
            });
            continue;
        }

        if b == b'(' {
            tokens.push(SqlToken {
                kind: SqlTokenKind::Punct,
                upper: "(".to_owned(),
                raw: "(".to_owned(),
                start: i,
                end: i + 1,
                depth,
            });
            depth += 1;
            i += 1;
            continue;
        }

        if b == b')' {
            if depth == 0 {
                return Err(CoreError::validation(
                    "siyuan_sql_forbidden",
                    "Unbalanced closing parenthesis ')' in SQL.",
                ));
            }
            depth -= 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::Punct,
                upper: ")".to_owned(),
                raw: ")".to_owned(),
                start: i,
                end: i + 1,
                depth,
            });
            i += 1;
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let raw = stmt[start..i].to_owned();
            let upper = raw.to_ascii_uppercase();
            tokens.push(SqlToken {
                kind: SqlTokenKind::Word,
                upper,
                raw,
                start,
                end: i,
                depth,
            });
            continue;
        }

        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let raw = stmt[start..i].to_owned();
            tokens.push(SqlToken {
                kind: SqlTokenKind::Number,
                upper: raw.clone(),
                raw,
                start,
                end: i,
                depth,
            });
            continue;
        }

        // Advance one UTF-8 character safely for punctuation or non-ASCII characters
        let ch = stmt[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let raw = stmt[i..i + ch_len].to_owned();
        tokens.push(SqlToken {
            kind: SqlTokenKind::Punct,
            upper: raw.clone(),
            raw,
            start: i,
            end: i + ch_len,
            depth,
        });
        i += ch_len;
    }

    if depth != 0 {
        return Err(CoreError::validation(
            "siyuan_sql_forbidden",
            "Unclosed parenthesis '(' in SQL.",
        ));
    }

    Ok(tokens)
}

/// Strictly enforce read-only SQL semantics (`SELECT` / `WITH ... SELECT` only, zero comments,
/// zero write/DDL keywords, single statement) and guarantee a top-level `LIMIT <= max_rows`.
pub fn guard_siyuan_readonly_sql(raw_stmt: &str, max_rows: usize) -> Result<String, CoreError> {
    if max_rows == 0 || max_rows > MAX_SQL_MAX_ROWS {
        return Err(CoreError::validation(
            "invalid_args",
            format!("maxRows must be an integer between 1 and {MAX_SQL_MAX_ROWS}."),
        ));
    }
    let trimmed = raw_stmt.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "siyuan_sql_forbidden",
            "SQL query must not be empty",
        ));
    }

    let tokens = tokenize_sql(trimmed)?;
    if tokens.is_empty() {
        return Err(CoreError::validation(
            "siyuan_sql_forbidden",
            "SQL query must not be empty",
        ));
    }

    // Reject multiple statements; allow at most a single trailing semicolon and strip it.
    let semicolon_indices: Vec<usize> = tokens
        .iter()
        .enumerate()
        .filter_map(|(idx, tok)| (tok.kind == SqlTokenKind::Punct && tok.raw == ";").then_some(idx))
        .collect();

    let (cleaned_sql, effective_tokens): (&str, &[SqlToken]) = if !semicolon_indices.is_empty() {
        if semicolon_indices.len() > 1 || semicolon_indices[0] != tokens.len() - 1 {
            return Err(CoreError::forbidden(
                "siyuan_sql_forbidden",
                "Multiple SQL statements separated by ';' are not allowed in query_sql.",
            ));
        }
        let semi = &tokens[tokens.len() - 1];
        (
            trimmed[..semi.start].trim_end(),
            &tokens[..tokens.len() - 1],
        )
    } else {
        (trimmed, &tokens[..])
    };

    if effective_tokens.is_empty() {
        return Err(CoreError::validation(
            "siyuan_sql_forbidden",
            "SQL query must not be empty",
        ));
    }

    let first = &effective_tokens[0];
    if first.kind != SqlTokenKind::Word || (first.upper != "SELECT" && first.upper != "WITH") {
        return Err(CoreError::forbidden(
            "siyuan_sql_forbidden",
            "Only read-only SELECT or WITH queries are permitted in query_sql.",
        ));
    }

    if first.upper == "WITH"
        && !effective_tokens
            .iter()
            .any(|t| t.kind == SqlTokenKind::Word && t.upper == "SELECT")
    {
        return Err(CoreError::forbidden(
            "siyuan_sql_forbidden",
            "WITH queries must include a SELECT clause in query_sql.",
        ));
    }

    for tok in effective_tokens {
        if tok.kind == SqlTokenKind::Word && FORBIDDEN_SQL_KEYWORDS.contains(&tok.upper.as_str()) {
            return Err(CoreError::forbidden(
                "siyuan_sql_forbidden",
                format!(
                    "Forbidden SQL keyword '{}' detected. Only read-only queries are allowed.",
                    tok.upper
                ),
            ));
        }
    }

    let mut top_limit_idx: Option<usize> = None;
    for (idx, tok) in effective_tokens.iter().enumerate() {
        if tok.depth == 0 && tok.kind == SqlTokenKind::Word && tok.upper == "LIMIT" {
            top_limit_idx = Some(idx);
        }
    }

    let Some(limit_idx) = top_limit_idx else {
        return Ok(format!("{cleaned_sql} LIMIT {max_rows}"));
    };

    let after_limit = effective_tokens.get(limit_idx + 1);
    let after_next = effective_tokens.get(limit_idx + 2);
    let after_comma = effective_tokens.get(limit_idx + 3);

    // Pattern 1: LIMIT <offset>, <count>
    if let (Some(a), Some(b), Some(c)) = (after_limit, after_next, after_comma)
        && a.kind == SqlTokenKind::Number
        && a.raw.chars().all(|ch| ch.is_ascii_digit())
        && b.kind == SqlTokenKind::Punct
        && b.raw == ","
        && c.kind == SqlTokenKind::Number
        && c.raw.chars().all(|ch| ch.is_ascii_digit())
        && let Ok(count) = c.raw.parse::<usize>()
    {
        if count <= max_rows {
            return Ok(cleaned_sql.to_owned());
        }
        return Ok(format!(
            "{}{max_rows}{}",
            &cleaned_sql[..c.start],
            &cleaned_sql[c.end..]
        ));
    }

    // Pattern 2: LIMIT <count> [OFFSET ...]
    if let Some(a) = after_limit
        && a.kind == SqlTokenKind::Number
        && a.raw.chars().all(|ch| ch.is_ascii_digit())
        && let Ok(count) = a.raw.parse::<usize>()
    {
        if count <= max_rows {
            return Ok(cleaned_sql.to_owned());
        }
        return Ok(format!(
            "{}{max_rows}{}",
            &cleaned_sql[..a.start],
            &cleaned_sql[a.end..]
        ));
    }

    Ok(format!("SELECT * FROM ({cleaned_sql}) LIMIT {max_rows}"))
}

/// Strictly allow only single-statement `SELECT` or `WITH ... SELECT` queries on SiYuan SQLite.
pub fn validate_siyuan_readonly_sql(sql: &str) -> Result<(), CoreError> {
    guard_siyuan_readonly_sql(sql, DEFAULT_SQL_MAX_ROWS).map(|_| ())
}

fn sanitize_siyuan_text(text: &str, token: &str) -> String {
    let encoded =
        percent_encoding::utf8_percent_encode(token.trim(), percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    redact_text(text, &[token, &encoded])
}

/// Generate a SiYuan-compatible ID: `YYYYMMDDHHmmss-xxxxxxx` (7 lowercase alphanumeric chars).
pub fn generate_siyuan_id() -> String {
    let stamp = Utc::now().format("%Y%m%d%H%M%S").to_string();
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let mut suffix = String::with_capacity(7);
    for _ in 0..7 {
        let idx = rng.random_range(0..ALPHABET.len());
        suffix.push(ALPHABET[idx] as char);
    }
    format!("{stamp}-{suffix}")
}

fn extract_block_ids_from_operations(operations: &Value) -> Vec<String> {
    let Some(arr) = operations.as_array() else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for tx in arr {
        let Some(tx_obj) = tx.as_object() else {
            continue;
        };
        let candidates: Vec<&Value> = match tx_obj.get("doOperations").and_then(Value::as_array) {
            Some(ops) => ops.iter().collect(),
            None => vec![tx],
        };
        for op in candidates {
            if let Some(id) = op.get("id").and_then(Value::as_str)
                && !id.is_empty()
                && seen.insert(id.to_owned())
            {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

fn normalize_av_cell(raw_cell: &Value) -> Value {
    let val = raw_cell
        .get("value")
        .filter(|v| v.is_object())
        .unwrap_or(raw_cell);
    let key_id = val
        .get("keyID")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw_cell
                .get("keyID")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });
    let mut out = Map::new();
    if let Some(kid) = key_id {
        out.insert("keyId".to_owned(), json!(kid));
    }
    if let Some(vid) = val.get("id").and_then(Value::as_str) {
        out.insert("valueId".to_owned(), json!(vid));
    }
    if let Some(bid) = val.get("blockID").and_then(Value::as_str) {
        out.insert("blockId".to_owned(), json!(bid));
    }
    if let Some(ty) = val.get("type").and_then(Value::as_str) {
        out.insert("type".to_owned(), json!(ty));
    }
    out.insert("value".to_owned(), val.clone());
    Value::Object(out)
}

fn decode_base64_payload(raw: &str) -> Result<Vec<u8>, CoreError> {
    let trimmed = raw.trim();
    let payload = if let Some(idx) = trimmed.find(";base64,") {
        if trimmed[..idx].to_ascii_lowercase().starts_with("data:") {
            &trimmed[idx + 8..]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err(CoreError::validation(
            "invalid_args",
            "contentBase64 must be a valid non-empty base64 string.",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .map_err(|_| {
            CoreError::validation(
                "invalid_args",
                "contentBase64 must be a valid non-empty base64 string.",
            )
        })?;
    if bytes.is_empty() {
        return Err(CoreError::validation(
            "invalid_args",
            "Decoded base64 file content must not be empty.",
        ));
    }
    if bytes.len() > MAX_ASSET_UPLOAD_BYTES {
        return Err(CoreError::validation(
            "invalid_args",
            format!("Asset exceeds the {MAX_ASSET_UPLOAD_BYTES} byte (25 MB) upload limit."),
        ));
    }
    Ok(bytes)
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CoreError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CoreError::validation("invalid_args", format!("'{key}' is required")))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn non_empty_id_schema(desc: &str) -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": 128,
        "description": desc,
    })
}

fn siyuan_tool(name: &str, desc: &str, risk: ToolRisk, input_schema: Value) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk,
        input_schema,
        read_only_hint: Some(risk == ToolRisk::Read),
        host_only: false,
    }
}

/// Tool manifest definitions for the 40 built-in SiYuan Note operations.
pub fn siyuan_tool_defs() -> Vec<PluginToolDef> {
    vec![
        // 1. System & Notebooks (6)
        siyuan_tool(
            "get_system_info",
            "Verify SiYuan Note Kernel API reachability and token auth, returning the server version, current timestamp, and normalized endpoint URL.",
            ToolRisk::Read,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        siyuan_tool(
            "list_notebooks",
            "Fetch every notebook (box) configured in SiYuan along with its identifier, display name, icon, sort priority, and open/closed status.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "includeClosed": { "type": "boolean", "description": "Include closed notebooks in the response (defaults to true)." }
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_notebook_conf",
            "Inspect settings for one SiYuan notebook, covering sort options, dailyNoteSavePath, and dailyNoteTemplatePath.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": { "notebook": non_empty_id_schema("Target notebook ID.") },
                "required": ["notebook"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "create_notebook",
            "Initialize an empty SiYuan notebook and return its newly assigned metadata.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Display name of the new notebook." }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "manage_notebook",
            "Change the state or configuration of a SiYuan notebook: open, close, rename, or apply set_conf updates.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "notebook": non_empty_id_schema("Target notebook ID."),
                    "action": { "type": "string", "enum": ["open", "close", "rename", "set_conf"], "description": "Management action to perform." },
                    "name": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Required when action is 'rename'." },
                    "conf": { "type": "object", "description": "Notebook configuration object, required when action is 'set_conf'." }
                },
                "required": ["notebook", "action"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "remove_notebook",
            "DESTRUCTIVE: Erase a SiYuan notebook together with every document it contains. Double-check the notebook ID and name and obtain explicit user approval before calling.",
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": { "notebook": non_empty_id_schema("ID of the notebook to permanently remove.") },
                "required": ["notebook"],
                "additionalProperties": false
            }),
        ),
        // 2. Documents & Daily Notes (9)
        siyuan_tool(
            "list_docs",
            "Enumerate child documents beneath a notebook's root ('/') or inside a parent document's storage path (for instance '/20261208120000-xxxxxxx.sy').",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "notebook": non_empty_id_schema("Notebook ID."),
                    "path": { "type": "string", "description": "Storage path prefix inside the notebook. Defaults to '/'." },
                    "sort": { "type": "integer", "description": "Optional SiYuan sort mode number." },
                    "maxListCount": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum number of documents to return (1-500). Defaults to 100." }
                },
                "required": ["notebook"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "resolve_doc_path",
            "Translate between a SiYuan block/document ID and its readable hPath or internal storage path. Supply 'id' alone, or pass 'hPath' (optionally paired with 'notebook').",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Block or document ID to resolve to hPath and storage path."),
                    "notebook": non_empty_id_schema("Notebook ID when resolving hPath (falls back to SIYUAN_DEFAULT_NOTEBOOK)."),
                    "hPath": { "type": "string", "minLength": 1, "description": "Human-readable path (e.g. '/Projects/Weekly Report') to resolve to document IDs." }
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_doc_markdown",
            "Fetch a SiYuan document's Markdown export in bounded slices (using offset and maxChars) so large notes do not exceed context limits.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Document root block ID."),
                    "offset": { "type": "integer", "minimum": 0, "description": "Character offset to start reading from. Defaults to 0." },
                    "maxChars": { "type": "integer", "minimum": 1, "maximum": MAX_EXPORT_MAX_CHARS, "description": "Maximum characters to return (1-200000). Defaults to 50000." },
                    "refMode": { "type": "integer", "description": "Optional SiYuan export refMode." },
                    "embedMode": { "type": "integer", "description": "Optional SiYuan export embedMode." },
                    "yfm": { "type": "boolean", "description": "Whether to include YAML frontmatter." }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "create_doc",
            "Create a SiYuan document under a readable path (such as '/Notes/Draft') using optional starter Markdown and tags; uses SIYUAN_DEFAULT_NOTEBOOK when notebook is not specified.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "notebook": non_empty_id_schema("Target notebook ID (optional if SIYUAN_DEFAULT_NOTEBOOK is set)."),
                    "path": { "type": "string", "minLength": 1, "description": "Human-readable document path, e.g. '/Projects/Weekly Summary'." },
                    "markdown": { "type": "string", "description": "Initial Markdown body. Defaults to empty string." },
                    "tags": { "type": "array", "items": { "type": "string", "minLength": 1 }, "maxItems": 50, "description": "Optional tags to set on the created document." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "rename_doc",
            "Change the title of a SiYuan document identified by ID.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Document ID."),
                    "title": { "type": "string", "minLength": 1, "maxLength": 500, "description": "New document title." }
                },
                "required": ["id", "title"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "move_docs",
            "Relocate between 1 and 100 SiYuan documents beneath a destination notebook ID or parent document ID.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "fromIds": { "type": "array", "items": non_empty_id_schema("Source document ID."), "minItems": 1, "maxItems": 100, "description": "Document IDs to move." },
                    "toId": non_empty_id_schema("Destination notebook ID or parent document ID.")
                },
                "required": ["fromIds", "toId"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "remove_doc",
            "DESTRUCTIVE: Irreversibly erase a SiYuan document and any nested sub-documents by ID. Confirm the document's title and path with the user beforehand.",
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": { "id": non_empty_id_schema("ID of the document to permanently remove.") },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_daily_note",
            "Inspect whether a daily note exists for today or a given YYYY-MM-DD date without creating one.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "notebook": non_empty_id_schema("Notebook ID (optional if SIYUAN_DEFAULT_NOTEBOOK is set)."),
                    "date": { "type": "string", "pattern": "^\\d{4}-\\d{2}-\\d{2}$", "description": "Optional date in YYYY-MM-DD format. Defaults to today." }
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "create_or_append_daily_note",
            "Open or initialize today's daily note in the chosen notebook, with optional Markdown inserted at the start or end.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "notebook": non_empty_id_schema("Notebook ID (optional if SIYUAN_DEFAULT_NOTEBOOK is set)."),
                    "markdown": { "type": "string", "description": "Markdown text to write into the daily note once it is ready." },
                    "position": { "type": "string", "enum": ["append", "prepend"], "description": "Insertion placement ('append' by default, or 'prepend')." }
                },
                "additionalProperties": false
            }),
        ),
        // 3. Block Operations (9)
        siyuan_tool(
            "get_block",
            "Fetch a SiYuan block's Kramdown text together with location metadata (rootID, rootTitle, box, path, hPath).",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": { "id": non_empty_id_schema("Target block ID.") },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_child_blocks",
            "Retrieve immediate child blocks belonging to a document or parent block ID, paged via offset and limit.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Parent block or document ID."),
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_CHILD_BLOCKS_LIMIT, "description": "Maximum child blocks to return (1-500). Defaults to 200." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Zero-based offset into the child block list. Defaults to 0." }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "insert_block",
            "Create a block positioned by one or more anchors (parentId, previousId, nextId), accepting either markdown or dom content via dataType.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "data": { "type": "string", "minLength": 1, "description": "Block content in Markdown or SiYuan DOM format." },
                    "dataType": { "type": "string", "enum": ["markdown", "dom"], "description": "Content format. Defaults to 'markdown'." },
                    "parentId": non_empty_id_schema("Parent block or document ID."),
                    "previousId": non_empty_id_schema("Insert immediately after this sibling block ID."),
                    "nextId": non_empty_id_schema("Insert immediately before this sibling block ID.")
                },
                "required": ["data"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "append_block",
            "Add a child block at the end of a parent block or document.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "parentId": non_empty_id_schema("Parent block or document ID."),
                    "data": { "type": "string", "minLength": 1, "description": "Block content in Markdown or SiYuan DOM format." },
                    "dataType": { "type": "string", "enum": ["markdown", "dom"], "description": "Content format. Defaults to 'markdown'." }
                },
                "required": ["parentId", "data"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "prepend_block",
            "Add a child block at the start of a parent block or document.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "parentId": non_empty_id_schema("Parent block or document ID."),
                    "data": { "type": "string", "minLength": 1, "description": "Block content in Markdown or SiYuan DOM format." },
                    "dataType": { "type": "string", "enum": ["markdown", "dom"], "description": "Content format. Defaults to 'markdown'." }
                },
                "required": ["parentId", "data"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "update_block",
            "Replace a block's content by ID while keeping its original block ID, attributes, and incoming links intact.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Target block ID."),
                    "data": { "type": "string", "minLength": 1, "description": "Replacement block content in Markdown or SiYuan DOM format." },
                    "dataType": { "type": "string", "enum": ["markdown", "dom"], "description": "Content format. Defaults to 'markdown'." }
                },
                "required": ["id", "data"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "move_block",
            "Reposition a block under a target parentId and/or immediately following a previousId sibling.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Block ID to move."),
                    "parentId": non_empty_id_schema("Destination parent block or document ID."),
                    "previousId": non_empty_id_schema("Destination preceding sibling block ID.")
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "set_block_fold",
            "Collapse or expand a heading, list item, or super block by ID.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Target block ID."),
                    "folded": { "type": "boolean", "description": "true to fold, false to unfold." }
                },
                "required": ["id", "folded"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "delete_block",
            "DESTRUCTIVE: Irreversibly erase a block together with its descendants by ID. Review the block content and get explicit user approval beforehand.",
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": { "id": non_empty_id_schema("ID of the block to permanently delete.") },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        // 4. Search, Read-Only SQL, Tags, Backlinks & Attributes (6)
        siyuan_tool(
            "search_blocks",
            "Run full-text search over SiYuan blocks with optional notebook, path, block-type filters, and paged output.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "description": "Search query string." },
                    "notebook": non_empty_id_schema("Optional notebook ID to scope search."),
                    "paths": { "type": "array", "items": { "type": "string", "minLength": 1 }, "description": "Optional SiYuan search path filters." },
                    "types": { "type": "object", "description": "Optional SiYuan block type filter flags." },
                    "page": { "type": "integer", "minimum": 1, "description": "1-based page number. Defaults to 1." },
                    "pageSize": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Results per page (1-100). Defaults to 20." },
                    "orderBy": { "type": "integer", "description": "Optional SiYuan search orderBy code." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "query_sql",
            "Run a read-only SQLite query (SELECT or WITH statements only) on SiYuan's index tables such as blocks, attributes, or refs; a row LIMIT cap is enforced automatically.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "stmt": { "type": "string", "minLength": 1, "description": "Read-only SELECT or WITH SQL statement." },
                    "maxRows": { "type": "integer", "minimum": 1, "maximum": MAX_SQL_MAX_ROWS, "description": "Maximum rows to return (1-500). Defaults to 100." }
                },
                "required": ["stmt"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "list_tags",
            "Enumerate workspace tags in SiYuan, with an optional keyword substring filter.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "description": "Optional keyword filter." },
                    "sort": { "type": "integer", "description": "Optional SiYuan tag sort mode." }
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_backlinks",
            "Fetch incoming links and unlinked mentions that reference a given SiYuan block or document ID.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Target block or document ID."),
                    "keyword": { "type": "string", "description": "Optional filter keyword for backlinks." },
                    "mentionKeyword": { "type": "string", "description": "Optional filter keyword for mentions." },
                    "sort": { "type": "string", "description": "Optional backlink sort mode." },
                    "mentionSort": { "type": "string", "description": "Optional mention sort mode." }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_block_attrs",
            "Read every standard (name, alias, memo, bookmark, tags) and custom-* attribute attached to a block or document.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": { "id": non_empty_id_schema("Block or document ID.") },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "set_block_attrs",
            "Update block or document metadata—either custom-* keys or built-in fields (tags, memo, bookmark, alias, name). Pass '' (empty string) to clear an attribute.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "id": non_empty_id_schema("Block or document ID."),
                    "attrs": { "type": "object", "additionalProperties": { "type": "string" }, "minProperties": 1, "description": "Attribute map to apply; pass '' to remove an existing key." }
                },
                "required": ["id", "attrs"],
                "additionalProperties": false
            }),
        ),
        // 5. Attribute Views (6)
        siyuan_tool(
            "search_attribute_views",
            "Find SiYuan Attribute View databases (avID) matching a keyword, or omit the keyword to enumerate available views.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "description": "Optional search keyword. Defaults to ''." },
                    "avId": non_empty_id_schema("Optional attribute view ID to exclude from results.")
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "get_attribute_view",
            "Inspect an Attribute View database's column definitions, select options, view metadata, and paged row records.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "avId": non_empty_id_schema("Attribute View ID (avID)."),
                    "blockId": non_empty_id_schema("Optional database block ID containing this attribute view."),
                    "viewId": non_empty_id_schema("Optional specific view ID to render."),
                    "query": { "type": "string", "description": "Optional filter query string." },
                    "page": { "type": "integer", "minimum": 1, "description": "1-based page number. Defaults to 1." },
                    "pageSize": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Rows per page (1-200). Defaults to 50." }
                },
                "required": ["avId"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "add_attribute_view_rows",
            "Insert rows into an Attribute View database: bind existing blocks via mode='bind_blocks' (with srcs) or create standalone entries via mode='detached_rows' (with rowsValues).",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "avId": non_empty_id_schema("Attribute View ID (avID)."),
                    "mode": { "type": "string", "enum": ["bind_blocks", "detached_rows"], "description": "Whether to bind existing blocks or create detached rows." },
                    "blockId": non_empty_id_schema("Optional database block ID."),
                    "viewId": non_empty_id_schema("Optional view ID (used in detached_rows mode)."),
                    "srcs": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": non_empty_id_schema("Block ID (or new row ID if isDetached is true)."),
                                "isDetached": { "type": "boolean" },
                                "content": { "type": "string" }
                            },
                            "required": ["id"],
                            "additionalProperties": false
                        }
                    },
                    "rowsValues": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": { "type": "array", "items": { "type": "object" } }
                    }
                },
                "required": ["avId", "mode"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "set_attribute_view_cells",
            "Write updated values for 1 to 100 Attribute View cells.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "avId": non_empty_id_schema("Attribute View ID (avID)."),
                    "cells": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "properties": {
                                "keyId": non_empty_id_schema("Column key ID."),
                                "itemId": non_empty_id_schema("Row/item ID."),
                                "rowId": non_empty_id_schema("Alias for itemId / rowID."),
                                "value": { "type": "object", "description": "SiYuan AVValue patch object." }
                            },
                            "required": ["keyId", "value"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["avId", "cells"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "add_attribute_view_column",
            "Append a column (key) to an Attribute View database; a SiYuan-style keyId is created automatically when not supplied.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "avId": non_empty_id_schema("Attribute View ID (avID)."),
                    "keyName": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Display name for the new column." },
                    "keyType": { "type": "string", "enum": AV_KEY_TYPES, "description": "SiYuan Attribute View column type." },
                    "keyId": non_empty_id_schema("Optional explicit column key ID (auto-generated if omitted)."),
                    "keyIcon": { "type": "string", "description": "Optional icon name or emoji for the column." },
                    "previousKeyId": non_empty_id_schema("Optional column key ID to insert after.")
                },
                "required": ["avId", "keyName", "keyType"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "remove_attribute_view_items",
            "DESTRUCTIVE: Delete rows (target='rows' with srcIds) or drop a column (target='column' with keyId) inside an Attribute View database. Obtain explicit user approval before executing.",
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": {
                    "avId": non_empty_id_schema("Attribute View ID (avID)."),
                    "target": { "type": "string", "enum": ["rows", "column"], "description": "Whether to remove rows or delete a column." },
                    "srcIds": { "type": "array", "items": non_empty_id_schema("Row/block ID to remove."), "minItems": 1, "maxItems": 100 },
                    "keyId": non_empty_id_schema("Column key ID to delete. Required when target='column'."),
                    "removeRelationDest": { "type": "boolean", "description": "Optional flag when deleting a relation column." }
                },
                "required": ["avId", "target"],
                "additionalProperties": false
            }),
        ),
        // 6. Assets (4)
        siyuan_tool(
            "upload_asset",
            "Send an image or file attachment to SiYuan's assets folder via multipart/form-data (up to 25 MB). Pass either 'filePath' or both 'contentBase64' and 'fileName'.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "filePath": { "type": "string", "minLength": 1, "description": "Local file path (mutually exclusive with contentBase64)." },
                    "contentBase64": { "type": "string", "minLength": 1, "description": "Base64-encoded file content (requires fileName; mutually exclusive with filePath)." },
                    "fileName": { "type": "string", "minLength": 1, "maxLength": 255, "description": "Target filename (required when contentBase64 is used)." },
                    "assetsDirPath": { "type": "string", "minLength": 1, "description": "SiYuan assets directory path. Defaults to '/assets/'." },
                    "docId": non_empty_id_schema("Optional document ID to associate with the uploaded asset.")
                },
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "list_assets",
            "Inspect SiYuan assets according to scope: 'doc' lists files linked in docId, 'doc_images' lists images linked in docId, 'unused' finds unreferenced files, and 'stat' fetches metadata for assetPath.",
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["doc", "doc_images", "unused", "stat"], "description": "Query scope." },
                    "docId": non_empty_id_schema("Required when scope is 'doc' or 'doc_images'."),
                    "assetPath": { "type": "string", "minLength": 1, "description": "Relative asset path (e.g. 'assets/image.png'). Required when scope is 'stat'." },
                    "keyword": { "type": "string", "description": "Optional case-insensitive substring filter for list scopes." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum asset paths to return for list scopes (1-500). Defaults to 100." }
                },
                "required": ["scope"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "rename_asset",
            "Change the filename of a stored SiYuan asset and rewrite document links referencing it.",
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "oldPath": { "type": "string", "minLength": 1, "description": "Existing relative asset path (e.g. 'assets/old.png')." },
                    "newName": { "type": "string", "minLength": 1, "maxLength": 255, "description": "New asset filename (with extension)." }
                },
                "required": ["oldPath", "newName"],
                "additionalProperties": false
            }),
        ),
        siyuan_tool(
            "remove_unused_asset",
            "DESTRUCTIVE: Permanently erase a single unreferenced file from SiYuan's asset store. Require user confirmation after inspecting candidates via list_assets(scope='unused').",
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "minLength": 1, "description": "Relative asset path to delete (e.g. 'assets/unused-20261208.png')." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        ),
    ]
}

#[derive(Debug, Clone)]
pub struct SiYuanClient {
    base_url: String,
    api_token: String,
    default_notebook: Option<String>,
    client: reqwest::Client,
}

impl SiYuanClient {
    pub fn new(base_url: &str, api_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::new_with_default_notebook(base_url, api_token, None)
    }

    pub fn new_with_default_notebook(
        base_url: &str,
        api_token: impl Into<String>,
        default_notebook: Option<String>,
    ) -> Result<Self, CoreError> {
        let parsed = parse_service_url(base_url)?;
        if parsed.query().is_some() || parsed.fragment().is_some() || base_url.contains('#') {
            return Err(CoreError::validation(
                "invalid_siyuan_url",
                "SIYUAN_BASE_URL must not contain query parameters or URL fragments.",
            ));
        }
        let token = api_token.into().trim().to_owned();
        if token.is_empty() {
            return Err(CoreError::validation(
                "siyuan_token_missing",
                "SIYUAN_API_TOKEN is required.",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("siyuan_client_init", e.to_string()))?;
        let norm_default = default_notebook
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            api_token: token,
            default_notebook: norm_default,
            client,
        })
    }

    pub fn resolve_notebook(&self, explicit: Option<&str>) -> Result<String, CoreError> {
        if let Some(nb) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(nb.to_owned());
        }
        if let Some(ref nb) = self.default_notebook {
            return Ok(nb.clone());
        }
        Err(CoreError::validation(
            "invalid_args",
            "notebook is required (or configure SIYUAN_DEFAULT_NOTEBOOK in this plugin's account settings).",
        ))
    }

    /// Legacy helper returning raw SiYuan JSON envelope for `/api/notebook/lsNotebooks`.
    pub async fn list_notebooks(&self) -> Result<Value, CoreError> {
        self.post_kernel_raw("/api/notebook/lsNotebooks", json!({}))
            .await
    }

    /// Legacy helper executing read-only SQL and returning raw SiYuan JSON envelope.
    pub async fn query_sql(&self, stmt: &str) -> Result<Value, CoreError> {
        let guarded = guard_siyuan_readonly_sql(stmt, DEFAULT_SQL_MAX_ROWS)?;
        self.post_kernel_raw("/api/query/sql", json!({ "stmt": guarded }))
            .await
    }

    async fn post_kernel_raw(&self, path: &str, body: Value) -> Result<Value, CoreError> {
        let endpoint = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        let url = format!("{}{endpoint}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Token {}", self.api_token))
            .header("Accept", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "siyuan_api_error",
                    sanitize_siyuan_text(&e.to_string(), &self.api_token),
                )
            })?;
        let status = resp.status();
        let raw_text = resp.text().await.unwrap_or_default();
        let safe_text = sanitize_siyuan_text(&raw_text, &self.api_token);
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(CoreError::unauthorized(
                "siyuan_auth_error",
                format!(
                    "SiYuan API token was rejected (HTTP {}) on {endpoint}. Check SIYUAN_API_TOKEN.",
                    status.as_u16()
                ),
            ));
        }
        let parsed: Value = serde_json::from_str(&raw_text).map_err(|_| {
            CoreError::unavailable(
                "siyuan_api_error",
                format!(
                    "SiYuan returned HTTP {} with non-JSON response on {endpoint}: {}",
                    status.as_u16(),
                    safe_text.chars().take(300).collect::<String>()
                ),
            )
        })?;
        let code = parsed.get("code").and_then(Value::as_i64);
        if matches!(code, Some(401 | 403)) {
            return Err(CoreError::unauthorized(
                "siyuan_auth_error",
                format!(
                    "SiYuan API token was rejected (code {}) on {endpoint}. Check SIYUAN_API_TOKEN.",
                    code.unwrap()
                ),
            ));
        }
        if !status.is_success() || code != Some(0) {
            let msg = parsed
                .get("msg")
                .and_then(Value::as_str)
                .map(|m| sanitize_siyuan_text(m, &self.api_token))
                .unwrap_or_else(|| safe_text.chars().take(300).collect());
            if status == reqwest::StatusCode::NOT_FOUND {
                return Err(CoreError::not_found(
                    "siyuan_api_not_found",
                    format!("SiYuan API {endpoint} returned 404: {msg}"),
                ));
            }
            return Err(CoreError::unavailable(
                "siyuan_api_error",
                format!(
                    "SiYuan API error on {endpoint} (HTTP {}, code {:?}): {msg}",
                    status.as_u16(),
                    code
                ),
            ));
        }
        Ok(parsed)
    }

    async fn post_json(&self, path: &str, body: Value) -> Result<Value, CoreError> {
        let env = self.post_kernel_raw(path, body).await?;
        Ok(env.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn post_form(&self, path: &str, form: Form) -> Result<Value, CoreError> {
        let endpoint = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        let url = format!("{}{endpoint}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .timeout(Duration::from_secs(60))
            .header("Authorization", format!("Token {}", self.api_token))
            .header("Accept", "application/json")
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "siyuan_api_error",
                    sanitize_siyuan_text(&e.to_string(), &self.api_token),
                )
            })?;
        let status = resp.status();
        let raw_text = resp.text().await.unwrap_or_default();
        let safe_text = sanitize_siyuan_text(&raw_text, &self.api_token);
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(CoreError::unauthorized(
                "siyuan_auth_error",
                format!(
                    "SiYuan API token was rejected (HTTP {}) on {endpoint}.",
                    status.as_u16()
                ),
            ));
        }
        let parsed: Value = serde_json::from_str(&raw_text).map_err(|_| {
            CoreError::unavailable(
                "siyuan_api_error",
                format!(
                    "SiYuan returned HTTP {} with non-JSON response on {endpoint}: {}",
                    status.as_u16(),
                    safe_text.chars().take(300).collect::<String>()
                ),
            )
        })?;
        let code = parsed.get("code").and_then(Value::as_i64);
        if matches!(code, Some(401 | 403)) {
            return Err(CoreError::unauthorized(
                "siyuan_auth_error",
                format!(
                    "SiYuan API token was rejected (code {}) on {endpoint}.",
                    code.unwrap()
                ),
            ));
        }
        if !status.is_success() || code != Some(0) {
            let msg = parsed
                .get("msg")
                .and_then(Value::as_str)
                .map(|m| sanitize_siyuan_text(m, &self.api_token))
                .unwrap_or_else(|| safe_text.chars().take(300).collect());
            return Err(CoreError::unavailable(
                "siyuan_api_error",
                format!(
                    "SiYuan API error on {endpoint} (HTTP {}, code {:?}): {msg}",
                    status.as_u16(),
                    code
                ),
            ));
        }
        Ok(parsed.get("data").cloned().unwrap_or(Value::Null))
    }

    /// Execute any of the 40 SiYuan connector tools.
    pub async fn dispatch_tool(&self, tool_name: &str, args: &Value) -> Result<Value, CoreError> {
        match tool_name {
            // --- 1. System & Notebooks (6) ---
            "get_system_info" => {
                let (ver, cur_time) = tokio::try_join!(
                    self.post_json("/api/system/version", json!({})),
                    self.post_json("/api/system/currentTime", json!({})),
                )?;
                let numeric_ms = cur_time
                    .as_i64()
                    .or_else(|| cur_time.as_str().and_then(|s| s.parse::<i64>().ok()));
                let iso = numeric_ms
                    .and_then(DateTime::<Utc>::from_timestamp_millis)
                    .map(|dt| dt.to_rfc3339());
                Ok(json!({
                    "version": ver,
                    "currentTime": numeric_ms,
                    "currentTimeIso": iso,
                    "baseUrl": self.base_url,
                }))
            }
            "list_notebooks" => {
                let include_closed = args
                    .get("includeClosed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let data = self
                    .post_json("/api/notebook/lsNotebooks", json!({}))
                    .await?;
                let raw = data
                    .as_array()
                    .cloned()
                    .or_else(|| data.get("notebooks").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                let notebooks: Vec<Value> = if include_closed {
                    raw
                } else {
                    raw.into_iter()
                        .filter(|nb| !nb.get("closed").and_then(Value::as_bool).unwrap_or(false))
                        .collect()
                };
                Ok(json!({ "notebooks": notebooks }))
            }
            "get_notebook_conf" => {
                let notebook = req_str(args, "notebook")?;
                let data = self
                    .post_json(
                        "/api/notebook/getNotebookConf",
                        json!({ "notebook": notebook }),
                    )
                    .await?;
                Ok(json!({
                    "box": data.get("box").cloned().unwrap_or_else(|| json!(notebook)),
                    "name": data.get("name").cloned().unwrap_or_else(|| json!("")),
                    "conf": data.get("conf").cloned().unwrap_or(data),
                }))
            }
            "create_notebook" => {
                let name = req_str(args, "name")?;
                let data = self
                    .post_json("/api/notebook/createNotebook", json!({ "name": name }))
                    .await?;
                let nb = data.get("notebook").cloned().unwrap_or(data);
                Ok(json!({ "notebook": nb }))
            }
            "manage_notebook" => {
                let notebook = req_str(args, "notebook")?;
                let action = req_str(args, "action")?;
                match action {
                    "open" => {
                        self.post_json(
                            "/api/notebook/openNotebook",
                            json!({ "notebook": notebook }),
                        )
                        .await?;
                        Ok(json!({ "notebook": notebook, "action": "open", "ok": true }))
                    }
                    "close" => {
                        self.post_json(
                            "/api/notebook/closeNotebook",
                            json!({ "notebook": notebook }),
                        )
                        .await?;
                        Ok(json!({ "notebook": notebook, "action": "close", "ok": true }))
                    }
                    "rename" => {
                        let name = req_str(args, "name")?;
                        self.post_json(
                            "/api/notebook/renameNotebook",
                            json!({ "notebook": notebook, "name": name }),
                        )
                        .await?;
                        Ok(
                            json!({ "notebook": notebook, "action": "rename", "name": name, "ok": true }),
                        )
                    }
                    "set_conf" => {
                        let conf = args.get("conf").filter(|v| v.is_object()).ok_or_else(|| {
                            CoreError::validation(
                                "invalid_args",
                                "conf object is required when action is 'set_conf'.",
                            )
                        })?;
                        self.post_json(
                            "/api/notebook/setNotebookConf",
                            json!({ "notebook": notebook, "conf": conf }),
                        )
                        .await?;
                        Ok(
                            json!({ "notebook": notebook, "action": "set_conf", "conf": conf, "ok": true }),
                        )
                    }
                    other => Err(CoreError::validation(
                        "invalid_args",
                        format!("Unsupported manage_notebook action '{other}'"),
                    )),
                }
            }
            "remove_notebook" => {
                let notebook = req_str(args, "notebook")?;
                self.post_json(
                    "/api/notebook/removeNotebook",
                    json!({ "notebook": notebook }),
                )
                .await?;
                Ok(json!({ "notebook": notebook, "removed": true }))
            }

            // --- 2. Documents & Daily Notes (9) ---
            "list_docs" => {
                let notebook = req_str(args, "notebook")?;
                let path = opt_str(args, "path").unwrap_or("/");
                let max_list_count = args
                    .get("maxListCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 500);
                let mut body = json!({
                    "notebook": notebook,
                    "path": path,
                    "maxListCount": max_list_count,
                });
                if let Some(sort) = args.get("sort").and_then(Value::as_i64) {
                    body["sort"] = json!(sort);
                }
                let data = self.post_json("/api/filetree/listDocsByPath", body).await?;
                Ok(json!({
                    "box": data.get("box").cloned().unwrap_or_else(|| json!(notebook)),
                    "path": data.get("path").cloned().unwrap_or_else(|| json!(path)),
                    "files": data.get("files").and_then(Value::as_array).cloned().unwrap_or_default(),
                }))
            }
            "resolve_doc_path" => {
                let id = opt_str(args, "id");
                let h_path = opt_str(args, "hPath");
                if id.is_some() == h_path.is_some() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "Provide either 'id' OR 'hPath' (not both and not neither).",
                    ));
                }
                if let Some(id) = id {
                    let (hpath_val, path_val) = tokio::try_join!(
                        self.post_json("/api/filetree/getHPathByID", json!({ "id": id })),
                        self.post_json("/api/filetree/getPathByID", json!({ "id": id })),
                    )?;
                    let storage_path = path_val
                        .as_str()
                        .or_else(|| path_val.get("path").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_owned();
                    let mut out = json!({
                        "id": id,
                        "hPath": hpath_val.as_str().unwrap_or(""),
                        "path": storage_path,
                    });
                    if let Some(nb) = path_val.get("notebook").and_then(Value::as_str) {
                        out["notebook"] = json!(nb);
                    }
                    Ok(out)
                } else {
                    let notebook = self.resolve_notebook(opt_str(args, "notebook"))?;
                    let hp = h_path.unwrap();
                    let ids = self
                        .post_json(
                            "/api/filetree/getIDsByHPath",
                            json!({ "notebook": notebook, "path": hp }),
                        )
                        .await?;
                    Ok(json!({
                        "notebook": notebook,
                        "hPath": hp,
                        "ids": ids.as_array().cloned().unwrap_or_default(),
                    }))
                }
            }
            "get_doc_markdown" => {
                let id = req_str(args, "id")?;
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let max_chars = args
                    .get("maxChars")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_EXPORT_MAX_CHARS as u64)
                    .clamp(1, MAX_EXPORT_MAX_CHARS as u64) as usize;
                let mut body = json!({ "id": id });
                if let Some(v) = args.get("refMode").and_then(Value::as_i64) {
                    body["refMode"] = json!(v);
                }
                if let Some(v) = args.get("embedMode").and_then(Value::as_i64) {
                    body["embedMode"] = json!(v);
                }
                if let Some(v) = args.get("yfm").and_then(Value::as_bool) {
                    body["yfm"] = json!(v);
                }
                let data = self.post_json("/api/export/exportMdContent", body).await?;
                let full_content = data.get("content").and_then(Value::as_str).unwrap_or("");
                let chars: Vec<char> = full_content.chars().collect();
                let total_chars = chars.len();
                let start = offset.min(total_chars);
                let end = (start + max_chars).min(total_chars);
                let slice: String = chars[start..end].iter().collect();
                let truncated = end < total_chars;
                let mut out = json!({
                    "id": id,
                    "hPath": data.get("hPath").and_then(Value::as_str).unwrap_or(""),
                    "content": slice,
                    "totalChars": total_chars,
                    "offset": offset,
                    "truncated": truncated,
                });
                if truncated {
                    out["nextOffset"] = json!(end);
                }
                Ok(out)
            }
            "create_doc" => {
                let notebook = self.resolve_notebook(opt_str(args, "notebook"))?;
                let path = req_str(args, "path")?;
                let markdown = args.get("markdown").and_then(Value::as_str).unwrap_or("");
                let id_val = self
                    .post_json(
                        "/api/filetree/createDocWithMd",
                        json!({ "notebook": notebook, "path": path, "markdown": markdown }),
                    )
                    .await?;
                let id = id_val.as_str().unwrap_or("").to_owned();
                let tags: Vec<String> = args
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if !tags.is_empty() && !id.is_empty() {
                    self.post_json(
                        "/api/attr/setBlockAttrs",
                        json!({ "id": id, "attrs": { "tags": tags.join(",") } }),
                    )
                    .await?;
                }
                let mut out = json!({ "id": id, "notebook": notebook, "path": path });
                if !tags.is_empty() {
                    out["tags"] = json!(tags);
                }
                Ok(out)
            }
            "rename_doc" => {
                let id = req_str(args, "id")?;
                let title = req_str(args, "title")?;
                self.post_json(
                    "/api/filetree/renameDocByID",
                    json!({ "id": id, "title": title }),
                )
                .await?;
                Ok(json!({ "id": id, "title": title, "renamed": true }))
            }
            "move_docs" => {
                let from_ids: Vec<String> = args
                    .get("fromIds")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if from_ids.is_empty() || from_ids.len() > 100 {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "fromIds must contain 1 to 100 document IDs.",
                    ));
                }
                let to_id = req_str(args, "toId")?;
                self.post_json(
                    "/api/filetree/moveDocsByID",
                    json!({ "fromIDs": from_ids, "toID": to_id }),
                )
                .await?;
                Ok(json!({ "fromIds": from_ids, "toId": to_id, "moved": true }))
            }
            "remove_doc" => {
                let id = req_str(args, "id")?;
                self.post_json("/api/filetree/removeDocByID", json!({ "id": id }))
                    .await?;
                Ok(json!({ "id": id, "removed": true }))
            }
            "get_daily_note" => {
                let notebook = self.resolve_notebook(opt_str(args, "notebook"))?;
                let mut body = json!({ "notebook": notebook });
                if let Some(date) = opt_str(args, "date") {
                    body["date"] = json!(date);
                }
                let data = self
                    .post_json("/api/filetree/getDailyNoteInfo", body)
                    .await
                    .map_err(|err| {
                        if err.code() == "siyuan_api_not_found" {
                            CoreError::unavailable(
                                "siyuan_api_error",
                                "Endpoint /api/filetree/getDailyNoteInfo is unavailable (HTTP 404) on this SiYuan server. Update to SiYuan Note 3.x or fall back to create_or_append_daily_note / query_sql.",
                            )
                        } else {
                            err
                        }
                    })?;
                let id = data.get("id").and_then(Value::as_str).unwrap_or("");
                let existed = data
                    .get("existed")
                    .and_then(Value::as_bool)
                    .unwrap_or(!id.is_empty());
                let mut out = json!({
                    "notebook": notebook,
                    "id": id,
                    "hPath": data.get("hPath").and_then(Value::as_str).unwrap_or(""),
                    "title": data.get("title").and_then(Value::as_str).unwrap_or(""),
                    "existed": existed,
                });
                if let Some(date) = opt_str(args, "date") {
                    out["date"] = json!(date);
                }
                Ok(out)
            }
            "create_or_append_daily_note" => {
                let notebook = self.resolve_notebook(opt_str(args, "notebook"))?;
                let created = self
                    .post_json(
                        "/api/filetree/createDailyNote",
                        json!({ "notebook": notebook }),
                    )
                    .await?;
                let doc_id = created
                    .as_str()
                    .or_else(|| created.get("id").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                if doc_id.is_empty() {
                    return Err(CoreError::unavailable(
                        "siyuan_api_error",
                        "SiYuan /api/filetree/createDailyNote did not return a daily note document ID.",
                    ));
                }
                let markdown = args.get("markdown").and_then(Value::as_str).unwrap_or("");
                if markdown.is_empty() {
                    return Ok(json!({ "id": doc_id, "notebook": notebook, "appended": false }));
                }
                let endpoint = if opt_str(args, "position") == Some("prepend") {
                    "/api/block/prependBlock"
                } else {
                    "/api/block/appendBlock"
                };
                let ops = self
                    .post_json(
                        endpoint,
                        json!({
                            "dataType": "markdown",
                            "data": markdown,
                            "parentID": doc_id,
                        }),
                    )
                    .await?;
                Ok(json!({
                    "id": doc_id,
                    "notebook": notebook,
                    "appended": true,
                    "blockIds": extract_block_ids_from_operations(&ops),
                }))
            }

            // --- 3. Block Operations (9) ---
            "get_block" => {
                let id = req_str(args, "id")?;
                let (kramdown_res, info_res) = tokio::try_join!(
                    self.post_json("/api/block/getBlockKramdown", json!({ "id": id })),
                    self.post_json("/api/block/getBlockInfo", json!({ "id": id })),
                )?;
                Ok(json!({
                    "id": kramdown_res.get("id").and_then(Value::as_str).unwrap_or(id),
                    "kramdown": kramdown_res.get("kramdown").and_then(Value::as_str).unwrap_or(""),
                    "info": if info_res.is_null() { json!({}) } else { info_res },
                }))
            }
            "get_child_blocks" => {
                let id = req_str(args, "id")?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_CHILD_BLOCKS_LIMIT as u64)
                    .clamp(1, MAX_CHILD_BLOCKS_LIMIT as u64) as usize;
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let data = self
                    .post_json("/api/block/getChildBlocks", json!({ "id": id }))
                    .await?;
                let all = data.as_array().cloned().unwrap_or_default();
                let total = all.len();
                let blocks: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
                let truncated = offset + blocks.len() < total;
                Ok(json!({
                    "id": id,
                    "total": total,
                    "offset": offset,
                    "truncated": truncated,
                    "blocks": blocks,
                }))
            }
            "insert_block" => {
                let data = req_str(args, "data")?;
                let parent_id = opt_str(args, "parentId");
                let prev_id = opt_str(args, "previousId");
                let next_id = opt_str(args, "nextId");
                if parent_id.is_none() && prev_id.is_none() && next_id.is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "insert_block requires at least one of parentId, previousId, or nextId.",
                    ));
                }
                let mut body = json!({
                    "dataType": opt_str(args, "dataType").unwrap_or("markdown"),
                    "data": data,
                });
                if let Some(v) = parent_id {
                    body["parentID"] = json!(v);
                }
                if let Some(v) = prev_id {
                    body["previousID"] = json!(v);
                }
                if let Some(v) = next_id {
                    body["nextID"] = json!(v);
                }
                let ops = self.post_json("/api/block/insertBlock", body).await?;
                Ok(json!({
                    "operations": ops,
                    "blockIds": extract_block_ids_from_operations(&ops),
                }))
            }
            "append_block" => {
                let parent_id = req_str(args, "parentId")?;
                let data = req_str(args, "data")?;
                let ops = self
                    .post_json(
                        "/api/block/appendBlock",
                        json!({
                            "dataType": opt_str(args, "dataType").unwrap_or("markdown"),
                            "data": data,
                            "parentID": parent_id,
                        }),
                    )
                    .await?;
                Ok(json!({
                    "operations": ops,
                    "blockIds": extract_block_ids_from_operations(&ops),
                }))
            }
            "prepend_block" => {
                let parent_id = req_str(args, "parentId")?;
                let data = req_str(args, "data")?;
                let ops = self
                    .post_json(
                        "/api/block/prependBlock",
                        json!({
                            "dataType": opt_str(args, "dataType").unwrap_or("markdown"),
                            "data": data,
                            "parentID": parent_id,
                        }),
                    )
                    .await?;
                Ok(json!({
                    "operations": ops,
                    "blockIds": extract_block_ids_from_operations(&ops),
                }))
            }
            "update_block" => {
                let id = req_str(args, "id")?;
                let data = req_str(args, "data")?;
                let ops = self
                    .post_json(
                        "/api/block/updateBlock",
                        json!({
                            "id": id,
                            "dataType": opt_str(args, "dataType").unwrap_or("markdown"),
                            "data": data,
                        }),
                    )
                    .await?;
                Ok(json!({ "id": id, "operations": ops }))
            }
            "move_block" => {
                let id = req_str(args, "id")?;
                let parent_id = opt_str(args, "parentId");
                let prev_id = opt_str(args, "previousId");
                if parent_id.is_none() && prev_id.is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "move_block requires at least one of parentId or previousId.",
                    ));
                }
                let mut body = json!({ "id": id });
                if let Some(v) = parent_id {
                    body["parentID"] = json!(v);
                }
                if let Some(v) = prev_id {
                    body["previousID"] = json!(v);
                }
                self.post_json("/api/block/moveBlock", body).await?;
                Ok(json!({ "id": id, "moved": true }))
            }
            "set_block_fold" => {
                let id = req_str(args, "id")?;
                let folded = args.get("folded").and_then(Value::as_bool).ok_or_else(|| {
                    CoreError::validation("invalid_args", "'folded' boolean is required")
                })?;
                let endpoint = if folded {
                    "/api/block/foldBlock"
                } else {
                    "/api/block/unfoldBlock"
                };
                self.post_json(endpoint, json!({ "id": id })).await?;
                Ok(json!({ "id": id, "folded": folded }))
            }
            "delete_block" => {
                let id = req_str(args, "id")?;
                self.post_json("/api/block/deleteBlock", json!({ "id": id }))
                    .await?;
                Ok(json!({ "id": id, "deleted": true }))
            }

            // --- 4. Search, Read-Only SQL, Tags, Backlinks & Attributes (6) ---
            "search_blocks" => {
                let query = req_str(args, "query")?;
                let page = args.get("page").and_then(Value::as_u64).unwrap_or(1).max(1);
                let page_size = args
                    .get("pageSize")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .clamp(1, 100);
                let paths: Vec<String> =
                    if let Some(arr) = args.get("paths").and_then(Value::as_array) {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    } else if let Some(nb) = opt_str(args, "notebook") {
                        vec![if nb.starts_with('/') {
                            nb.to_owned()
                        } else {
                            format!("/{nb}")
                        }]
                    } else {
                        Vec::new()
                    };
                let types = args
                    .get("types")
                    .filter(|v| v.is_object())
                    .cloned()
                    .unwrap_or_else(|| {
                        json!({
                            "document": true,
                            "heading": true,
                            "paragraph": true,
                            "list": true,
                            "listItem": true,
                            "codeBlock": true,
                            "mathBlock": true,
                            "table": true,
                            "blockquote": true,
                            "superBlock": true,
                            "htmlBlock": true,
                            "embedBlock": true,
                        })
                    });
                let order_by = args.get("orderBy").and_then(Value::as_i64).unwrap_or(0);
                let data = self
                    .post_json(
                        "/api/search/fullTextSearchBlock",
                        json!({
                            "query": query,
                            "method": 0,
                            "types": types,
                            "paths": paths,
                            "groupBy": 0,
                            "orderBy": order_by,
                            "page": page,
                            "pageSize": page_size,
                        }),
                    )
                    .await?;
                Ok(json!({
                    "blocks": data.get("blocks").and_then(Value::as_array).cloned().unwrap_or_default(),
                    "matchedBlockCount": data.get("matchedBlockCount").and_then(Value::as_u64).unwrap_or(0),
                    "matchedRootCount": data.get("matchedRootCount").and_then(Value::as_u64).unwrap_or(0),
                    "pageCount": data.get("pageCount").and_then(Value::as_u64).unwrap_or(0),
                    "page": page,
                }))
            }
            "query_sql" => {
                let stmt = args
                    .get("stmt")
                    .or_else(|| args.get("sql"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "stmt is required"))?;
                let max_rows = args
                    .get("maxRows")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(DEFAULT_SQL_MAX_ROWS);
                let executed_stmt = guard_siyuan_readonly_sql(stmt, max_rows)?;
                let data = self
                    .post_json("/api/query/sql", json!({ "stmt": executed_stmt }))
                    .await?;
                let rows = data.as_array().cloned().unwrap_or_default();
                let raw_len = rows.len();
                let bounded: Vec<Value> = rows.into_iter().take(max_rows).collect();
                Ok(json!({
                    "rows": bounded,
                    "rowCount": bounded.len(),
                    "truncated": raw_len >= max_rows,
                    "executedStmt": executed_stmt,
                }))
            }
            "list_tags" => {
                let mut body = Map::new();
                if let Some(kw) = args.get("keyword").and_then(Value::as_str) {
                    body.insert("keyword".to_owned(), json!(kw));
                }
                if let Some(sort) = args.get("sort").and_then(Value::as_i64) {
                    body.insert("sort".to_owned(), json!(sort));
                }
                let data = self
                    .post_json("/api/tag/getTag", Value::Object(body))
                    .await?;
                Ok(json!({ "tags": data.as_array().cloned().unwrap_or_default() }))
            }
            "get_backlinks" => {
                let id = req_str(args, "id")?;
                let data = self
                    .post_json(
                        "/api/ref/getBacklink2",
                        json!({
                            "id": id,
                            "k": args.get("keyword").and_then(Value::as_str).unwrap_or(""),
                            "mk": args.get("mentionKeyword").and_then(Value::as_str).unwrap_or(""),
                            "sort": args.get("sort").and_then(Value::as_str).unwrap_or("3"),
                            "mSort": args.get("mentionSort").and_then(Value::as_str).unwrap_or("3"),
                        }),
                    )
                    .await?;
                Ok(json!({
                    "box": data.get("box").and_then(Value::as_str).unwrap_or(""),
                    "backlinks": data.get("backlinks").and_then(Value::as_array).cloned().unwrap_or_default(),
                    "backmentions": data.get("backmentions").and_then(Value::as_array).cloned().unwrap_or_default(),
                    "linkRefsCount": data.get("linkRefsCount").and_then(Value::as_u64).unwrap_or(0),
                    "linkMentionsCount": data.get("linkMentionsCount").and_then(Value::as_u64).unwrap_or(0),
                }))
            }
            "get_block_attrs" => {
                let id = req_str(args, "id")?;
                let data = self
                    .post_json("/api/attr/getBlockAttrs", json!({ "id": id }))
                    .await?;
                Ok(json!({ "id": id, "attrs": if data.is_object() { data } else { json!({}) } }))
            }
            "set_block_attrs" => {
                let id = req_str(args, "id")?;
                let attrs = args
                    .get("attrs")
                    .and_then(Value::as_object)
                    .filter(|m| !m.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "attrs must be a non-empty string map.",
                        )
                    })?;
                for (k, v) in attrs {
                    if !v.is_string() {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!("attrs['{k}'] must be a string"),
                        ));
                    }
                }
                self.post_json(
                    "/api/attr/setBlockAttrs",
                    json!({ "id": id, "attrs": attrs }),
                )
                .await?;
                Ok(json!({ "id": id, "attrs": attrs, "updated": true }))
            }

            // --- 5. Attribute Views (6) ---
            "search_attribute_views" => {
                let mut body = json!({
                    "keyword": args.get("keyword").and_then(Value::as_str).unwrap_or(""),
                });
                if let Some(av_id) = opt_str(args, "avId") {
                    body["avID"] = json!(av_id);
                }
                let data = self.post_json("/api/av/searchAttributeView", body).await?;
                let results = data
                    .as_array()
                    .cloned()
                    .or_else(|| data.get("results").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                Ok(json!({ "results": results }))
            }
            "get_attribute_view" => {
                let av_id = req_str(args, "avId")?;
                let page = args.get("page").and_then(Value::as_u64).unwrap_or(1).max(1);
                let page_size = args
                    .get("pageSize")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 200);
                let mut render_body = json!({
                    "id": av_id,
                    "page": page,
                    "pageSize": page_size,
                });
                if let Some(v) = opt_str(args, "blockId") {
                    render_body["blockID"] = json!(v);
                }
                if let Some(v) = opt_str(args, "viewId") {
                    render_body["viewID"] = json!(v);
                }
                if let Some(v) = args.get("query").and_then(Value::as_str) {
                    render_body["query"] = json!(v);
                }
                let (av_res, render_res) = tokio::try_join!(
                    self.post_json("/api/av/getAttributeView", json!({ "id": av_id })),
                    self.post_json("/api/av/renderAttributeView", render_body),
                )?;
                let av_obj = av_res
                    .get("av")
                    .filter(|v| v.is_object())
                    .unwrap_or(&av_res);
                let view_obj = render_res
                    .get("view")
                    .filter(|v| v.is_object())
                    .unwrap_or(&render_res);
                let views = render_res
                    .get("views")
                    .and_then(Value::as_array)
                    .or_else(|| av_obj.get("views").and_then(Value::as_array))
                    .cloned()
                    .unwrap_or_default();
                let raw_columns: Vec<Value> = view_obj
                    .get("columns")
                    .and_then(Value::as_array)
                    .or_else(|| render_res.get("columns").and_then(Value::as_array))
                    .cloned()
                    .unwrap_or_else(|| {
                        av_obj
                            .get("keyValues")
                            .and_then(Value::as_array)
                            .map(|kvs| kvs.iter().filter_map(|kv| kv.get("key").cloned()).collect())
                            .unwrap_or_default()
                    });
                let columns: Vec<Value> = raw_columns
                    .into_iter()
                    .map(|col| {
                        let mut m = Map::new();
                        m.insert(
                            "id".to_owned(),
                            col.get("id").cloned().unwrap_or(Value::Null),
                        );
                        m.insert(
                            "name".to_owned(),
                            col.get("name").cloned().unwrap_or(Value::Null),
                        );
                        m.insert(
                            "type".to_owned(),
                            col.get("type").cloned().unwrap_or(Value::Null),
                        );
                        for extra in ["options", "relation", "rollup"] {
                            if let Some(v) = col.get(extra) {
                                m.insert(extra.to_owned(), v.clone());
                            }
                        }
                        Value::Object(m)
                    })
                    .collect();
                let raw_rows = view_obj
                    .get("rows")
                    .and_then(Value::as_array)
                    .or_else(|| render_res.get("rows").and_then(Value::as_array))
                    .cloned()
                    .unwrap_or_default();
                let rows: Vec<Value> = raw_rows
                    .into_iter()
                    .map(|row| {
                        let mut m = Map::new();
                        m.insert(
                            "id".to_owned(),
                            row.get("id").cloned().unwrap_or(Value::Null),
                        );
                        if let Some(bid) = row.get("blockID").and_then(Value::as_str) {
                            m.insert("blockId".to_owned(), json!(bid));
                        }
                        let cells = row
                            .get("cells")
                            .and_then(Value::as_array)
                            .map(|cs| cs.iter().map(normalize_av_cell).collect())
                            .unwrap_or_else(Vec::new);
                        m.insert("cells".to_owned(), Value::Array(cells));
                        Value::Object(m)
                    })
                    .collect();
                let total = view_obj
                    .get("rowCount")
                    .and_then(Value::as_u64)
                    .or_else(|| render_res.get("rowCount").and_then(Value::as_u64))
                    .unwrap_or(rows.len() as u64);
                let out_av_id = render_res
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| av_obj.get("id").and_then(Value::as_str))
                    .unwrap_or(av_id);
                let out_name = render_res
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| av_obj.get("name").and_then(Value::as_str))
                    .unwrap_or("");
                let out_view_id = render_res
                    .get("viewID")
                    .and_then(Value::as_str)
                    .or_else(|| view_obj.get("id").and_then(Value::as_str))
                    .or_else(|| opt_str(args, "viewId"))
                    .unwrap_or("");
                Ok(json!({
                    "avId": out_av_id,
                    "name": out_name,
                    "viewId": out_view_id,
                    "views": views,
                    "columns": columns,
                    "rows": rows,
                    "page": page,
                    "pageSize": page_size,
                    "total": total,
                }))
            }
            "add_attribute_view_rows" => {
                let av_id = req_str(args, "avId")?;
                let mode = req_str(args, "mode")?;
                match mode {
                    "bind_blocks" => {
                        let srcs = args
                            .get("srcs")
                            .and_then(Value::as_array)
                            .filter(|a| !a.is_empty())
                            .ok_or_else(|| {
                                CoreError::validation(
                                    "invalid_args",
                                    "srcs (non-empty array) is required when mode is 'bind_blocks'.",
                                )
                            })?;
                        let mut body = json!({ "avID": av_id, "srcs": srcs });
                        if let Some(bid) = opt_str(args, "blockId") {
                            body["blockID"] = json!(bid);
                        }
                        let result = self
                            .post_json("/api/av/addAttributeViewBlocks", body)
                            .await?;
                        Ok(json!({ "avId": av_id, "mode": mode, "result": result }))
                    }
                    "detached_rows" => {
                        let rows_values = args
                            .get("rowsValues")
                            .and_then(Value::as_array)
                            .filter(|a| !a.is_empty())
                            .ok_or_else(|| {
                                CoreError::validation(
                                    "invalid_args",
                                    "rowsValues (non-empty 2D array) is required when mode is 'detached_rows'.",
                                )
                            })?;
                        let mut body = json!({ "avID": av_id, "blocksValues": rows_values });
                        if let Some(bid) = opt_str(args, "blockId") {
                            body["blockID"] = json!(bid);
                        }
                        if let Some(vid) = opt_str(args, "viewId") {
                            body["viewID"] = json!(vid);
                        }
                        let result = self
                            .post_json("/api/av/appendAttributeViewDetachedBlocksWithValues", body)
                            .await?;
                        Ok(json!({ "avId": av_id, "mode": mode, "result": result }))
                    }
                    other => Err(CoreError::validation(
                        "invalid_args",
                        format!("Unsupported add_attribute_view_rows mode '{other}'"),
                    )),
                }
            }
            "set_attribute_view_cells" => {
                let av_id = req_str(args, "avId")?;
                let raw_cells = args
                    .get("cells")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty() && a.len() <= 100)
                    .ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            "cells must be a non-empty array of 1..=100 cell patches.",
                        )
                    })?;
                let mut mapped = Vec::with_capacity(raw_cells.len());
                for (idx, cell) in raw_cells.iter().enumerate() {
                    let key_id = cell
                        .get("keyId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            CoreError::validation(
                                "invalid_args",
                                format!("cells[{idx}].keyId is required"),
                            )
                        })?;
                    let target_id = cell
                        .get("rowId")
                        .or_else(|| cell.get("itemId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            CoreError::validation(
                                "invalid_args",
                                format!("cells[{idx}] must provide either itemId or rowId."),
                            )
                        })?;
                    let value = cell.get("value").filter(|v| v.is_object()).ok_or_else(|| {
                        CoreError::validation(
                            "invalid_args",
                            format!("cells[{idx}].value must be an object."),
                        )
                    })?;
                    let mut entry = json!({
                        "keyID": key_id,
                        "rowID": target_id,
                        "value": value,
                    });
                    if let Some(iid) = cell.get("itemId").and_then(Value::as_str) {
                        entry["itemID"] = json!(iid);
                    }
                    mapped.push(entry);
                }
                if mapped.len() == 1 {
                    let mut body = mapped.remove(0);
                    body["avID"] = json!(av_id);
                    let result = self
                        .post_json("/api/av/setAttributeViewBlockAttr", body)
                        .await?;
                    Ok(json!({ "avId": av_id, "updatedCount": 1, "result": result }))
                } else {
                    let count = mapped.len();
                    let result = self
                        .post_json(
                            "/api/av/batchSetAttributeViewBlockAttrs",
                            json!({ "avID": av_id, "values": mapped }),
                        )
                        .await?;
                    Ok(json!({ "avId": av_id, "updatedCount": count, "result": result }))
                }
            }
            "add_attribute_view_column" => {
                let av_id = req_str(args, "avId")?;
                let key_name = req_str(args, "keyName")?;
                let key_type = req_str(args, "keyType")?;
                if !AV_KEY_TYPES.contains(&key_type) {
                    return Err(CoreError::validation(
                        "invalid_args",
                        format!("Unsupported keyType '{key_type}'"),
                    ));
                }
                let key_id = opt_str(args, "keyId")
                    .map(str::to_owned)
                    .unwrap_or_else(generate_siyuan_id);
                self.post_json(
                    "/api/av/addAttributeViewKey",
                    json!({
                        "avID": av_id,
                        "keyID": key_id,
                        "keyName": key_name,
                        "keyType": key_type,
                        "keyIcon": args.get("keyIcon").and_then(Value::as_str).unwrap_or(""),
                        "previousKeyID": opt_str(args, "previousKeyId").unwrap_or(""),
                    }),
                )
                .await?;
                Ok(json!({
                    "avId": av_id,
                    "keyId": key_id,
                    "keyName": key_name,
                    "keyType": key_type,
                }))
            }
            "remove_attribute_view_items" => {
                let av_id = req_str(args, "avId")?;
                let target = req_str(args, "target")?;
                match target {
                    "rows" => {
                        let src_ids: Vec<String> = args
                            .get("srcIds")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if src_ids.is_empty() {
                            return Err(CoreError::validation(
                                "invalid_args",
                                "srcIds (non-empty array) is required when target is 'rows'.",
                            ));
                        }
                        self.post_json(
                            "/api/av/removeAttributeViewBlocks",
                            json!({ "avID": av_id, "srcIDs": src_ids }),
                        )
                        .await?;
                        Ok(json!({ "avId": av_id, "target": "rows", "removed": true }))
                    }
                    "column" => {
                        let key_id = req_str(args, "keyId")?;
                        let mut body = json!({ "avID": av_id, "keyID": key_id });
                        if let Some(rm) = args.get("removeRelationDest").and_then(Value::as_bool) {
                            body["removeRelationDest"] = json!(rm);
                        }
                        self.post_json("/api/av/removeAttributeViewKey", body)
                            .await?;
                        Ok(json!({ "avId": av_id, "target": "column", "removed": true }))
                    }
                    other => Err(CoreError::validation(
                        "invalid_args",
                        format!("Unsupported remove_attribute_view_items target '{other}'"),
                    )),
                }
            }

            // --- 6. Assets (4) ---
            "upload_asset" => {
                let file_path = opt_str(args, "filePath");
                let content_b64 = opt_str(args, "contentBase64");
                if file_path.is_some() == content_b64.is_some() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "Provide either 'filePath' OR ('contentBase64' + 'fileName'), not both and not neither.",
                    ));
                }
                let (bytes, upload_name) = if let Some(fp) = file_path {
                    let meta = tokio::fs::metadata(fp).await.map_err(|_| {
                        CoreError::validation(
                            "invalid_args",
                            format!("File does not exist or cannot be accessed: {fp}"),
                        )
                    })?;
                    if !meta.is_file() {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!("Path is not a regular file: {fp}"),
                        ));
                    }
                    if meta.len() as usize > MAX_ASSET_UPLOAD_BYTES {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!(
                                "File size ({} bytes) exceeds the {MAX_ASSET_UPLOAD_BYTES} byte (25 MB) upload limit.",
                                meta.len()
                            ),
                        ));
                    }
                    let data = tokio::fs::read(fp).await.map_err(|e| {
                        CoreError::unavailable("siyuan_asset_read_error", e.to_string())
                    })?;
                    let name = Path::new(fp)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("asset.bin")
                        .to_owned();
                    (data, name)
                } else {
                    let raw_name = req_str(args, "fileName")?;
                    let name = Path::new(raw_name)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
                        .ok_or_else(|| {
                            CoreError::validation(
                                "invalid_args",
                                "fileName must be a valid filename.",
                            )
                        })?
                        .to_owned();
                    let data = decode_base64_payload(content_b64.unwrap())?;
                    (data, name)
                };

                let mut form = Form::new().text(
                    "assetsDirPath",
                    opt_str(args, "assetsDirPath")
                        .unwrap_or("/assets/")
                        .to_owned(),
                );
                if let Some(doc_id) = opt_str(args, "docId") {
                    form = form.text("id", doc_id.to_owned());
                }
                let part = Part::bytes(bytes).file_name(upload_name);
                form = form.part("file[]", part);
                let data = self.post_form("/api/asset/upload", form).await?;
                Ok(json!({
                    "succMap": data.get("succMap").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({})),
                    "errFiles": data.get("errFiles").and_then(Value::as_array).cloned().unwrap_or_default(),
                }))
            }
            "list_assets" => {
                let scope = req_str(args, "scope")?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 500) as usize;
                if scope == "stat" {
                    let asset_path = req_str(args, "assetPath")?;
                    let stat = self
                        .post_json("/api/asset/statAsset", json!({ "path": asset_path }))
                        .await?;
                    return Ok(json!({
                        "scope": "stat",
                        "assetPath": asset_path,
                        "stat": if stat.is_object() { stat } else { json!({}) },
                    }));
                }
                let raw_list: Vec<String> = match scope {
                    "doc" | "doc_images" => {
                        let doc_id = req_str(args, "docId")?;
                        let ep = if scope == "doc" {
                            "/api/asset/getDocAssets"
                        } else {
                            "/api/asset/getDocImageAssets"
                        };
                        let data = self.post_json(ep, json!({ "id": doc_id })).await?;
                        data.as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default()
                    }
                    "unused" => {
                        let data = self
                            .post_json("/api/asset/getUnusedAssets", json!({}))
                            .await?;
                        data.as_array()
                            .or_else(|| data.get("unusedAssets").and_then(Value::as_array))
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default()
                    }
                    other => {
                        return Err(CoreError::validation(
                            "invalid_args",
                            format!("Unsupported list_assets scope '{other}'"),
                        ));
                    }
                };
                let kw = opt_str(args, "keyword").map(str::to_ascii_lowercase);
                let filtered: Vec<String> = match kw {
                    Some(k) => raw_list
                        .into_iter()
                        .filter(|item| item.to_ascii_lowercase().contains(&k))
                        .collect(),
                    None => raw_list,
                };
                let total = filtered.len();
                let assets: Vec<String> = filtered.into_iter().take(limit).collect();
                let truncated = assets.len() < total;
                Ok(json!({
                    "scope": scope,
                    "total": total,
                    "truncated": truncated,
                    "assets": assets,
                }))
            }
            "rename_asset" => {
                let old_path = req_str(args, "oldPath")?;
                let new_name = req_str(args, "newName")?;
                let data = self
                    .post_json(
                        "/api/asset/renameAsset",
                        json!({ "oldPath": old_path, "newName": new_name }),
                    )
                    .await?;
                let new_path = data
                    .as_str()
                    .or_else(|| data.get("newPath").and_then(Value::as_str))
                    .unwrap_or("");
                Ok(json!({ "oldPath": old_path, "newPath": new_path }))
            }
            "remove_unused_asset" => {
                let path = req_str(args, "path")?;
                self.post_json("/api/asset/removeUnusedAsset", json!({ "path": path }))
                    .await?;
                Ok(json!({ "path": path, "removed": true }))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("SiYuan connector tool '{tool_name}' is not supported"),
            )),
        }
    }
}
