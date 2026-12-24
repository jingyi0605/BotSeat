//! Worker-side internal tool catalog (with full JSON Schemas) and HTTP dispatcher bridging
//! `NativeAgentLoop` to `botseat-server`'s unified `POST /api/internal/tools/call` endpoint.

use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::enums::{ChannelKind, GroupMode};
use botseat_core::subagent::{normalize_subagent_type, parent_only_tools_for};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::agent_loop::ToolDescriptor;

/// Authoritative turn context used both to filter visible internal tools and to forward
/// context fields to `POST /api/internal/tools/call`.
#[derive(Debug, Clone)]
pub struct InternalToolTurnContext {
    pub bot_id: Uuid,
    pub is_primary_bot: bool,
    pub run_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub channel_kind: Option<ChannelKind>,
    pub group_mode: Option<GroupMode>,
    pub is_group_coordinator: bool,
    pub run_origin: String,
    pub is_subagent: bool,
    pub subagent_type: Option<String>,
    pub is_silent_digest: bool,
    pub user_message_id: Option<Uuid>,
}

impl InternalToolTurnContext {
    pub fn is_background_automation(&self) -> bool {
        matches!(
            self.run_origin.as_str(),
            "routine" | "curation" | "automation" | "voice_digest_silent"
        )
    }
}

fn desc(name: &str, namespace: &str, description: &str, parameters: Value) -> ToolDescriptor {
    ToolDescriptor {
        name: name.to_owned(),
        namespace: namespace.to_owned(),
        description: description.to_owned(),
        parameters,
        requires_sandbox: false,
        untrusted_output: false,
    }
}

/// A categorized group of internal tools disclosed on demand via `DiscoverTools`.
#[derive(Debug, Clone)]
pub struct InternalToolCategory {
    pub id: &'static str,
    pub description: String,
    pub tools: Vec<ToolDescriptor>,
}

/// Progressive-disclosure split of internal tools for a turn.
///
/// - `direct_tools`: small, immediately needed tools exposed from step 1.
/// - `lazy_categories`: specialized tool groups summarized in `<available_tool_categories>` and
///   unlocked on demand via `DiscoverTools`.
#[derive(Debug, Clone, Default)]
pub struct InternalToolPlan {
    pub direct_tools: Vec<ToolDescriptor>,
    pub lazy_categories: Vec<InternalToolCategory>,
}

impl InternalToolPlan {
    /// Flattened list of all authorized internal tools for this turn (direct + lazy).
    pub fn all_tools(&self) -> Vec<ToolDescriptor> {
        let mut out = self.direct_tools.clone();
        for cat in &self.lazy_categories {
            out.extend(cat.tools.iter().cloned());
        }
        out
    }
}

/// Build the progressive-disclosure internal tool plan for this turn.
///
/// Tiny tool sets (silent digest, subagent, background automation) stay direct to avoid extra
/// discovery hops; foreground DM/Group turns keep only the minimal core direct and disclose
/// specialized capabilities by category via `DiscoverTools`.
pub fn build_internal_tool_plan(ctx: &InternalToolTurnContext) -> InternalToolPlan {
    if ctx.is_silent_digest {
        return InternalToolPlan {
            direct_tools: vec![tool_recall_memory(), tool_update_memory()],
            lazy_categories: Vec::new(),
        };
    }

    if ctx.is_subagent {
        let stype = normalize_subagent_type(ctx.subagent_type.as_deref());
        if stype.is_zero_tool() {
            return InternalToolPlan::default();
        }
        let forbidden = parent_only_tools_for(stype);
        let mut sub_tools = vec![
            tool_recall_memory(),
            tool_todo_write(),
            tool_list_agents(),
            tool_list_sections(),
        ];
        if ctx.channel_id.is_some() {
            sub_tools.push(tool_read_channel_attachment());
        }
        let direct_tools = sub_tools
            .into_iter()
            .filter(|t| !forbidden.contains(&t.name.as_str()))
            .collect();
        return InternalToolPlan {
            direct_tools,
            lazy_categories: Vec::new(),
        };
    }

    let is_bg = ctx.is_background_automation();
    if is_bg {
        let mut tools = vec![
            tool_recall_memory(),
            tool_update_memory(),
            tool_retire_memory(),
            tool_list_memory(),
            tool_todo_write(),
            tool_list_agents(),
            tool_list_sections(),
            tool_wake_parent(),
            tool_send_to_agent(),
            tool_suggest_todo(),
        ];
        if ctx.is_primary_bot && matches!(ctx.run_origin.as_str(), "routine" | "automation") {
            tools.push(tool_get_token_usage());
        }
        return InternalToolPlan {
            direct_tools: tools,
            lazy_categories: Vec::new(),
        };
    }

    let is_dm = ctx.channel_kind == Some(ChannelKind::BotDm);
    let is_group = ctx.channel_kind == Some(ChannelKind::Group);
    let is_coordinated = is_group && ctx.group_mode == Some(GroupMode::Coordinated);

    // Keep only channel attachment reading direct so foreground turns stay lightweight on step 1.
    let mut direct_tools = Vec::new();
    if ctx.channel_id.is_some() {
        direct_tools.push(tool_read_channel_attachment());
    }

    let memory_cat = InternalToolCategory {
        id: "memory",
        description: "Recall, save, replace, list, or retire durable cross-conversation memory facts (`RecallMemory`, `UpdateMemory`, `RetireMemory`, `ListMemory`). Load this category whenever the user shares lasting facts/preferences, corrects prior info, asks you to remember or forget something, or refers to earlier sessions.".to_owned(),
        tools: vec![
            tool_recall_memory(),
            tool_update_memory(),
            tool_retire_memory(),
            tool_list_memory(),
        ],
    };

    let mut admin_tools = vec![tool_list_agents(), tool_list_sections()];
    if ctx.is_primary_bot {
        admin_tools.push(tool_create_agent());
        admin_tools.push(tool_get_token_usage());
    }
    admin_tools.push(tool_update_agent());
    admin_tools.push(tool_create_channel());
    admin_tools.push(tool_update_channel());
    admin_tools.push(tool_disconnect_channel());
    if is_dm {
        admin_tools.push(tool_create_bot_share_json());
    }
    let admin_desc = if ctx.is_primary_bot {
        "Create/manage companion bots and group chats, share bots, inspect active workspace sections, and query real workspace token usage (today/7d/30d/current_month/all)."
    } else {
        "List/update active bots, create/manage group chats, share bots, and inspect workspace sections."
    };
    let workspace_admin_cat = InternalToolCategory {
        id: "workspace_admin",
        description: admin_desc.to_owned(),
        tools: admin_tools,
    };

    let profile_config_cat = InternalToolCategory {
        id: "profile_config",
        description: "Update your own profile/identity, inspect/crop/set/clear a custom photo avatar, manage reusable skills, and edit scheduled routines.".to_owned(),
        tools: vec![
            tool_update_profile(),
            tool_update_avatar(),
            tool_update_skill(),
            tool_update_routine(),
        ],
    };

    let collaboration_cat = InternalToolCategory {
        id: "collaboration",
        description: "Message another bot owned by the same user, or spawn, check, message, and stop parallel subagents.".to_owned(),
        tools: vec![
            tool_send_to_agent(),
            tool_task(),
            tool_check_subagent(),
            tool_message_subagent(),
            tool_stop_subagent(),
        ],
    };

    let mut tasks_ui_tools = vec![
        tool_todo_write(),
        tool_track_outcome(),
        tool_close_outcome(),
        tool_suggest_todo(),
    ];
    if ctx.channel_id.is_some() {
        tasks_ui_tools.push(tool_create_todo());
        tasks_ui_tools.push(tool_request_user_form());
        tasks_ui_tools.push(tool_react_to_message());
    }
    let tasks_ui_cat = InternalToolCategory {
        id: "tasks_ui",
        description: "Manage scratchpad checklists, create/suggest todos, track/close outcomes, show interactive user forms, and react to messages.".to_owned(),
        tools: tasks_ui_tools,
    };

    let mut computer_control_tools = vec![tool_list_machines()];
    if ctx.channel_id.is_some() {
        computer_control_tools.push(tool_request_box_help());
        computer_control_tools.push(tool_update_computer_network_policy());
    }
    let computer_control_cat = InternalToolCategory {
        id: "computer_control",
        description: "Request human takeover of the cloud computer (request_box_help), propose private LAN firewall rules (UpdateComputerNetworkPolicy), or list the user's paired personal host devices such as Mac/Windows/mobile (ListMachines — separate from your built-in cloud computer sandbox).".to_owned(),
        tools: computer_control_tools,
    };

    let mut lazy_categories = vec![
        memory_cat,
        workspace_admin_cat,
        profile_config_cat,
        collaboration_cat,
        tasks_ui_cat,
        computer_control_cat,
    ];

    if is_group {
        let mut group_tools = vec![
            tool_list_group_tasks(),
            tool_create_group_task(),
            tool_claim_group_task(),
            tool_update_group_task(),
        ];
        if is_coordinated {
            group_tools.push(tool_report_group_work());
            if ctx.is_group_coordinator {
                group_tools.push(tool_delegate_group_work());
                group_tools.push(tool_set_group_goal());
                group_tools.push(tool_review_group_stage());
                group_tools.push(tool_update_group_memory());
            }
        }
        let group_desc = if is_coordinated && ctx.is_group_coordinator {
            "Manage the shared group task board, set group goals, delegate work, review stages, update shared group memory, and report work."
        } else if is_coordinated {
            "Manage the shared group task board and report completed delegated group work."
        } else {
            "List, create, claim, and update shared tasks on the group task board."
        };
        lazy_categories.push(InternalToolCategory {
            id: "group_ops",
            description: group_desc.to_owned(),
            tools: group_tools,
        });
    }

    InternalToolPlan {
        direct_tools,
        lazy_categories,
    }
}

/// Build the full context-filtered set of server-side internal tools with accurate JSON Schemas.
pub fn build_internal_tool_descriptors(ctx: &InternalToolTurnContext) -> Vec<ToolDescriptor> {
    build_internal_tool_plan(ctx).all_tools()
}

/// Concise platform capability guidance injected into the system prompt so the model knows
/// which direct tools and on-demand tool categories are available in this turn.
pub fn render_platform_tool_guidance(
    ctx: &InternalToolTurnContext,
    has_sandbox_tools: bool,
    has_web_search: bool,
) -> String {
    if ctx.is_silent_digest || ctx.is_subagent || ctx.is_background_automation() {
        return String::new();
    }

    let plan = build_internal_tool_plan(ctx);
    let mut direct_summary = Vec::new();
    if has_web_search {
        direct_summary.push("`WebSearch`/`WebFetch`");
    } else {
        direct_summary.push("`WebFetch`");
    }
    if ctx.channel_id.is_some() {
        direct_summary.push("`ReadChannelAttachment`");
        direct_summary.push("`SendToUser(type=file)` for real downloadable files without a sandbox. When asked for a file, use fileName plus content (md/txt/json/csv/html/docx), sheets (xlsx), or slides (pptx). Do not paste a code block as a substitute. For complex local generation or conversion in private chat, use SendToUser(type=desktop_job) with engine python or libreoffice. The app handles device selection and permission in the originating chat. Web users can approve an online desktop client. Do not request additional confirmation or paste the script. Never claim execution until the output is attached");
    }
    if has_sandbox_tools {
        direct_summary.push(
            "sandbox `Shell`/`ReadFile`/`WriteFile`/`ListDir` (plus on-demand `desktop` for `Screenshot`/`Computer` GUI actions and `browser` for all 18 `browser_*` CDP tools via `DiscoverTools`)",
        );
    }

    let roster_rule = if ctx.is_primary_bot {
        "- Primary Bot rules: you can create companion bots and inspect real workspace token usage (load `workspace_admin` via `DiscoverTools`). Deleting a bot is strictly a manual action by the owner in the UI and cannot be performed via any tool. Always use `<active_bots_data>` or `ListAgents` as the sole source of truth for active bots."
    } else {
        "- Bot rules: only the owner's primary bot can create new bots or query workspace token usage; deleting a bot is strictly a manual action by the owner in the UI. Always use `<active_bots_data>` or `ListAgents` as the sole source of truth for active bots."
    };

    let mut lines = vec![
        "<platform_capabilities>".to_owned(),
        format!(
            "Direct tools active now: {}.",
            direct_summary.join(", ")
        ),
        roster_rule.to_owned(),
        "<available_tool_categories>".to_owned(),
        "Specialized platform tools are disclosed on demand to save context. Only when the current request needs a category below, call `DiscoverTools` with one or more category names (e.g. `{\"categories\":[\"workspace_admin\"]}`) to load their full parameter schemas before invoking them:".to_owned(),
    ];

    for cat in &plan.lazy_categories {
        lines.push(format!("- `{}`: {}", cat.id, cat.description));
    }
    if has_sandbox_tools {
        lines.push(
            "- `browser`: Control your cloud computer's Chromium browser via all 18 `browser_*` CDP tools (navigate, DOM snapshot, click, type, tabs, screenshot, JS execution).".to_owned(),
        );
        lines.push(
            "- `desktop`: Capture screenshots (`Screenshot`) and run mouse/keyboard/app GUI actions (`Computer`) on your cloud computer's XFCE desktop.".to_owned(),
        );
    }

    lines.push("</available_tool_categories>".to_owned());
    if ctx.channel_id.is_some() {
        lines.push("After successfully sending files with SendToUser(type=file), give a brief final reply highlighting what changed or a useful next step, unless the user requested files only. Avoid repeating filenames, captions or the file contents.".to_owned());
    }
    lines.push(
        "When the user asks for an action supported by any direct tool or category above, call the tool (loading its category via `DiscoverTools` first if needed) instead of claiming you lack backend access. Your final assistant response is delivered automatically to the user.".to_owned(),
    );
    lines.push("</platform_capabilities>".to_owned());
    lines.join("\n")
}

/// Concise rich-output formatting guidance injected into foreground `BotDm` and `Group` turns
/// (excluding voice turns, external IM, agent-to-agent DMs, subagents, silent digests, and
/// background automation). Does not depend on `internal_client`.
pub fn render_rich_output_guidance(
    ctx: &InternalToolTurnContext,
    is_voice_turn: bool,
    include_html_preview: bool,
) -> String {
    if !matches!(
        ctx.channel_kind,
        Some(ChannelKind::BotDm | ChannelKind::Group)
    ) {
        return String::new();
    }
    if ctx.is_background_automation() || ctx.is_silent_digest || ctx.is_subagent || is_voice_turn {
        return String::new();
    }

    let mut sections = vec![
        "<rich_output_guidance>".to_owned(),
        "BotSeat renders rich visual blocks directly inside your Markdown reply. Proactively use them whenever presenting numeric comparisons, trends, proportions, KPI summaries, or structured status/budget tables—even if the user did not explicitly ask for a chart or table. Always include a concise text conclusion before or after the visual block.".to_owned(),
        "1. Charts & KPI cards (```chart ... ```, valid JSON, recommended <= 30 items / <= 8 stat items; NEVER pass raw ECharts `option`):".to_owned(),
        "- Types: `hbar` (horizontal comparison), `bar`, `line`, `area`, `pie`, `donut`, `scatter`, `radar`, `funnel`, `gauge`, `stat` (KPI cards).".to_owned(),
        "- Horizontal comparison example (use `highlight: true` on key items):".to_owned(),
        "```chart\n{\"type\":\"hbar\",\"title\":\"Memory Comparison\",\"unit\":\"GB\",\"data\":[{\"label\":\"Mac Studio\",\"value\":192,\"highlight\":true},{\"label\":\"Mac mini\",\"value\":64}]}\n```".to_owned(),
        "- Multi-series (`bar`/`line`/`area`): `{\"type\":\"line\",\"categories\":[\"W1\",\"W2\"],\"series\":[{\"name\":\"Latency\",\"values\":[420,390],\"highlight\":true}]}` (each `values.length` must equal `categories.length`).".to_owned(),
        "- KPI cards (`stat`): `{\"type\":\"stat\",\"title\":\"Key Metrics\",\"items\":[{\"label\":\"Completion\",\"value\":92,\"unit\":\"%\",\"delta\":\"+4%\",\"deltaTone\":\"positive\"}]}` (`deltaTone` is optional: `auto|positive|negative|neutral`).".to_owned(),
        "2. Enhanced data tables (```datatable ... ```, valid JSON, unique `columns[].key`, recommended <= 12 columns / <= 50 rows):".to_owned(),
        "- Cell types: `text`, `number`, `currency` (optional `currency`, default `CNY`), `percent`, `progress` (0-100 or `{value,tone}`), `ratio` (`[used,total]`), `badge` (string or `{text,tone}` where tone is `neutral|success|warning|danger|info`), `delta`.".to_owned(),
        "- Example:".to_owned(),
        "```datatable\n{\"title\":\"Weekly Summary\",\"columns\":[{\"key\":\"work\",\"label\":\"Workflow\"},{\"key\":\"prog\",\"label\":\"Progress\",\"type\":\"progress\"},{\"key\":\"budget\",\"label\":\"Used / Budget\",\"type\":\"ratio\",\"currency\":\"CNY\"},{\"key\":\"status\",\"label\":\"Status\",\"type\":\"badge\"}],\"rows\":[{\"work\":\"Release\",\"prog\":92,\"budget\":[12000,15000],\"status\":{\"text\":\"On track\",\"tone\":\"success\"}}]}\n```".to_owned(),
    ];

    if include_html_preview {
        sections.push(
            "3. Interactive HTML pages (```html-preview ... ```): use when custom layouts, interactive calculators/dashboards, or custom charts beyond built-in chart types are needed. Standard HTML/CSS/JS and HTTPS CDN libraries (e.g., Chart.js) are supported in an isolated preview frame.".to_owned(),
        );
    }

    sections.push("</rich_output_guidance>".to_owned());
    sections.join("\n")
}

/// HTTP client invoking `botseat-server`'s unified `POST /api/internal/tools/call` endpoint.
#[derive(Clone)]
pub struct InternalToolsHttpClient {
    http: reqwest::Client,
    base_url: String,
    control_token: Option<String>,
}

impl InternalToolsHttpClient {
    pub fn new(base_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            control_token,
        }
    }

    pub async fn call_tool(
        &self,
        ctx: &InternalToolTurnContext,
        tool_name: &str,
        args: &Value,
    ) -> Result<String, CoreError> {
        if botseat_core::library::is_forbidden_bot_delete_tool_name(tool_name) {
            return Err(CoreError::forbidden(
                "bot_delete_tool_forbidden",
                "Bots can only be deleted manually by the owner and cannot be deleted via bot tool calls",
            ));
        }

        let mut effective_args = args.clone();
        if tool_name == "CreateTodo"
            && let Some(uid) = ctx.user_message_id
            && let Some(obj) = effective_args.as_object_mut()
            && !obj.contains_key("ownerMessageId")
        {
            obj.insert("ownerMessageId".to_owned(), json!(uid.to_string()));
        }

        let url = format!("{}/api/internal/tools/call", self.base_url);
        let mut req = self.http.post(&url).json(&json!({
            "toolName": tool_name,
            "botId": ctx.bot_id,
            "runId": ctx.run_id,
            "channelId": ctx.channel_id,
            "runOrigin": ctx.run_origin,
            "isSubagent": ctx.is_subagent,
            "subagentType": ctx.subagent_type,
            "isCoordinatedAssignedTurn": ctx.group_mode == Some(GroupMode::Coordinated),
            "arguments": effective_args,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }

        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "internal_tool_transport_error",
                format!("Failed calling internal tool '{tool_name}': {e}"),
            )
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();

        if !status.is_success() {
            let err_msg = serde_json::from_str::<Value>(&body_text)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .or_else(|| v.get("error").and_then(|e| e.get("message")))
                        .or_else(|| v.get("result"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    if body_text.is_empty() {
                        format!("HTTP {}", status.as_u16())
                    } else {
                        body_text.clone()
                    }
                });
            return Err(match status.as_u16() {
                400 => CoreError::validation("invalid_tool_args", err_msg),
                401 | 403 => CoreError::forbidden("tool_forbidden", err_msg),
                404 => CoreError::not_found("tool_target_not_found", err_msg),
                409 => CoreError::conflict("tool_conflict", err_msg),
                _ => CoreError::unavailable("internal_tool_http_error", err_msg),
            });
        }

        Ok(body_text)
    }
}

// ----------------------------------------------------------------------------
// Internal Tool Descriptor Definitions (with full JSON Schemas)
// ----------------------------------------------------------------------------

fn tool_create_agent() -> ToolDescriptor {
    desc(
        "CreateAgent",
        "admin",
        "Create a new bot (AI companion/assistant) owned by the current user, automatically provisioning its DM channel. \
         Fill description, title and instructions from everything the user said they want (role, tone, language, habits, boundaries). \
         The platform then privately sends your `briefing` to the new bot; it replies to you and greets the user in its own chat by itself, \
         so do not message it again with the same briefing.",
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 120,
                    "description": "Display name for the new bot"
                },
                "description": {
                    "type": "string",
                    "description": "1-2 sentence summary of the new bot's role and expertise, reflecting the user's stated preferences"
                },
                "title": {
                    "type": "string",
                    "description": "Optional short role title (e.g., 'Writing Partner', 'Code Reviewer')"
                },
                "instructions": {
                    "type": "string",
                    "description": "The new bot's self-identity: first-person persona and working rules written from the user's preferences (who it is, what it does, tone, language, what to avoid)"
                },
                "briefing": {
                    "type": "string",
                    "description": "Private message from you to the new bot: why it was created, what the user expects and any preferences or context it should know before greeting the user. Omit to send an automatic summary of its profile."
                },
                "icon": {
                    "type": "string",
                    "description": "Optional robot-v1 icon code; omit to auto-generate a matching BotSeat robot avatar from the bot's name"
                },
                "color": {
                    "type": "string",
                    "description": "Optional robot palette color (e.g., indigo, amber, mint, sky, coral, pearl); omit to auto-match"
                }
            },
            "required": ["name"]
        }),
    )
}

fn tool_update_agent() -> ToolDescriptor {
    desc(
        "UpdateAgent",
        "admin",
        "Update an existing bot's name, title, description, icon, or color (cannot modify another bot's identity or memory)",
        json!({
            "type": "object",
            "properties": {
                "botId": {
                    "type": "string",
                    "description": "UUID of the target bot owned by the same user"
                },
                "name": { "type": "string", "description": "Updated bot display name" },
                "title": { "type": "string", "description": "Updated short role title" },
                "description": { "type": "string", "description": "Updated short description" },
                "icon": { "type": "string", "description": "Updated icon" },
                "color": { "type": "string", "description": "Updated color" }
            },
            "required": ["botId"]
        }),
    )
}

fn tool_list_agents() -> ToolDescriptor {
    desc(
        "ListAgents",
        "admin",
        "List all currently active bots owned by the current user (returns authoritative activeCount and bots, excluding deleted, archived, or inactive bots)",
        json!({
            "type": "object",
            "properties": {}
        }),
    )
}

fn tool_create_channel() -> ToolDescriptor {
    desc(
        "CreateChannel",
        "admin",
        "Create a new multi-bot group chat channel owned by the current user",
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Group channel name" },
                "description": {
                    "type": "string",
                    "description": "Group purpose/description announced by the group owner when the group opens"
                },
                "groupMode": {
                    "type": "string",
                    "enum": ["relay", "coordinated"],
                    "description": "Group collaboration mode (default: 'relay')"
                },
                "memberBotIds": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "UUIDs of member bots to include in the group (defaults to current bot if omitted)"
                },
                "coordinatorBotId": {
                    "type": "string",
                    "description": "Group owner / coordinator bot UUID (required when groupMode is 'coordinated'; if omitted in relay mode, the primary or first member acts as group owner)"
                },
                "wakePolicy": {
                    "type": "string",
                    "enum": ["chief_first", "all_turns"],
                    "description": "Wake policy for coordinated groups ('chief_first' or 'all_turns')"
                }
            },
            "required": ["name"]
        }),
    )
}

fn tool_update_channel() -> ToolDescriptor {
    desc(
        "UpdateChannel",
        "admin",
        "Update a group channel's name, description, or member bot list",
        json!({
            "type": "object",
            "properties": {
                "channelId": { "type": "string", "description": "Target channel UUID (defaults to current channel)" },
                "name": { "type": "string", "description": "Updated channel name" },
                "description": { "type": "string", "description": "Updated channel description" },
                "memberBotIds": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Complete updated list of member bot UUIDs"
                },
                "coordinatorBotId": { "type": "string", "description": "Optional new coordinator bot UUID" }
            }
        }),
    )
}

fn tool_disconnect_channel() -> ToolDescriptor {
    desc(
        "DisconnectChannel",
        "admin",
        "Leave a group channel or hide/disconnect a channel binding",
        json!({
            "type": "object",
            "properties": {
                "channelId": { "type": "string", "description": "Channel UUID to disconnect from (defaults to current channel)" }
            }
        }),
    )
}

fn tool_list_sections() -> ToolDescriptor {
    desc(
        "ListSections",
        "admin",
        "Inspect a structured overview of this bot's profile, sibling bots, channels, todo count, and active memory count",
        json!({
            "type": "object",
            "properties": {}
        }),
    )
}

fn tool_get_token_usage() -> ToolDescriptor {
    desc(
        "GetTokenUsage",
        "admin",
        "Query real workspace token usage statistics for a time window (Primary Bot only). In personal spaces returns summary totals (total/input/output/cache/reasoning tokens and invocations) plus breakdowns by time bucket, model, bot, and task type (routine, cloud_computer, chat, other). In enterprise spaces returns the owner's read-only token usage summary from Hub.",
        json!({
            "type": "object",
            "properties": {
                "period": {
                    "type": "string",
                    "enum": ["today", "7d", "30d", "current_month", "all"],
                    "description": "Time window: 'today' (hourly), '7d' (daily), '30d' (daily, default), 'current_month' (daily), or 'all' (monthly)"
                },
                "tzOffsetMinutes": {
                    "type": "integer",
                    "minimum": -840,
                    "maximum": 840,
                    "description": "Optional UTC offset in minutes (e.g., 480 for UTC+8); omit to use the owner's configured timezone"
                }
            }
        }),
    )
}

fn tool_update_profile() -> ToolDescriptor {
    desc(
        "UpdateProfile",
        "profile",
        "Update this bot's own name, description, or persona instructions (identity edits only permitted in foreground DM). For setting or clearing a custom photo avatar, use UpdateAvatar.",
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "New display name for this bot" },
                "description": { "type": "string", "description": "New short description" },
                "identity": { "type": "string", "description": "Replace full identity/persona instructions (DM only)" },
                "identity_append": { "type": "string", "description": "Append text to identity/persona instructions (DM only)" }
            }
        }),
    )
}

fn tool_update_avatar() -> ToolDescriptor {
    desc(
        "UpdateAvatar",
        "profile",
        "Inspect, set, or clear a bot's custom profile picture (photo avatar). \
         The picture is rendered as a small circle, so framing is critical: \
         1) Before calling action='set', ALWAYS view the image content first using `ReadFile` (for a sandbox file), `WebFetch` (for an image URL), or `UpdateAvatar` with action='inspect' (for `path`, `url`, or a chat attachment `assetSha256`) so you can see the image and its dimensions. \
         2) Inspect where the person/character's head/face or upper body (or the main subject for non-portraits) sits in the frame. \
         3) Unless the image is already a square cleanly framed on the head/upper body (or main subject), crop a square around the head/upper body: pass `crop: { x, y, width, height }` (normalized 0.0-1.0 box relative to the full image, with (0,0) at top-left) directly to action='set', OR crop it in the sandbox with ImageMagick (`convert`/`magick`) or `ffmpeg`, inspect the cropped file with `ReadFile`, and install the cropped file via `path`. \
         4) Review the cropped avatar preview returned by action='set'; if the head/upper body is off-center or clipped, adjust `crop` and call action='set' again. If you cannot view images, call action='set' directly (portrait images automatically keep their top square). \
         5) Use action='clear' to remove the custom photo and restore the default robot avatar.",
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["inspect", "set", "clear"],
                    "description": "'inspect' to view a candidate image and its dimensions before cropping, 'set' to crop and install a custom photo avatar, or 'clear' to restore the default robot avatar"
                },
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path to a png/jpg/webp/gif/svg image under 5 MiB inside your sandbox workspace (e.g. 'coach.jpg' or '/workspace/coach.jpg')"
                },
                "url": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Direct http:// or https:// image URL (png/jpg/webp/gif/svg under 5 MiB)"
                },
                "assetSha256": {
                    "type": "string",
                    "minLength": 64,
                    "maxLength": 64,
                    "description": "64-hex SHA-256 of an image attachment uploaded in chat"
                },
                "crop": {
                    "type": "object",
                    "description": "Optional crop box around the head/face or upper body (or main subject). Normalized 0.0-1.0 ratios relative to full image width/height with (0,0) at top-left (or exact pixel coordinates when > 1). Automatically squared around the box center and clamped inside the image.",
                    "properties": {
                        "x": { "type": "number", "minimum": 0 },
                        "y": { "type": "number", "minimum": 0 },
                        "width": { "type": "number", "exclusiveMinimum": 0 },
                        "height": { "type": "number", "exclusiveMinimum": 0 }
                    },
                    "required": ["x", "y", "width", "height"]
                },
                "botId": {
                    "type": "string",
                    "description": "Optional UUID of a bot owned by the same user (omit to update your own avatar)"
                }
            },
            "required": ["action"]
        }),
    )
}

fn tool_read_channel_attachment() -> ToolDescriptor {
    desc(
        "ReadChannelAttachment",
        "internal:chat",
        "Read the actual content of a file attached to this conversation or indexed in this bot's library by its assetSha256 (supports text, code, CSV, Markdown, DOCX, XLSX, PPTX, PDF text, and image preview).",
        json!({
            "type": "object",
            "properties": {
                "assetSha256": {
                    "type": "string",
                    "description": "64-character lowercase SHA-256 digest shown in [Attached files: ... (assetSha256: ...)]"
                },
                "offsetChars": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Optional character offset for paginated reading of large documents"
                },
                "maxChars": {
                    "type": "integer",
                    "minimum": 256,
                    "maximum": 65536,
                    "description": "Maximum characters to return per call (default 32768)"
                }
            },
            "required": ["assetSha256"]
        }),
    )
}

fn tool_recall_memory() -> ToolDescriptor {
    desc(
        "RecallMemory",
        "memory",
        "Search durable memory for facts not shown in `<memory_context>`: older notes/journal entries, facts aged out of the recent slice, or shared user facts (`scope: \"user\"`). Read-only; set `includeHistory: true` to include superseded facts.",
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Keyword or phrase to search" },
                "scope": { "type": "string", "enum": ["agent", "user"], "description": "Memory scope (default: 'agent')" },
                "includeHistory": { "type": "boolean", "description": "Include retired or replaced facts" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }
        }),
    )
}

fn tool_update_memory() -> ToolDescriptor {
    desc(
        "UpdateMemory",
        "memory",
        "Save, atomically replace, or permanently forget a durable memory fact. Save durable user facts and preferences without asking and mention it in passing. Use `action: \"add\"` (or `\"write\"`) for new facts, `action: \"replace\"` with `logicalId` or `id` to correct an existing fact atomically, and `action: \"forget\"` only when the owner explicitly asks to permanently forget a fact. Always include a short `reason`.",
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["add", "write", "replace", "forget"],
                    "description": "Operation to perform (default: 'add'; 'write' is an alias for 'add')"
                },
                "scope": {
                    "type": "string",
                    "enum": ["agent", "user"],
                    "description": "Memory scope: 'agent' for this bot's own memory (default), 'user' for shared cross-assistant facts (DM only)"
                },
                "fact": {
                    "type": "string",
                    "description": "Self-contained durable memory fact statement (required for 'add', 'write', and 'replace')"
                },
                "tier": {
                    "type": "string",
                    "enum": ["profile", "note", "log"],
                    "description": "Memory tier: 'profile' for lasting facts/preferences (default), 'note'/'log' for dated events"
                },
                "logicalId": {
                    "type": "string",
                    "description": "Target fact logicalId for 'replace' or 'forget' (shown in `<memory_context>` or RecallMemory)"
                },
                "id": {
                    "type": "string",
                    "description": "Target fact UUID for 'replace' or 'forget'"
                },
                "reason": {
                    "type": "string",
                    "description": "Short reason (max 200 chars) explaining why this fact is added, corrected, or forgotten"
                }
            }
        }),
    )
}

fn tool_retire_memory() -> ToolDescriptor {
    desc(
        "RetireMemory",
        "memory",
        "Retire an outdated agent-scoped memory fact with an audit reason",
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "UUID of the memory fact to retire" },
                "logicalId": { "type": "string", "description": "Logical ID of the memory fact to retire" },
                "reason": { "type": "string", "description": "Short reason explaining why this fact is outdated" },
                "scope": { "type": "string", "enum": ["agent"] }
            },
            "required": ["reason"]
        }),
    )
}

fn tool_list_memory() -> ToolDescriptor {
    desc(
        "ListMemory",
        "memory",
        "Paginate through active agent-scoped memory facts",
        json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
                "offset": { "type": "integer", "minimum": 0, "maximum": 999 }
            }
        }),
    )
}

fn tool_todo_write() -> ToolDescriptor {
    desc(
        "TodoWrite",
        "core",
        "Replace this bot's internal scratchpad todo checklist",
        json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "content": { "type": "string" },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                        },
                        "required": ["content"]
                    }
                }
            },
            "required": ["todos"]
        }),
    )
}

fn tool_update_skill() -> ToolDescriptor {
    desc(
        "UpdateSkill",
        "skills",
        "Create or update a saved reusable skill for this bot or shared across bots",
        json!({
            "type": "object",
            "properties": {
                "slug": { "type": "string", "description": "URL-safe identifier for the skill" },
                "name": { "type": "string", "description": "Human-readable skill name" },
                "description": { "type": "string", "description": "Short description of when to use the skill" },
                "body": { "type": "string", "description": "Markdown instructions for the skill" },
                "shared": { "type": "boolean", "description": "Share with all bots owned by this user" }
            },
            "required": ["slug", "body"]
        }),
    )
}

fn tool_update_routine() -> ToolDescriptor {
    desc(
        "UpdateRoutine",
        "routines",
        "Update an existing scheduled routine's name or prompt",
        json!({
            "type": "object",
            "properties": {
                "routineId": { "type": "string", "description": "UUID of the routine" },
                "name": { "type": "string" },
                "prompt": { "type": "string" }
            },
            "required": ["routineId"]
        }),
    )
}

fn tool_send_to_agent() -> ToolDescriptor {
    desc(
        "SendToAgent",
        "collab",
        "Send an agent-to-agent direct message to another bot owned by the same user",
        json!({
            "type": "object",
            "properties": {
                "toBotId": { "type": "string", "description": "Recipient bot UUID (use ListAgents to find IDs)" },
                "content": { "type": "string", "description": "Message content for the target bot" },
                "workspaceRefs": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional workspace paths to reference"
                }
            },
            "required": ["toBotId", "content"]
        }),
    )
}

fn tool_request_user_form() -> ToolDescriptor {
    desc(
        "RequestUserForm",
        "chat",
        "Display a structured interactive form card in the chat to collect 1-8 fields from the user",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Short form title (<= 120 chars)" },
                "instruction": { "type": "string", "description": "Clear instructions shown to the user (<= 400 chars)" },
                "reason": { "type": "string", "description": "Why this information is needed" },
                "domain": { "type": "string", "description": "Optional target website domain for autofill" },
                "submitAfterFill": { "type": "boolean", "description": "Whether to submit the target form after filling" },
                "fields": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 8,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "label": { "type": "string" },
                            "type": {
                                "type": "string",
                                "enum": ["text", "email", "tel", "password", "otp", "number", "date", "select", "textarea", "checkbox"]
                            },
                            "required": { "type": "boolean" },
                            "secret": { "type": "boolean" },
                            "target": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["id", "label", "type"]
                    }
                }
            },
            "required": ["title", "instruction", "reason", "fields"]
        }),
    )
}

fn tool_create_bot_share_json() -> ToolDescriptor {
    desc(
        "CreateBotShareJson",
        "chat",
        "Publish a shareable bot role template card in the DM channel",
        json!({
            "type": "object",
            "properties": {
                "recipe": {
                    "type": "object",
                    "description": "Bot role template recipe JSON",
                    "properties": {
                        "profile": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "description": { "type": "string" },
                                "avatarColor": { "type": "string" },
                                "avatarShape": { "type": "string" }
                            },
                            "required": ["name", "description"]
                        },
                        "visibility": {
                            "type": "string",
                            "enum": ["team", "public"]
                        },
                        "memory": { "type": "array", "items": { "type": "object" } },
                        "skills": { "type": "array", "items": { "type": "object" } },
                        "routines": { "type": "array", "items": { "type": "object" } },
                        "plugins": { "type": "array", "items": { "type": "object" } }
                    },
                    "required": ["profile", "visibility"]
                }
            },
            "required": ["recipe"]
        }),
    )
}

fn tool_react_to_message() -> ToolDescriptor {
    desc(
        "ReactToMessage",
        "chat",
        "Add or toggle an emoji reaction on a message in the current channel",
        json!({
            "type": "object",
            "properties": {
                "messageId": { "type": "string", "description": "UUID of the message in the current channel" },
                "emoji": { "type": "string", "description": "Emoji reaction string" }
            },
            "required": ["messageId", "emoji"]
        }),
    )
}

fn tool_wake_parent() -> ToolDescriptor {
    desc(
        "WakeParent",
        "automation",
        "Record a background automation result and wake the parent bot",
        json!({
            "type": "object",
            "properties": {
                "message": { "type": "string", "description": "Summary of background update" }
            },
            "required": ["message"]
        }),
    )
}

fn tool_task() -> ToolDescriptor {
    desc(
        "Task",
        "subagent",
        "Spawn an isolated background subagent to work on a delegated subtask",
        json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "Clear instructions for the subagent" },
                "description": { "type": "string", "description": "Short task title (<= 80 chars)" },
                "subagentType": {
                    "type": "string",
                    "enum": ["executor", "knowledgeWork", "computerUse", "videoReview", "watchVideo"],
                    "description": "Subagent classification (default: 'executor')"
                },
                "model": { "type": "string", "description": "Optional model override (personal space only)" }
            },
            "required": ["prompt"]
        }),
    )
}

fn tool_check_subagent() -> ToolDescriptor {
    desc(
        "CheckSubagent",
        "subagent",
        "Check the status and output of a spawned subagent",
        json!({
            "type": "object",
            "properties": {
                "subagentId": { "type": "string", "description": "Subagent UUID" }
            },
            "required": ["subagentId"]
        }),
    )
}

fn tool_message_subagent() -> ToolDescriptor {
    desc(
        "MessageSubagent",
        "subagent",
        "Send a follow-up message to an active subagent",
        json!({
            "type": "object",
            "properties": {
                "subagentId": { "type": "string" },
                "message": { "type": "string" }
            },
            "required": ["subagentId", "message"]
        }),
    )
}

fn tool_stop_subagent() -> ToolDescriptor {
    desc(
        "StopSubagent",
        "subagent",
        "Stop a running subagent",
        json!({
            "type": "object",
            "properties": {
                "subagentId": { "type": "string" }
            },
            "required": ["subagentId"]
        }),
    )
}

fn tool_track_outcome() -> ToolDescriptor {
    desc(
        "TrackOutcome",
        "outcome",
        "Register a tracked outcome to monitor ongoing work for the owner",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["title"]
        }),
    )
}

fn tool_close_outcome() -> ToolDescriptor {
    desc(
        "CloseOutcome",
        "outcome",
        "Close an active tracked outcome with a completion summary",
        json!({
            "type": "object",
            "properties": {
                "outcomeId": { "type": "string" },
                "closeSummary": { "type": "string" }
            },
            "required": ["outcomeId"]
        }),
    )
}

fn tool_create_todo() -> ToolDescriptor {
    desc(
        "CreateTodo",
        "outcome",
        "Create a user todo item explicitly requested by the owner in this channel",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "description": { "type": "string" },
                "dueAt": { "type": "string", "description": "Optional RFC3339 due timestamp" },
                "urgency": { "type": "string", "enum": ["low", "normal", "high"] }
            },
            "required": ["title"]
        }),
    )
}

fn tool_suggest_todo() -> ToolDescriptor {
    desc(
        "SuggestTodo",
        "outcome",
        "Suggest a follow-up todo item for the owner to accept or dismiss",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "description": { "type": "string" },
                "dueAt": { "type": "string", "description": "Optional RFC3339 due timestamp" },
                "urgency": { "type": "string", "enum": ["low", "normal", "high"] }
            },
            "required": ["title"]
        }),
    )
}

fn tool_list_group_tasks() -> ToolDescriptor {
    desc(
        "ListGroupTasks",
        "group",
        "List tasks on the current group's task board",
        json!({
            "type": "object",
            "properties": {
                "includeClosed": { "type": "boolean" }
            }
        }),
    )
}

fn tool_create_group_task() -> ToolDescriptor {
    desc(
        "CreateGroupTask",
        "group",
        "Create a new task on the current group's task board",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "description": { "type": "string" },
                "parentNumber": { "type": "integer" },
                "assignTo": { "type": "string", "description": "'me', 'none', or a member bot UUID" }
            },
            "required": ["title"]
        }),
    )
}

fn tool_claim_group_task() -> ToolDescriptor {
    desc(
        "ClaimGroupTask",
        "group",
        "Claim an open task on the current group's task board before working on it",
        json!({
            "type": "object",
            "properties": {
                "number": { "type": "integer", "description": "Task number on the group board" },
                "expectedRevision": { "type": "integer" }
            },
            "required": ["number"]
        }),
    )
}

fn tool_update_group_task() -> ToolDescriptor {
    desc(
        "UpdateGroupTask",
        "group",
        "Update status or note of a claimed group task",
        json!({
            "type": "object",
            "properties": {
                "number": { "type": "integer" },
                "status": { "type": "string", "enum": ["open", "in_progress", "done", "blocked", "cancelled"] },
                "note": { "type": "string" },
                "expectedRevision": { "type": "integer" }
            },
            "required": ["number", "status"]
        }),
    )
}

fn tool_report_group_work() -> ToolDescriptor {
    desc(
        "ReportGroupWork",
        "group",
        "Report completion or status of a delegated coordinated group task",
        json!({
            "type": "object",
            "properties": {
                "taskNumber": { "type": "integer" },
                "status": { "type": "string", "enum": ["done", "blocked", "in_progress"] },
                "evidence": { "type": "string" },
                "note": { "type": "string" }
            },
            "required": ["taskNumber", "status"]
        }),
    )
}

fn tool_delegate_group_work() -> ToolDescriptor {
    desc(
        "DelegateGroupWork",
        "group",
        "Coordinator only: delegate parallel subtasks to group member bots",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "assignments": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "botId": { "type": "string" },
                            "title": { "type": "string" },
                            "description": { "type": "string", "description": "Detailed task instructions for the assigned bot" }
                        },
                        "required": ["botId", "title"]
                    }
                }
            },
            "required": ["assignments"]
        }),
    )
}

fn tool_set_group_goal() -> ToolDescriptor {
    desc(
        "SetGroupGoal",
        "group",
        "Coordinator only: set or update the coordinated group's goal and stages",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "criteria": { "type": "string" },
                "stages": { "type": "array", "items": { "type": "string" } },
                "status": {
                    "type": "string",
                    "enum": ["drafting", "active", "paused", "complete", "stopped"]
                }
            },
            "required": ["title"]
        }),
    )
}

fn tool_review_group_stage() -> ToolDescriptor {
    desc(
        "ReviewGroupStage",
        "group",
        "Coordinator only: review a stage of the coordinated group goal",
        json!({
            "type": "object",
            "properties": {
                "stageIndex": { "type": "integer", "minimum": 0 },
                "verdict": { "type": "string", "enum": ["pass", "rework"] },
                "evidence": { "type": "string" },
                "reason": { "type": "string" }
            },
            "required": ["stageIndex", "verdict"]
        }),
    )
}

fn tool_update_group_memory() -> ToolDescriptor {
    desc(
        "UpdateGroupMemory",
        "group",
        "Coordinator only: update shared coordination memory notes for the group",
        json!({
            "type": "object",
            "properties": {
                "content": { "type": "string" }
            },
            "required": ["content"]
        }),
    )
}

fn tool_request_box_help() -> ToolDescriptor {
    desc(
        "request_box_help",
        "computer_control",
        "Ask the user to take over the cloud computer screen when a step requires manual interaction (e.g., CAPTCHA, 2FA, QR login, or visual verification).",
        json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "Clear explanation of what you need the user to do on the cloud computer screen"
                }
            },
            "required": ["reason"]
        }),
    )
}

fn tool_update_computer_network_policy() -> ToolDescriptor {
    desc(
        "UpdateComputerNetworkPolicy",
        "computer_control",
        "Propose a private LAN firewall policy update for the bot's cloud computer (triggers user approval before taking effect).",
        json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["lan", "allowlist"],
                    "description": "Requested private network mode"
                },
                "rules": {
                    "type": "array",
                    "description": "Private CIDR + TCP port range rules to allow",
                    "items": {
                        "type": "object",
                        "properties": {
                            "cidr": { "type": "string" },
                            "portStart": { "type": "integer", "minimum": 1, "maximum": 65535 },
                            "portEnd": { "type": "integer", "minimum": 1, "maximum": 65535 },
                            "description": { "type": "string" }
                        },
                        "required": ["cidr", "portStart", "portEnd"]
                    }
                },
                "computerId": {
                    "type": "string",
                    "description": "Optional target cloud computer UUID"
                }
            },
            "required": ["mode"]
        }),
    )
}

fn tool_list_machines() -> ToolDescriptor {
    desc(
        "ListMachines",
        "computer_control",
        "List host desktop/mobile machines connected by the owner.",
        json!({ "type": "object", "properties": {} }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dm_ctx() -> InternalToolTurnContext {
        InternalToolTurnContext {
            bot_id: Uuid::now_v7(),
            is_primary_bot: true,
            run_id: Some(Uuid::now_v7()),
            channel_id: Some(Uuid::now_v7()),
            channel_kind: Some(ChannelKind::BotDm),
            group_mode: None,
            is_group_coordinator: false,
            run_origin: "user".to_owned(),
            is_subagent: false,
            subagent_type: None,
            is_silent_digest: false,
            user_message_id: None,
        }
    }

    #[test]
    fn dm_main_bot_receives_create_agent_with_valid_schema_and_no_group_tools() {
        let tools = build_internal_tool_descriptors(&sample_dm_ctx());
        let create_agent = tools
            .iter()
            .find(|t| t.name == "CreateAgent")
            .expect("CreateAgent must be exposed in foreground DM");
        assert_eq!(create_agent.parameters["type"], "object");
        assert!(create_agent.parameters["properties"]["name"].is_object());
        let get_token_usage = tools
            .iter()
            .find(|t| t.name == "GetTokenUsage")
            .expect("GetTokenUsage must be exposed to primary bot in foreground DM");
        assert_eq!(get_token_usage.parameters["type"], "object");
        assert!(get_token_usage.parameters["properties"]["period"].is_object());
        assert!(get_token_usage.parameters["properties"]["tzOffsetMinutes"].is_object());
        assert!(tools.iter().any(|t| t.name == "CreateBotShareJson"));
        let update_avatar = tools
            .iter()
            .find(|t| t.name == "UpdateAvatar")
            .expect("UpdateAvatar must be exposed in foreground DM");
        assert!(update_avatar.parameters["properties"]["crop"].is_object());
        assert!(update_avatar.parameters["properties"]["url"].is_object());
        assert!(update_avatar.parameters["properties"]["path"].is_object());
        assert!(!tools.iter().any(|t| t.name == "ListGroupTasks"));
        assert!(!tools.iter().any(|t| t.name == "DelegateGroupWork"));

        // Primary bot in scheduled routine receives GetTokenUsage (read-only) but not CreateAgent
        let mut routine_ctx = sample_dm_ctx();
        routine_ctx.run_origin = "routine".to_owned();
        let routine_tools = build_internal_tool_descriptors(&routine_ctx);
        assert!(routine_tools.iter().any(|t| t.name == "GetTokenUsage"));
        assert!(!routine_tools.iter().any(|t| t.name == "CreateAgent"));

        // Curation background turn does NOT receive GetTokenUsage
        let mut curation_ctx = sample_dm_ctx();
        curation_ctx.run_origin = "curation".to_owned();
        assert!(
            !build_internal_tool_descriptors(&curation_ctx)
                .iter()
                .any(|t| t.name == "GetTokenUsage")
        );

        // Non-primary bot MUST NOT receive CreateAgent or GetTokenUsage
        let mut secondary_ctx = sample_dm_ctx();
        secondary_ctx.is_primary_bot = false;
        let secondary_tools = build_internal_tool_descriptors(&secondary_ctx);
        assert!(!secondary_tools.iter().any(|t| t.name == "CreateAgent"));
        assert!(!secondary_tools.iter().any(|t| t.name == "GetTokenUsage"));
        assert!(secondary_tools.iter().any(|t| t.name == "ListAgents"));

        // Guidance uses progressive category disclosure (`<available_tool_categories>` + `DiscoverTools`)
        let primary_guidance = render_platform_tool_guidance(&sample_dm_ctx(), false, false);
        assert!(primary_guidance.contains("<available_tool_categories>"));
        assert!(primary_guidance.contains("DiscoverTools"));
        assert!(primary_guidance.contains("`workspace_admin`"));
        assert!(primary_guidance.contains("`profile_config`"));
        assert!(primary_guidance.contains("query real workspace token usage"));
        assert!(!primary_guidance.contains("`browser`"));

        let primary_with_sandbox = render_platform_tool_guidance(&sample_dm_ctx(), true, false);
        assert!(primary_with_sandbox.contains("`browser`"));
        assert!(primary_with_sandbox.contains("`desktop`"));

        let secondary_guidance = render_platform_tool_guidance(&secondary_ctx, false, false);
        assert!(secondary_guidance.contains("<available_tool_categories>"));
        assert!(!secondary_guidance.contains("query real workspace token usage"));

        // Progressive plan keeps step-1 direct tools minimal (only ReadChannelAttachment)
        // and groups remaining tools into categorized lazy bundles
        let plan = build_internal_tool_plan(&sample_dm_ctx());
        assert_eq!(plan.direct_tools.len(), 1);
        assert_eq!(plan.direct_tools[0].name, "ReadChannelAttachment");
        let cat_ids: Vec<&str> = plan.lazy_categories.iter().map(|c| c.id).collect();
        assert_eq!(
            cat_ids,
            vec![
                "memory",
                "workspace_admin",
                "profile_config",
                "collaboration",
                "tasks_ui",
                "computer_control"
            ]
        );
        assert!(!plan.direct_tools.iter().any(|t| t.name == "UpdateAvatar"));
        let all = plan.all_tools();
        assert!(all.len() > 20);
        assert!(all.iter().any(|t| t.name == "request_box_help"));
        assert!(all.iter().any(|t| t.name == "UpdateComputerNetworkPolicy"));
        assert!(all.iter().any(|t| t.name == "ListMachines"));
    }

    #[test]
    fn subagent_and_silent_digest_strip_parent_only_tools() {
        let mut sub_ctx = sample_dm_ctx();
        sub_ctx.is_subagent = true;
        sub_ctx.subagent_type = Some("executor".to_owned());
        let sub_tools = build_internal_tool_descriptors(&sub_ctx);
        assert!(!sub_tools.iter().any(|t| t.name == "CreateAgent"));
        assert!(!sub_tools.iter().any(|t| t.name == "GetTokenUsage"));
        assert!(!sub_tools.iter().any(|t| t.name == "UpdateProfile"));
        assert!(!sub_tools.iter().any(|t| t.name == "UpdateAvatar"));
        assert!(sub_tools.iter().any(|t| t.name == "RecallMemory"));

        let mut zero_ctx = sub_ctx.clone();
        zero_ctx.subagent_type = Some("videoReview".to_owned());
        assert!(build_internal_tool_descriptors(&zero_ctx).is_empty());

        let mut digest_ctx = sample_dm_ctx();
        digest_ctx.is_silent_digest = true;
        let digest_tools = build_internal_tool_descriptors(&digest_ctx);
        assert_eq!(digest_tools.len(), 2);
        assert!(!digest_tools.iter().any(|t| t.name == "CreateAgent"));
        assert!(!digest_tools.iter().any(|t| t.name == "GetTokenUsage"));
    }

    #[test]
    fn coordinated_group_stratifies_coordinator_vs_member_tools() {
        let mut member_ctx = sample_dm_ctx();
        member_ctx.channel_kind = Some(ChannelKind::Group);
        member_ctx.group_mode = Some(GroupMode::Coordinated);
        member_ctx.is_group_coordinator = false;
        let member_tools = build_internal_tool_descriptors(&member_ctx);
        assert!(member_tools.iter().any(|t| t.name == "ReportGroupWork"));
        assert!(!member_tools.iter().any(|t| t.name == "DelegateGroupWork"));

        let mut coord_ctx = member_ctx;
        coord_ctx.is_group_coordinator = true;
        let coord_tools = build_internal_tool_descriptors(&coord_ctx);
        assert!(coord_tools.iter().any(|t| t.name == "DelegateGroupWork"));
        assert!(coord_tools.iter().any(|t| t.name == "SetGroupGoal"));
    }

    #[tokio::test]
    async fn bot_deletion_is_never_exposed_or_callable_via_internal_tools() {
        let dm_tools = build_internal_tool_descriptors(&sample_dm_ctx());
        assert!(
            dm_tools
                .iter()
                .all(|t| !botseat_core::library::is_forbidden_bot_delete_tool_name(&t.name))
        );

        let guidance = render_platform_tool_guidance(&sample_dm_ctx(), false, false);
        assert!(guidance.contains("Deleting a bot is strictly a manual action"));
        assert!(guidance.contains("custom photo avatar"));

        let client = InternalToolsHttpClient::new("http://127.0.0.1:9".to_owned(), None);
        let err = client
            .call_tool(
                &sample_dm_ctx(),
                "DeleteAgent",
                &json!({ "botId": Uuid::nil() }),
            )
            .await
            .expect_err("DeleteAgent must be refused client-side");
        assert_eq!(err.code(), "bot_delete_tool_forbidden");
    }

    #[test]
    fn rich_output_guidance_injects_only_in_foreground_dm_and_group_non_voice_turns() {
        let dm = sample_dm_ctx();
        let g = render_rich_output_guidance(&dm, false, false);
        assert!(g.contains("```chart"));
        assert!(g.contains("```datatable"));
        assert!(!g.contains("html-preview"));

        let g_with_html = render_rich_output_guidance(&dm, false, true);
        assert!(g_with_html.contains("html-preview"));

        // Group foreground allowed
        let mut group = sample_dm_ctx();
        group.channel_kind = Some(ChannelKind::Group);
        assert!(!render_rich_output_guidance(&group, false, false).is_empty());

        // Excluded: voice turn in DM or group
        assert!(render_rich_output_guidance(&dm, true, false).is_empty());
        assert!(render_rich_output_guidance(&group, true, false).is_empty());

        // Excluded: external_dm, agent_dm, unknown channel
        for kind in [
            Some(ChannelKind::ExternalDm),
            Some(ChannelKind::AgentDm),
            None,
        ] {
            let mut c = sample_dm_ctx();
            c.channel_kind = kind;
            assert!(render_rich_output_guidance(&c, false, false).is_empty());
        }

        // Excluded: silent digest, subagent, background automation origins
        let mut digest = sample_dm_ctx();
        digest.is_silent_digest = true;
        assert!(render_rich_output_guidance(&digest, false, false).is_empty());

        let mut sub = sample_dm_ctx();
        sub.is_subagent = true;
        assert!(render_rich_output_guidance(&sub, false, false).is_empty());

        for origin in ["routine", "curation", "automation", "voice_digest_silent"] {
            let mut bg = sample_dm_ctx();
            bg.run_origin = origin.to_owned();
            assert!(render_rich_output_guidance(&bg, false, false).is_empty());
        }
    }
}
