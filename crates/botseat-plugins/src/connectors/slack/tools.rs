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
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::plugin_triggers::plugin_account_key;
use serde_json::{Value, json};
use tokio::sync::RwLock;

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

const USERS_CACHE_TTL: Duration = Duration::from_secs(300);
const CHANNELS_CACHE_TTL: Duration = Duration::from_secs(120);
const MAX_CACHE_PAGES: usize = 10;
const MAX_MESSAGE_TEXT_CHARS: usize = 4_000;
const MAX_COMPACT_PAYLOAD_BYTES: usize = 48_000;

struct CachedList {
    fetched_at: Instant,
    items: Vec<Value>,
    truncated: bool,
}

pub struct SlackAccount {
    pub connection_id: String,
    pub account_key: String,
    pub read_only: bool,
    pub client: SlackApiClient,
    pub inbound: Arc<SlackInboundEvents>,
    pub watcher: SlackWatcherHandle,
    cached_team_id: RwLock<Option<String>>,
    users_cache: RwLock<Option<CachedList>>,
    joined_channels_cache: RwLock<Option<CachedList>>,
    public_channels_cache: RwLock<Option<CachedList>>,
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
            cached_team_id: RwLock::new(None),
            users_cache: RwLock::new(None),
            joined_channels_cache: RwLock::new(None),
            public_channels_cache: RwLock::new(None),
        })
    }

    pub fn close(&self) {
        self.watcher.stop();
    }

    /// Resolve the Enterprise Grid / workspace `team_id` (from watcher `auth.test` or lazy probe).
    async fn resolve_team_id(&self) -> Option<String> {
        if let Some(ws) = self.watcher.snapshot().workspace
            && !ws.team_id.trim().is_empty()
        {
            return Some(ws.team_id);
        }
        if let Some(tid) = self.cached_team_id.read().await.clone() {
            return Some(tid);
        }
        if let Ok(ws) = self.client.auth_test().await
            && !ws.team_id.trim().is_empty()
        {
            *self.cached_team_id.write().await = Some(ws.team_id.clone());
            return Some(ws.team_id);
        }
        None
    }

    /// Fetch workspace users via paginated `users.list` with a bounded 5-minute TTL cache.
    async fn get_cached_users(&self) -> Result<(Vec<Value>, bool), SlackApiError> {
        {
            let guard = self.users_cache.read().await;
            if let Some(entry) = guard.as_ref()
                && entry.fetched_at.elapsed() < USERS_CACHE_TTL
            {
                return Ok((entry.items.clone(), entry.truncated));
            }
        }
        let team_id = self.resolve_team_id().await;
        let mut cursor: Option<String> = None;
        let mut all: Vec<Value> = Vec::new();
        let mut truncated = false;

        for page in 0..MAX_CACHE_PAGES {
            let data = self
                .client
                .users_list(cursor.as_deref(), 200, team_id.as_deref())
                .await?;
            if let Some(members) = data.get("members").and_then(Value::as_array) {
                for u in members {
                    all.push(json!({
                        "id": u.get("id").cloned().unwrap_or(Value::Null),
                        "name": u.get("name").cloned().unwrap_or(Value::Null),
                        "realName": u.get("real_name").cloned().unwrap_or(Value::Null),
                        "displayName": u.get("profile").and_then(|p| p.get("display_name")).cloned().unwrap_or(Value::Null),
                        "email": u.get("profile").and_then(|p| p.get("email")).cloned().unwrap_or(Value::Null),
                        "isBot": u.get("is_bot").and_then(Value::as_bool).unwrap_or(false),
                        "deleted": u.get("deleted").and_then(Value::as_bool).unwrap_or(false),
                    }));
                }
            }
            let next = data
                .get("response_metadata")
                .and_then(|m| m.get("next_cursor"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            match next {
                Some(nc) => {
                    if page + 1 == MAX_CACHE_PAGES {
                        truncated = true;
                        break;
                    }
                    cursor = Some(nc);
                }
                None => break,
            }
        }

        *self.users_cache.write().await = Some(CachedList {
            fetched_at: Instant::now(),
            items: all.clone(),
            truncated,
        });
        Ok((all, truncated))
    }

    /// Fetch joined conversations via paginated `users.conversations` with a 2-minute TTL cache
    /// for `#channel-name` and `@username` resolution.
    async fn get_cached_joined_channels(&self) -> Result<Vec<Value>, SlackApiError> {
        {
            let guard = self.joined_channels_cache.read().await;
            if let Some(entry) = guard.as_ref()
                && entry.fetched_at.elapsed() < CHANNELS_CACHE_TTL
            {
                return Ok(entry.items.clone());
            }
        }
        let team_id = self.resolve_team_id().await;
        let mut cursor: Option<String> = None;
        let mut all: Vec<Value> = Vec::new();
        for _ in 0..MAX_CACHE_PAGES {
            let data = self
                .client
                .users_conversations(
                    "public_channel,private_channel,im,mpim",
                    cursor.as_deref(),
                    200,
                    true,
                    team_id.as_deref(),
                )
                .await?;
            if let Some(channels) = data.get("channels").and_then(Value::as_array) {
                all.extend(channels.iter().cloned());
            }
            let next = data
                .get("response_metadata")
                .and_then(|m| m.get("next_cursor"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            match next {
                Some(nc) => cursor = Some(nc),
                None => break,
            }
        }
        *self.joined_channels_cache.write().await = Some(CachedList {
            fetched_at: Instant::now(),
            items: all.clone(),
            truncated: false,
        });
        Ok(all)
    }

    /// Fetch public channels via bounded paginated `conversations.list` (2-minute TTL cache) as a
    /// fallback when `#channel-name` is not among the user's joined conversations.
    async fn get_cached_public_channels(&self) -> Result<Vec<Value>, SlackApiError> {
        {
            let guard = self.public_channels_cache.read().await;
            if let Some(entry) = guard.as_ref()
                && entry.fetched_at.elapsed() < CHANNELS_CACHE_TTL
            {
                return Ok(entry.items.clone());
            }
        }
        let team_id = self.resolve_team_id().await;
        let mut cursor: Option<String> = None;
        let mut all: Vec<Value> = Vec::new();
        for _ in 0..5 {
            let data = self
                .client
                .conversations_list(
                    "public_channel",
                    cursor.as_deref(),
                    200,
                    true,
                    team_id.as_deref(),
                )
                .await?;
            if let Some(channels) = data.get("channels").and_then(Value::as_array) {
                all.extend(channels.iter().cloned());
            }
            let next = data
                .get("response_metadata")
                .and_then(|m| m.get("next_cursor"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            match next {
                Some(nc) => cursor = Some(nc),
                None => break,
            }
        }
        *self.public_channels_cache.write().await = Some(CachedList {
            fetched_at: Instant::now(),
            items: all.clone(),
            truncated: false,
        });
        Ok(all)
    }

    /// Resolve a `channel_id` argument accepting raw IDs (`C...`, `G...`, `D...`), `#channel-name`,
    /// or `@username` (resolved to a DM `D...` channel).
    async fn resolve_channel_ref(&self, raw: &str) -> Result<String, SlackApiError> {
        let trimmed = raw.trim();
        if let Some(ch_name) = trimmed.strip_prefix('#') {
            let target = ch_name.trim().to_ascii_lowercase();
            let channels = self.get_cached_joined_channels().await?;
            if let Some(found) = channels.iter().find(|ch| {
                ch.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(&target))
            }) && let Some(cid) = found.get("id").and_then(Value::as_str)
            {
                return Ok(cid.to_owned());
            }
            // Fall back to bounded paginated `conversations.list` for public channels not joined
            let public_channels = self.get_cached_public_channels().await?;
            if let Some(found) = public_channels.iter().find(|ch| {
                ch.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(&target))
            }) && let Some(cid) = found.get("id").and_then(Value::as_str)
            {
                return Ok(cid.to_owned());
            }
            return Err(SlackApiError::ApiError {
                code: "channel_not_found".to_owned(),
                message: format!("Could not resolve Slack channel '#{ch_name}'"),
            });
        }
        if let Some(user_ref) = trimmed.strip_prefix('@') {
            let target = user_ref.trim().to_ascii_lowercase();
            let (users, _) = self.get_cached_users().await?;
            let matched_uid = users
                .iter()
                .find(|u| {
                    u.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case(&target))
                        || u.get("displayName")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(&target))
                        || u.get("realName")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(&target))
                        || u.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(&target))
                })
                .and_then(|u| u.get("id").and_then(Value::as_str))
                .map(str::to_owned);
            if let Some(uid) = matched_uid {
                let channels = self.get_cached_joined_channels().await?;
                if let Some(dm) = channels.iter().find(|ch| {
                    ch.get("is_im").and_then(Value::as_bool) == Some(true)
                        && ch.get("user").and_then(Value::as_str) == Some(uid.as_str())
                }) && let Some(cid) = dm.get("id").and_then(Value::as_str)
                {
                    return Ok(cid.to_owned());
                }
            }
            return Err(SlackApiError::ApiError {
                code: "channel_not_found".to_owned(),
                message: format!("Could not resolve Slack DM channel for '@{user_ref}'"),
            });
        }
        Ok(trimmed.to_owned())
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
                "Return the signed-in Slack user and workspace identity (teamId, teamName, userId, userName), session health, real-time watcher mode, and subscription_account_key required for creating new-message wake routines.".to_owned(),
            ),
            input_schema: json!({"type": "object", "properties": {}}),
            risk: Some(ToolRisk::Read),
            annotations: ro.clone(),
            meta: None,
        },
        DiscoveredMcpTool {
            name: "channels_list".to_owned(),
            description: Some(
                "List Slack workspace public channels, private channels, group DMs (mpim), and direct messages (im).".to_owned(),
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
                "List Slack channels and direct messages (DMs) that the signed-in personal user is a member of via users.conversations.".to_owned(),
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
                        "description": "Maximum joined conversations to return per page (default 100)."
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
            name: "users_search".to_owned(),
            description: Some(
                "Search Slack workspace users across paginated users.list by username, display name, real name, or email.".to_owned(),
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
                "Read recent messages from a Slack channel or direct message (DM). Accepts a channel ID (C..., G..., D...), #channel-name, or @username.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Slack channel/DM ID (C..., G..., D...), #channel-name, or @username."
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
                "Read all replies in a Slack message thread by channel_id (C.../G.../D..., #channel-name, or @username) and thread_ts.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "thread_ts"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Slack channel/DM ID (C..., G..., D...), #channel-name, or @username."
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
                        "description": "Optional channel name (adds in:<name>) or channel ID (adds in:<#C...>)."
                    },
                    "filter_users_from": {
                        "type": "string",
                        "description": "Optional username (adds from:<name>) or user ID (adds from:<@U...>)."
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
                "Send a message to a Slack channel or DM, or reply to a thread using your personal Slack account. Accepts channel ID (C.../G.../D...), #channel-name, or @username.".to_owned(),
            ),
            input_schema: json!({
                "type": "object",
                "required": ["channel_id", "payload"],
                "properties": {
                    "channel_id": {
                        "type": "string",
                        "description": "Target Slack channel/DM ID (C..., G..., D...), #channel-name, or @username."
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
            description: Some(
                "Add an emoji reaction to a Slack message. Accepts channel ID (C.../G.../D...), #channel-name, or @username.".to_owned(),
            ),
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
            description: Some(
                "Remove an emoji reaction from a Slack message. Accepts channel ID (C.../G.../D...), #channel-name, or @username.".to_owned(),
            ),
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
                "waitSeconds": { "type": "integer", "minimum": 0, "maximum": 20 },
                "priorityChannels": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional routine-watched Slack channel/DM IDs prioritized in polling fallback."
                }
            }
        }),
        risk: Some(ToolRisk::Read),
        annotations: None,
        meta: Some(json!({ "botseat/hostOnly": true, "hostOnly": true })),
    });

    tools
}

fn ok_mcp_result(val: Value) -> Value {
    let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_owned());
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

fn project_channels_page(data: &Value) -> Value {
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
    json!({
        "channels": channels,
        "nextCursor": next_cursor,
    })
}

fn truncate_str_chars(s: &str, max_chars: usize) -> (String, bool) {
    if s.chars().count() <= max_chars {
        return (s.to_owned(), false);
    }
    let out: String = s.chars().take(max_chars).collect();
    (out, true)
}

fn compact_slack_message(msg: &Value) -> Value {
    let mut obj = serde_json::Map::new();
    for key in [
        "ts",
        "thread_ts",
        "user",
        "username",
        "bot_id",
        "subtype",
        "reply_count",
        "latest_reply",
        "permalink",
    ] {
        if let Some(v) = msg.get(key)
            && !v.is_null()
        {
            obj.insert(key.to_owned(), v.clone());
        }
    }
    if let Some(ch) = msg.get("channel") {
        if let Some(ch_obj) = ch.as_object() {
            obj.insert(
                "channel".to_owned(),
                json!({
                    "id": ch_obj.get("id").cloned().unwrap_or(Value::Null),
                    "name": ch_obj.get("name").cloned().unwrap_or(Value::Null),
                }),
            );
        } else if ch.is_string() {
            obj.insert("channel".to_owned(), ch.clone());
        }
    }
    if let Some(txt) = msg.get("text").and_then(Value::as_str) {
        let (clean, was_trunc) = truncate_str_chars(txt, MAX_MESSAGE_TEXT_CHARS);
        obj.insert("text".to_owned(), Value::String(clean));
        if was_trunc {
            obj.insert("textTruncated".to_owned(), Value::Bool(true));
        }
    }
    if let Some(reactions) = msg.get("reactions").and_then(Value::as_array) {
        let compact_r: Vec<Value> = reactions
            .iter()
            .take(20)
            .map(|r| {
                json!({
                    "name": r.get("name").cloned().unwrap_or(Value::Null),
                    "count": r.get("count").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        if !compact_r.is_empty() {
            obj.insert("reactions".to_owned(), Value::Array(compact_r));
        }
    }
    if let Some(files) = msg.get("files").and_then(Value::as_array) {
        let compact_f: Vec<Value> = files
            .iter()
            .take(10)
            .map(|f| {
                json!({
                    "id": f.get("id").cloned().unwrap_or(Value::Null),
                    "name": f.get("name").cloned().unwrap_or(Value::Null),
                    "mimetype": f.get("mimetype").cloned().unwrap_or(Value::Null),
                    "size": f.get("size").cloned().unwrap_or(Value::Null),
                    "permalink": f.get("permalink").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        if !compact_f.is_empty() {
            obj.insert("files".to_owned(), Value::Array(compact_f));
        }
    }
    if let Some(atts) = msg.get("attachments").and_then(Value::as_array) {
        let compact_a: Vec<Value> = atts
            .iter()
            .take(5)
            .map(|a| {
                let text = a
                    .get("text")
                    .or_else(|| a.get("fallback"))
                    .and_then(Value::as_str)
                    .map(|s| truncate_str_chars(s, 500).0);
                json!({
                    "title": a.get("title").cloned().unwrap_or(Value::Null),
                    "text": text,
                })
            })
            .collect();
        if !compact_a.is_empty() {
            obj.insert("attachments".to_owned(), Value::Array(compact_a));
        }
    }
    Value::Object(obj)
}

fn compact_message_list(raw_messages: &[Value]) -> (Vec<Value>, bool) {
    let mut out = Vec::new();
    let mut approx_bytes = 512usize;
    let mut truncated = false;
    for msg in raw_messages {
        let compacted = compact_slack_message(msg);
        let item_bytes = serde_json::to_string(&compacted)
            .map(|s| s.len() + 2)
            .unwrap_or(256);
        if approx_bytes + item_bytes > MAX_COMPACT_PAYLOAD_BYTES && !out.is_empty() {
            truncated = true;
            break;
        }
        approx_bytes += item_bytes;
        out.push(compacted);
    }
    (out, truncated)
}

fn is_slack_channel_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    (8..=21).contains(&bytes.len())
        && matches!(bytes[0], b'C' | b'G' | b'D')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_slack_user_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    (8..=21).contains(&bytes.len())
        && matches!(bytes[0], b'U' | b'W')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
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

        "channels_me" => {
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
            let team_id = account.resolve_team_id().await;
            match account
                .client
                .users_conversations(types, cursor, limit, exclude_archived, team_id.as_deref())
                .await
            {
                Ok(data) => Ok(ok_mcp_result(project_channels_page(&data))),
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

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
            let team_id = account.resolve_team_id().await;
            match account
                .client
                .conversations_list(types, cursor, limit, exclude_archived, team_id.as_deref())
                .await
            {
                Ok(data) => Ok(ok_mcp_result(project_channels_page(&data))),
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
            match account.get_cached_users().await {
                Ok((all_users, cache_truncated)) => {
                    let users: Vec<Value> = all_users
                        .into_iter()
                        .filter(|u| {
                            if query.is_empty() {
                                return true;
                            }
                            let hay = [
                                u.get("id").and_then(Value::as_str).unwrap_or(""),
                                u.get("name").and_then(Value::as_str).unwrap_or(""),
                                u.get("realName").and_then(Value::as_str).unwrap_or(""),
                                u.get("displayName").and_then(Value::as_str).unwrap_or(""),
                                u.get("email").and_then(Value::as_str).unwrap_or(""),
                            ]
                            .join(" ")
                            .to_ascii_lowercase();
                            hay.contains(&query)
                        })
                        .take(limit)
                        .collect();
                    Ok(ok_mcp_result(json!({
                        "users": users,
                        "truncated": cache_truncated,
                    })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

        "conversations_history" => {
            let raw_channel = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let channel_id = match account.resolve_channel_ref(raw_channel).await {
                Ok(cid) => cid,
                Err(SlackApiError::SessionExpired { reason }) => {
                    return Ok(expired_mcp_result(account, &reason));
                }
                Err(other) => return Err(other.to_core_error()),
            };
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 200) as u32;
            let cursor = args.get("cursor").and_then(Value::as_str);
            let oldest = args.get("oldest").and_then(Value::as_str);
            let latest = args.get("latest").and_then(Value::as_str);
            match account
                .client
                .conversations_history(&channel_id, limit, cursor, oldest, latest)
                .await
            {
                Ok(data) => {
                    let raw_msgs = data
                        .get("messages")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let (messages, truncated) = compact_message_list(raw_msgs);
                    let next_cursor = data
                        .get("response_metadata")
                        .and_then(|m| m.get("next_cursor"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let has_more = data
                        .get("has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(next_cursor.is_some());
                    Ok(ok_mcp_result(json!({
                        "channelId": channel_id,
                        "messages": messages,
                        "hasMore": has_more,
                        "nextCursor": next_cursor,
                        "truncated": truncated,
                    })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

        "conversations_replies" => {
            let raw_channel = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let channel_id = match account.resolve_channel_ref(raw_channel).await {
                Ok(cid) => cid,
                Err(SlackApiError::SessionExpired { reason }) => {
                    return Ok(expired_mcp_result(account, &reason));
                }
                Err(other) => return Err(other.to_core_error()),
            };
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
            match account
                .client
                .conversations_replies(&channel_id, thread_ts, limit, cursor)
                .await
            {
                Ok(data) => {
                    let raw_msgs = data
                        .get("messages")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let (messages, truncated) = compact_message_list(raw_msgs);
                    let next_cursor = data
                        .get("response_metadata")
                        .and_then(|m| m.get("next_cursor"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let has_more = data
                        .get("has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(next_cursor.is_some());
                    Ok(ok_mcp_result(json!({
                        "channelId": channel_id,
                        "threadTs": thread_ts,
                        "messages": messages,
                        "hasMore": has_more,
                        "nextCursor": next_cursor,
                        "truncated": truncated,
                    })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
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
                let cleaned = ch.trim_start_matches('#');
                if is_slack_channel_id(cleaned) {
                    parts.push(format!("in:<#{cleaned}>"));
                } else {
                    parts.push(format!("in:{cleaned}"));
                }
            }
            if let Some(u) = args
                .get("filter_users_from")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cleaned = u.trim_start_matches('@');
                if is_slack_user_id(cleaned) {
                    parts.push(format!("from:<@{cleaned}>"));
                } else {
                    parts.push(format!("from:{cleaned}"));
                }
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
            match account.client.search_messages(&query, limit, page).await {
                Ok(data) => {
                    let raw_matches = data
                        .get("messages")
                        .and_then(|m| m.get("matches"))
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let (matches, truncated) = compact_message_list(raw_matches);
                    let total = data
                        .get("messages")
                        .and_then(|m| m.get("total"))
                        .and_then(Value::as_u64)
                        .unwrap_or(matches.len() as u64);
                    let paging = data
                        .get("messages")
                        .and_then(|m| m.get("paging"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    Ok(ok_mcp_result(json!({
                        "query": query,
                        "matches": matches,
                        "total": total,
                        "paging": paging,
                        "truncated": truncated,
                    })))
                }
                Err(SlackApiError::SessionExpired { reason }) => {
                    Ok(expired_mcp_result(account, &reason))
                }
                Err(other) => Err(other.to_core_error()),
            }
        }

        "conversations_add_message" => {
            let raw_channel = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let channel_id = match account.resolve_channel_ref(raw_channel).await {
                Ok(cid) => cid,
                Err(SlackApiError::SessionExpired { reason }) => {
                    return Ok(expired_mcp_result(account, &reason));
                }
                Err(other) => return Err(other.to_core_error()),
            };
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
                .chat_post_message(&channel_id, text, thread_ts)
                .await;
            map_api_result(account, res)
        }

        "reactions_add" => {
            let raw_channel = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let channel_id = match account.resolve_channel_ref(raw_channel).await {
                Ok(cid) => cid,
                Err(SlackApiError::SessionExpired { reason }) => {
                    return Ok(expired_mcp_result(account, &reason));
                }
                Err(other) => return Err(other.to_core_error()),
            };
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
                .reactions_add(&channel_id, timestamp, emoji)
                .await;
            map_api_result(account, res)
        }

        "reactions_remove" => {
            let raw_channel = args
                .get("channel_id")
                .or_else(|| args.get("channel"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation("missing_channel_id", "channel_id is required")
                })?;
            let channel_id = match account.resolve_channel_ref(raw_channel).await {
                Ok(cid) => cid,
                Err(SlackApiError::SessionExpired { reason }) => {
                    return Ok(expired_mcp_result(account, &reason));
                }
                Err(other) => return Err(other.to_core_error()),
            };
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
                .reactions_remove(&channel_id, timestamp, emoji)
                .await;
            map_api_result(account, res)
        }

        SLACK_POLL_EVENTS_TOOL => {
            if let Some(arr) = args.get("priorityChannels").and_then(Value::as_array) {
                let priority: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .take(50)
                    .collect();
                account.watcher.set_priority_channels(priority);
            }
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
