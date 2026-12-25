//! Bot-visible (10) and host-only (1) MCP tool descriptors & dispatchers for `slack-stealth`
//! (`Spec 010.8`).
//!
//! Strictly aligns with:
//! - Original Slack personal tools (`channels_list`, `channels_me`, `users_search`,
//!   `conversations_history`, `conversations_replies`, `conversations_search_messages`,
//!   `conversations_add_message`, `reactions_add`, `reactions_remove`)
//! - Diagnostic & routine account-key discovery tool (`connection_status`)
//! - Host-only long-poll tool (`slack_poll_events`, marked `_meta.botseat/hostOnly = true`
//!   and `_meta.hostOnly = true` so Bot NEVER discovers or calls it).

use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::plugin_triggers::plugin_account_key;
use serde_json::{Value, json};

use crate::connectors::slack::client::{SlackApiClient, SlackApiError};
use crate::connectors::slack::inbound_events::SlackInboundEvents;
use crate::connectors::slack::watcher::SlackWatcherHandle;
use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::manifest::ToolRisk;

pub const SLACK_WRITE_TOOLS: &[&str] = &[
    "conversations_add_message",
    "reactions_add",
    "reactions_remove",
];

pub const SLACK_POLL_EVENTS_TOOL: &str = "slack_poll_events";

pub struct SlackAccount {
    pub connection_id: String,
    pub account_key: String,
    pub read_only: bool,
    pub client: SlackApiClient,
    pub inbound: Arc<SlackInboundEvents>,
    pub watcher: SlackWatcherHandle,
}

impl SlackAccount {
    pub fn new(
        connection_id: String,
        read_only: bool,
        client: SlackApiClient,
        inbound: Arc<SlackInboundEvents>,
        watcher: SlackWatcherHandle,
    ) -> Arc<Self> {
        let account_key = plugin_account_key(&connection_id);
        Arc::new(Self {
            connection_id,
            account_key,
            read_only,
            client,
            inbound,
            watcher,
        })
    }

    pub fn close(&self) {
        self.watcher.stop();
    }
}

/// Build the full `DiscoveredMcpTool` list for `slack-stealth` (10 Bot tools + 1 host-only poll tool).
pub fn slack_tool_descriptors(read_only: bool) -> Vec<DiscoveredMcpTool> {
    let ro = Some(McpToolAnnotations {
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(true),
    });
    let rw = Some(McpToolAnnotations {
        read_only_hint: Some(false),
        destructive_hint: Some(false),
        idempotent_hint: Some(false),
        open_world_hint: Some(true),
    });

    let mut tools = vec![
        DiscoveredMcpTool {
            name: "connection_status".to_owned(),
            description: Some(
                "Return the connected Slack workspace metadata, session health, real-time watcher mode, and subscription_account_key required for creating new-message wake routines.".to_owned(),
            ),
            input_schema: json!({"type": "object", "properties": {}}),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "channels_list".to_owned(),
            description: Some(
                "List Slack public channels, private channels, group DMs (mpim), and direct messages (im).".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "channel_types": {
                        "type": "string",
                        "description": "Comma-separated Slack channel types: public_channel,private_channel,mpim,im (default: public_channel,private_channel,im,mpim)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum channels to return per page (default 100)."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Pagination cursor from previous response."
                    },
                    "exclude_archived": {
                        "type": "boolean",
                        "description": "Exclude archived channels (default true)."
                    }
                }
            }),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "channels_me".to_owned(),
            description: Some(
                "Identify the signed-in personal Slack user and workspace via auth.test.".to_owned(),
            ),
            input_schema: json!({"type": "object", "properties": {}}),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "users_search".to_owned(),
            description: Some(
                "Search Slack workspace users by username, display name, real name, or email.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive substring matched against user name, display_name, real_name, or email."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum matching users to return (default 25)."
                    }
                }
            }),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "conversations_history".to_owned(),
            description: Some(
                "Read recent messages from a Slack channel or direct message (DM) by channel_id (C..., G..., D...).".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Slack channel or DM ID (e.g. C0123456789, G0123456789, D0123456789)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum messages to fetch (default 30)."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Pagination cursor."
                    },
                    "oldest": {
                        "type": "string",
                        "description": "Start of time range (Slack timestamp)."
                    },
                    "latest": {
                        "type": "string",
                        "description": "End of time range (Slack timestamp)."
                    }
                }
            }),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "conversations_replies".to_owned(),
            description: Some(
                "Read all replies in a Slack message thread by channel_id and thread_ts.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "thread_ts"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Slack channel or DM ID."
                    },
                    "thread_ts": {
                        "type": "string",
                        "description": "Parent message timestamp (e.g. 1700000001.000100)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200
                    },
                    "cursor": {
                        "type": "string"
                    }
                }
            }),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "conversations_search_messages".to_owned(),
            description: Some(
                "Search messages across the connected Slack workspace with optional channel, sender, and date filters.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "search_query": {
                        "type": "string",
                        "description": "Slack search query text (supports Slack search modifiers)."
                    },
                    "filter_in_channel": {
                        "type": "string",
                        "description": "Optional channel name or ID to scope search (adds in:<channel>)."
                    },
                    "filter_users_from": {
                        "type": "string",
                        "description": "Optional username or user ID to scope search (adds from:<user>)."
                    },
                    "filter_date_after": {
                        "type": "string",
                        "description": "Optional YYYY-MM-DD lower date bound (adds after:<date>)."
                    },
                    "filter_date_before": {
                        "type": "string",
                        "description": "Optional YYYY-MM-DD upper date bound (adds before:<date>)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100
                    },
                    "page": {
                        "type": "integer",
                        "minimum": 1
                    }
                }
            }),
            risk: Some(ToolRisk::Read),
            annotations: ro,
            meta: None,
        },
    ];

    if !read_only {
        tools.push(DiscoveredMcpTool {
            name: "conversations_add_message".to_owned(),
            description: Some(
                "Send a message to a Slack channel or DM, or reply to a thread using your personal Slack account.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "payload"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Target Slack channel or DM ID (C..., G..., D...)."
                    },
                    "payload": {
                        "type": "string",
                        "description": "Message text to post (alias: text)."
                    },
                    "text": {
                        "type": "string",
                        "description": "Alternative alias for payload."
                    },
                    "thread_ts": {
                        "type": "string",
                        "description": "Optional parent message timestamp to reply inside a thread."
                    }
                }
            }),
            risk: Some(ToolRisk::Write),
            annotations: rw.clone(),
            meta: None,
        });
        tools.push(DiscoveredMcpTool {
            name: "reactions_add".to_owned(),
            description: Some("Add an emoji reaction to a Slack message.".to_owned()),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "timestamp", "emoji"],
                "properties": {
                    "channel_id": { "type": "string" },
                    "timestamp": { "type": "string", "description": "Target message ts." },
                    "emoji": { "type": "string", "description": "Emoji shortcode without colons, e.g. thumbsup." }
                }
            }),
            risk: Some(ToolRisk::Write),
            annotations: rw.clone(),
            meta: None,
        });
        tools.push(DiscoveredMcpTool {
            name: "reactions_remove".to_owned(),
            description: Some("Remove an emoji reaction from a Slack message.".to_owned()),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "timestamp", "emoji"],
                "properties": {
                    "channel_id": { "type": "string" },
                    "timestamp": { "type": "string", "description": "Target message ts." },
                    "emoji": { "type": "string", "description": "Emoji shortcode without colons." }
                }
            }),
            risk: Some(ToolRisk::Write),
            annotations: rw,
            meta: None,
        });
    }

    // Host-only long-poll tool (strictly filtered out by `HostOnlyToolSet`)
    tools.push(DiscoveredMcpTool {
        name: SLACK_POLL_EVENTS_TOOL.to_owned(),
        description: Some("Host-only long-poll endpoint for incoming Slack messages.".to_owned()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "cursor": { "type": ["integer", "string", "null"] },
                "waitSeconds": { "type": "integer", "minimum": 0, "maximum": 20 }
            }
        }),
        risk: Some(ToolRisk::Read),
        annotations: None,
        meta: Some(json!({ "botseat/hostOnly": true, "hostOnly": true })),
    });

    tools
}

fn ok_mcp_result(val: Value) -> Value {
    let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "isError": false,
        "structuredContent": val,
        "content": [{ "type": "text", "text": text }],
    })
}

fn expired_mcp_result(account: &SlackAccount, reason: &str) -> Value {
    account
        .watcher
        .mark_session_expired(reason, &account.inbound);
    let payload = json!({
        "errorCode": "slack_session_expired",
        "sessionExpired": true,
        "reason": reason,
        "message": format!(
            "slack_session_expired ({reason}): Slack browser session has expired. Ask the user to reconnect in Plugin Settings (one-click Chrome reconnect or paste updated xoxc/xoxd tokens)."
        ),
    });
    json!({
        "isError": true,
        "structuredContent": payload,
        "content": [{
            "type": "text",
            "text": payload["message"].as_str().unwrap_or("slack_session_expired"),
        }],
    })
}

fn map_api_result(
    account: &SlackAccount,
    res: Result<Value, SlackApiError>,
) -> Result<Value, CoreError> {
    match res {
        Ok(val) => Ok(ok_mcp_result(val)),
        Err(SlackApiError::SessionExpired { reason }) => Ok(expired_mcp_result(account, &reason)),
        Err(other) => Err(other.to_core_error()),
    }
}

pub async fn dispatch_slack_tool(
    account: &SlackAccount,
    tool_name: &str,
    args: &Value,
) -> Result<Value, CoreError> {
    if account.read_only && SLACK_WRITE_TOOLS.contains(&tool_name) {
        return Err(CoreError::forbidden(
            "slack_read_only",
            format!("Slack connection is in read-only mode; '{tool_name}' is disabled."),
        ));
    }

    match tool_name {
        "connection_status" => {
            let st = account.watcher.snapshot();
            Ok(ok_mcp_result(json!({
                "connected": st.session_health == "valid",
                "sessionHealth": st.session_health,
                "expiredReason": st.expired_reason,
                "watcherMode": st.mode,
                "watchedChannels": st.watched_channels,
                "readOnly": account.read_only,
                "workspace": st.workspace,
                "subscription_account_key": account.account_key,
                "lastEventAt": st.last_event_at,
                "lastError": st.last_error,
            })))
        }

        "channels_me" => match account.client.auth_test().await {
            Ok(ws) => Ok(ok_mcp_result(json!({
                "teamId": ws.team_id,
                "teamName": ws.team_name,
                "userId": ws.user_id,
                "userName": ws.user_name,
                "url": ws.url,
                "subscription_account_key": account.account_key,
            }))),
            Err(SlackApiError::SessionExpired { reason }) => {
                Ok(expired_mcp_result(account, &reason))
            }
            Err(other) => Err(other.to_core_error()),
        },

        "channels_list" => {
            let types = args
                .get("channel_types")
                .or_else(|| args.get("types"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("public_channel,private_channel,im,mpim");
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 200) as u32;
            let cursor = args.get("cursor").and_then(Value::as_str);
            let exclude_archived = args
                .get("exclude_archived")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let raw = account
                .client
                .conversations_list(types, cursor, limit, exclude_archived)
                .await;
            match raw {
                Ok(data) => {
                    let channels: Vec<Value> = data
                        .get("channels")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|ch| {
                                    json!({
                                        "id": ch.get("id").cloned().unwrap_or(Value::Null),
                                        "name": ch.get("name").cloned().unwrap_or(Value::Null),
                                        "user": ch.get("user").cloned().unwrap_or(Value::Null),
                                        "isChannel": ch.get("is_channel").and_then(Value::as_bool).unwrap_or(false),
                                        "isPrivate": ch.get("is_private").and_then(Value::as_bool).unwrap_or(false),
                                        "isIm": ch.get("is_im").and_then(Value::as_bool).unwrap_or(false),
                                        "isMpim": ch.get("is_mpim").and_then(Value::as_bool).unwrap_or(false),
                                        "isMember": ch.get("is_member").and_then(Value::as_bool).unwrap_or(false),
                                        "topic": ch.get("topic").and_then(|t| t.get("value")).cloned().unwrap_or(Value::Null),
                                        "purpose": ch.get("purpose").and_then(|p| p.get("value")).cloned().unwrap_or(Value::Null),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let next_cursor = data
                        .get("response_metadata")
                        .and_then(|m| m.get("next_cursor"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    Ok(ok_mcp_result(json!({
                        "channels": channels,
                        "nextCursor": next_cursor,
                    })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

        "users_search" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(25)
                .clamp(1, 100) as usize;
            match account.client.users_list(None, 200).await {
                Ok(data) => {
                    let users: Vec<Value> = data
                        .get("members")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter(|u| {
                                    if query.is_empty() {
                                        return true;
                                    }
                                    let hay = [
                                        u.get("id").and_then(Value::as_str).unwrap_or(""),
                                        u.get("name").and_then(Value::as_str).unwrap_or(""),
                                        u.get("real_name").and_then(Value::as_str).unwrap_or(""),
                                        u.get("profile")
                                            .and_then(|p| p.get("display_name"))
                                            .and_then(Value::as_str)
                                            .unwrap_or(""),
                                        u.get("profile")
                                            .and_then(|p| p.get("email"))
                                            .and_then(Value::as_str)
                                            .unwrap_or(""),
                                    ]
                                    .join(" ")
                                    .to_ascii_lowercase();
                                    hay.contains(&query)
                                })
                                .take(limit)
                                .map(|u| {
                                    json!({
                                        "id": u.get("id").cloned().unwrap_or(Value::Null),
                                        "name": u.get("name").cloned().unwrap_or(Value::Null),
                                        "realName": u.get("real_name").cloned().unwrap_or(Value::Null),
                                        "displayName": u.get("profile").and_then(|p| p.get("display_name")).cloned().unwrap_or(Value::Null),
                                        "email": u.get("profile").and_then(|p| p.get("email")).cloned().unwrap_or(Value::Null),
                                        "isBot": u.get("is_bot").and_then(Value::as_bool).unwrap_or(false),
                                        "deleted": u.get("deleted").and_then(Value::as_bool).unwrap_or(false),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok(ok_mcp_result(json!({ "users": users })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

        "conversations_history" => {
            let channel_id = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 200) as u32;
            let cursor = args.get("cursor").and_then(Value::as_str);
            let oldest = args.get("oldest").and_then(Value::as_str);
            let latest = args.get("latest").and_then(Value::as_str);
            let res = account
                .client
                .conversations_history(channel_id, limit, cursor, oldest, latest)
                .await;
            map_api_result(account, res)
        }

        "conversations_replies" => {
            let channel_id = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let thread_ts = args
                .get("thread_ts")
                .or_else(|| args.get("ts"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_thread_ts", "thread_ts is required")
                })?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 200) as u32;
            let cursor = args.get("cursor").and_then(Value::as_str);
            let res = account
                .client
                .conversations_replies(channel_id, thread_ts, limit, cursor)
                .await;
            map_api_result(account, res)
        }

        "conversations_search_messages" => {
            let mut parts: Vec<String> = Vec::new();
            if let Some(q) = args
                .get("search_query")
                .or_else(|| args.get("query"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(q.to_owned());
            }
            if let Some(ch) = args
                .get("filter_in_channel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(format!("in:{}", ch.trim_start_matches('#')));
            }
            if let Some(u) = args
                .get("filter_users_from")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(format!("from:{}", u.trim_start_matches('@')));
            }
            if let Some(after) = args
                .get("filter_date_after")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(format!("after:{after}"));
            }
            if let Some(before) = args
                .get("filter_date_before")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(format!("before:{before}"));
            }
            let query = parts.join(" ");
            if query.is_empty() {
                return Err(CoreError::validation(
                    "missing_search_query",
                    "Provide search_query or at least one filter",
                ));
            }
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 100) as u32;
            let page = args.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
            let res = account.client.search_messages(&query, limit, page).await;
            map_api_result(account, res)
        }

        "conversations_add_message" => {
            let channel_id = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let text = args
                .get("payload")
                .or_else(|| args.get("text"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_payload", "payload/text is required")
                })?;
            let thread_ts = args.get("thread_ts").and_then(Value::as_str);
            let res = account
                .client
                .chat_post_message(channel_id, text, thread_ts)
                .await;
            map_api_result(account, res)
        }

        "reactions_add" => {
            let channel_id = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let timestamp = args
                .get("timestamp")
                .or_else(|| args.get("ts"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_timestamp", "timestamp is required")
                })?;
            let emoji = args
                .get("emoji")
                .or_else(|| args.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CoreError::validation("missing_emoji", "emoji is required"))?;
            let res = account
                .client
                .reactions_add(channel_id, timestamp, emoji)
                .await;
            map_api_result(account, res)
        }

        "reactions_remove" => {
            let channel_id = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let timestamp = args
                .get("timestamp")
                .or_else(|| args.get("ts"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_timestamp", "timestamp is required")
                })?;
            let emoji = args
                .get("emoji")
                .or_else(|| args.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CoreError::validation("missing_emoji", "emoji is required"))?;
            let res = account
                .client
                .reactions_remove(channel_id, timestamp, emoji)
                .await;
            map_api_result(account, res)
        }

        SLACK_POLL_EVENTS_TOOL => {
            let cursor = args.get("cursor").and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            });
            let wait_seconds = args
                .get("waitSeconds")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(20);
            let resp = account.inbound.poll(cursor, wait_seconds).await;
            let val = serde_json::to_value(&resp).unwrap_or_else(|_| json!({"events": []}));
            if resp.session_expired == Some(true) {
                let reason = resp.error_code.as_deref().unwrap_or("invalid_auth");
                return Ok(json!({
                    "isError": true,
                    "structuredContent": val,
                    "content": [{
                        "type": "text",
                        "text": format!("slack_session_expired ({reason}): Slack session has expired. Reconnect required."),
                    }],
                }));
            }
            Ok(ok_mcp_result(val))
        }

        other => Err(CoreError::not_found(
            "plugin_tool_not_found",
            format!("Unknown Slack tool '{other}'"),
        )),
    }
}
