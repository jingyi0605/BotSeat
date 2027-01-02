//! Unified Read/Write tiered tool approval gate (`FP-075`, Requirement 9.4).
//!
//! Policy matrix:
//! - Read-only tools (`readOnlyHint == true`, OpenAPI `GET`/`HEAD`, or `ToolRisk::Read`) -> default `Allow`;
//! - Write/unknown tools (OpenAPI `POST`/`PUT`/`PATCH`/`DELETE` or non-readonly MCP/Pipedream/Composio)
//!   -> default `Ask` (requires owner approval card in `approval_requests`);
//! - Per-tool user overrides allow switching any tool to `Allow` or `Block`;
//! - Email / external messaging outbound tools ALWAYS remain forced through the External Draft card;
//! - All invocations remain subject to `HostOnlyToolSet` and `EnterprisePluginPolicyHook`.

use std::collections::BTreeMap;

use botseat_core::{
    CoreError, EnterprisePluginPolicyHook, PluginPolicyAction, PluginPolicyRequest, SpaceType,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::host_gate::{DiscoveredMcpTool, ToolInvocationContext, enforce_tool_invocation_gate};
use crate::manifest::PluginConnectorDef;

/// User-configurable per-tool approval mode stored in `plugin_connections.config.tool_permissions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolPermissionMode {
    #[default]
    Default,
    Allow,
    Ask,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGateDecision {
    /// Proceed immediately with execution.
    Allow,
    /// Must create an `approval_requests` card and await owner confirmation.
    RequireApproval {
        reason: String,
        tool_id: String,
        is_destructive: bool,
    },
    /// Must route through the External Draft review card (`ExternalDraftService`).
    RequireExternalDraft { platform: String, tool_id: String },
}

#[derive(Debug, Clone, Default)]
pub struct ToolPermissionGate {
    /// Per-tool user overrides keyed by canonical tool_id (or tool_name).
    pub overrides: BTreeMap<String, ToolPermissionMode>,
}

impl ToolPermissionGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_mode(&mut self, tool_id: impl Into<String>, mode: ToolPermissionMode) {
        let id = tool_id.into();
        if mode == ToolPermissionMode::Default {
            self.overrides.remove(&id);
        } else {
            self.overrides.insert(id, mode);
        }
    }

    pub fn mode_of(&self, tool_id: &str, tool_name: &str) -> ToolPermissionMode {
        if let Some(&mode) = self.overrides.get(tool_id) {
            return mode;
        }
        if let Some(&mode) = self.overrides.get(tool_name) {
            return mode;
        }
        if let Some((plugin_key, _)) = tool_id.split_once(':')
            && let Some(&mode) = self.overrides.get(&format!("{plugin_key}:*"))
        {
            return mode;
        }
        ToolPermissionMode::Default
    }

    /// Evaluate all security layers in order:
    /// 1. `EnterprisePluginPolicyHook`
    /// 2. `HostOnlyToolSet` + `research_readonly` gate
    /// 3. External draft enforcement for email/external-message sending tools
    /// 4. Per-tool `Allow`/`Ask`/`Block` or default Read=`Allow` / Write=`Ask`.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        &self,
        enterprise_hook: &dyn EnterprisePluginPolicyHook,
        space_type: SpaceType,
        enterprise_id: Option<String>,
        user_id: &str,
        plugin_key: &str,
        connector: Option<&PluginConnectorDef>,
        discovered: &[DiscoveredMcpTool],
        tool_id: &str,
        tool: &DiscoveredMcpTool,
        context: ToolInvocationContext,
    ) -> Result<ToolGateDecision, CoreError> {
        // 1. Enterprise space policy
        let policy_req = PluginPolicyRequest::new(
            space_type,
            enterprise_id,
            user_id,
            Some(plugin_key.to_owned()),
            PluginPolicyAction::InvokeTool,
        );
        enterprise_hook.authorize(&policy_req)?;

        // 2. Host-only isolation & research_readonly gate
        enforce_tool_invocation_gate(connector, discovered, &tool.name, context)?;

        // 3. Email & external messaging outbound tools ALWAYS require External Draft review
        if is_external_outbound_message_tool(plugin_key, &tool.name, connector) {
            let platform = connector
                .and_then(|c| c.drafts.as_ref().map(|d| d.platform.clone()))
                .or_else(|| {
                    connector.and_then(|c| c.messaging.as_ref().map(|m| m.platform.clone()))
                })
                .unwrap_or_else(|| "email".to_owned());
            return Ok(ToolGateDecision::RequireExternalDraft {
                platform,
                tool_id: tool_id.to_owned(),
            });
        }

        // 4. Per-tool override or tiered read/write default
        let mode = self.mode_of(tool_id, &tool.name);
        let is_destructive = tool
            .annotations
            .as_ref()
            .and_then(|a| a.destructive_hint)
            .unwrap_or(false)
            || matches!(tool.risk, Some(crate::manifest::ToolRisk::Destructive));

        match mode {
            ToolPermissionMode::Block => Err(CoreError::forbidden(
                "plugin_tool_blocked",
                format!("Tool '{}' is blocked by user permission policy", tool.name),
            )),
            ToolPermissionMode::Allow => Ok(ToolGateDecision::Allow),
            ToolPermissionMode::Ask => Ok(ToolGateDecision::RequireApproval {
                reason: format!("Tool '{}' requires explicit owner approval", tool.name),
                tool_id: tool_id.to_owned(),
                is_destructive,
            }),
            ToolPermissionMode::Default => {
                // Spec 010.5 (`FP-101`), Spec 010.7, & Spec 010.8: follow original personal-account
                // send/reaction behavior without adding extra approval gates the original did not
                // have (enterprise policy, HostOnlyToolSet, research_readonly, READ_ONLY mode, and
                // explicit user Ask/Block overrides still apply).
                if tool.is_read_only()
                    || matches!(plugin_key, "whatsapp" | "signal" | "slack-stealth")
                {
                    Ok(ToolGateDecision::Allow)
                } else {
                    Ok(ToolGateDecision::RequireApproval {
                        reason: format!(
                            "Write tool '{}' defaults to Ask approval until switched to Allow",
                            tool.name
                        ),
                        tool_id: tool_id.to_owned(),
                        is_destructive,
                    })
                }
            }
        }
    }
}

fn is_external_outbound_message_tool(
    plugin_key: &str,
    tool_name: &str,
    connector: Option<&PluginConnectorDef>,
) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    if connector.and_then(|c| c.drafts.as_ref()).is_some()
        && (lower.contains("send_email") || lower.contains("send_mail"))
    {
        return true;
    }
    matches!(plugin_key, "email" | "gmail" | "outlook")
        && (lower.contains("send_email") || lower.contains("send_mail"))
}
