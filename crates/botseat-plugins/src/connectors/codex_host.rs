//! Native Rust CodexHost connector providing 26 bot-facing tools and 5 host-only adapters.
//!
//! Supports both:
//! - `remote-web` mode (`CODEXHOST_LOGIN_LINK` or non-`chc_` token -> `/api/peer/v1/*`, `/api/ch/v1/*`)
//! - `external-client` mode (`chc_` token -> `/v1/*`)
//!
//! Exposes 26 Bot-visible tools and 5 host-only tools (`_host_events_poll`, `_host_work_scopes`,
//! `_host_work_sessions`, `_host_work_questions`, `_host_work_history`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use base64::Engine as _;
use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

const URI_COMPONENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use url::Url;
use uuid::Uuid;

use crate::manifest::{PluginToolDef, ToolRisk};
use crate::redactor::redact_text;
use crate::url_guard::parse_service_url;
use crate::work_tracking::validate_agent_icon_data_url;

pub const DEFAULT_THREAD_LIST_LIMIT: u64 = 25;
pub const DEFAULT_THREAD_LIST_SORT: &str = "created-desc";
pub const DEFAULT_THREAD_WAIT_TIMEOUT_MS: u64 = 30_000;
pub const MAX_THREAD_WAIT_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_WATCH_TIMEOUT_MS: u64 = 29 * 60_000;
pub const DEFAULT_FILE_CHUNK_LIMIT: usize = 262_144;
pub const MAX_FILE_CHUNK_LIMIT: usize = 1_048_576;
pub const MAX_READ_TURNS_RANGE: u64 = 50;
pub const MAX_LONG_POLL_MS: u64 = 25_000;
pub const DEFAULT_LONG_POLL_SECONDS: f64 = 20.0;
pub const EVENTS_POLL_LIMIT: usize = 50;
pub const BASELINE_PAGE_LIMIT: usize = 100;
pub const MAX_BASELINE_PAGES: usize = 20;
pub const MAX_TOTAL_WORK_SESSIONS: usize = 300;
pub const DEFAULT_HISTORY_LIMIT: usize = 8;
pub const MAX_HISTORY_LIMIT: usize = 50;

static TOKEN_FRAGMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([#&?]token=)[^\s&#,'`]+").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexHostMode {
    RemoteWeb,
    ExternalClient,
}

impl CodexHostMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RemoteWeb => "remote-web",
            Self::ExternalClient => "external-client",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CodexHostConfig {
    pub mode: CodexHostMode,
    pub base_url: String,
    pub token: String,
    pub tracked_path_prefixes: Vec<String>,
    pub excluded_workspaces: Vec<String>,
}

fn sanitize_codex_text(text: &str, token: &str) -> String {
    let masked = TOKEN_FRAGMENT_RE.replace_all(text, "${1}[REDACTED]");
    let encoded = utf8_percent_encode(token.trim(), NON_ALPHANUMERIC).to_string();
    redact_text(&masked, &[token, &encoded])
}

pub fn parse_delimited_list(raw: Option<&str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for part in raw.unwrap_or("").split([',', '\r', '\n']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub fn parse_codex_host_login_link(raw_link: &str) -> Result<(String, String), CoreError> {
    let trimmed = raw_link.trim();
    let parsed = parse_service_url(trimmed)?;
    let fragment = parsed.fragment().unwrap_or("");
    let token = form_urlencoded_get(fragment, "token")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::validation(
                "codexhost_config_error",
                "CODEXHOST_LOGIN_LINK is missing the '#token=...' fragment.",
            )
        })?;
    let mut path = parsed.path().trim_end_matches('/').to_owned();
    if token.starts_with("chc_") && (path == "/mcp" || path.ends_with("/mcp")) {
        path = path
            .trim_end_matches("/mcp")
            .trim_end_matches('/')
            .to_owned();
    }
    let origin = parsed.origin().ascii_serialization();
    Ok((format!("{origin}{path}"), token))
}

fn form_urlencoded_get(input: &str, key: &str) -> Option<String> {
    for pair in input.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(percent_decode_str(v).decode_utf8_lossy().into_owned());
        }
    }
    None
}

pub fn resolve_codex_host_config(
    login_link: Option<&str>,
    base_url: Option<&str>,
    client_token: Option<&str>,
    tracked_prefixes: Option<&str>,
    excluded_workspaces: Option<&str>,
) -> Result<CodexHostConfig, CoreError> {
    let mut prefixes = parse_delimited_list(tracked_prefixes);
    if prefixes.is_empty() {
        prefixes.push("/".to_owned());
    }
    let excluded = parse_delimited_list(excluded_workspaces);

    if let Some(link) = login_link.map(str::trim).filter(|s| !s.is_empty()) {
        let (base, tok) = parse_codex_host_login_link(link)?;
        let mode = if tok.starts_with("chc_") {
            CodexHostMode::ExternalClient
        } else {
            CodexHostMode::RemoteWeb
        };
        return Ok(CodexHostConfig {
            mode,
            base_url: base,
            token: tok,
            tracked_path_prefixes: prefixes,
            excluded_workspaces: excluded,
        });
    }

    // Forgiving fallback: login link pasted into CODEXHOST_BASE_URL
    if let Some(raw_base) = base_url.map(str::trim).filter(|s| !s.is_empty())
        && client_token.map(str::trim).unwrap_or("").is_empty()
        && raw_base.contains("#")
        && raw_base.to_ascii_lowercase().contains("token=")
    {
        let (base, tok) = parse_codex_host_login_link(raw_base)?;
        let mode = if tok.starts_with("chc_") {
            CodexHostMode::ExternalClient
        } else {
            CodexHostMode::RemoteWeb
        };
        return Ok(CodexHostConfig {
            mode,
            base_url: base,
            token: tok,
            tracked_path_prefixes: prefixes,
            excluded_workspaces: excluded,
        });
    }

    let raw_base = base_url.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
        CoreError::unavailable(
            "connector_runtime_unavailable",
            "Built-in connector 'codex-host' is missing CODEXHOST_LOGIN_LINK or CODEXHOST_BASE_URL",
        )
    })?;
    let tok = client_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::unavailable(
                "connector_runtime_unavailable",
                "Built-in connector 'codex-host' is missing CODEXHOST_CLIENT_TOKEN",
            )
        })?
        .to_owned();

    let parsed = parse_service_url(raw_base)?;
    if parsed.query().is_some() || parsed.fragment().is_some() || raw_base.contains('#') {
        return Err(CoreError::validation(
            "codexhost_config_error",
            "CODEXHOST_BASE_URL must not contain query parameters or URL fragments.",
        ));
    }
    let mut path = parsed.path().trim_end_matches('/').to_owned();
    if path == "/mcp" || path.ends_with("/mcp") {
        path = path
            .trim_end_matches("/mcp")
            .trim_end_matches('/')
            .to_owned();
    }
    let origin = parsed.origin().ascii_serialization();
    let mode = if tok.starts_with("chc_") {
        CodexHostMode::ExternalClient
    } else {
        CodexHostMode::RemoteWeb
    };

    Ok(CodexHostConfig {
        mode,
        base_url: format!("{origin}{path}"),
        token: tok,
        tracked_path_prefixes: prefixes,
        excluded_workspaces: excluded,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedThreadRef {
    pub thread_id: String,
    pub host_id: Option<String>,
}

/// Resolve raw thread ID, `codex://threads/<id>`, or `thread://<id>?hostId=...`.
pub fn resolve_thread_ref(
    raw_thread: &str,
    explicit_host_id: Option<&str>,
) -> Result<ResolvedThreadRef, CoreError> {
    let trimmed = raw_thread.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "invalid_args",
            "thread must be a non-empty string.",
        ));
    }
    let norm_explicit = explicit_host_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut thread_id = trimmed.to_owned();
    let mut parsed_host_id: Option<String> = None;

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("codex://") {
        let url = Url::parse(trimmed).map_err(|_| {
            CoreError::validation(
                "invalid_args",
                format!("Invalid codex:// thread URI: '{trimmed}'."),
            )
        })?;
        if url.host_str().map(str::to_ascii_lowercase).as_deref() != Some("threads") {
            return Err(CoreError::validation(
                "invalid_args",
                format!(
                    "Invalid codex:// thread URI '{trimmed}': expected codex://threads/<threadId>."
                ),
            ));
        }
        let seg = url.path().trim_matches('/');
        if seg.is_empty() || seg.contains('/') {
            return Err(CoreError::validation(
                "invalid_args",
                format!("Invalid codex:// thread URI '{trimmed}': missing or invalid threadId."),
            ));
        }
        thread_id = percent_decode_str(seg)
            .decode_utf8()
            .map_err(|_| {
                CoreError::validation("invalid_args", "Invalid percent-encoding in thread URI")
            })?
            .trim()
            .to_owned();
        parsed_host_id = url
            .query_pairs()
            .find(|(k, _)| k == "hostId")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|s| !s.is_empty());
    } else if lower.starts_with("thread://") {
        let url = Url::parse(trimmed).map_err(|_| {
            CoreError::validation(
                "invalid_args",
                format!("Invalid thread:// URI: '{trimmed}'."),
            )
        })?;
        let host_seg = url.host_str().unwrap_or("");
        let path_seg = url.path().trim_matches('/');
        if (host_seg.is_empty() && path_seg.is_empty())
            || (!host_seg.is_empty() && !path_seg.is_empty())
        {
            return Err(CoreError::validation(
                "invalid_args",
                format!(
                    "Invalid thread:// URI '{trimmed}': expected thread://<threadId>?hostId=..."
                ),
            ));
        }
        let candidate = if !host_seg.is_empty() {
            host_seg
        } else {
            path_seg
        };
        thread_id = percent_decode_str(candidate)
            .decode_utf8()
            .map_err(|_| {
                CoreError::validation("invalid_args", "Invalid percent-encoding in thread URI")
            })?
            .trim()
            .to_owned();
        parsed_host_id = url
            .query_pairs()
            .find(|(k, _)| k == "hostId")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|s| !s.is_empty());
    }

    if thread_id.is_empty() {
        return Err(CoreError::validation(
            "invalid_args",
            "Resolved threadId must not be empty.",
        ));
    }
    if let (Some(p), Some(e)) = (&parsed_host_id, &norm_explicit)
        && p != e
    {
        return Err(CoreError::validation(
            "invalid_args",
            format!(
                "Conflicting hostId: thread URI specifies '{p}', but hostId argument specifies '{e}'."
            ),
        ));
    }

    Ok(ResolvedThreadRef {
        thread_id,
        host_id: norm_explicit.or(parsed_host_id),
    })
}

fn ch_tool(
    name: &str,
    desc: &str,
    risk: ToolRisk,
    host_only: bool,
    input_schema: Value,
) -> PluginToolDef {
    PluginToolDef {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        risk,
        input_schema,
        read_only_hint: Some(risk == ToolRisk::Read),
        host_only,
    }
}

/// Tool manifest definitions for the 26 bot-facing and 5 host-only CodexHost tools.
pub fn codex_host_tool_defs() -> Vec<PluginToolDef> {
    vec![
        // --- 26 Bot-visible tools ---
        ch_tool(
            "host_list",
            "Enumerate reachable CodexHost machines (both the direct host and paired peers), reporting connectivity, delegation support, and workspace roots.",
            ToolRisk::Read,
            false,
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        ),
        ch_tool(
            "host_info",
            "Inspect CodexHost host identity, platform, capabilities, and status.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "refresh": { "type": "boolean", "description": "Refresh cached host capabilities." } }
            }),
        ),
        ch_tool(
            "project_list",
            "List projects/repositories registered or discovered on CodexHost.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string", "description": "Filter projects by name or path substring." },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "refresh": { "type": "boolean" }
                }
            }),
        ),
        ch_tool(
            "harness_list",
            "Enumerate installed coding harnesses on a CodexHost machine, including codex, claude-code, antigravity, grok, pi, and opencode.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "hostId": { "type": "string", "minLength": 1 } }
            }),
        ),
        ch_tool(
            "harness_inspect",
            "Inspect a specific harness's models, thinking options, and capabilities.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["harnessId"],
                "properties": {
                    "hostId": { "type": "string", "minLength": 1 },
                    "harnessId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "refresh": { "type": "boolean" }
                }
            }),
        ),
        ch_tool(
            "delegate_start",
            "Launch a delegated coding thread on CodexHost with a task and either harnessId or roleSlug (or both). Set worktree to a fresh Git branch name when an isolated checkout is wanted.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["task"],
                "properties": {
                    "hostId": { "type": "string", "minLength": 1 },
                    "harnessId": { "type": "string", "minLength": 1 },
                    "roleSlug": { "type": "string", "minLength": 1 },
                    "task": { "type": "string", "minLength": 1 },
                    "taskName": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "parentThread": { "type": "string", "minLength": 1 },
                    "model": { "type": ["string", "object"] },
                    "thinking": { "type": "string", "minLength": 1 },
                    "worktree": { "type": "string", "minLength": 1 },
                    "base": { "type": "string", "minLength": 1 },
                    "refs": { "type": "array", "items": { "type": "string", "minLength": 1 } },
                    "watch": { "type": "boolean" },
                    "watchTimeoutMs": { "type": "integer", "minimum": 1, "maximum": 86_400_000 },
                    "requestId": { "type": "string", "minLength": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_list",
            "Query CodexHost threads with optional filters for host, cwd, cwdPrefix, parent, client, and ref.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "hostId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "cwdPrefix": { "type": "string", "minLength": 1 },
                    "parent": { "type": "string", "minLength": 1 },
                    "client": { "type": "string", "minLength": 1 },
                    "ref": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "cursor": { "type": "string" },
                    "sort": { "type": "string", "enum": ["created-asc", "created-desc", "updated-asc", "updated-desc", "recency-asc", "recency-desc"] }
                }
            }),
        ),
        ch_tool(
            "thread_read",
            "Fetch the state of a CodexHost thread: use view='result' for status, summary, and pendingQuestions, or view='messages' with an inclusive 1-based from/to turn slice (capped at 50 turns).",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "view": { "type": "string", "enum": ["result", "messages"] },
                    "from": { "type": "integer", "minimum": 1 },
                    "to": { "type": "integer", "minimum": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_wait",
            "Block for up to 60 seconds until a CodexHost thread finishes its active turn or awaits input.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "timeoutMs": { "type": "integer", "minimum": 1, "maximum": MAX_THREAD_WAIT_TIMEOUT_MS },
                    "view": { "type": "string", "enum": ["result", "messages"] },
                    "from": { "type": "integer", "minimum": 1 },
                    "to": { "type": "integer", "minimum": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_send",
            "Deliver a follow-up prompt to a CodexHost thread, optionally setting one delivery mode: steer, interrupt, or mailbox.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread", "message"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "message": { "type": "string", "minLength": 1 },
                    "steer": { "type": "boolean" },
                    "interrupt": { "type": "boolean" },
                    "mailbox": { "type": "boolean" },
                    "watch": { "type": "boolean" },
                    "watchTimeoutMs": { "type": "integer", "minimum": 1, "maximum": 86_400_000 },
                    "requestId": { "type": "string", "minLength": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_answer",
            "Reply to an open interaction or question prompt waiting on a CodexHost thread.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread", "interactionId", "result"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "interactionId": { "type": "string", "minLength": 1 },
                    "result": {}
                }
            }),
        ),
        ch_tool(
            "thread_cancel",
            "Abort the currently running turn of a CodexHost thread.",
            ToolRisk::Destructive,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_file_read",
            "Fetch base64-encoded chunks (at most 1 MiB each) of a result or binary file in a CodexHost thread workspace.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread", "path"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "path": { "type": "string", "minLength": 1 },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_FILE_CHUNK_LIMIT },
                    "revision": { "type": "string", "minLength": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_export",
            "Write a CodexHost thread's JSON transcript to a destination path on the host (available in External Client mode only).",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "out": { "type": "string", "minLength": 1 }
                }
            }),
        ),
        ch_tool(
            "thread_watch",
            "Register a watch on a CodexHost thread for completion or question events (Remote Web connections stream events automatically via /api/ch/v1/events).",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "hostId": { "type": "string", "minLength": 1 },
                    "timeoutMs": { "type": "integer", "minimum": 1, "maximum": 86_400_000 }
                }
            }),
        ),
        ch_tool(
            "thread_unwatch",
            "Clear all watches held by this client, or cancel the watch for one specific thread.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "thread": { "type": "string", "minLength": 1 } }
            }),
        ),
        ch_tool(
            "thread_watches",
            "List active thread watches registered for this client.",
            ToolRisk::Read,
            false,
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        ),
        ch_tool(
            "events_poll",
            "Fetch pending CodexHost events on demand for troubleshooting or manual inspection.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "after": { "type": ["integer", "string"] },
                    "timeoutMs": { "type": "integer", "minimum": 0, "maximum": 60_000 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
        ),
        ch_tool(
            "group_list",
            "Enumerate CodexHost multi-harness Group Chat rooms.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "thread": { "type": "string", "minLength": 1 } }
            }),
        ),
        ch_tool(
            "group_read",
            "Read messages from a CodexHost Group Chat room.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["roomId"],
                "properties": {
                    "roomId": { "type": "string", "minLength": 1 },
                    "fromSeq": { "type": "integer", "minimum": 1 },
                    "toSeq": { "type": "integer", "minimum": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                }
            }),
        ),
        ch_tool(
            "group_post",
            "Send a message into a CodexHost Group Chat room, with optional member targeting or notice flag.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["roomId", "content"],
                "properties": {
                    "roomId": { "type": "string", "minLength": 1 },
                    "content": { "type": "string", "minLength": 1, "maxLength": 64_000 },
                    "handles": { "type": "array", "items": { "type": "string", "minLength": 1 } },
                    "targetMemberIds": { "type": "array", "items": { "type": "string", "minLength": 1 } },
                    "mentionAll": { "type": "boolean" },
                    "replyToSeq": { "type": "integer", "minimum": 1 },
                    "notice": { "type": "boolean" }
                }
            }),
        ),
        ch_tool(
            "group_memory_read",
            "Fetch the shared memory note attached to a CodexHost Group Chat room.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["roomId"],
                "properties": { "roomId": { "type": "string", "minLength": 1 } }
            }),
        ),
        ch_tool(
            "group_memory_update",
            "Overwrite (or pass an empty string to clear) a CodexHost Group Chat room's shared memory note.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["roomId", "content"],
                "properties": {
                    "roomId": { "type": "string", "minLength": 1 },
                    "content": { "type": "string" },
                    "expectedVersion": { "type": "integer", "minimum": 0 }
                }
            }),
        ),
        ch_tool(
            "role_list",
            "Enumerate user-defined Agent Roles available on CodexHost (requires Remote Web login-link mode).",
            ToolRisk::Read,
            false,
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        ),
        ch_tool(
            "workspace_files_list",
            "Browse directory contents or search paths within a CodexHost thread workspace (Remote Web login-link mode only).",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "path": { "type": "string" },
                    "query": { "type": "string", "maxLength": 512 }
                }
            }),
        ),
        ch_tool(
            "workspace_file_read",
            "Read UTF-8 lines from a file located in a CodexHost thread workspace (Remote Web login-link mode only).",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["thread", "path"],
                "properties": {
                    "thread": { "type": "string", "minLength": 1 },
                    "path": { "type": "string", "minLength": 1 },
                    "offset": { "type": "integer", "minimum": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 2000 }
                }
            }),
        ),
        // --- 5 Host-only tools ---
        ch_tool(
            "_host_events_poll",
            "Internal host adapter that long-polls CodexHost event feeds (/api/ch/v1/events for Remote Web, /v1/events/poll for External Client).",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "cursor": { "type": ["number", "string", "null"] },
                    "waitSeconds": { "type": "number", "minimum": 0 }
                }
            }),
        ),
        ch_tool(
            "_host_work_scopes",
            "Internal host adapter listing monitored CodexHost workspace scopes.",
            ToolRisk::Read,
            true,
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        ),
        ch_tool(
            "_host_work_sessions",
            "Internal host adapter fetching paged CodexHost thread sessions.",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "offset": { "type": "integer", "minimum": 0 }
                }
            }),
        ),
        ch_tool(
            "_host_work_questions",
            "Internal host adapter fetching unanswered questions for a CodexHost thread.",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["threadId"],
                "properties": { "threadId": { "type": "string", "minLength": 1 } }
            }),
        ),
        ch_tool(
            "_host_work_history",
            "Internal host adapter fetching flattened recent messages for a CodexHost thread.",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["threadId"],
                "properties": {
                    "threadId": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }),
        ),
    ]
}

fn pick_defined(args: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(obj) = args.as_object() {
        for &k in keys {
            if let Some(v) = obj.get(k)
                && !v.is_null()
            {
                out.insert(k.to_owned(), v.clone());
            }
        }
    }
    out
}

fn parse_ch_cursor(raw: Option<&Value>) -> Option<(String, u64)> {
    let s = raw?.as_str()?.trim();
    let rest = s.strip_prefix("ch:")?;
    let (epoch, seq_s) = rest.rsplit_once(':')?;
    let epoch = epoch.trim();
    if epoch.is_empty() {
        return None;
    }
    let seq = seq_s.trim().parse::<u64>().ok()?;
    Some((epoch.to_owned(), seq))
}

fn format_ch_cursor(epoch: &str, seq: u64) -> String {
    format!("ch:{epoch}:{seq}")
}

fn parse_non_negative_cursor(raw: Option<&Value>) -> Option<u64> {
    let v = raw?;
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u64>().ok();
    }
    None
}

fn normalize_workspace_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        "/".to_owned()
    } else {
        let s = trimmed.trim_end_matches('/');
        if s.is_empty() {
            "/".to_owned()
        } else {
            s.to_owned()
        }
    }
}

fn workspace_basename(ws: &str) -> String {
    if ws == "/" {
        return "/".to_owned();
    }
    ws.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(ws)
        .to_owned()
}

fn is_settled_snapshot(snap: &Value) -> bool {
    if snap
        .get("pendingQuestions")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    let status = snap.get("status").and_then(Value::as_str).unwrap_or("");
    !matches!(status, "creating" | "running")
}

fn map_client_event_to_plugin_event(ev: &Value, token: &str) -> Option<Value> {
    let id = ev
        .get("id")
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })?
        .trim()
        .to_owned();
    let thread_id = ev.get("threadId").and_then(Value::as_str)?.trim();
    if id.is_empty() || thread_id.is_empty() {
        return None;
    }
    let outcome = ev
        .get("outcome")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let occurred_at = ev
        .get("time")
        .and_then(Value::as_str)
        .filter(|s| DateTime::parse_from_rfc3339(s).is_ok())
        .map(str::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339());

    let mut parts = vec![format!("Thread {outcome}")];
    if let Some(h) = ev
        .get("harnessId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("({h})"));
    }
    if let Some(host) = ev
        .get("hostId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("[{host}]"));
    }
    if let Some(dl) = ev
        .get("deepLink")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(dl.to_owned());
    }
    if let Some(iid) = ev
        .get("interactionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("interaction={iid}"));
    }
    let mut summary = parts.join(" ");
    if let Some(note) = ev
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        summary = format!("{summary} — {note}");
    }
    let kind: String = format!("thread.{outcome}").chars().take(80).collect();
    Some(json!({
        "id": id.chars().take(150).collect::<String>(),
        "kind": kind,
        "eventType": kind,
        "resourceId": thread_id.chars().take(512).collect::<String>(),
        "occurredAt": occurred_at,
        "text": sanitize_codex_text(&summary, token).chars().take(4000).collect::<String>(),
        "payload": ev,
    }))
}

fn map_channel_event_to_plugin_event(ev: &Value, token: &str) -> Option<Value> {
    let cursor = ev.get("cursor")?;
    let epoch = cursor.get("epoch").and_then(Value::as_str)?;
    let seq = cursor.get("sequence").and_then(Value::as_u64)?;
    let id: String = format!("{epoch}:{seq}").chars().take(150).collect();
    let occurred_at = Utc::now().to_rfc3339();
    let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "changed" => {
            let tid = ev.get("threadId").and_then(Value::as_str)?.trim();
            if tid.is_empty() {
                return None;
            }
            let method = ev
                .get("method")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("changed");
            let clean_method: String = method
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                        c
                    } else {
                        '.'
                    }
                })
                .collect();
            let kind: String = format!("thread.{clean_method}").chars().take(80).collect();
            Some(json!({
                "id": id,
                "kind": kind,
                "eventType": kind,
                "resourceId": tid.chars().take(512).collect::<String>(),
                "occurredAt": occurred_at,
                "text": sanitize_codex_text(&format!("Thread {method} ({tid})"), token).chars().take(4000).collect::<String>(),
                "payload": ev,
            }))
        }
        "group-turn-notification" => {
            if ev.get("silent").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let tid = ev.get("threadId").and_then(Value::as_str)?.trim();
            if tid.is_empty() {
                return None;
            }
            let room_id = ev
                .get("roomId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let resource_id = room_id.unwrap_or(tid);
            let status = if ev.get("failed").and_then(Value::as_bool) == Some(true) {
                "failed"
            } else {
                "completed"
            };
            let kind = format!("group.turn.{status}");
            let label = room_id
                .map(|r| format!("room {r}"))
                .unwrap_or_else(|| "group".to_owned());
            Some(json!({
                "id": id,
                "kind": kind,
                "eventType": kind,
                "resourceId": resource_id.chars().take(512).collect::<String>(),
                "occurredAt": occurred_at,
                "text": sanitize_codex_text(&format!("Group turn {status} in {label} (thread {tid})"), token).chars().take(4000).collect::<String>(),
                "payload": ev,
            }))
        }
        "groups-changed" => {
            let room_id = ev
                .get("roomId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let resource_id = room_id.unwrap_or("groups");
            let text = room_id
                .map(|r| format!("Group room {r} updated"))
                .unwrap_or_else(|| "Group rooms updated".to_owned());
            Some(json!({
                "id": id,
                "kind": "group.changed",
                "eventType": "group.changed",
                "resourceId": resource_id.chars().take(512).collect::<String>(),
                "occurredAt": occurred_at,
                "text": sanitize_codex_text(&text, token),
                "payload": ev,
            }))
        }
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct CodexHostClient {
    config: CodexHostConfig,
    client: reqwest::Client,
}

impl CodexHostClient {
    pub fn new(base_url: &str, client_token: impl Into<String>) -> Result<Self, CoreError> {
        let tok = client_token.into();
        let cfg = resolve_codex_host_config(None, Some(base_url), Some(&tok), None, None)?;
        Self::from_config(cfg)
    }

    pub fn from_config(config: CodexHostConfig) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("codexhost_client_init", e.to_string()))?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &CodexHostConfig {
        &self.config
    }

    fn redact(&self, text: &str) -> String {
        sanitize_codex_text(text, &self.config.token)
    }

    /// Legacy compatibility helper calling `GET /api/v1/work/sessions` with `agentIcons` validation.
    pub async fn list_work_sessions(&self) -> Result<Value, CoreError> {
        let url = format!("{}/api/v1/work/sessions", self.config.base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.config.token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("codexhost_api_error", self.redact(&e.to_string()))
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "codexhost_api_error",
                format!("CodexHost returned {}", resp.status()),
            ));
        }
        let mut val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("codexhost_api_error", e.to_string()))?;
        if let Some(icons) = val.get_mut("agentIcons").and_then(Value::as_object_mut) {
            icons.retain(|_, v| v.as_str().and_then(validate_agent_icon_data_url).is_some());
        }
        Ok(val)
    }

    async fn request_json(
        &self,
        method: reqwest::Method,
        endpoint: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, CoreError> {
        let ep = if endpoint.starts_with('/') {
            endpoint.to_owned()
        } else {
            format!("/{endpoint}")
        };
        let url = format!("{}{ep}", self.config.base_url);
        let mut req = self
            .client
            .request(method, &url)
            .timeout(timeout)
            .bearer_auth(&self.config.token)
            .header("Accept", "application/json");
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable("codexhost_api_error", self.redact(&e.to_string()))
        })?;
        let status = resp.status();
        let raw_text = resp.text().await.unwrap_or_default();
        let safe_text = self.redact(&raw_text);

        let parsed: Value = if raw_text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&raw_text).map_err(|_| {
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    CoreError::unauthorized(
                        "codexhost_unauthorized",
                        format!("CodexHost returned HTTP 401 on {ep}"),
                    )
                } else if status == reqwest::StatusCode::FORBIDDEN {
                    CoreError::forbidden(
                        "codexhost_forbidden",
                        format!("CodexHost returned HTTP 403 on {ep}"),
                    )
                } else {
                    CoreError::unavailable(
                        "codexhost_api_error",
                        format!(
                            "CodexHost returned HTTP {} with non-JSON response on {ep}: {}",
                            status.as_u16(),
                            safe_text.chars().take(300).collect::<String>()
                        ),
                    )
                }
            })?
        };

        let upstream_err = parsed.get("error").filter(|v| v.is_object());
        if !status.is_success() || upstream_err.is_some() {
            let err_code = upstream_err
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let err_msg = upstream_err
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(|m| self.redact(m))
                .unwrap_or_else(|| {
                    if safe_text.is_empty() {
                        format!("CodexHost returned HTTP {} on {ep}", status.as_u16())
                    } else {
                        safe_text.chars().take(300).collect()
                    }
                });
            let details = upstream_err.and_then(|e| e.get("details")).cloned();
            let mut err = if status == reqwest::StatusCode::UNAUTHORIZED
                || err_code.eq_ignore_ascii_case("UNAUTHORIZED")
            {
                CoreError::unauthorized("codexhost_unauthorized", err_msg)
            } else if status == reqwest::StatusCode::FORBIDDEN
                || err_code.eq_ignore_ascii_case("FORBIDDEN")
            {
                CoreError::forbidden("codexhost_forbidden", err_msg)
            } else if err_code == "CURSOR_EXPIRED" {
                CoreError::conflict("CURSOR_EXPIRED", err_msg)
            } else {
                CoreError::unavailable(
                    if err_code.is_empty() {
                        "codexhost_api_error"
                    } else {
                        err_code
                    },
                    err_msg,
                )
            };
            if let Some(d) = details {
                err = err.with_details(d);
            }
            return Err(err);
        }

        Ok(parsed)
    }

    async fn get_json(&self, endpoint: &str) -> Result<Value, CoreError> {
        self.request_json(
            reqwest::Method::GET,
            endpoint,
            None,
            Duration::from_secs(30),
        )
        .await
    }

    async fn post_json(&self, endpoint: &str, body: Value) -> Result<Value, CoreError> {
        self.request_json(
            reqwest::Method::POST,
            endpoint,
            Some(&body),
            Duration::from_secs(30),
        )
        .await
    }

    async fn peer_delegation(&self, operation: &str, input: Value) -> Result<Value, CoreError> {
        let reply = self
            .post_json(
                "/api/peer/v1/delegation",
                json!({
                    "operation": operation,
                    "hopCount": 1,
                    "input": input,
                }),
            )
            .await?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(reply.get("value").cloned().unwrap_or(Value::Null));
        }
        let err_obj = reply.get("error");
        let code = err_obj
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("codexhost_api_error");
        let msg = err_obj
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .map(|m| self.redact(m))
            .unwrap_or_else(|| format!("CodexHost peer delegation '{operation}' failed."));
        Err(CoreError::unavailable(code, msg))
    }

    async fn ch_rpc(&self, method: &str, params: Value) -> Result<Value, CoreError> {
        let reply = self
            .post_json(
                "/api/ch/v1/rpc",
                json!({ "method": method, "params": params }),
            )
            .await?;
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn workspace_files_rpc(
        &self,
        method: &str,
        thread_id: &str,
        mut args: Map<String, Value>,
    ) -> Result<Value, CoreError> {
        args.insert("workspaceFileScopeId".to_owned(), json!(thread_id));
        let reply = self
            .post_json(
                "/api/peer/v1/workspace-files/rpc",
                json!({
                    "type": "client-request",
                    "method": method,
                    "rpcId": Uuid::new_v4().to_string(),
                    "payload": { "args": args },
                }),
            )
            .await?;
        let res = reply.get("result");
        if res.and_then(|r| r.get("ok")).and_then(Value::as_bool) == Some(true) {
            return Ok(res
                .and_then(|r| r.get("value"))
                .cloned()
                .unwrap_or(Value::Null));
        }
        let err_obj = res.and_then(|r| r.get("error"));
        let code = err_obj
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("codexhost_api_error");
        let msg = err_obj
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .map(|m| self.redact(m))
            .unwrap_or_else(|| format!("CodexHost workspace files RPC '{method}' failed."));
        Err(CoreError::unavailable(code, msg))
    }

    async fn poll_remote_web_events(
        &self,
        after: Option<(String, u64)>,
        timeout_ms: u64,
        limit: usize,
        baseline_only: bool,
        stop_on_thread_id: Option<&str>,
    ) -> Result<(Vec<Value>, String), CoreError> {
        let mut path =
            "/api/ch/v1/events?groupRoomsV1=1&agentRolesV1=1&groupTurnNotificationsV1=1".to_owned();
        let mut latest_cursor = String::new();
        if let Some((ref epoch, seq)) = after {
            path.push_str(&format!(
                "&epoch={}&after={seq}",
                utf8_percent_encode(epoch, URI_COMPONENT_SET)
            ));
            latest_cursor = format_ch_cursor(epoch, seq);
        }
        let url = format!("{}{path}", self.config.base_url);
        let deadline_ms = if baseline_only {
            timeout_ms.clamp(5_000, 30_000)
        } else {
            timeout_ms.max(50)
        };
        let resp = self
            .client
            .get(&url)
            .timeout(Duration::from_millis(deadline_ms + 5_000))
            .bearer_auth(&self.config.token)
            .header("Accept", "application/x-ndjson")
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("codexhost_api_error", self.redact(&e.to_string()))
            })?;
        let status = resp.status();
        if !status.is_success() {
            let raw = resp.text().await.unwrap_or_default();
            let safe = self.redact(&raw);
            return Err(match status {
                reqwest::StatusCode::UNAUTHORIZED => CoreError::unauthorized(
                    "codexhost_unauthorized",
                    format!("CodexHost event stream returned 401: {safe}"),
                ),
                reqwest::StatusCode::FORBIDDEN => CoreError::forbidden(
                    "codexhost_forbidden",
                    format!("CodexHost event stream returned 403: {safe}"),
                ),
                _ => CoreError::unavailable(
                    "codexhost_api_error",
                    format!(
                        "CodexHost event stream returned HTTP {}: {safe}",
                        status.as_u16()
                    ),
                ),
            });
        }

        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(deadline_ms);

        let process_line = |raw_line: &[u8],
                            token: &str,
                            latest_cursor: &mut String,
                            events: &mut Vec<Value>|
         -> bool {
            let line = String::from_utf8_lossy(raw_line);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return false;
            }
            let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                return false;
            };
            if let Some(cur) = parsed.get("cursor")
                && let (Some(ep), Some(seq)) = (
                    cur.get("epoch").and_then(Value::as_str),
                    cur.get("sequence").and_then(Value::as_u64),
                )
            {
                *latest_cursor = format_ch_cursor(ep, seq);
            }
            if baseline_only {
                return parsed.get("type").and_then(Value::as_str) == Some("hello")
                    || !latest_cursor.is_empty();
            }
            if let Some(target_tid) = stop_on_thread_id
                && parsed.get("type").and_then(Value::as_str) == Some("changed")
                && parsed.get("threadId").and_then(Value::as_str) == Some(target_tid)
            {
                return true;
            }
            if let Some(mapped) = map_channel_event_to_plugin_event(&parsed, token) {
                events.push(mapped);
                if events.len() >= limit {
                    return true;
                }
            }
            false
        };

        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline - now;
            let next_chunk = tokio::time::timeout(remaining, stream.next()).await;
            let Ok(chunk_opt) = next_chunk else {
                break;
            };
            let Some(chunk_res) = chunk_opt else {
                // Flush any trailing NDJSON object lacking a final newline at EOF.
                if !buf.is_empty() {
                    let _ = process_line(&buf, &self.config.token, &mut latest_cursor, &mut events);
                    buf.clear();
                }
                break;
            };
            let chunk = match chunk_res {
                Ok(b) => b,
                Err(_) => break,
            };
            buf.extend_from_slice(&chunk);
            let mut stop = false;
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let raw_line: Vec<u8> = buf.drain(..=nl).collect();
                if process_line(
                    &raw_line[..raw_line.len().saturating_sub(1)],
                    &self.config.token,
                    &mut latest_cursor,
                    &mut events,
                ) {
                    stop = true;
                    break;
                }
            }
            if stop || (!events.is_empty() && !baseline_only) {
                break;
            }
        }
        Ok((events, latest_cursor))
    }

    async fn read_remote_binary_chunk(
        &self,
        thread_id: &str,
        file_path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, CoreError> {
        let ep = format!(
            "/api/peer/v1/workspace-files/download?threadId={}&path={}",
            utf8_percent_encode(thread_id, URI_COMPONENT_SET),
            utf8_percent_encode(file_path, URI_COMPONENT_SET),
        );
        let url = format!("{}{ep}", self.config.base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.config.token)
            .header("Accept", "application/octet-stream")
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("codexhost_api_error", self.redact(&e.to_string()))
            })?;
        let status = resp.status();
        if !status.is_success() {
            let raw = resp.text().await.unwrap_or_default();
            let safe = self.redact(&raw);
            return Err(match status {
                reqwest::StatusCode::NOT_FOUND => CoreError::not_found("codexhost_not_found", safe),
                reqwest::StatusCode::UNAUTHORIZED => {
                    CoreError::unauthorized("codexhost_unauthorized", safe)
                }
                reqwest::StatusCode::FORBIDDEN => CoreError::forbidden("codexhost_forbidden", safe),
                _ => CoreError::unavailable(
                    "codexhost_api_error",
                    format!(
                        "Failed to download workspace file '{file_path}' (HTTP {})",
                        status.as_u16()
                    ),
                ),
            });
        }
        let etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = resp.bytes().await.map_err(|e| {
            CoreError::unavailable("codexhost_api_error", self.redact(&e.to_string()))
        })?;
        let total = bytes.len();
        let start = offset.min(total);
        let end = (start + limit).min(total);
        let slice = &bytes[start..end];
        let b64 = base64::engine::general_purpose::STANDARD.encode(slice);
        Ok(json!({
            "path": file_path,
            "offset": start,
            "nextOffset": end,
            "eof": end >= total,
            "size": total,
            "bytes": slice.len(),
            "encoding": "base64",
            "data": b64,
            "revision": etag.unwrap_or_else(|| format!("size:{total}")),
        }))
    }

    fn assert_local_host_in_remote_web(&self, host_id: Option<&str>) -> Result<(), CoreError> {
        if self.config.mode == CodexHostMode::RemoteWeb
            && let Some(h) = host_id
            && h != "local"
        {
            return Err(CoreError::forbidden(
                "codexhost_forbidden",
                format!(
                    "Nested remote peer delegation to '{h}' is not allowed in Remote Web mode (hop limit 1)."
                ),
            ));
        }
        Ok(())
    }

    async fn fetch_work_sessions_raw(&self) -> Result<(Vec<Value>, BTreeSet<String>), CoreError> {
        let mut by_id: BTreeMap<String, Value> = BTreeMap::new();
        let mut workspaces = BTreeSet::new();
        for prefix in &self.config.tracked_path_prefixes {
            let mut cursor: Option<String> = None;
            for _ in 0..3 {
                let mut payload = json!({
                    "cwdPrefix": prefix,
                    "sort": "recency-desc",
                    "limit": 100,
                });
                if let Some(ref c) = cursor {
                    payload["cursor"] = json!(c);
                }
                let res = match self.config.mode {
                    CodexHostMode::RemoteWeb => self.peer_delegation("list", payload).await?,
                    CodexHostMode::ExternalClient => {
                        self.post_json("/v1/thread/list", payload).await?
                    }
                };
                let threads = res
                    .get("threads")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for t in &threads {
                    let Some(tid) = t
                        .get("threadId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let Some(raw_cwd) = t
                        .get("cwd")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let ws = normalize_workspace_path(raw_cwd);
                    workspaces.insert(ws.clone());
                    let harness = t
                        .get("harnessId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let title = t
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            format!(
                                "{} · {}",
                                harness.unwrap_or("codex"),
                                &tid[..tid.len().min(8)]
                            )
                        });
                    let updated_at = t
                        .get("recencyAt")
                        .or_else(|| t.get("updatedAt"))
                        .or_else(|| t.get("createdAt"))
                        .and_then(Value::as_str)
                        .unwrap_or("1970-01-01T00:00:00Z");
                    let status = match t.get("status").and_then(Value::as_str) {
                        Some("creating" | "running") => "running",
                        _ => "idle",
                    };
                    let parent = t
                        .get("parentThreadId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let is_subagent = !parent.is_empty()
                        && !parent.starts_with("client:")
                        && !parent.starts_with("peer:");
                    let mut entry = json!({
                        "sessionId": tid,
                        "workspaceId": ws,
                        "title": title,
                        "updatedAt": updated_at,
                        "status": status,
                        "isSubagent": is_subagent,
                    });
                    if let Some(h) = harness {
                        entry["agentType"] = json!(h);
                    }
                    by_id.entry(tid.to_owned()).or_insert(entry);
                }
                let next_c = res
                    .get("nextCursor")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if next_c.is_none() || threads.is_empty() || by_id.len() >= MAX_TOTAL_WORK_SESSIONS
                {
                    break;
                }
                cursor = next_c;
            }
            if by_id.len() >= MAX_TOTAL_WORK_SESSIONS {
                break;
            }
        }
        let mut sessions: Vec<Value> = by_id.into_values().collect();
        sessions.sort_by(|a, b| {
            let ta = a
                .get("updatedAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis())
                .unwrap_or(0);
            let tb = b
                .get("updatedAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis())
                .unwrap_or(0);
            tb.cmp(&ta).then_with(|| {
                a.get("sessionId")
                    .and_then(Value::as_str)
                    .cmp(&b.get("sessionId").and_then(Value::as_str))
            })
        });
        sessions.truncate(MAX_TOTAL_WORK_SESSIONS);
        Ok((sessions, workspaces))
    }

    async fn fetch_project_names(&self) -> BTreeMap<String, String> {
        let mut names = BTreeMap::new();
        match self.config.mode {
            CodexHostMode::RemoteWeb => {
                if let Ok(manifest) = self.get_json("/api/peer/v1/manifest").await
                    && let Some(projects) = manifest.get("projects").and_then(Value::as_array)
                {
                    for p in projects {
                        let raw_path = p
                            .get("cwd")
                            .or_else(|| p.get("path"))
                            .or_else(|| p.get("root"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Some(rp) = raw_path {
                            let ws = normalize_workspace_path(rp);
                            let name = p
                                .get("name")
                                .or_else(|| p.get("title"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| workspace_basename(&ws));
                            names.entry(ws).or_insert(name);
                        }
                    }
                }
            }
            CodexHostMode::ExternalClient => {
                for page in 0..2 {
                    let offset = page * 100;
                    let Ok(res) = self
                        .post_json(
                            "/v1/project/list",
                            json!({ "offset": offset, "limit": 100 }),
                        )
                        .await
                    else {
                        break;
                    };
                    let projects = res
                        .get("projects")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for p in &projects {
                        let raw_path = p
                            .get("cwd")
                            .or_else(|| p.get("path"))
                            .or_else(|| p.get("root"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Some(rp) = raw_path {
                            let ws = normalize_workspace_path(rp);
                            let name = p
                                .get("name")
                                .or_else(|| p.get("title"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| workspace_basename(&ws));
                            names.entry(ws).or_insert(name);
                        }
                    }
                    if projects.len() < 100
                        || res.get("hasMore").and_then(Value::as_bool) == Some(false)
                    {
                        break;
                    }
                }
            }
        }
        names
    }

    async fn establish_external_baseline_cursor(&self) -> Result<u64, CoreError> {
        let mut after: u64 = 0;
        let mut latest: u64 = 0;
        for _ in 0..MAX_BASELINE_PAGES {
            let page_res = self
                .post_json(
                    "/v1/events/poll",
                    json!({ "after": after, "timeoutMs": 0, "limit": BASELINE_PAGE_LIMIT }),
                )
                .await;
            let page = match page_res {
                Ok(p) => p,
                Err(err) if err.code() == "CURSOR_EXPIRED" => {
                    if let Some(oldest) = err
                        .details()
                        .and_then(|d| d.get("oldestEventId"))
                        .and_then(Value::as_u64)
                    {
                        let rec = oldest.saturating_sub(1);
                        if rec > after {
                            after = rec;
                            latest = rec;
                            continue;
                        }
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            };
            let events = page
                .get("events")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let next_cur = page
                .get("cursor")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| {
                    events
                        .iter()
                        .filter_map(|e| e.get("id").and_then(Value::as_u64))
                        .max()
                        .unwrap_or(latest)
                });
            latest = next_cur;
            if events.len() < BASELINE_PAGE_LIMIT || next_cur <= after {
                break;
            }
            after = next_cur;
        }
        Ok(latest)
    }

    /// Execute any of the 26 Bot-visible tools or 5 `_host_*` tools.
    pub async fn dispatch_tool(&self, tool_name: &str, args: &Value) -> Result<Value, CoreError> {
        match tool_name {
            "host_list" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    let manifest = self.get_json("/api/peer/v1/manifest").await?;
                    let projects: Vec<Value> = manifest
                        .get("projects")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|p| {
                                    let path = p.get("path").and_then(Value::as_str).unwrap_or("");
                                    json!({
                                        "id": p.get("id").and_then(Value::as_str).unwrap_or(path),
                                        "name": p.get("name").and_then(Value::as_str).unwrap_or(path),
                                        "path": path,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut host = json!({
                        "hostId": "local",
                        "displayName": manifest.get("hostname").and_then(Value::as_str).unwrap_or("CodexHost"),
                        "online": true,
                        "state": "online",
                        "delegation": manifest.get("capabilities").and_then(|c| c.get("delegation")).and_then(Value::as_i64) == Some(1),
                        "projects": projects,
                    });
                    for k in ["nodeId", "platform", "hostname", "homeDir"] {
                        if let Some(v) = manifest.get(k) {
                            host[k] = v.clone();
                        }
                    }
                    let mut out = json!({ "mode": "remote-web", "hosts": [host] });
                    if let Some(v) = manifest.get("peerNodes") {
                        out["peerNodes"] = v.clone();
                    }
                    if let Some(v) = manifest.get("shareOrigins") {
                        out["shareOrigins"] = v.clone();
                    }
                    Ok(out)
                } else {
                    self.post_json("/v1/host/list", json!({})).await
                }
            }
            "host_info" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    let mut manifest = self.get_json("/api/peer/v1/manifest").await?;
                    if let Some(obj) = manifest.as_object_mut() {
                        obj.insert("mode".to_owned(), json!("remote-web"));
                    }
                    Ok(manifest)
                } else {
                    self.post_json(
                        "/v1/host/info",
                        Value::Object(pick_defined(args, &["refresh"])),
                    )
                    .await
                }
            }
            "project_list" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    let manifest = self.get_json("/api/peer/v1/manifest").await?;
                    let query = args
                        .get("query")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(50)
                        .clamp(1, 100) as usize;
                    let all: Vec<Value> = manifest
                        .get("projects")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|p| {
                                    json!({
                                        "id": p.get("id").cloned().unwrap_or(Value::Null),
                                        "name": p.get("name").cloned().unwrap_or(Value::Null),
                                        "path": p.get("path").cloned().unwrap_or(Value::Null),
                                        "cwd": p.get("path").cloned().unwrap_or(Value::Null),
                                        "threadCount": p.get("threadIds").and_then(Value::as_array).map_or(0, Vec::len),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let filtered: Vec<Value> = if query.is_empty() {
                        all
                    } else {
                        all.into_iter()
                            .filter(|p| {
                                let n = p.get("name").and_then(Value::as_str).unwrap_or("");
                                let path = p.get("path").and_then(Value::as_str).unwrap_or("");
                                n.to_ascii_lowercase().contains(&query)
                                    || path.to_ascii_lowercase().contains(&query)
                            })
                            .collect()
                    };
                    let total = filtered.len();
                    let page: Vec<Value> = filtered.into_iter().skip(offset).take(limit).collect();
                    let has_more = offset + page.len() < total;
                    Ok(json!({
                        "projects": page,
                        "total": total,
                        "offset": offset,
                        "limit": limit,
                        "hasMore": has_more,
                    }))
                } else {
                    self.post_json(
                        "/v1/project/list",
                        Value::Object(pick_defined(args, &["query", "offset", "limit", "refresh"])),
                    )
                    .await
                }
            }
            "harness_list" => {
                let host_id = args.get("hostId").and_then(Value::as_str);
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(host_id)?;
                    self.peer_delegation("listHarnesses", json!({})).await
                } else {
                    self.post_json(
                        "/v1/harness/list",
                        Value::Object(pick_defined(args, &["hostId"])),
                    )
                    .await
                }
            }
            "harness_inspect" => {
                let _ = args
                    .get("harnessId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "harnessId is required")
                    })?;
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(
                        args.get("hostId").and_then(Value::as_str),
                    )?;
                    self.peer_delegation(
                        "inspect",
                        Value::Object(pick_defined(args, &["harnessId", "cwd", "refresh"])),
                    )
                    .await
                } else {
                    self.post_json(
                        "/v1/harness/inspect",
                        Value::Object(pick_defined(
                            args,
                            &["hostId", "harnessId", "cwd", "refresh"],
                        )),
                    )
                    .await
                }
            }
            "delegate_start" => {
                let _ = args
                    .get("task")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "task is required"))?;
                if args.get("harnessId").is_none() && args.get("roleSlug").is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "Either harnessId or roleSlug must be provided to delegate_start.",
                    ));
                }
                if args.get("watch").and_then(Value::as_bool) == Some(false)
                    && args.get("watchTimeoutMs").is_some()
                {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "watchTimeoutMs cannot be specified when watch is false.",
                    ));
                }
                if args.get("base").is_some() && args.get("worktree").is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "base cannot be specified without a worktree branch name.",
                    ));
                }
                let mut payload = pick_defined(
                    args,
                    &[
                        "hostId",
                        "harnessId",
                        "roleSlug",
                        "task",
                        "taskName",
                        "cwd",
                        "worktree",
                        "base",
                        "refs",
                        "requestId",
                    ],
                );
                if let Some(m) = args.get("model") {
                    if let Some(s) = m.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        payload.insert("model".to_owned(), json!({ "id": s }));
                    } else if m.is_object() {
                        payload.insert("model".to_owned(), m.clone());
                    }
                }
                if let Some(th) = args.get("thinking").filter(|v| !v.is_null()) {
                    payload.insert("thinkingOptionId".to_owned(), th.clone());
                }
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(
                        payload.get("hostId").and_then(Value::as_str),
                    )?;
                    payload.remove("hostId");
                    let cwd_ok = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !cwd_ok {
                        return Err(CoreError::validation(
                            "invalid_args",
                            "cwd (absolute workspace path) is required for delegate_start in Remote Web mode.",
                        ));
                    }
                    self.peer_delegation("start", Value::Object(payload)).await
                } else {
                    if let Some(w) = args.get("watch") {
                        payload.insert("watch".to_owned(), w.clone());
                    }
                    if let Some(wt) = args.get("watchTimeoutMs") {
                        payload.insert("watchTimeoutMs".to_owned(), wt.clone());
                    }
                    if let Some(pt) = args.get("parentThread").and_then(Value::as_str) {
                        let parent_ref =
                            resolve_thread_ref(pt, args.get("hostId").and_then(Value::as_str))?;
                        payload.insert("parentThreadId".to_owned(), json!(parent_ref.thread_id));
                        if let Some(h) = parent_ref.host_id {
                            payload
                                .entry("hostId".to_owned())
                                .or_insert_with(|| json!(h));
                        }
                    }
                    self.post_json("/v1/delegate/start", Value::Object(payload))
                        .await
                }
            }
            "thread_list" => {
                let mut payload = pick_defined(
                    args,
                    &["hostId", "cwd", "cwdPrefix", "client", "ref", "cursor"],
                );
                payload.insert(
                    "limit".to_owned(),
                    json!(
                        args.get("limit")
                            .and_then(Value::as_u64)
                            .unwrap_or(DEFAULT_THREAD_LIST_LIMIT)
                            .clamp(1, 100)
                    ),
                );
                payload.insert(
                    "sort".to_owned(),
                    json!(
                        args.get("sort")
                            .and_then(Value::as_str)
                            .unwrap_or(DEFAULT_THREAD_LIST_SORT)
                    ),
                );
                if let Some(p) = args.get("parent").and_then(Value::as_str) {
                    let pref = resolve_thread_ref(p, args.get("hostId").and_then(Value::as_str))?;
                    payload.insert("parentThreadId".to_owned(), json!(pref.thread_id));
                    if let Some(h) = pref.host_id {
                        payload
                            .entry("hostId".to_owned())
                            .or_insert_with(|| json!(h));
                    }
                }
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(
                        payload.get("hostId").and_then(Value::as_str),
                    )?;
                    payload.remove("hostId");
                    self.peer_delegation("list", Value::Object(payload)).await
                } else {
                    self.post_json("/v1/thread/list", Value::Object(payload))
                        .await
                }
            }
            "thread_read" => {
                validate_turn_range(args)?;
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let mut payload = pick_defined(args, &["from", "to"]);
                payload.insert("threadId".to_owned(), json!(tref.thread_id));
                payload.insert(
                    "view".to_owned(),
                    json!(args.get("view").and_then(Value::as_str).unwrap_or("result")),
                );
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    self.peer_delegation("read", Value::Object(payload)).await
                } else {
                    if let Some(h) = tref.host_id {
                        payload.insert("hostId".to_owned(), json!(h));
                    }
                    self.post_json("/v1/thread/read", Value::Object(payload))
                        .await
                }
            }
            "thread_wait" => {
                validate_turn_range(args)?;
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_THREAD_WAIT_TIMEOUT_MS)
                    .clamp(1, MAX_THREAD_WAIT_TIMEOUT_MS);
                let mut base_payload = pick_defined(args, &["from", "to"]);
                base_payload.insert("threadId".to_owned(), json!(tref.thread_id));
                base_payload.insert(
                    "view".to_owned(),
                    json!(args.get("view").and_then(Value::as_str).unwrap_or("result")),
                );
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    let initial = self
                        .peer_delegation("read", Value::Object(base_payload.clone()))
                        .await?;
                    if is_settled_snapshot(&initial) {
                        let mut out = initial;
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert("timedOut".to_owned(), json!(false));
                        }
                        return Ok(out);
                    }
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                    let (_, mut cursor) = self
                        .poll_remote_web_events(None, timeout_ms.min(5_000), 1, true, None)
                        .await?;
                    while tokio::time::Instant::now() < deadline {
                        let rem = deadline
                            .saturating_duration_since(tokio::time::Instant::now())
                            .as_millis() as u64;
                        if rem == 0 {
                            break;
                        }
                        let cur_parsed = parse_ch_cursor(Some(&Value::String(cursor.clone())));
                        let (_, next_cur) = self
                            .poll_remote_web_events(
                                cur_parsed,
                                rem.min(15_000),
                                50,
                                false,
                                Some(&tref.thread_id),
                            )
                            .await?;
                        if !next_cur.is_empty() {
                            cursor = next_cur;
                        }
                        let latest = self
                            .peer_delegation("read", Value::Object(base_payload.clone()))
                            .await?;
                        if is_settled_snapshot(&latest) {
                            let mut out = latest;
                            if let Some(obj) = out.as_object_mut() {
                                obj.insert("timedOut".to_owned(), json!(false));
                            }
                            return Ok(out);
                        }
                    }
                    let mut final_snap = self
                        .peer_delegation("read", Value::Object(base_payload))
                        .await?;
                    let timed_out = !is_settled_snapshot(&final_snap);
                    if let Some(obj) = final_snap.as_object_mut() {
                        obj.insert("timedOut".to_owned(), json!(timed_out));
                    }
                    Ok(final_snap)
                } else {
                    if let Some(h) = tref.host_id {
                        base_payload.insert("hostId".to_owned(), json!(h));
                    }
                    base_payload.insert("timeoutMs".to_owned(), json!(timeout_ms));
                    self.request_json(
                        reqwest::Method::POST,
                        "/v1/thread/wait",
                        Some(&Value::Object(base_payload)),
                        Duration::from_millis((timeout_ms + 5_000).max(30_000)),
                    )
                    .await
                }
            }
            "thread_send" => {
                if args.get("watch").and_then(Value::as_bool) == Some(false)
                    && args.get("watchTimeoutMs").is_some()
                {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "watchTimeoutMs cannot be specified when watch is false.",
                    ));
                }
                let mode_count = [
                    args.get("steer").and_then(Value::as_bool) == Some(true),
                    args.get("interrupt").and_then(Value::as_bool) == Some(true),
                    args.get("mailbox").and_then(Value::as_bool) == Some(true),
                ]
                .into_iter()
                .filter(|b| *b)
                .count();
                if mode_count > 1 {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "steer, interrupt, and mailbox are mutually exclusive; specify at most one.",
                    ));
                }
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let _ = args
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "message is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let mut payload = pick_defined(
                    args,
                    &["message", "steer", "interrupt", "mailbox", "requestId"],
                );
                payload.insert("threadId".to_owned(), json!(tref.thread_id));
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    self.peer_delegation("send", Value::Object(payload)).await
                } else {
                    if let Some(h) = tref.host_id {
                        payload.insert("hostId".to_owned(), json!(h));
                    }
                    if let Some(w) = args.get("watch") {
                        payload.insert("watch".to_owned(), w.clone());
                    }
                    if let Some(wt) = args.get("watchTimeoutMs") {
                        payload.insert("watchTimeoutMs".to_owned(), wt.clone());
                    }
                    self.post_json("/v1/thread/send", Value::Object(payload))
                        .await
                }
            }
            "thread_answer" => {
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let iid = args
                    .get("interactionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation("invalid_args", "interactionId is required")
                    })?;
                let res_val = args
                    .get("result")
                    .ok_or_else(|| CoreError::validation("invalid_args", "result is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let mut payload = json!({
                    "threadId": tref.thread_id,
                    "interactionId": iid,
                    "result": res_val,
                });
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    self.peer_delegation("answer", payload).await
                } else {
                    if let Some(h) = tref.host_id {
                        payload["hostId"] = json!(h);
                    }
                    self.post_json("/v1/thread/answer", payload).await
                }
            }
            "thread_cancel" => {
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let mut payload = json!({ "threadId": tref.thread_id });
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    self.peer_delegation("cancel", payload).await
                } else {
                    if let Some(h) = tref.host_id {
                        payload["hostId"] = json!(h);
                    }
                    self.post_json("/v1/thread/cancel", payload).await
                }
            }
            "thread_file_read" => {
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let file_path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "path is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let limit =
                        args.get("limit")
                            .and_then(Value::as_u64)
                            .unwrap_or(DEFAULT_FILE_CHUNK_LIMIT as u64)
                            .clamp(1, MAX_FILE_CHUNK_LIMIT as u64) as usize;
                    self.read_remote_binary_chunk(&tref.thread_id, file_path, offset, limit)
                        .await
                } else {
                    let mut payload = pick_defined(args, &["path", "offset", "limit", "revision"]);
                    payload.insert("threadId".to_owned(), json!(tref.thread_id));
                    if let Some(h) = tref.host_id {
                        payload.insert("hostId".to_owned(), json!(h));
                    }
                    self.post_json("/v1/thread/file", Value::Object(payload))
                        .await
                }
            }
            "thread_export" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    return Err(CoreError::unavailable(
                        "connector_tool_unsupported",
                        "thread_export is only available in External Client mode. In Remote Web mode, use thread_read(view='messages').",
                    ));
                }
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                let mut payload = pick_defined(args, &["out"]);
                payload.insert("threadId".to_owned(), json!(tref.thread_id));
                if let Some(h) = tref.host_id {
                    payload.insert("hostId".to_owned(), json!(h));
                }
                self.post_json("/v1/thread/export", Value::Object(payload))
                    .await
            }
            "thread_watch" => {
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, args.get("hostId").and_then(Value::as_str))?;
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                    let _ = self
                        .peer_delegation(
                            "read",
                            json!({ "threadId": tref.thread_id, "view": "result" }),
                        )
                        .await?;
                    Ok(json!({
                        "watched": true,
                        "mode": "remote-web",
                        "threadId": tref.thread_id,
                        "note": "Remote Web mode automatically streams thread events via /api/ch/v1/events without per-thread watch registration.",
                    }))
                } else {
                    let mut payload = json!({
                        "threadId": tref.thread_id,
                        "timeoutMs": args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(DEFAULT_WATCH_TIMEOUT_MS),
                    });
                    if let Some(h) = tref.host_id {
                        payload["hostId"] = json!(h);
                    }
                    self.post_json("/v1/thread/watch", payload).await
                }
            }
            "thread_unwatch" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    return Ok(json!({ "removed": 0, "inFlight": [], "mode": "remote-web" }));
                }
                let mut payload = Map::new();
                if let Some(raw_t) = args.get("thread").and_then(Value::as_str) {
                    let tref = resolve_thread_ref(raw_t, None)?;
                    payload.insert("threadId".to_owned(), json!(tref.thread_id));
                    if let Some(h) = tref.host_id {
                        payload.insert("hostId".to_owned(), json!(h));
                    }
                }
                self.post_json("/v1/thread/unwatch", Value::Object(payload))
                    .await
            }
            "thread_watches" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    Ok(json!({ "watches": [], "mode": "remote-web" }))
                } else {
                    self.post_json("/v1/thread/watches", json!({})).await
                }
            }
            "events_poll" => {
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(60_000);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 100) as usize;
                if self.config.mode == CodexHostMode::RemoteWeb {
                    let ch_cur = parse_ch_cursor(args.get("after"));
                    let baseline_only = ch_cur.is_none() && timeout_ms == 0;
                    let (events, cursor) = self
                        .poll_remote_web_events(ch_cur, timeout_ms, limit, baseline_only, None)
                        .await?;
                    Ok(json!({ "mode": "remote-web", "events": events, "cursor": cursor }))
                } else {
                    if let Some(after) = args.get("after")
                        && after.as_u64().is_none()
                    {
                        return Err(CoreError::validation(
                            "invalid_args",
                            "after must be a non-negative integer in External Client mode.",
                        ));
                    }
                    let payload =
                        Value::Object(pick_defined(args, &["after", "timeoutMs", "limit"]));
                    self.request_json(
                        reqwest::Method::POST,
                        "/v1/events/poll",
                        Some(&payload),
                        Duration::from_millis((timeout_ms + 5_000).max(30_000)),
                    )
                    .await
                }
            }
            "group_list" => {
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.ch_rpc("codexhost/groups/list", json!({})).await
                } else {
                    let mut payload = Map::new();
                    if let Some(t) = args.get("thread").and_then(Value::as_str) {
                        let tref = resolve_thread_ref(t, None)?;
                        payload.insert("threadId".to_owned(), json!(tref.thread_id));
                    }
                    self.post_json("/v1/group/list", Value::Object(payload))
                        .await
                }
            }
            "group_read" => {
                let _ = args
                    .get("roomId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "roomId is required"))?;
                let payload =
                    Value::Object(pick_defined(args, &["roomId", "fromSeq", "toSeq", "limit"]));
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.ch_rpc("codexhost/groups/messages/read", payload).await
                } else {
                    self.post_json("/v1/group/read", payload).await
                }
            }
            "group_post" => {
                let room_id = args
                    .get("roomId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "roomId is required"))?;
                let content = args
                    .get("content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "content is required"))?;
                let has_targets = args
                    .get("handles")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                    || args
                        .get("targetMemberIds")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                    || args.get("mentionAll").and_then(Value::as_bool) == Some(true);
                if args.get("notice").and_then(Value::as_bool) == Some(true) && has_targets {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "notice cannot be combined with handles, targetMemberIds, or mentionAll.",
                    ));
                }
                if self.config.mode == CodexHostMode::RemoteWeb {
                    let payload = Value::Object(pick_defined(
                        args,
                        &[
                            "roomId",
                            "content",
                            "targetMemberIds",
                            "mentionAll",
                            "replyToSeq",
                            "notice",
                        ],
                    ));
                    self.ch_rpc("codexhost/groups/messages/post", payload).await
                } else {
                    let handles: Vec<String> = args
                        .get("handles")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                                .filter(|s| !s.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut body = json!({
                        "roomId": room_id,
                        "content": content,
                        "handles": handles,
                    });
                    if args.get("notice").and_then(Value::as_bool) == Some(true) {
                        body["notice"] = json!(true);
                    }
                    self.post_json("/v1/group/post", body).await
                }
            }
            "group_memory_read" => {
                let room_id = args
                    .get("roomId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "roomId is required"))?;
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.ch_rpc("codexhost/groups/memory/read", json!({ "roomId": room_id }))
                        .await
                } else {
                    self.post_json("/v1/group/memory/read", json!({ "roomId": room_id }))
                        .await
                }
            }
            "group_memory_update" => {
                let _ = args
                    .get("roomId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "roomId is required"))?;
                if args.get("content").and_then(Value::as_str).is_none() {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "content string is required",
                    ));
                }
                let payload = Value::Object(pick_defined(
                    args,
                    &["roomId", "content", "expectedVersion"],
                ));
                if self.config.mode == CodexHostMode::RemoteWeb {
                    self.ch_rpc("codexhost/groups/memory/update", payload).await
                } else {
                    self.post_json("/v1/group/memory/update", payload).await
                }
            }
            "role_list" => {
                if self.config.mode != CodexHostMode::RemoteWeb {
                    return Err(CoreError::unavailable(
                        "connector_tool_unsupported",
                        "role_list requires Remote Web mode (configure CODEXHOST_LOGIN_LINK).",
                    ));
                }
                self.ch_rpc("codexhost/roles/list", json!({})).await
            }
            "workspace_files_list" => {
                if self.config.mode != CodexHostMode::RemoteWeb {
                    return Err(CoreError::unavailable(
                        "connector_tool_unsupported",
                        "workspace_files_list requires Remote Web mode (configure CODEXHOST_LOGIN_LINK).",
                    ));
                }
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let tref = resolve_thread_ref(raw_t, None)?;
                self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                if let Some(q) = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let ep = format!(
                        "/api/peer/v1/workspace-files/search?threadId={}&q={}",
                        utf8_percent_encode(&tref.thread_id, URI_COMPONENT_SET),
                        utf8_percent_encode(q, URI_COMPONENT_SET)
                    );
                    self.get_json(&ep).await
                } else {
                    let mut rpc_args = Map::new();
                    rpc_args.insert(
                        "path".to_owned(),
                        json!(
                            args.get("path")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(".")
                        ),
                    );
                    self.workspace_files_rpc("workspaceFiles/list", &tref.thread_id, rpc_args)
                        .await
                }
            }
            "workspace_file_read" => {
                if self.config.mode != CodexHostMode::RemoteWeb {
                    return Err(CoreError::unavailable(
                        "connector_tool_unsupported",
                        "Remote Web mode (via CODEXHOST_LOGIN_LINK) is required for workspace_file_read; when running in External Client mode, call thread_file_read instead.",
                    ));
                }
                let raw_t = args
                    .get("thread")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::validation("invalid_args", "thread is required"))?;
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "path is required"))?;
                let tref = resolve_thread_ref(raw_t, None)?;
                self.assert_local_host_in_remote_web(tref.host_id.as_deref())?;
                let mut rpc_args = Map::new();
                rpc_args.insert("path".to_owned(), json!(path));
                let range = pick_defined(args, &["offset", "limit"]);
                if !range.is_empty() {
                    rpc_args.insert("range".to_owned(), Value::Object(range));
                }
                self.workspace_files_rpc("workspaceFiles/read", &tref.thread_id, rpc_args)
                    .await
            }

            // --- 5 Host-only tools ---
            "_host_events_poll" => {
                let wait_secs = args
                    .get("waitSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(DEFAULT_LONG_POLL_SECONDS)
                    .max(0.0);
                let timeout_ms = ((wait_secs * 1000.0).floor() as u64).min(MAX_LONG_POLL_MS);

                if self.config.mode == CodexHostMode::RemoteWeb {
                    let ch_cur = parse_ch_cursor(args.get("cursor"));
                    let Some(cur) = ch_cur else {
                        let (_, baseline) = self
                            .poll_remote_web_events(None, 10_000, EVENTS_POLL_LIMIT, true, None)
                            .await?;
                        return Ok(json!({
                            "events": [],
                            "cursor": baseline,
                            "nextCursor": baseline,
                        }));
                    };
                    let fallback = format_ch_cursor(&cur.0, cur.1);
                    let (events, next_cur) = self
                        .poll_remote_web_events(
                            Some(cur),
                            timeout_ms,
                            EVENTS_POLL_LIMIT,
                            false,
                            None,
                        )
                        .await?;
                    let final_cur = if next_cur.is_empty() {
                        fallback
                    } else {
                        next_cur
                    };
                    return Ok(json!({
                        "events": events,
                        "cursor": final_cur,
                        "nextCursor": final_cur,
                    }));
                }

                let Some(after) = parse_non_negative_cursor(args.get("cursor")) else {
                    let baseline = self.establish_external_baseline_cursor().await?;
                    return Ok(json!({
                        "events": [],
                        "cursor": baseline,
                        "nextCursor": baseline.to_string(),
                    }));
                };

                let page_res = self
                    .request_json(
                        reqwest::Method::POST,
                        "/v1/events/poll",
                        Some(&json!({ "after": after, "timeoutMs": timeout_ms, "limit": EVENTS_POLL_LIMIT })),
                        Duration::from_millis((timeout_ms + 4_000).max(30_000)),
                    )
                    .await;
                let (page, fallback_cur) = match page_res {
                    Ok(p) => (p, after),
                    Err(err) if err.code() == "CURSOR_EXPIRED" => {
                        if let Some(oldest) = err
                            .details()
                            .and_then(|d| d.get("oldestEventId"))
                            .and_then(Value::as_u64)
                        {
                            let rec = oldest.saturating_sub(1);
                            if let Ok(rec_page) = self
                                .post_json(
                                    "/v1/events/poll",
                                    json!({ "after": rec, "timeoutMs": 0, "limit": EVENTS_POLL_LIMIT }),
                                )
                                .await
                            {
                                (rec_page, rec)
                            } else {
                                let base = self.establish_external_baseline_cursor().await?;
                                return Ok(json!({
                                    "events": [],
                                    "cursor": base,
                                    "nextCursor": base.to_string(),
                                }));
                            }
                        } else {
                            let base = self.establish_external_baseline_cursor().await?;
                            return Ok(json!({
                                "events": [],
                                "cursor": base,
                                "nextCursor": base.to_string(),
                            }));
                        }
                    }
                    Err(err) => return Err(err),
                };
                let raw_events = page
                    .get("events")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let next_cur = page
                    .get("cursor")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| {
                        raw_events
                            .iter()
                            .filter_map(|e| e.get("id").and_then(Value::as_u64))
                            .max()
                            .unwrap_or(fallback_cur)
                    });
                let mapped: Vec<Value> = raw_events
                    .iter()
                    .filter_map(|e| map_client_event_to_plugin_event(e, &self.config.token))
                    .collect();
                Ok(json!({
                    "events": mapped,
                    "cursor": next_cur,
                    "nextCursor": next_cur.to_string(),
                }))
            }
            "_host_work_scopes" => {
                let excluded: BTreeSet<String> = self
                    .config
                    .excluded_workspaces
                    .iter()
                    .map(|s| normalize_workspace_path(s))
                    .collect();
                let (project_names, sessions_res) =
                    tokio::join!(self.fetch_project_names(), self.fetch_work_sessions_raw());
                let (_, discovered) = sessions_res?;
                let mut all_ws: BTreeSet<String> = project_names.keys().cloned().collect();
                all_ws.extend(discovered);
                let workspaces: Vec<Value> = all_ws
                    .into_iter()
                    .filter(|ws| !excluded.contains(ws))
                    .map(|ws| {
                        let name = project_names
                            .get(&ws)
                            .cloned()
                            .unwrap_or_else(|| workspace_basename(&ws));
                        json!({ "workspaceId": ws, "name": name })
                    })
                    .collect();
                Ok(json!({ "workspaces": workspaces }))
            }
            "_host_work_sessions" => {
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 100) as usize;
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let (sessions, _) = self.fetch_work_sessions_raw().await?;
                let excluded: BTreeSet<String> = self
                    .config
                    .excluded_workspaces
                    .iter()
                    .map(|s| normalize_workspace_path(s))
                    .collect();
                let eligible: Vec<Value> = if excluded.is_empty() {
                    sessions
                } else {
                    sessions
                        .into_iter()
                        .filter(|s| {
                            s.get("workspaceId")
                                .and_then(Value::as_str)
                                .is_none_or(|ws| !excluded.contains(ws))
                        })
                        .collect()
                };
                let total = eligible.len();
                let slice: Vec<Value> = eligible.into_iter().skip(offset).take(limit).collect();
                let has_more = offset + limit < total;

                // Fetch optional dynamic agentIcons in Remote Web mode, strictly validated.
                let mut agent_icons = Map::new();
                if self.config.mode == CodexHostMode::RemoteWeb
                    && slice.iter().any(|s| s.get("agentType").is_some())
                    && let Ok(res) = self
                        .ch_rpc("codexhost/harness/plugins/list", json!({}))
                        .await
                    && let Some(plugins) = res.get("plugins").and_then(Value::as_array)
                {
                    let needed: BTreeSet<&str> = slice
                        .iter()
                        .filter_map(|s| s.get("agentType").and_then(Value::as_str))
                        .collect();
                    for p in plugins {
                        if let (Some(pid), Some(icon)) = (
                            p.get("id").and_then(Value::as_str),
                            p.get("icon").and_then(Value::as_str),
                        ) && needed.contains(pid)
                            && validate_agent_icon_data_url(icon).is_some()
                        {
                            agent_icons.insert(pid.to_owned(), json!({ "url": icon }));
                        }
                    }
                }
                let mut out = json!({
                    "sessions": slice,
                    "hasMore": has_more,
                });
                if !agent_icons.is_empty() {
                    out["agentIcons"] = Value::Object(agent_icons);
                }
                Ok(out)
            }
            "_host_work_questions" => {
                let thread_id = args
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "threadId is required"))?;
                let payload = json!({ "threadId": thread_id, "view": "result" });
                let res = match self.config.mode {
                    CodexHostMode::RemoteWeb => self.peer_delegation("read", payload).await?,
                    CodexHostMode::ExternalClient => {
                        self.post_json("/v1/thread/read", payload).await?
                    }
                };
                let mut seen = BTreeSet::new();
                let mut questions = Vec::new();
                if let Some(pending) = res.get("pendingQuestions").and_then(Value::as_array) {
                    for q in pending {
                        if let Some(cid) = q
                            .get("interactionId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            && seen.insert(cid.to_owned())
                        {
                            questions.push(json!({ "callId": cid, "state": "open" }));
                        }
                    }
                }
                Ok(json!({ "questions": questions }))
            }
            "_host_work_history" => {
                let thread_id = args
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::validation("invalid_args", "threadId is required"))?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_HISTORY_LIMIT as u64)
                    .clamp(1, MAX_HISTORY_LIMIT as u64) as usize;
                let payload = json!({ "threadId": thread_id, "view": "messages" });
                let res = match self.config.mode {
                    CodexHostMode::RemoteWeb => self.peer_delegation("read", payload).await?,
                    CodexHostMode::ExternalClient => {
                        self.post_json("/v1/thread/read", payload).await?
                    }
                };
                let mut flattened = Vec::new();
                let push_msg = |msg: &Value, out: &mut Vec<Value>| {
                    let role = match msg.get("role").and_then(Value::as_str) {
                        Some("user") => Some("user"),
                        Some("agent" | "assistant") => Some("assistant"),
                        _ => None,
                    };
                    let text = msg
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let (Some(r), Some(t)) = (role, text) {
                        out.push(json!({ "role": r, "text": t }));
                    }
                };
                if let Some(turns) = res.get("turns").and_then(Value::as_array) {
                    let mut indexed: Vec<(usize, &Value)> = turns.iter().enumerate().collect();
                    indexed.sort_by_key(|(idx, turn)| {
                        (
                            turn.get("turnNumber")
                                .and_then(Value::as_u64)
                                .unwrap_or(*idx as u64),
                            *idx,
                        )
                    });
                    for (_, turn) in indexed {
                        if let Some(msgs) = turn.get("messages").and_then(Value::as_array) {
                            for m in msgs {
                                push_msg(m, &mut flattened);
                            }
                        }
                    }
                } else if let Some(msgs) = res.get("messages").and_then(Value::as_array) {
                    for m in msgs {
                        push_msg(m, &mut flattened);
                    }
                }
                let skip = flattened.len().saturating_sub(limit);
                let tail: Vec<Value> = flattened.into_iter().skip(skip).collect();
                Ok(json!({ "messages": tail }))
            }
            _ => Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("CodexHost connector tool '{tool_name}' is not supported"),
            )),
        }
    }
}

fn validate_turn_range(args: &Value) -> Result<(), CoreError> {
    let view = args.get("view").and_then(Value::as_str).unwrap_or("result");
    let from = args.get("from").and_then(Value::as_u64);
    let to = args.get("to").and_then(Value::as_u64);
    if (from.is_some() || to.is_some()) && view != "messages" {
        return Err(CoreError::validation(
            "invalid_args",
            "from and to require view='messages'.",
        ));
    }
    if let (Some(f), Some(t)) = (from, to) {
        if t < f {
            return Err(CoreError::validation(
                "invalid_args",
                "to must be greater than or equal to from.",
            ));
        }
        if t - f + 1 > MAX_READ_TURNS_RANGE {
            return Err(CoreError::validation(
                "invalid_args",
                format!("Turn range (to - from + 1) must be at most {MAX_READ_TURNS_RANGE}."),
            ));
        }
    }
    Ok(())
}
