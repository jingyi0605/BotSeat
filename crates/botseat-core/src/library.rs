//! Pure Materials Space (Library) system tags, custom tag validation, link relations,
//! and unpadded base64url cursor codecs (`FP-038`, `FP-040`, `FP-045`).

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::outcome::errors::OutcomeErrors;

/// The 9 canonical system tags derived automatically for Library entries (`FP-045` Req 8.1).
pub const SYS_TAG_DOC: &str = "sys:doc";
pub const SYS_TAG_SLIDES: &str = "sys:slides";
pub const SYS_TAG_SHEET: &str = "sys:sheet";
pub const SYS_TAG_IMAGE: &str = "sys:image";
pub const SYS_TAG_SITE_CODE: &str = "sys:site_code";
pub const SYS_TAG_MEDIA: &str = "sys:media";
pub const SYS_TAG_ARCHIVE: &str = "sys:archive";
pub const SYS_TAG_DELIVERABLE: &str = "sys:deliverable";
pub const SYS_TAG_LINKED: &str = "sys:linked";

pub const ALL_SYSTEM_TAGS: &[&str] = &[
    SYS_TAG_DOC,
    SYS_TAG_SLIDES,
    SYS_TAG_SHEET,
    SYS_TAG_IMAGE,
    SYS_TAG_SITE_CODE,
    SYS_TAG_MEDIA,
    SYS_TAG_ARCHIVE,
    SYS_TAG_DELIVERABLE,
    SYS_TAG_LINKED,
];

pub const MAX_CUSTOM_TAGS: usize = 50;
pub const MAX_CUSTOM_TAG_CHARS: usize = 40;

/// Retention window (days) before trashed files from a deleted bot are automatically purged.
pub const BOT_DELETE_TRASH_RETENTION_DAYS: i64 = 7;

/// Returns `true` if `tool_name` attempts to delete or archive a bot via an agent tool call.
/// Bots may only be deleted manually by the owner, never through bot tool calls.
pub fn is_forbidden_bot_delete_tool_name(tool_name: &str) -> bool {
    let normalized: String = tool_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "deleteagent"
            | "deletebot"
            | "removeagent"
            | "removebot"
            | "archiveagent"
            | "archivebot"
            | "destroyagent"
            | "destroybot"
    )
}

/// Seven supported Outcome link relation kinds stored in `library_entries.outcome_links`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeLinkRelation {
    #[serde(rename = "self")]
    SelfLink,
    Child,
    ParentNote,
    Attachment,
    Deliverable,
    Receipt,
    Manual,
}

impl OutcomeLinkRelation {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::SelfLink => "self",
            Self::Child => "child",
            Self::ParentNote => "parent_note",
            Self::Attachment => "attachment",
            Self::Deliverable => "deliverable",
            Self::Receipt => "receipt",
            Self::Manual => "manual",
        }
    }

    pub const fn is_removable_manually(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

/// Element stored in `library_entries.outcome_links` JSONB array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryOutcomeLink {
    pub outcome_id: Uuid,
    pub relation: OutcomeLinkRelation,
}

/// Derive the canonical sorted system tags for a Library entry from its MIME type, filename,
/// source kind, and linked outcomes (`FP-045` Req 8.1).
pub fn derive_library_system_tags(
    mime_type: Option<&str>,
    file_name: Option<&str>,
    source_kind: &str,
    has_outcome_links: bool,
) -> Vec<String> {
    let mut tags = BTreeSet::new();

    let mime = mime_type.unwrap_or("").trim().to_ascii_lowercase();
    let ext = file_name
        .and_then(|n| {
            n.rsplit_once('.')
                .map(|(_, e)| e.trim().to_ascii_lowercase())
        })
        .unwrap_or_default();

    if mime.starts_with("image/")
        || matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "heic" | "avif"
        )
    {
        tags.insert(SYS_TAG_IMAGE);
    } else if mime.starts_with("audio/")
        || mime.starts_with("video/")
        || matches!(
            ext.as_str(),
            "mp3"
                | "wav"
                | "ogg"
                | "m4a"
                | "flac"
                | "opus"
                | "mp4"
                | "mov"
                | "webm"
                | "mkv"
                | "avi"
        )
    {
        tags.insert(SYS_TAG_MEDIA);
    } else if mime.contains("presentation")
        || mime.contains("powerpoint")
        || matches!(ext.as_str(), "ppt" | "pptx" | "key" | "odp")
    {
        tags.insert(SYS_TAG_SLIDES);
    } else if mime.contains("spreadsheet")
        || mime.contains("excel")
        || mime == "text/csv"
        || matches!(
            ext.as_str(),
            "xls" | "xlsx" | "csv" | "tsv" | "ods" | "numbers"
        )
    {
        tags.insert(SYS_TAG_SHEET);
    } else if mime.contains("zip")
        || mime.contains("tar")
        || mime.contains("gzip")
        || mime.contains("7z")
        || mime.contains("rar")
        || matches!(
            ext.as_str(),
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar"
        )
    {
        tags.insert(SYS_TAG_ARCHIVE);
    } else if mime.contains("javascript")
        || mime.contains("typescript")
        || mime == "text/html"
        || mime == "text/css"
        || mime == "application/json"
        || mime == "application/xml"
        || matches!(
            ext.as_str(),
            "html"
                | "htm"
                | "css"
                | "js"
                | "mjs"
                | "ts"
                | "tsx"
                | "jsx"
                | "rs"
                | "py"
                | "go"
                | "java"
                | "c"
                | "cpp"
                | "h"
                | "sh"
                | "sql"
                | "json"
                | "yaml"
                | "yml"
                | "toml"
                | "xml"
        )
    {
        tags.insert(SYS_TAG_SITE_CODE);
    } else if mime == "application/pdf"
        || mime.contains("wordprocessing")
        || mime.contains("msword")
        || mime.starts_with("text/")
        || source_kind == "outcome_note"
        || matches!(
            ext.as_str(),
            "pdf" | "doc" | "docx" | "md" | "txt" | "rtf" | "odt"
        )
    {
        tags.insert(SYS_TAG_DOC);
    }

    if source_kind == "outcome_output" {
        tags.insert(SYS_TAG_DELIVERABLE);
    }
    if has_outcome_links {
        tags.insert(SYS_TAG_LINKED);
    }

    tags.into_iter().map(str::to_owned).collect()
}

/// Validate and normalize custom user tags (`FP-045` Req 8.1):
/// - Reject `sys:` prefix
/// - Max 50 unique tags, each trimmed and 1..=40 chars
pub fn validate_and_normalize_custom_tags(raw: &[String]) -> Result<Vec<String>, CoreError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for tag in raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.to_ascii_lowercase().starts_with("sys:") {
            return Err(OutcomeErrors::invalid_request(
                "Custom tags must not start with reserved prefix 'sys:'",
            ));
        }
        if trimmed.chars().count() > MAX_CUSTOM_TAG_CHARS {
            return Err(OutcomeErrors::invalid_request(format!(
                "Custom tag '{}' exceeds {MAX_CUSTOM_TAG_CHARS} characters",
                trimmed
            )));
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
        if out.len() > MAX_CUSTOM_TAGS {
            return Err(OutcomeErrors::invalid_request(format!(
                "At most {MAX_CUSTOM_TAGS} custom tags are allowed"
            )));
        }
    }
    Ok(out)
}

/// Stable pagination cursor for `GET /api/v0/library/entries` (`design.md` §3.3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryCursor {
    pub pinned: bool,
    pub pinned_at: Option<DateTime<Utc>>,
    pub ts: DateTime<Utc>,
    pub id: Uuid,
}

impl LibraryCursor {
    pub fn encode(&self) -> Result<String, CoreError> {
        if self.pinned != self.pinned_at.is_some() {
            return Err(OutcomeErrors::invalid_request(
                "Library cursor invariant violated: pinned must match pinnedAt presence",
            ));
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|_| OutcomeErrors::invalid_request("Failed to encode library cursor"))?;
        Ok(base64url_encode_nopad(&bytes))
    }

    pub fn decode(raw: &str) -> Result<Self, CoreError> {
        let bytes = base64url_decode_nopad(raw)
            .ok_or_else(|| OutcomeErrors::invalid_request("Invalid base64url library cursor"))?;
        let cur: Self = serde_json::from_slice(&bytes)
            .map_err(|_| OutcomeErrors::invalid_request("Malformed library cursor payload"))?;
        if cur.pinned != cur.pinned_at.is_some() {
            return Err(OutcomeErrors::invalid_request(
                "Library cursor invariant violated: pinned must match pinnedAt presence",
            ));
        }
        Ok(cur)
    }
}

/// Stable pagination cursor for `GET /api/v0/outcomes` (`base64url(updatedAt|id)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeListCursor {
    pub updated_at: DateTime<Utc>,
    pub id: Uuid,
}

impl OutcomeListCursor {
    pub fn encode(&self) -> String {
        let raw = format!("{}|{}", self.updated_at.to_rfc3339(), self.id);
        base64url_encode_nopad(raw.as_bytes())
    }

    pub fn decode(raw: &str) -> Result<Self, CoreError> {
        let bytes = base64url_decode_nopad(raw)
            .ok_or_else(|| OutcomeErrors::invalid_outcome_query("Malformed outcome list cursor"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| OutcomeErrors::invalid_outcome_query("Non-UTF8 outcome list cursor"))?;
        let (ts_str, id_str) = text
            .split_once('|')
            .ok_or_else(|| OutcomeErrors::invalid_outcome_query("Invalid outcome cursor format"))?;
        let updated_at = DateTime::parse_from_rfc3339(ts_str)
            .map_err(|_| OutcomeErrors::invalid_outcome_query("Invalid cursor timestamp"))?
            .with_timezone(&Utc);
        let id = Uuid::parse_str(id_str)
            .map_err(|_| OutcomeErrors::invalid_outcome_query("Invalid cursor UUID"))?;
        Ok(Self { updated_at, id })
    }
}

/// Stable snapshot cursor for `GET /api/v0/outcome-inbox` (`priority + availableAt + id + snapshotAt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeInboxCursor {
    pub priority: i32,
    pub available_at: DateTime<Utc>,
    pub id: String,
    pub snapshot_at: DateTime<Utc>,
}

impl OutcomeInboxCursor {
    pub fn encode(&self) -> Result<String, CoreError> {
        let bytes = serde_json::to_vec(self).map_err(|_| {
            OutcomeErrors::invalid_outcome_inbox_query("Failed to encode inbox cursor")
        })?;
        Ok(base64url_encode_nopad(&bytes))
    }

    pub fn decode(raw: &str) -> Result<Self, CoreError> {
        let bytes = base64url_decode_nopad(raw).ok_or_else(|| {
            OutcomeErrors::invalid_outcome_inbox_query("Malformed outcome inbox cursor")
        })?;
        serde_json::from_slice(&bytes).map_err(|_| {
            OutcomeErrors::invalid_outcome_inbox_query("Invalid outcome inbox cursor payload")
        })
    }
}

// ============================================================================
// Pure zero-dependency RFC 4648 unpadded base64url codec (keeps botseat-core zero-dep bloat)
// ============================================================================

const B64URL_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn base64url_encode_nopad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64URL_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(B64URL_TABLE[((n >> 6) & 63) as usize] as char);
        out.push(B64URL_TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(B64URL_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_TABLE[((n >> 12) & 63) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(B64URL_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(B64URL_TABLE[((n >> 6) & 63) as usize] as char);
    }
    out
}

pub fn base64url_decode_nopad(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() || input.contains('=') {
        return None;
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let decode_val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };

    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let n = (decode_val(bytes[i])? << 18)
            | (decode_val(bytes[i + 1])? << 12)
            | (decode_val(bytes[i + 2])? << 6)
            | decode_val(bytes[i + 3])?;
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
        i += 4;
    }
    let rem = bytes.len() - i;
    if rem == 2 {
        let v0 = decode_val(bytes[i])?;
        let v1 = decode_val(bytes[i + 1])?;
        if (v1 & 0x0f) != 0 {
            return None;
        }
        out.push(((v0 << 2) | (v1 >> 4)) as u8);
    } else if rem == 3 {
        let v0 = decode_val(bytes[i])?;
        let v1 = decode_val(bytes[i + 1])?;
        let v2 = decode_val(bytes[i + 2])?;
        if (v2 & 0x03) != 0 {
            return None;
        }
        out.push(((v0 << 2) | (v1 >> 4)) as u8);
        out.push((((v1 & 0x0f) << 4) | (v2 >> 2)) as u8);
    }
    Some(out)
}
