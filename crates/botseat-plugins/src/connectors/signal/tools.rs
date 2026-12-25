//! Signal MCP tool descriptors, strict argument validation, 75,000-char response ceiling,
//! and tool dispatch (`Spec 010.7`).
//!
//! Exposes 6 Bot-visible Tier 3 tools and 6 strictly isolated host-only tools:
//! - Bot-visible: `connection_status`, `list_contacts`, `list_groups`, `list_messages`,
//!   `send_message`, `read_attachment`
//! - Host-only (`_meta.hostOnly = true`, `_meta["botseat/hostOnly"] = true`):
//!   `signal_status`, `start_link`, `finish_link`, `cancel_link`, `remove_account`,
//!   `signal_poll_events`

use std::sync::Arc;

use botseat_core::CoreError;
use serde_json::{Value, json};

use crate::connectors::signal::service::{SignalSendDestination, SignalService};
use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::manifest::ToolRisk;

pub const MAX_SIGNAL_TOOL_RESPONSE_CHARS: usize = 75_000;

fn string_schema(description: &str, max_len: usize) -> Value {
    json!({
        "type": "string",
        "description": description,
        "minLength": 1,
        "maxLength": max_len
    })
}

fn tool_desc(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    read_only: bool,
    host_only: bool,
) -> DiscoveredMcpTool {
    DiscoveredMcpTool {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }),
        risk: Some(if read_only {
            ToolRisk::Read
        } else {
            ToolRisk::Write
        }),
        annotations: Some(McpToolAnnotations {
            read_only_hint: Some(read_only),
            destructive_hint: Some(false),
            idempotent_hint: Some(read_only),
            open_world_hint: None,
        }),
        meta: if host_only {
            Some(json!({
                "hostOnly": true,
                "botseat/hostOnly": true,
            }))
        } else {
            None
        },
    }
}

/// Return all Signal MCP tool descriptors (6 Bot-visible + 6 host-only).
pub fn signal_tool_descriptors() -> Vec<DiscoveredMcpTool> {
    vec![
        // Host-only lifecycle & long-poll tools
        tool_desc(
            "signal_status",
            "Inspect linked Signal account status, QR pairing state, and signal-cli runtime version.",
            json!({}),
            &[],
            true,
            true,
        ),
        tool_desc(
            "start_link",
            "Start QR device linking for an existing mobile Signal account and return a local PNG QR code.",
            json!({}),
            &[],
            false,
            true,
        ),
        tool_desc(
            "finish_link",
            "Await mobile approval for an active Signal linking session and begin message collection.",
            json!({
                "sessionId": string_schema("Session ID returned by start_link", 256)
            }),
            &["sessionId"],
            false,
            true,
        ),
        tool_desc(
            "cancel_link",
            "Cancel an active Signal QR device-linking session.",
            json!({
                "sessionId": string_schema("Active session ID", 256)
            }),
            &["sessionId"],
            false,
            true,
        ),
        tool_desc(
            "remove_account",
            "Stop this linked Signal device and attempt remote unregister before deleting local state.",
            json!({}),
            &[],
            false,
            true,
        ),
        tool_desc(
            "signal_poll_events",
            "Long-poll durable newly received incoming Signal message events for routine wakeups.",
            json!({
                "cursor": { "type": ["integer", "null"], "minimum": 0 },
                "waitSeconds": { "type": "integer", "minimum": 0, "maximum": 20 }
            }),
            &[],
            true,
            true,
        ),
        // Bot-visible Tier 3 tools
        tool_desc(
            "connection_status",
            "Check whether this Signal account is linked and connected, and retrieve its subscriptionAccountKey for configuring new-message wake routines.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool_desc(
            "list_contacts",
            "List known contacts for this linked Signal account in bounded pages (follow nextOffset until null) or look up specific recipients.",
            json!({
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                "recipients": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 100,
                    "items": string_schema("Phone number or ACI", 256)
                }
            }),
            &[],
            true,
            false,
        ),
        tool_desc(
            "list_groups",
            "List known groups for this linked Signal account in bounded pages (follow nextOffset until null) or look up specific group IDs.",
            json!({
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                "groupIds": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 100,
                    "items": string_schema("Signal group ID", 256)
                }
            }),
            &[],
            true,
            false,
        ),
        tool_desc(
            "list_messages",
            "Read locally collected ordinary Signal messages newest arrival first. Search is literal and case-sensitive. Disappearing and view-once messages are excluded.",
            json!({
                "chat": string_schema("Exact contact:<aci> or group:<id> chat identifier", 256),
                "query": string_schema("Literal case-sensitive substring to match", 1000),
                "before": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "nextCursor from a previous page"
                },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
            }),
            &[],
            true,
            false,
        ),
        tool_desc(
            "send_message",
            "Send a text message from this Signal account with a unique requestId and exactly one destination (recipient, groupId, or noteToSelf). Reusing an identical requestId inspects the saved outcome without resending; an unknown outcome must be inspected rather than retried.",
            json!({
                "requestId": string_schema("Unique caller-generated ID (8..=128 chars from [A-Za-z0-9_-])", 128),
                "recipient": string_schema("Phone number, ACI, or u:username", 256),
                "groupId": string_schema("Signal group ID", 256),
                "noteToSelf": { "type": "boolean" },
                "message": string_schema("Text message to send (1..=16000 chars)", 16000)
            }),
            &["requestId", "message"],
            false,
            false,
        ),
        tool_desc(
            "read_attachment",
            "Retrieve an already downloaded small attachment from a collected ordinary Signal message within the 75,000-character response cap.",
            json!({
                "messageId": string_schema("Collected message ID", 256),
                "attachmentId": string_schema("Attachment ID from that message", 256)
            }),
            &["messageId", "attachmentId"],
            true,
            false,
        ),
    ]
}

/// Dispatch one Signal MCP `tools/call` invocation and format the bounded MCP result object.
pub async fn dispatch_signal_tool(
    service: &Arc<SignalService>,
    tool_name: &str,
    args: &Value,
) -> Result<Value, CoreError> {
    let empty_obj = serde_json::Map::new();
    let map = match args {
        Value::Null => &empty_obj,
        Value::Object(m) => m,
        _ => {
            return Err(CoreError::validation(
                "signal_invalid_arguments",
                "Tool arguments must be a JSON object.",
            ));
        }
    };

    let result_val = match tool_name {
        "signal_status" => {
            reject_unknown_keys(map, &[])?;
            service.status().await?
        }
        "connection_status" => {
            reject_unknown_keys(map, &[])?;
            service.connection_status().await?
        }
        "start_link" => {
            reject_unknown_keys(map, &[])?;
            service.start_link().await?
        }
        "finish_link" => {
            reject_unknown_keys(map, &["sessionId"])?;
            let sid = req_string(map, "sessionId", 256)?;
            service.begin_finish_link(sid).await?
        }
        "cancel_link" => {
            reject_unknown_keys(map, &["sessionId"])?;
            let sid = req_string(map, "sessionId", 256)?;
            service.cancel_link(sid).await?
        }
        "remove_account" => {
            reject_unknown_keys(map, &[])?;
            service.remove_account().await?
        }
        "signal_poll_events" => {
            reject_unknown_keys(map, &["cursor", "waitSeconds"])?;
            let cursor = match map.get("cursor") {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => Some(n.as_u64().ok_or_else(|| {
                    CoreError::validation("signal_invalid_arguments", "cursor must be >= 0")
                })?),
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    Some(s.trim().parse::<u64>().map_err(|_| {
                        CoreError::validation(
                            "signal_invalid_arguments",
                            "cursor must be an integer",
                        )
                    })?)
                }
                _ => {
                    return Err(CoreError::validation(
                        "signal_invalid_arguments",
                        "cursor must be a non-negative integer or null",
                    ));
                }
            };
            let wait_seconds = match map.get("waitSeconds") {
                None | Some(Value::Null) => 0,
                Some(Value::Number(n)) => n.as_u64().ok_or_else(|| {
                    CoreError::validation(
                        "signal_invalid_arguments",
                        "waitSeconds must be an integer in 0..=20",
                    )
                })?,
                _ => {
                    return Err(CoreError::validation(
                        "signal_invalid_arguments",
                        "waitSeconds must be an integer in 0..=20",
                    ));
                }
            };
            let batch = service.poll_events(cursor, wait_seconds.min(20)).await?;
            return Ok(json!({
                "content": [{ "type": "text", "text": serde_json::to_string(&batch).unwrap_or_else(|_| "{}".to_owned()) }],
                "structuredContent": batch,
                "isError": false,
            }));
        }
        "list_contacts" => {
            reject_unknown_keys(map, &["offset", "limit", "recipients"])?;
            let offset = opt_u64(map, "offset")?;
            let limit = opt_u64(map, "limit")?;
            let recipients = opt_string_vec(map, "recipients", 100, 256)?;
            service.list_contacts(offset, limit, recipients).await?
        }
        "list_groups" => {
            reject_unknown_keys(map, &["offset", "limit", "groupIds"])?;
            let offset = opt_u64(map, "offset")?;
            let limit = opt_u64(map, "limit")?;
            let group_ids = opt_string_vec(map, "groupIds", 100, 256)?;
            service.list_groups(offset, limit, group_ids).await?
        }
        "list_messages" => {
            reject_unknown_keys(map, &["chat", "query", "before", "limit"])?;
            let chat = opt_string(map, "chat", 256)?;
            let query = opt_string(map, "query", 1000)?;
            let before = opt_u64(map, "before")?;
            let limit = opt_u64(map, "limit")?;
            service.list_messages(chat, query, before, limit)?
        }
        "send_message" => {
            reject_unknown_keys(
                map,
                &["requestId", "recipient", "groupId", "noteToSelf", "message"],
            )?;
            let request_id = req_string(map, "requestId", 128)?;
            let message = req_string(map, "message", 16_000)?;
            let recipient = opt_string(map, "recipient", 256)?.map(str::to_owned);
            let group_id = opt_string(map, "groupId", 256)?.map(str::to_owned);
            let note_to_self = match map.get("noteToSelf") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(b)) => Some(*b),
                _ => {
                    return Err(CoreError::validation(
                        "signal_invalid_arguments",
                        "noteToSelf must be a boolean",
                    ));
                }
            };
            let outcome = service
                .send(
                    request_id,
                    SignalSendDestination {
                        recipient,
                        group_id,
                        note_to_self,
                    },
                    message,
                )
                .await?;
            serde_json::to_value(outcome)
                .map_err(|e| CoreError::unavailable("signal_serialize_error", e.to_string()))?
        }
        "read_attachment" => {
            reject_unknown_keys(map, &["messageId", "attachmentId"])?;
            let message_id = req_string(map, "messageId", 256)?;
            let attachment_id = req_string(map, "attachmentId", 256)?;
            service.attachment(message_id, attachment_id).await?
        }
        other => {
            return Err(CoreError::not_found(
                "plugin_tool_not_found",
                format!("Unknown Signal tool '{other}'"),
            ));
        }
    };

    let text = serde_json::to_string(&result_val)
        .map_err(|e| CoreError::unavailable("signal_serialize_error", e.to_string()))?;
    if text.len() > MAX_SIGNAL_TOOL_RESPONSE_CHARS {
        return Err(CoreError::validation(
            "signal_response_too_large",
            "Result exceeds this connector's 75,000-character encoded response limit. Reduce page size or fetch a smaller attachment.",
        ));
    }
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    }))
}

fn reject_unknown_keys(
    map: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), CoreError> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(CoreError::validation(
                "signal_invalid_arguments",
                format!("Unexpected argument '{key}'. Check the tool schema."),
            ));
        }
    }
    Ok(())
}

fn req_string<'a>(
    map: &'a serde_json::Map<String, Value>,
    key: &str,
    max_len: usize,
) -> Result<&'a str, CoreError> {
    let Some(val) = map.get(key).and_then(Value::as_str) else {
        return Err(CoreError::validation(
            "signal_invalid_arguments",
            format!("Missing required string argument '{key}'."),
        ));
    };
    if val.is_empty() || val.chars().count() > max_len {
        return Err(CoreError::validation(
            "signal_invalid_arguments",
            format!("Argument '{key}' must be between 1 and {max_len} characters."),
        ));
    }
    Ok(val)
}

fn opt_string<'a>(
    map: &'a serde_json::Map<String, Value>,
    key: &str,
    max_len: usize,
) -> Result<Option<&'a str>, CoreError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && s.chars().count() <= max_len => Ok(Some(s)),
        _ => Err(CoreError::validation(
            "signal_invalid_arguments",
            format!("Argument '{key}' must be a non-empty string up to {max_len} characters."),
        )),
    }
}

fn opt_u64(map: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>, CoreError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| {
            CoreError::validation(
                "signal_invalid_arguments",
                format!("Argument '{key}' must be a non-negative integer."),
            )
        }),
        _ => Err(CoreError::validation(
            "signal_invalid_arguments",
            format!("Argument '{key}' must be a non-negative integer."),
        )),
    }
}

fn opt_string_vec(
    map: &serde_json::Map<String, Value>,
    key: &str,
    max_items: usize,
    max_item_len: usize,
) -> Result<Option<Vec<String>>, CoreError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            if arr.is_empty() || arr.len() > max_items {
                return Err(CoreError::validation(
                    "signal_invalid_arguments",
                    format!("Argument '{key}' must contain 1..={max_items} strings."),
                ));
            }
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(CoreError::validation(
                        "signal_invalid_arguments",
                        format!("Each entry in '{key}' must be a string."),
                    ));
                };
                if s.is_empty() || s.chars().count() > max_item_len {
                    return Err(CoreError::validation(
                        "signal_invalid_arguments",
                        format!("Each entry in '{key}' must be 1..={max_item_len} characters."),
                    ));
                }
                out.push(s.to_owned());
            }
            Ok(Some(out))
        }
        _ => Err(CoreError::validation(
            "signal_invalid_arguments",
            format!("Argument '{key}' must be an array of strings."),
        )),
    }
}
