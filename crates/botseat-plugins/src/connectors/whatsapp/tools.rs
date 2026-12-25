//! Full WhatsApp MCP tool definitions, argument validation, result paging (`read_result`),
//! and dispatch (`Spec 010.5`, exact parity with `OutcomeGo/packages/plugins/whatsapp/connector/tools.ts`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::plugin_triggers::is_valid_whatsapp_chat_jid;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::connectors::whatsapp::account::WhatsAppAccount;
use crate::connectors::whatsapp::process::{allocate_download_path, validate_attachment_path};
use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::manifest::ToolRisk;

const RESULT_INLINE_LIMIT_CHARS: usize = 60_000;
const RESULT_DEFAULT_CHUNK_CHARS: usize = 16_000;
const RESULT_MAX_STORED: usize = 32;

static MSG_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,200}$").unwrap());
static RECIPIENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\+?[0-9]{5,15}|[0-9][0-9-]*@(s\.whatsapp\.net|g\.us|lid|newsletter))$").unwrap()
});
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d{4}-\d{2}-\d{2}(T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2}))?$").unwrap()
});
static DURATION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+(ms|s|m|h)?$").unwrap());

/// Bounded in-memory paged result store (`read_result`) for large chat/message payloads.
/// Pairing challenges are transient and NEVER pass through `ResultStore`.
#[derive(Default)]
pub struct PagedResultStore {
    inner: Mutex<PagedResultInner>,
}

#[derive(Default)]
struct PagedResultInner {
    order: VecDeque<String>,
    items: BTreeMap<String, String>,
}

impl PagedResultStore {
    pub async fn capture(&self, value: Value) -> Value {
        let serialized = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned());
        if serialized.chars().count() <= RESULT_INLINE_LIMIT_CHARS {
            return value;
        }
        let handle = format!("res_{}", Uuid::new_v4().simple());
        let total_chars = serialized.chars().count();
        let preview: String = serialized
            .chars()
            .take(RESULT_DEFAULT_CHUNK_CHARS)
            .collect();
        let mut guard = self.inner.lock().await;
        while guard.order.len() >= RESULT_MAX_STORED {
            if let Some(oldest) = guard.order.pop_front() {
                guard.items.remove(&oldest);
            }
        }
        guard.order.push_back(handle.clone());
        guard.items.insert(handle.clone(), serialized);
        json!({
            "truncated": true,
            "result_handle": handle,
            "total_chars": total_chars,
            "returned_chars": preview.chars().count(),
            "next_offset": RESULT_DEFAULT_CHUNK_CHARS,
            "preview": preview,
            "instructions": "Call read_result with result_handle and offset to read remaining chunks."
        })
    }

    pub async fn read_chunk(
        &self,
        handle: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, CoreError> {
        let guard = self.inner.lock().await;
        let Some(full) = guard.items.get(handle) else {
            return Err(CoreError::not_found(
                "result_handle_not_found",
                "Result handle not found or expired.",
            ));
        };
        let total_chars = full.chars().count();
        let capped_limit = limit.clamp(256, 60_000);
        let chunk: String = full.chars().skip(offset).take(capped_limit).collect();
        let returned = chunk.chars().count();
        let next_offset = if offset + returned < total_chars {
            Some(offset + returned)
        } else {
            None
        };
        Ok(json!({
            "result_handle": handle,
            "offset": offset,
            "returned_chars": returned,
            "total_chars": total_chars,
            "next_offset": next_offset,
            "content": chunk,
        }))
    }
}

/// Complete list of WhatsApp MCP tools (for both `catalog.rs` manifest and `tools/list` runtime).
pub fn whatsapp_tool_descriptors(read_only: bool, include_events: bool) -> Vec<DiscoveredMcpTool> {
    let chat_schema = json!({
        "type": "string",
        "description": "Exact chat JID returned by list_chats. Resolve ambiguous names first.",
        "minLength": 1,
        "maxLength": 200,
        "pattern": "^[0-9][0-9-]*@(s\\.whatsapp\\.net|g\\.us|lid|newsletter)$"
    });
    let id_schema = json!({
        "type": "string",
        "description": "Exact message ID returned by a message tool",
        "minLength": 1,
        "maxLength": 200,
        "pattern": "^[A-Za-z0-9_-]+$"
    });
    let recipient_schema = json!({
        "type": "string",
        "description": "International phone number or exact chat JID. Find contacts/chats first; do not guess identities.",
        "minLength": 5,
        "maxLength": 200,
        "pattern": "^(\\+?[0-9]{5,15}|[0-9][0-9-]*@(s\\.whatsapp\\.net|g\\.us|lid|newsletter))$"
    });
    let limit_schema = json!({
        "type": "integer",
        "description": "Maximum results; defaults to 20",
        "minimum": 1,
        "maximum": 100
    });
    let cursor_schema = json!({
        "type": "string",
        "description": "Opaque next_cursor from the previous page; repeat its original query and filters",
        "maxLength": 16384
    });
    let date_schema = json!({
        "type": "string",
        "description": "YYYY-MM-DD or RFC3339 timestamp with timezone",
        "maxLength": 40,
        "pattern": "^\\d{4}-\\d{2}-\\d{2}(T\\d{2}:\\d{2}:\\d{2}(\\.\\d+)?(Z|[+-]\\d{2}:\\d{2}))?$"
    });

    let make = |name: &str, desc: &str, risk: ToolRisk, host_only: bool, schema: Value| {
        DiscoveredMcpTool {
            name: name.to_owned(),
            description: Some(desc.to_owned()),
            input_schema: schema,
            risk: Some(risk),
            annotations: Some(McpToolAnnotations {
                read_only_hint: Some(risk == ToolRisk::Read),
                destructive_hint: Some(risk == ToolRisk::Destructive),
                ..Default::default()
            }),
            meta: if host_only {
                Some(json!({ "hostOnly": true, "botseat/hostOnly": true }))
            } else {
                None
            },
        }
    };

    let mut tools = vec![
        make(
            "connection_status",
            "Inspect this WhatsApp account's pairing, background sync, storage, and local history health. Connector availability does not prove WhatsApp is linked or current.",
            ToolRisk::Read,
            false,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        make(
            "whatsapp_start_link",
            "Start QR approval in account settings.",
            ToolRisk::Write,
            true,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        make(
            "whatsapp_finish_link",
            "Continue the background device approval.",
            ToolRisk::Write,
            true,
            json!({
                "type": "object",
                "properties": {
                    "sessionId": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["sessionId"],
                "additionalProperties": false
            }),
        ),
        make(
            "whatsapp_link_status",
            "Inspect device approval and collector readiness.",
            ToolRisk::Read,
            true,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        make(
            "whatsapp_cancel_link",
            "Stop the matching device approval.",
            ToolRisk::Write,
            true,
            json!({
                "type": "object",
                "properties": {
                    "sessionId": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["sessionId"],
                "additionalProperties": false
            }),
        ),
        make(
            "whatsapp_remove_account",
            "Stop account use before private state removal.",
            ToolRisk::Destructive,
            true,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        make(
            "restart_sync",
            "Restart this account's background sync after troubleshooting. Does not pair or send messages.",
            ToolRisk::Write,
            false,
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        make(
            "list_chats",
            "Find retained WhatsApp chats by name or number, and inspect unread, archive, pin, and mute state. Reads local data without marking messages read.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "maxLength": 2000, "description": "Partial chat name or number" },
                    "limit": limit_schema,
                    "unread": { "type": "boolean", "description": "Only unread chats" },
                    "archived": { "type": "boolean", "description": "Only archived chats" }
                },
                "additionalProperties": false
            }),
        ),
        make(
            "get_chat",
            "Inspect a single retained chat by its exact JID.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": { "chat": chat_schema },
                "required": ["chat"],
                "additionalProperties": false
            }),
        ),
        make(
            "search_contacts",
            "Search synced contacts and aliases before choosing a message recipient. Returns exact JIDs; multiple matches require disambiguation.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "maxLength": 2000, "description": "Contact name, alias, or phone number" },
                    "limit": limit_schema
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        make(
            "get_contact",
            "Inspect one synced contact by JID.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": { "contact": chat_schema },
                "required": ["contact"],
                "additionalProperties": false
            }),
        ),
        make(
            "list_messages",
            "Read retained WhatsApp messages with date filters and cursor paging. Does not send read receipts. Results include available local-history freshness and pagination metadata.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "after": date_schema,
                    "before": date_schema,
                    "limit": limit_schema,
                    "cursor": cursor_schema,
                    "sender": chat_schema,
                    "ascending": { "type": "boolean", "description": "Oldest first; defaults to newest first" },
                    "from_me": { "type": "boolean", "description": "Only messages sent by this account" }
                },
                "additionalProperties": false
            }),
        ),
        make(
            "search_messages",
            "Search retained message text and captions. Context may fall outside the query's date filters. Empty results do not prove WhatsApp has no older messages.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "after": date_schema,
                    "before": date_schema,
                    "limit": limit_schema,
                    "cursor": cursor_schema,
                    "query": { "type": "string", "minLength": 1, "maxLength": 2000, "description": "Text search query" },
                    "sender": chat_schema,
                    "has_media": { "type": "boolean", "description": "Only messages with media" },
                    "media_type": { "type": "string", "enum": ["text", "image", "video", "audio", "document"], "description": "Filter media type" },
                    "context_before": { "type": "integer", "minimum": 0, "maximum": 10, "description": "Messages before each match" },
                    "context_after": { "type": "integer", "minimum": 0, "maximum": 10, "description": "Messages after each match" }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        make(
            "get_message",
            "Read or verify one message using both chat JID and message ID. A stored outgoing message or send acknowledgement does not prove delivery.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "message_id": id_schema
                },
                "required": ["chat", "message_id"],
                "additionalProperties": false
            }),
        ),
        make(
            "message_context",
            "Read neighboring retained messages around one exact message.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "message_id": id_schema,
                    "before": { "type": "integer", "minimum": 0, "maximum": 20, "description": "Earlier messages" },
                    "after": { "type": "integer", "minimum": 0, "maximum": 20, "description": "Later messages" }
                },
                "required": ["chat", "message_id"],
                "additionalProperties": false
            }),
        ),
        make(
            "history_coverage",
            "Inspect how much history is retained per chat before claiming completeness or requesting backfill.",
            ToolRisk::Read,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "query": { "type": "string", "minLength": 1, "maxLength": 2000, "description": "Filter chat names or JIDs" },
                    "limit": limit_schema
                },
                "additionalProperties": false
            }),
        ),
        make(
            "download_media",
            "Download an attachment from one synced message into the account's attachment folder on the BotSeat worker. Returns its local path; does not send read receipts. This writes a local file, including in read-only account mode.",
            ToolRisk::Write,
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat": chat_schema,
                    "message_id": id_schema
                },
                "required": ["chat", "message_id"],
                "additionalProperties": false
            }),
        ),
    ];

    if !read_only {
        tools.extend([
            make(
                "send_text",
                "Send text as this WhatsApp account to the user's intended recipient. Supports quoted replies. Preserve literal newlines. WhatsApp acceptance returns a message ID, not proof of delivery; never automatically retry an uncertain send.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "to": recipient_schema,
                        "message": { "type": "string", "minLength": 1, "maxLength": 65536, "description": "Exact message text, preserving actual newlines" },
                        "reply_to": id_schema,
                        "allow_self": { "type": "boolean", "description": "Explicitly attempt a message to this account itself; delivery is not guaranteed" }
                    },
                    "required": ["to", "message"],
                    "additionalProperties": false
                }),
            ),
            make(
                "send_file",
                "Send an existing file from the configured attachment folder on the BotSeat worker. Supports captions and quoted replies. Maximum 100 MiB. Never automatically retry uncertain sends.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "to": recipient_schema,
                        "path": { "type": "string", "minLength": 1, "maxLength": 2048, "description": "Absolute path inside the account's configured attachment folder" },
                        "caption": { "type": "string", "maxLength": 65536, "description": "Optional caption" },
                        "filename": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Recipient-visible filename" },
                        "reply_to": id_schema,
                        "as": { "type": "string", "enum": ["auto", "document", "audio", "image", "video"], "description": "How WhatsApp should present the file" }
                    },
                    "required": ["to", "path"],
                    "additionalProperties": false
                }),
            ),
            make(
                "react_to_message",
                "Add, replace, or remove this account's reaction to a message. Use an empty reaction to remove it; group reactions may need the original sender JID.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "to": recipient_schema,
                        "message_id": id_schema,
                        "reaction": { "type": "string", "maxLength": 32, "description": "Emoji, or empty string to remove the reaction" },
                        "sender": chat_schema
                    },
                    "required": ["to", "message_id", "reaction"],
                    "additionalProperties": false
                }),
            ),
            make(
                "edit_message",
                "Edit this account's own recent sent text message within WhatsApp's edit window. Use only when the user intends to change that message.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "chat": chat_schema,
                        "message_id": id_schema,
                        "message": { "type": "string", "minLength": 1, "maxLength": 65536, "description": "Replacement text" }
                    },
                    "required": ["chat", "message_id", "message"],
                    "additionalProperties": false
                }),
            ),
            make(
                "update_chat",
                "Change archive, pin, mute, or read state on WhatsApp. Reading messages alone never calls this. Receipts can notify senders when explicitly requested.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "chat": chat_schema,
                        "action": { "type": "string", "enum": ["archive", "unarchive", "pin", "unpin", "mute", "unmute", "mark-read", "mark-unread"], "description": "Requested change" },
                        "duration": { "type": "string", "maxLength": 20, "pattern": "^[0-9]+(ms|s|m|h)?$", "description": "Mute duration such as 8h or 168h; omitted means forever" },
                        "through_message_id": id_schema,
                        "receipts": { "type": "boolean", "description": "For mark-read only: send read receipts, subject to WhatsApp privacy settings" }
                    },
                    "required": ["chat", "action"],
                    "additionalProperties": false
                }),
            ),
            make(
                "backfill_history",
                "Request older history for one chat from the primary phone. Briefly pauses this account's sync and resumes it afterwards. Best-effort, bounded, and requires an online phone with the history still available.",
                ToolRisk::Write,
                false,
                json!({
                    "type": "object",
                    "properties": {
                        "chat": chat_schema,
                        "requests": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Maximum backfill requests; defaults to 1" },
                        "count": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Messages requested per batch; defaults to 50" }
                    },
                    "required": ["chat"],
                    "additionalProperties": false
                }),
            ),
        ]);
    }

    tools.push(make(
        "read_result",
        "Read subsequent chunks of a truncated WhatsApp tool result using its result_handle.",
        ToolRisk::Read,
        false,
        json!({
            "type": "object",
            "properties": {
                "result_handle": { "type": "string", "minLength": 1, "maxLength": 128 },
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 256, "maximum": 60000 }
            },
            "required": ["result_handle"],
            "additionalProperties": false
        }),
    ));

    if include_events {
        tools.push(make(
            "whatsapp_poll_events",
            "Read the account's incoming message events for the host.",
            ToolRisk::Read,
            true,
            json!({
                "type": "object",
                "properties": {
                    "cursor": { "type": ["integer", "null"], "minimum": 0 },
                    "waitSeconds": { "type": "integer", "minimum": 0, "maximum": 20 }
                },
                "additionalProperties": false
            }),
        ));
    }

    tools
}

/// Dispatch one WhatsApp MCP tool call, returning `(mcp_result_payload, is_transient_host_result)`.
pub async fn dispatch_whatsapp_tool(
    account: &Arc<WhatsAppAccount>,
    results: &PagedResultStore,
    tool_name: &str,
    args: &Value,
) -> Result<Value, CoreError> {
    let obj = args.as_object().ok_or_else(|| {
        CoreError::validation("invalid_tool_args", "Tool arguments must be a JSON object")
    })?;

    // Host-only event long-poll returns structuredContent directly (matching OutcomeGo server.ts)
    if tool_name == "whatsapp_poll_events" {
        let Some(ref inbound) = account.inbound_events else {
            return Err(CoreError::not_found(
                "plugin_tool_not_found",
                "WhatsApp inbound events are not enabled",
            ));
        };
        let cursor = match obj.get("cursor") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => Some(n.as_u64().ok_or_else(|| {
                CoreError::validation("invalid_cursor", "Invalid WhatsApp event cursor")
            })?),
            Some(Value::String(s)) if !s.trim().is_empty() => {
                Some(s.trim().parse::<u64>().map_err(|_| {
                    CoreError::validation("invalid_cursor", "Invalid WhatsApp event cursor")
                })?)
            }
            _ => {
                return Err(CoreError::validation(
                    "invalid_cursor",
                    "Invalid WhatsApp event cursor",
                ));
            }
        };
        let wait_secs = obj
            .get("waitSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(20);
        let batch = inbound.poll(cursor, wait_secs * 1000).await?;
        return Ok(json!({
            "content": [],
            "structuredContent": batch,
            "isError": false,
        }));
    }

    // Host-only device link tools (never enter ResultStore)
    match tool_name {
        "whatsapp_start_link" => {
            let val = account.start_link().await?;
            return Ok(text_content_result(val));
        }
        "whatsapp_finish_link" => {
            let sid = req_text(obj, "sessionId", 128)?;
            let val = account.finish_link(&sid).await?;
            return Ok(text_content_result(val));
        }
        "whatsapp_link_status" => {
            let val = account.link_status().await?;
            return Ok(text_content_result(val));
        }
        "whatsapp_cancel_link" => {
            let sid = req_text(obj, "sessionId", 128)?;
            let val = account.cancel_link(&sid).await?;
            return Ok(text_content_result(val));
        }
        "whatsapp_remove_account" => {
            let val = account.remove_account().await?;
            return Ok(text_content_result(val));
        }
        _ => {}
    }

    // Normal & paging tools
    if tool_name == "read_result" {
        let handle = req_text(obj, "result_handle", 128)?;
        let offset = obj.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = obj
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(RESULT_DEFAULT_CHUNK_CHARS as u64) as usize;
        let val = results.read_chunk(&handle, offset, limit).await?;
        return Ok(text_content_result(val));
    }

    let raw_val = match tool_name {
        "connection_status" => account.status().await?,
        "restart_sync" => account.restart().await?,
        "list_chats" => {
            let mut cli = vec![
                "chats".to_owned(),
                "list".to_owned(),
                "--limit".to_owned(),
                opt_limit(obj, 20, 100)?.to_string(),
            ];
            if let Some(q) = opt_text(obj, "query", 2000)? {
                cli.extend(["--query".to_owned(), q]);
            }
            if opt_bool(obj, "unread")? {
                cli.push("--unread".to_owned());
            }
            if opt_bool(obj, "archived")? {
                cli.push("--archived".to_owned());
            }
            account.read(&cli).await?
        }
        "get_chat" => {
            let chat = req_chat(obj, "chat")?;
            account
                .read(&[
                    "chats".to_owned(),
                    "show".to_owned(),
                    "--jid".to_owned(),
                    chat,
                ])
                .await?
        }
        "search_contacts" => {
            let q = req_text(obj, "query", 2000)?;
            let cli = vec![
                "contacts".to_owned(),
                "search".to_owned(),
                "--limit".to_owned(),
                opt_limit(obj, 20, 100)?.to_string(),
                "--".to_owned(),
                q,
            ];
            account.read(&cli).await?
        }
        "get_contact" => {
            let contact = req_chat(obj, "contact")?;
            account
                .read(&[
                    "contacts".to_owned(),
                    "show".to_owned(),
                    "--jid".to_owned(),
                    contact,
                ])
                .await?
        }
        "list_messages" => {
            let mut cli = vec!["messages".to_owned(), "list".to_owned()];
            append_common_message_flags(&mut cli, obj)?;
            if let Some(sender) = opt_chat(obj, "sender")? {
                cli.extend(["--sender".to_owned(), sender]);
            }
            if opt_bool(obj, "ascending")? {
                cli.push("--asc".to_owned());
            }
            if opt_bool(obj, "from_me")? {
                cli.push("--from-me".to_owned());
            }
            account.read(&cli).await?
        }
        "search_messages" => {
            let query = req_text(obj, "query", 2000)?;
            let mut cli = vec!["messages".to_owned(), "search".to_owned()];
            append_common_message_flags(&mut cli, obj)?;
            if let Some(sender) = opt_chat(obj, "sender")? {
                cli.extend(["--from".to_owned(), sender]);
            }
            if opt_bool(obj, "has_media")? {
                cli.push("--has-media".to_owned());
            }
            if let Some(mt) = obj.get("media_type").and_then(Value::as_str) {
                if !matches!(mt, "text" | "image" | "video" | "audio" | "document") {
                    return Err(CoreError::validation("invalid_args", "Invalid media_type"));
                }
                cli.extend(["--type".to_owned(), mt.to_owned()]);
            }
            if let Some(cb) = opt_int(obj, "context_before", 0, 10)? {
                cli.extend(["--context-before".to_owned(), cb.to_string()]);
            }
            if let Some(ca) = opt_int(obj, "context_after", 0, 10)? {
                cli.extend(["--context-after".to_owned(), ca.to_string()]);
            }
            cli.extend(["--".to_owned(), query]);
            account.read(&cli).await?
        }
        "get_message" => {
            let chat = req_chat(obj, "chat")?;
            let id = req_msg_id(obj, "message_id")?;
            account
                .read(&[
                    "messages".to_owned(),
                    "show".to_owned(),
                    "--chat".to_owned(),
                    chat,
                    "--id".to_owned(),
                    id,
                ])
                .await?
        }
        "message_context" => {
            let chat = req_chat(obj, "chat")?;
            let id = req_msg_id(obj, "message_id")?;
            let before = opt_int(obj, "before", 0, 20)?.unwrap_or(5);
            let after = opt_int(obj, "after", 0, 20)?.unwrap_or(5);
            account
                .read(&[
                    "messages".to_owned(),
                    "context".to_owned(),
                    "--chat".to_owned(),
                    chat,
                    "--id".to_owned(),
                    id,
                    "--before".to_owned(),
                    before.to_string(),
                    "--after".to_owned(),
                    after.to_string(),
                ])
                .await?
        }
        "history_coverage" => {
            let mut cli = vec![
                "history".to_owned(),
                "coverage".to_owned(),
                "--limit".to_owned(),
                opt_limit(obj, 20, 100)?.to_string(),
            ];
            if let Some(chat) = opt_chat(obj, "chat")? {
                cli.extend(["--chat".to_owned(), chat]);
            }
            if let Some(q) = opt_text(obj, "query", 2000)? {
                cli.extend(["--query".to_owned(), q]);
            }
            account.read(&cli).await?
        }
        "download_media" => {
            let chat = req_chat(obj, "chat")?;
            let id = req_msg_id(obj, "message_id")?;
            let output = allocate_download_path(&account.settings)?;
            let output_str = output.display().to_string();
            let mut res = account
                .read(&[
                    "media".to_owned(),
                    "download".to_owned(),
                    "--chat".to_owned(),
                    chat,
                    "--id".to_owned(),
                    id,
                    "--output".to_owned(),
                    output_str.clone(),
                ])
                .await?;
            if let Some(map) = res.as_object_mut() {
                map.insert("output_path".to_owned(), json!(output_str));
            }
            res
        }
        "send_text" => {
            ensure_writable(account)?;
            let to = req_recipient(obj, "to")?;
            let message = req_text(obj, "message", 65_536)?;
            let mut cli = vec![
                "send".to_owned(),
                "text".to_owned(),
                "--to".to_owned(),
                to,
                "--message".to_owned(),
                message,
                "--no-preview".to_owned(),
            ];
            if let Some(reply_to) = opt_msg_id(obj, "reply_to")? {
                cli.extend(["--reply-to".to_owned(), reply_to]);
            }
            if opt_bool(obj, "allow_self")? {
                cli.push("--allow-self".to_owned());
            }
            account.write(&cli, Duration::from_secs(45)).await?
        }
        "send_file" => {
            ensure_writable(account)?;
            let to = req_recipient(obj, "to")?;
            let raw_path = req_text(obj, "path", 2048)?;
            let (file_path, _) = validate_attachment_path(&account.settings, &raw_path)?;
            let mut cli = vec![
                "send".to_owned(),
                "file".to_owned(),
                "--to".to_owned(),
                to,
                "--file".to_owned(),
                file_path.display().to_string(),
            ];
            if let Some(caption) = obj.get("caption").and_then(Value::as_str) {
                if caption.chars().count() > 65_536 {
                    return Err(CoreError::validation("invalid_args", "Caption too long"));
                }
                cli.extend(["--caption".to_owned(), caption.to_owned()]);
            }
            if let Some(filename) = opt_text(obj, "filename", 200)? {
                cli.extend(["--filename".to_owned(), filename]);
            }
            if let Some(as_kind) = obj.get("as").and_then(Value::as_str) {
                if !matches!(as_kind, "auto" | "document" | "audio" | "image" | "video") {
                    return Err(CoreError::validation(
                        "invalid_args",
                        "Invalid 'as' media presentation",
                    ));
                }
                cli.extend(["--as".to_owned(), as_kind.to_owned()]);
            }
            if let Some(reply_to) = opt_msg_id(obj, "reply_to")? {
                cli.extend(["--reply-to".to_owned(), reply_to]);
            }
            account.write(&cli, Duration::from_secs(120)).await?
        }
        "react_to_message" => {
            ensure_writable(account)?;
            let to = req_recipient(obj, "to")?;
            let id = req_msg_id(obj, "message_id")?;
            let reaction = obj.get("reaction").and_then(Value::as_str).ok_or_else(|| {
                CoreError::validation("invalid_args", "reaction must be a string")
            })?;
            if reaction.chars().count() > 32 {
                return Err(CoreError::validation(
                    "invalid_args",
                    "reaction is too long",
                ));
            }
            let mut cli = vec![
                "send".to_owned(),
                "react".to_owned(),
                "--to".to_owned(),
                to,
                "--id".to_owned(),
                id,
                "--reaction".to_owned(),
                reaction.to_owned(),
            ];
            if let Some(sender) = opt_chat(obj, "sender")? {
                cli.extend(["--sender".to_owned(), sender]);
            }
            account.write(&cli, Duration::from_secs(45)).await?
        }
        "edit_message" => {
            ensure_writable(account)?;
            let chat = req_chat(obj, "chat")?;
            let id = req_msg_id(obj, "message_id")?;
            let message = req_text(obj, "message", 65_536)?;
            account
                .write(
                    &[
                        "messages".to_owned(),
                        "edit".to_owned(),
                        "--chat".to_owned(),
                        chat,
                        "--id".to_owned(),
                        id,
                        "--message".to_owned(),
                        message,
                    ],
                    Duration::from_secs(45),
                )
                .await?
        }
        "update_chat" => {
            ensure_writable(account)?;
            let chat = req_chat(obj, "chat")?;
            let action = obj
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(|| CoreError::validation("invalid_args", "action is required"))?;
            if !matches!(
                action,
                "archive"
                    | "unarchive"
                    | "pin"
                    | "unpin"
                    | "mute"
                    | "unmute"
                    | "mark-read"
                    | "mark-unread"
            ) {
                return Err(CoreError::validation(
                    "invalid_args",
                    "Unsupported chat action",
                ));
            }
            let duration = obj.get("duration").and_then(Value::as_str);
            if duration.is_some() && action != "mute" {
                return Err(CoreError::validation(
                    "invalid_args",
                    "duration applies only to mute.",
                ));
            }
            if let Some(d) = duration
                && !DURATION_RE.is_match(d)
            {
                return Err(CoreError::validation(
                    "invalid_args",
                    "Invalid mute duration",
                ));
            }
            let has_through = obj.get("through_message_id").is_some_and(|v| !v.is_null());
            let has_receipts = obj.get("receipts").is_some_and(|v| !v.is_null());
            if (has_through || has_receipts) && action != "mark-read" {
                return Err(CoreError::validation(
                    "invalid_args",
                    "Receipt and message-boundary options apply only to mark-read.",
                ));
            }
            let mut cli = vec![
                "chats".to_owned(),
                action.to_owned(),
                "--chat".to_owned(),
                chat,
            ];
            if let Some(d) = duration {
                cli.extend(["--duration".to_owned(), d.to_owned()]);
            }
            if let Some(mid) = opt_msg_id(obj, "through_message_id")? {
                cli.extend(["--through-message-id".to_owned(), mid]);
            }
            if opt_bool(obj, "receipts")? {
                cli.push("--receipts".to_owned());
            }
            account.write(&cli, Duration::from_secs(45)).await?
        }
        "backfill_history" => {
            ensure_writable(account)?;
            let chat = req_chat(obj, "chat")?;
            let requests = opt_int(obj, "requests", 1, 3)?.unwrap_or(1);
            let count = opt_int(obj, "count", 1, 100)?.unwrap_or(50);
            account
                .backfill(&[
                    "history".to_owned(),
                    "backfill".to_owned(),
                    "--chat".to_owned(),
                    chat,
                    "--requests".to_owned(),
                    requests.to_string(),
                    "--count".to_owned(),
                    count.to_string(),
                ])
                .await?
        }
        _ => {
            return Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Unknown WhatsApp tool '{tool_name}'"),
            ));
        }
    };

    let captured = results.capture(raw_val).await;
    Ok(text_content_result(captured))
}

fn text_content_result(val: Value) -> Value {
    let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    })
}

fn ensure_writable(account: &WhatsAppAccount) -> Result<(), CoreError> {
    if account.settings.read_only {
        return Err(CoreError::forbidden(
            "whatsapp_read_only",
            "This WhatsApp account is configured for read-only access.",
        ));
    }
    Ok(())
}

fn append_common_message_flags(
    cli: &mut Vec<String>,
    obj: &serde_json::Map<String, Value>,
) -> Result<(), CoreError> {
    cli.extend(["--limit".to_owned(), opt_limit(obj, 20, 100)?.to_string()]);
    if let Some(chat) = opt_chat(obj, "chat")? {
        cli.extend(["--chat".to_owned(), chat]);
    }
    if let Some(after) = opt_date(obj, "after")? {
        cli.extend(["--after".to_owned(), after]);
    }
    if let Some(before) = opt_date(obj, "before")? {
        cli.extend(["--before".to_owned(), before]);
    }
    if let Some(cursor) = opt_text(obj, "cursor", 16_384)? {
        cli.extend(["--cursor".to_owned(), cursor]);
    }
    Ok(())
}

fn req_text(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    max_len: usize,
) -> Result<String, CoreError> {
    let s = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::validation("invalid_args", format!("'{key}' is required")))?;
    if s.is_empty() || s.chars().count() > max_len {
        return Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be 1..={max_len} characters"),
        ));
    }
    Ok(s.to_owned())
}

fn opt_text(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    max_len: usize,
) -> Result<Option<String>, CoreError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && s.chars().count() <= max_len => {
            Ok(Some(s.clone()))
        }
        _ => Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be a string of 1..={max_len} characters"),
        )),
    }
}

fn req_chat(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, CoreError> {
    let val = req_text(obj, key, 200)?;
    if !is_valid_whatsapp_chat_jid(&val) {
        return Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be a valid WhatsApp chat JID"),
        ));
    }
    Ok(val)
}

fn opt_chat(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, CoreError> {
    match opt_text(obj, key, 200)? {
        None => Ok(None),
        Some(v) => {
            if !is_valid_whatsapp_chat_jid(&v) {
                return Err(CoreError::validation(
                    "invalid_args",
                    format!("'{key}' must be a valid WhatsApp chat JID"),
                ));
            }
            Ok(Some(v))
        }
    }
}

fn req_msg_id(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, CoreError> {
    let val = req_text(obj, key, 200)?;
    if !MSG_ID_RE.is_match(&val) {
        return Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be a valid WhatsApp message ID"),
        ));
    }
    Ok(val)
}

fn opt_msg_id(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, CoreError> {
    match opt_text(obj, key, 200)? {
        None => Ok(None),
        Some(v) => {
            if !MSG_ID_RE.is_match(&v) {
                return Err(CoreError::validation(
                    "invalid_args",
                    format!("'{key}' must be a valid WhatsApp message ID"),
                ));
            }
            Ok(Some(v))
        }
    }
}

fn req_recipient(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, CoreError> {
    let val = req_text(obj, key, 200)?;
    if !RECIPIENT_RE.is_match(&val) {
        return Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be an international phone number or exact chat JID"),
        ));
    }
    Ok(val)
}

fn opt_date(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, CoreError> {
    match opt_text(obj, key, 40)? {
        None => Ok(None),
        Some(v) => {
            if !DATE_RE.is_match(&v) {
                return Err(CoreError::validation(
                    "invalid_args",
                    format!("'{key}' must be YYYY-MM-DD or RFC3339 timestamp with timezone"),
                ));
            }
            Ok(Some(v))
        }
    }
}

fn opt_limit(
    obj: &serde_json::Map<String, Value>,
    default: u64,
    max: u64,
) -> Result<u64, CoreError> {
    Ok(opt_int(obj, "limit", 1, max)?.unwrap_or(default))
}

fn opt_int(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, CoreError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let v = n.as_u64().ok_or_else(|| {
                CoreError::validation("invalid_args", format!("'{key}' must be an integer"))
            })?;
            if v < min || v > max {
                return Err(CoreError::validation(
                    "invalid_args",
                    format!("'{key}' must be between {min} and {max}"),
                ));
            }
            Ok(Some(v))
        }
        _ => Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be an integer"),
        )),
    }
}

fn opt_bool(obj: &serde_json::Map<String, Value>, key: &str) -> Result<bool, CoreError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(CoreError::validation(
            "invalid_args",
            format!("'{key}' must be a boolean"),
        )),
    }
}
