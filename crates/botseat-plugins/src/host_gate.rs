//! Single-source-of-truth host-only tool isolation fence (`FP-072`, Requirement 3).
//!
//! Guarantees that `HostOnlyToolSet ∩ BotVisibleTools == ∅` and rejects any direct
//! non-host invocation of host-only tools as well as write tools in `research_readonly` contexts.
//! Note: `readOnlyHint` is strictly for tool filtering / default risk tagging and is never
//! relied upon as a standalone security boundary.

use std::collections::BTreeSet;

use botseat_core::CoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::manifest::{PluginConnectorDef, ToolRisk};

/// Discovered MCP tool descriptor returned by `tools/list` or declared in manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredMcpTool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub risk: Option<ToolRisk>,
    #[serde(default)]
    pub annotations: Option<McpToolAnnotations>,
    #[serde(default, rename = "_meta")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    #[serde(default)]
    pub read_only_hint: Option<bool>,
    #[serde(default)]
    pub destructive_hint: Option<bool>,
    #[serde(default)]
    pub idempotent_hint: Option<bool>,
    #[serde(default)]
    pub open_world_hint: Option<bool>,
}

impl DiscoveredMcpTool {
    /// Returns true if the tool explicitly declares `_meta.hostOnly == true` or
    /// `_meta["botseat/hostOnly"] == true`.
    pub fn has_host_only_meta(&self) -> bool {
        let Some(meta) = self.meta.as_ref().and_then(Value::as_object) else {
            return false;
        };
        meta.get("hostOnly").and_then(Value::as_bool) == Some(true)
            || meta.get("botseat/hostOnly").and_then(Value::as_bool) == Some(true)
    }

    /// Returns true if the tool is annotated as read-only (`annotations.readOnlyHint == true`
    /// or `risk == Some(ToolRisk::Read)`).
    pub fn is_read_only(&self) -> bool {
        if let Some(ann) = &self.annotations
            && let Some(ro) = ann.read_only_hint
        {
            return ro;
        }
        matches!(self.risk, Some(ToolRisk::Read))
    }
}

/// Complete set of host-only tools collected for a connector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostOnlyToolSet {
    pub all_host_tools: BTreeSet<String>,
    pub device_link_tools: BTreeSet<String>,
}

impl HostOnlyToolSet {
    pub fn contains(&self, tool_name: &str) -> bool {
        self.all_host_tools.contains(tool_name)
    }

    pub fn is_device_link_tool(&self, tool_name: &str) -> bool {
        self.device_link_tools.contains(tool_name)
    }
}

/// Caller context for tool invocation gate checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolInvocationContext {
    /// Trusted internal host subsystem (poller, draft service, notification dispatcher, device link).
    HostSubsystem,
    /// Normal Bot or subagent execution context.
    BotAgent,
    /// Read-only research subagent thread (`research_readonly`).
    ResearchReadOnly,
}

/// Verify that no tool name occupies two distinct host-only roles on the same connector.
pub fn validate_host_tool_roles_unique(conn: &PluginConnectorDef) -> Result<(), CoreError> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut register = |role: &str, name: &str| -> Result<(), CoreError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Host-only role '{role}' tool name must not be empty"),
            ));
        }
        if !seen.insert(trimmed.to_owned()) {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!(
                    "Host-only tool '{trimmed}' cannot occupy multiple host roles (conflict on '{role}')"
                ),
            ));
        }
        Ok(())
    };

    if let Some(ev) = &conn.events {
        register("events.pollTool", &ev.poll_tool)?;
    }
    if let Some(drafts) = &conn.drafts {
        register("drafts.tool", &drafts.tool)?;
    }
    if let Some(notif) = &conn.notifications {
        register("notifications.deliverTool", &notif.deliver_tool)?;
    }
    if let Some(msg) = &conn.messaging {
        register("messaging.inbound.pollTool", &msg.inbound.poll_tool)?;
        register("messaging.outbound.deliverTool", &msg.outbound.deliver_tool)?;
    }
    if let Some(dl) = &conn.device_link {
        register("deviceLink.startTool", &dl.start_tool)?;
        register("deviceLink.finishTool", &dl.finish_tool)?;
        register("deviceLink.statusTool", &dl.status_tool)?;
        register("deviceLink.cancelTool", &dl.cancel_tool)?;
        register("deviceLink.removeTool", &dl.remove_tool)?;
    }
    if let Some(st) = &conn.storage {
        register("storage.listEntriesTool", &st.list_entries_tool)?;
        register("storage.fetchFileTool", &st.fetch_file_tool)?;
        if let Some(t) = &st.list_roots_tool {
            register("storage.listRootsTool", t)?;
        }
        if let Some(t) = &st.search_tool {
            register("storage.searchTool", t)?;
        }
        if let Some(t) = &st.thumbnail_tool {
            register("storage.thumbnailTool", t)?;
        }
        if let Some(t) = &st.resolve_ancestors_tool {
            register("storage.resolveAncestorsTool", t)?;
        }
        if let Some(t) = &st.upload_file_tool {
            register("storage.uploadFileTool", t)?;
        }
        if let Some(t) = &st.mkdir_tool {
            register("storage.mkdirTool", t)?;
        }
        if let Some(t) = &st.move_tool {
            register("storage.moveTool", t)?;
        }
        if let Some(t) = &st.delete_tool {
            register("storage.deleteTool", t)?;
        }
    }

    Ok(())
}

/// Collect the complete set of host-only tools from connector declarations and discovered MCP tools.
pub fn collect_host_tools(
    conn: Option<&PluginConnectorDef>,
    discovered: &[DiscoveredMcpTool],
) -> HostOnlyToolSet {
    let mut set = HostOnlyToolSet::default();

    if let Some(c) = conn {
        if let Some(ev) = &c.events {
            set.all_host_tools.insert(ev.poll_tool.clone());
        }
        if let Some(drafts) = &c.drafts {
            set.all_host_tools.insert(drafts.tool.clone());
        }
        if let Some(notif) = &c.notifications {
            set.all_host_tools.insert(notif.deliver_tool.clone());
        }
        if let Some(msg) = &c.messaging {
            set.all_host_tools.insert(msg.inbound.poll_tool.clone());
            set.all_host_tools.insert(msg.outbound.deliver_tool.clone());
        }
        if let Some(dl) = &c.device_link {
            for t in [
                &dl.start_tool,
                &dl.finish_tool,
                &dl.status_tool,
                &dl.cancel_tool,
                &dl.remove_tool,
            ] {
                set.device_link_tools.insert(t.clone());
                set.all_host_tools.insert(t.clone());
            }
        }
        if let Some(st) = &c.storage {
            set.all_host_tools.insert(st.list_entries_tool.clone());
            set.all_host_tools.insert(st.fetch_file_tool.clone());
            for opt in [
                &st.list_roots_tool,
                &st.search_tool,
                &st.thumbnail_tool,
                &st.resolve_ancestors_tool,
                &st.upload_file_tool,
                &st.mkdir_tool,
                &st.move_tool,
                &st.delete_tool,
            ]
            .into_iter()
            .flatten()
            {
                set.all_host_tools.insert(opt.clone());
            }
        }
        for declared in &c.tools {
            if declared.host_only {
                set.all_host_tools.insert(declared.name.clone());
            }
        }
    }

    for tool in discovered {
        if tool.has_host_only_meta() {
            set.all_host_tools.insert(tool.name.clone());
        }
    }

    set
}

/// Filter discovered tools down to the Bot-visible snapshot, removing every host-only tool.
pub fn filter_bot_visible_tools(
    conn: Option<&PluginConnectorDef>,
    discovered: &[DiscoveredMcpTool],
) -> Vec<DiscoveredMcpTool> {
    let host_tools = collect_host_tools(conn, discovered);
    discovered
        .iter()
        .filter(|t| !host_tools.contains(&t.name))
        .cloned()
        .collect()
}

/// Enforce both the host-only isolation gate and the `research_readonly` filter at invocation time.
pub fn enforce_tool_invocation_gate(
    conn: Option<&PluginConnectorDef>,
    discovered: &[DiscoveredMcpTool],
    tool_name: &str,
    context: ToolInvocationContext,
) -> Result<(), CoreError> {
    let host_tools = collect_host_tools(conn, discovered);

    if context == ToolInvocationContext::HostSubsystem {
        return Ok(());
    }

    // 1. Hard block on deviceLink host tools -> 403 plugin_host_tool_unsupported
    if host_tools.is_device_link_tool(tool_name) {
        return Err(CoreError::forbidden(
            "plugin_host_tool_unsupported",
            format!("Host device-link tool '{tool_name}' cannot be invoked by bots"),
        ));
    }

    // 2. Hard block on all other host-only tools -> 404 plugin_tool_not_found
    if host_tools.contains(tool_name) {
        return Err(CoreError::not_found(
            "plugin_tool_not_found",
            format!("Plugin tool '{tool_name}' is not available"),
        ));
    }

    // 3. Tool must exist in the Bot-visible snapshot
    let Some(tool) = discovered.iter().find(|t| t.name == tool_name) else {
        return Err(CoreError::not_found(
            "plugin_tool_not_found",
            format!("Plugin tool '{tool_name}' is not available"),
        ));
    };

    // 4. Research read-only subagent filtering
    if context == ToolInvocationContext::ResearchReadOnly && !tool.is_read_only() {
        return Err(CoreError::forbidden(
            "readonly_mcp_tool_required",
            format!(
                "Tool '{tool_name}' is not read-only and cannot be called in research_readonly context"
            ),
        ));
    }

    Ok(())
}
