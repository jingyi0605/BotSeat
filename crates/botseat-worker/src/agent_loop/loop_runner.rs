//! Multi-turn worker-side `NativeAgentLoop` with dynamic tool catalog (`none` auto-hiding),
//! argument normalization, output token budget trimming, `<untrusted_tool_output>` fencing,
//! real `reqwest` `WebFetch`, pluggable `WebSearchProvider`, interruption settlement,
//! `END_TURN_HOLD_LIMIT = 2`, and PG17 `run_items` persistence (`FP-048`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::enums::RunItemKind;
use botseat_core::models::RunItem;
use botseat_core::new_uuid_v7;
use botseat_core::prompt_sections::{
    MAX_REPLAY_TOOL_OUTPUT_CHARS, bound_replay_tool_output, bound_tool_output_chars,
    repair_lenient_tool_arguments,
};
use botseat_core::sandbox::{
    DEFAULT_AWAIT_SHELL_BLOCK_MS, EndTurnHoldTracker, MAX_AWAIT_SHELL_BLOCK_MS,
    SandboxAwaitShellRequest, SandboxExecRequest, SandboxFsOp, SettledToolCall, ToolCallRecord,
    compute_output_token_budget, normalize_tool_arguments, settle_interrupted_tool_calls,
    wrap_untrusted_tool_output,
};
use botseat_core::subagent::{is_task_tool_enabled, is_task_tool_enabled_in_namespace};
use botseat_core::tool_contracts::{
    ToolContractRegistry, canonical_json_string, is_strictly_read_only_tool, sha256_short_hex,
};
use botseat_db::RuntimeRepo;
use botseat_messaging::web_tools::html_to_markdown;
use botseat_messaging::{MessageImage, inspect_image_for_vision};
use chrono::Utc;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use crate::plugins::PluginToolBridge;
use crate::sandbox::{
    AgentHomeStore, GUI_RESOURCE_LOCK_NS, PgAdvisoryResourceGuard, SHARED_FILE_WRITE_LOCK_NS,
    SandboxExecutionDriver, SandboxInstanceHandle, WORKSPACE_ARCHIVE_LOCK_NS,
    resolve_task_scoped_path,
};

const WEB_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const WEB_FETCH_MAX_RAW_BYTES: usize = 2 * 1024 * 1024;
const WEB_FETCH_MAX_TEXT_CHARS: usize = 48 * 1024;
/// Retain up to 8 tool-returned images within a single turn before pruning older ones so normal
/// multi-step visual inspection never mutates earlier messages mid-loop and busts the KV cache.
const MAX_IN_TURN_TOOL_IMAGES: usize = 8;
pub const FIND_TOOLS_NAME: &str = "FindTools";
pub const CALL_TOOL_NAME: &str = "CallTool";
/// Backwards-compatible alias pointing to `FindTools`.
pub const DISCOVER_TOOLS_NAME: &str = FIND_TOOLS_NAME;

pub fn default_tool_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    pub name: String,
    pub namespace: String,
    pub description: String,
    #[serde(default = "default_tool_parameters")]
    pub parameters: Value,
    pub requires_sandbox: bool,
    pub untrusted_output: bool,
}

/// Metadata for a Tier 3 dynamic namespace (builtin or MCP).
#[derive(Debug, Clone)]
pub struct DynamicNamespaceMeta {
    pub source: String,
    pub status: String,
    pub status_message: Option<String>,
    pub description: String,
}

/// Static three-tier tool catalog (`Spec 004.2`):
/// - `static_tools`: immutable Tier 1 direct tools exposed in top-level `tools`
/// - `lazy_namespaces`: Tier 2/3 dynamic namespaces queried via `FindTools` and invoked via `CallTool`
///   without EVER mutating top-level `tools` mid-turn or mid-epoch.
#[derive(Debug, Clone, Default)]
pub struct DynamicToolCatalog {
    static_tools: Vec<ToolDescriptor>,
    lazy_namespaces: BTreeMap<String, Vec<ToolDescriptor>>,
    lazy_namespace_meta: BTreeMap<String, DynamicNamespaceMeta>,
    disabled_tools: BTreeSet<String>,
    enterprise_policy: Option<Arc<botseat_core::enterprise::EnterpriseRuntimePolicy>>,
    is_enterprise: bool,
}

fn tool_find_tools() -> ToolDescriptor {
    let reg = ToolContractRegistry::global();
    if let Some(c) = reg.contract(FIND_TOOLS_NAME) {
        return ToolDescriptor {
            name: c.name.clone(),
            namespace: "core".into(),
            description: c.description.clone(),
            parameters: c.input_schema.clone(),
            requires_sandbox: false,
            untrusted_output: false,
        };
    }
    ToolDescriptor {
        name: FIND_TOOLS_NAME.into(),
        namespace: "core".into(),
        description: "Discover full parameter schemas for dynamic namespaces or tools without mutating top-level tools.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "namespace": { "type": "string" },
                "toolName": { "type": "string" },
                "query": { "type": "string" }
            }
        }),
        requires_sandbox: false,
        untrusted_output: false,
    }
}

fn tool_call_tool() -> ToolDescriptor {
    let reg = ToolContractRegistry::global();
    if let Some(c) = reg.contract(CALL_TOOL_NAME) {
        return ToolDescriptor {
            name: c.name.clone(),
            namespace: "core".into(),
            description: c.description.clone(),
            parameters: c.input_schema.clone(),
            requires_sandbox: false,
            untrusted_output: false,
        };
    }
    ToolDescriptor {
        name: CALL_TOOL_NAME.into(),
        namespace: "core".into(),
        description: "Invoke any tool in a dynamic namespace ('builtin', 'browser', 'desktop', 'group_ops', 'enterprise', or MCP namespace).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "namespace": { "type": "string" },
                "toolName": { "type": "string" },
                "arguments": { "type": "object" }
            },
            "required": ["namespace", "toolName"]
        }),
        requires_sandbox: false,
        untrusted_output: false,
    }
}

fn default_contract_tool(
    name: &str,
    namespace: &str,
    requires_sandbox: bool,
    untrusted_output: bool,
) -> ToolDescriptor {
    let reg = ToolContractRegistry::global();
    let contract = reg.contract(name).unwrap_or_else(|| {
        panic!("Default tool contract '{name}' missing from assets/tool_contracts.json")
    });
    ToolDescriptor {
        name: contract.name.clone(),
        namespace: namespace.to_owned(),
        description: contract.description.clone(),
        parameters: contract.input_schema.clone(),
        requires_sandbox,
        untrusted_output,
    }
}

impl DynamicToolCatalog {
    /// Build the default static Tier 1 + Tier 3 browser/desktop catalog strictly from the
    /// single-source-of-truth `ToolContractRegistry::global()` (`Spec 004.2` §3.1).
    pub fn with_defaults() -> Self {
        let mut catalog = Self {
            static_tools: vec![
                default_contract_tool("SendToUser", "core", false, false),
                default_contract_tool("WebFetch", "web", false, true),
                default_contract_tool("WebSearch", "web", false, true),
                default_contract_tool("Shell", "sandbox", true, false),
                default_contract_tool("ReadFile", "sandbox", true, false),
                default_contract_tool("WriteFile", "sandbox", true, false),
                default_contract_tool("ListDir", "sandbox", true, false),
            ],
            ..Self::default()
        };

        let browser_names = [
            "browser_navigate",
            "browser_navigate_back",
            "browser_tabs",
            "browser_snapshot",
            "browser_click",
            "browser_type",
            "browser_press_key",
            "browser_fill_form",
            "browser_select_option",
            "browser_hover",
            "browser_drag",
            "browser_find",
            "browser_file_upload",
            "browser_handle_dialog",
            "browser_console_messages",
            "browser_wait_for",
            "browser_take_screenshot",
            "browser_run_code",
        ];
        catalog.register_lazy_category(
            "browser",
            "Control the cloud computer sandbox browser (all 18 CDP tools: navigate, back, tabs, snapshot, click, type, press_key, fill_form, select_option, hover, drag, find, file_upload, handle_dialog, console_messages, wait_for, take_screenshot, run_code).",
            browser_names
                .into_iter()
                .map(|n| default_contract_tool(n, "browser", true, true))
                .collect(),
        );

        catalog.register_lazy_category(
            "sandbox",
            "Poll, wait on, or check status of backgrounded Shell jobs on the cloud computer (AwaitShell).",
            vec![default_contract_tool("AwaitShell", "sandbox", true, false)],
        );

        catalog.register_lazy_category(
            "desktop",
            "Observe and control the cloud computer XFCE graphical desktop (Screenshot and Computer mouse/keyboard/app actions).",
            vec![
                default_contract_tool("Screenshot", "desktop", true, true),
                default_contract_tool("Computer", "desktop", true, true),
            ],
        );

        catalog
    }

    pub fn register_lazy_namespace(
        &mut self,
        namespace: impl Into<String>,
        tools: Vec<ToolDescriptor>,
    ) {
        self.register_lazy_category(namespace, "", tools);
    }

    pub fn register_lazy_category(
        &mut self,
        namespace: impl Into<String>,
        description: impl Into<String>,
        tools: Vec<ToolDescriptor>,
    ) {
        self.register_dynamic_namespace_with_status(
            namespace,
            "builtin",
            "ready",
            None,
            description,
            tools,
        );
    }

    /// Register a dynamic namespace (builtin or MCP) including non-ready connection statuses.
    pub fn register_dynamic_namespace_with_status(
        &mut self,
        namespace: impl Into<String>,
        source: impl Into<String>,
        status: impl Into<String>,
        status_message: Option<String>,
        description: impl Into<String>,
        mut tools: Vec<ToolDescriptor>,
    ) {
        let ns = namespace.into();
        let status_str = status.into();
        if status_str == "ready" && tools.is_empty() {
            self.lazy_namespaces.remove(&ns);
            self.lazy_namespace_meta.remove(&ns);
            return;
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        self.lazy_namespace_meta.insert(
            ns.clone(),
            DynamicNamespaceMeta {
                source: source.into(),
                status: status_str,
                status_message,
                description: description.into(),
            },
        );
        self.lazy_namespaces.insert(ns, tools);
    }

    /// Remove a lazy category before constructing the immutable turn tool catalog (e.g. hiding
    /// `browser` and `desktop` categories when running on `OsSandboxDriver`, `Spec 007.2`).
    pub fn remove_lazy_category(&mut self, namespace: &str) {
        self.lazy_namespaces.remove(namespace);
        self.lazy_namespace_meta.remove(namespace);
    }

    /// Pin the Epoch's globally disabled tool identifiers before constructing the immutable turn
    /// tool catalog (`Spec 005.3`). Never called mid-turn.
    pub fn set_disabled_tools(&mut self, disabled: BTreeSet<String>) {
        self.disabled_tools = disabled;
    }

    pub fn set_enterprise_policy(
        &mut self,
        policy: Option<Arc<botseat_core::enterprise::EnterpriseRuntimePolicy>>,
        is_enterprise: bool,
    ) {
        self.enterprise_policy = policy;
        self.is_enterprise = is_enterprise;
    }

    pub fn is_mcp_namespace(&self, namespace: &str) -> bool {
        self.lazy_namespace_meta
            .get(namespace)
            .is_some_and(|m| m.source == "mcp")
    }

    pub fn namespace_meta(&self, namespace: &str) -> Option<&DynamicNamespaceMeta> {
        self.lazy_namespace_meta.get(namespace)
    }

    /// Return all dynamic namespaces that have at least one eligible tool (or a non-ready MCP status).
    pub fn available_categories(
        &self,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> Vec<(String, String, usize)> {
        self.lazy_namespaces
            .iter()
            .filter_map(|(ns, tools)| {
                let meta = self.lazy_namespace_meta.get(ns);
                let non_ready_mcp = meta.is_some_and(|m| m.source == "mcp" && m.status != "ready");
                let count = tools
                    .iter()
                    .filter(|t| {
                        (sandbox_enabled || !t.requires_sandbox)
                            && allowed.is_none_or(|a| a.contains(&t.name))
                            && is_task_tool_enabled_in_namespace(&self.disabled_tools, ns, &t.name)
                    })
                    .count();
                if count == 0 && !non_ready_mcp {
                    return None;
                }
                let desc = meta.map(|m| m.description.clone()).unwrap_or_default();
                Some((ns.clone(), desc, count))
            })
            .collect()
    }

    fn matches_tool_name(&self, ns: &str, candidate: &str, requested: &str) -> bool {
        if candidate == requested {
            return true;
        }
        if !requested.contains(':')
            && self.is_mcp_namespace(ns)
            && let Some((prefix, bare)) = candidate.split_once(':')
            && bare == requested
            && (prefix == ns
                || prefix
                    .strip_prefix(ns)
                    .is_some_and(|rest| rest.starts_with('@')))
        {
            return true;
        }
        false
    }

    /// Find a dynamic tool by `(namespace, tool_name)` (or fallback by exact tool name if namespace is omitted).
    pub fn find_dynamic_tool(&self, namespace: &str, tool_name: &str) -> Option<&ToolDescriptor> {
        if !namespace.is_empty()
            && let Some(list) = self.lazy_namespaces.get(namespace)
            && let Some(found) = list
                .iter()
                .find(|t| self.matches_tool_name(namespace, &t.name, tool_name))
        {
            return Some(found);
        }
        self.lazy_namespaces
            .values()
            .flatten()
            .find(|t| t.name == tool_name)
    }

    /// Serve a `FindTools` lookup entirely via tail `tool_result` without EVER modifying top-level `tools`.
    /// Returns `(json_text, Option<(delivered_namespace, namespace_sha)>)`.
    pub fn handle_find_tools(
        &self,
        args: &Value,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
        already_visible_in_history: &BTreeMap<String, String>,
    ) -> (String, Option<(String, String)>) {
        let req_ns = args
            .get("namespace")
            .or_else(|| args.get("category"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let req_tool = args
            .get("toolName")
            .or_else(|| args.get("tool"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let req_query = args
            .get("query")
            .or_else(|| args.get("pattern"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let eligible_in = |ns: &str| -> Vec<&ToolDescriptor> {
            self.lazy_namespaces
                .get(ns)
                .map(|list| {
                    list.iter()
                        .filter(|t| {
                            (sandbox_enabled || !t.requires_sandbox)
                                && allowed.is_none_or(|a| a.contains(&t.name))
                                && is_task_tool_enabled_in_namespace(
                                    &self.disabled_tools,
                                    ns,
                                    &t.name,
                                )
                                && self.enterprise_policy.as_ref().is_none_or(|ep| {
                                    ep.check_tool_allowed(self.is_enterprise, ns, &t.name)
                                        .is_ok()
                                })
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        // 1. Exact (namespace, toolName) lookup
        if let Some(tname) = req_tool {
            if botseat_core::tool_contracts::is_deferred_unsupported_tool(tname) {
                return (
                    json!({
                        "ok": false,
                        "unsupported": true,
                        "code": "tool_unsupported",
                        "error": format!("Tool '{tname}' is unsupported in this BotSeat deployment (macOS iMessage / Contacts bridge is deferred)."),
                    })
                    .to_string(),
                    None,
                );
            }
            let Some(ns) = req_ns else {
                return (
                    json!({
                        "ok": false,
                        "error": "toolName requires namespace to be set"
                    })
                    .to_string(),
                    None,
                );
            };
            if self
                .static_tools
                .iter()
                .any(|t| t.name == tname && is_task_tool_enabled(&self.disabled_tools, &t.name))
            {
                return (
                    json!({
                        "ok": true,
                        "directTool": true,
                        "message": format!("Tool '{tname}' is already directly available in top-level tools; invoke '{tname}' directly instead of CallTool.")
                    })
                    .to_string(),
                    None,
                );
            }
            if let Some(meta) = self.lazy_namespace_meta.get(ns)
                && meta.status != "ready"
            {
                return (
                    json!({
                        "ok": false,
                        "namespace": ns,
                        "namespaceStatus": meta.status,
                        "namespaceError": meta.status_message,
                    })
                    .to_string(),
                    None,
                );
            }
            if let Some(t) = eligible_in(ns)
                .into_iter()
                .find(|t| self.matches_tool_name(ns, &t.name, tname))
            {
                return (
                    json!({
                        "ok": true,
                        "namespace": ns,
                        "tool": t.name,
                        "description": t.description,
                        "inputSchema": t.parameters,
                    })
                    .to_string(),
                    None,
                );
            }
            return (
                json!({
                    "ok": false,
                    "error": format!("Tool '{tname}' not found in namespace '{ns}'"),
                })
                .to_string(),
                None,
            );
        }

        // 2. Full namespace lookup (with history-visibility-guarded deduplication!)
        if let Some(ns) = req_ns {
            let Some(meta) = self.lazy_namespace_meta.get(ns) else {
                let names: Vec<String> = self
                    .available_categories(sandbox_enabled, allowed)
                    .into_iter()
                    .map(|(n, _, _)| n)
                    .collect();
                return (
                    json!({
                        "ok": false,
                        "error": format!("Namespace '{ns}' not found"),
                        "availableNamespaces": names,
                    })
                    .to_string(),
                    None,
                );
            };
            if meta.status != "ready" {
                return (
                    json!({
                        "ok": false,
                        "namespace": ns,
                        "namespaceStatus": meta.status,
                        "namespaceError": meta.status_message,
                    })
                    .to_string(),
                    None,
                );
            }
            let tools = eligible_in(ns);
            if tools.is_empty() {
                return (
                    json!({
                        "ok": false,
                        "namespace": ns,
                        "error": format!("No eligible tools in namespace '{ns}' for this turn"),
                    })
                    .to_string(),
                    None,
                );
            }
            let schemas_json: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "tool": t.name,
                        "description": t.description,
                        "inputSchema": t.parameters,
                    })
                })
                .collect();
            let ns_sha =
                sha256_short_hex(&canonical_json_string(&Value::Array(schemas_json.clone())));
            if already_visible_in_history.get(ns).map(String::as_str) == Some(ns_sha.as_str()) {
                return (
                    json!({
                        "ok": true,
                        "namespace": ns,
                        "deduplicated": true,
                        "message": format!("Full schemas for namespace '{ns}' are already present earlier in this conversation context; reuse them directly with CallTool."),
                    })
                    .to_string(),
                    None,
                );
            }
            return (
                json!({
                    "ok": true,
                    "mode": "namespace",
                    "namespace": ns,
                    "source": meta.source,
                    "tools": schemas_json,
                })
                .to_string(),
                Some((ns.to_owned(), ns_sha)),
            );
        }

        // 3. Keyword / catalog summary search (compact descriptions <= 200 chars).
        // Supports pipe-separated OR alternatives (e.g. `note|memo|笔记`) and space-separated multi-term AND matching.
        let query_alts: Vec<Vec<String>> = req_query
            .map(|q| {
                q.to_lowercase()
                    .split('|')
                    .map(|alt| {
                        alt.split_whitespace()
                            .filter(|tok| !tok.is_empty())
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .filter(|tokens| !tokens.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let matches_query = |haystack: &str| -> bool {
            if query_alts.is_empty() {
                return true;
            }
            query_alts
                .iter()
                .any(|tokens| tokens.iter().all(|tok| haystack.contains(tok.as_str())))
        };

        let mut matches = Vec::new();
        for (ns, meta) in &self.lazy_namespace_meta {
            let ns_haystack = format!("{} {}", ns.to_lowercase(), meta.description.to_lowercase());
            let ns_matches = matches_query(&ns_haystack);
            if meta.status != "ready" {
                if ns_matches {
                    matches.push(json!({
                        "namespace": ns,
                        "source": meta.source,
                        "namespaceStatus": meta.status,
                        "namespaceError": meta.status_message,
                    }));
                }
                continue;
            }
            for t in eligible_in(ns) {
                let tool_hit = ns_matches || {
                    let combined = format!(
                        "{ns_haystack} {} {}",
                        t.name.to_lowercase(),
                        t.description.to_lowercase()
                    );
                    matches_query(&combined)
                };
                if tool_hit {
                    matches.push(json!({
                        "namespace": ns,
                        "tool": t.name,
                        "description": concise_tool_summary(&t.description),
                    }));
                }
            }
        }
        (
            json!({
                "ok": true,
                "mode": if req_query.is_some() { "search" } else { "catalog" },
                "query": req_query,
                "matches": matches,
            })
            .to_string(),
            None,
        )
    }

    /// Return immutable Tier 1 visible tools for the current turn, exposing `FindTools` + `CallTool`
    /// whenever at least one dynamic namespace is available. NEVER mutates across steps.
    pub fn visible_tools(&self, sandbox_enabled: bool) -> Vec<ToolDescriptor> {
        self.visible_tools_filtered(sandbox_enabled, None)
    }

    /// Filtered variant returning strictly deterministic, sorted top-level Tier 1 tools + `FindTools` + `CallTool`.
    pub fn visible_tools_filtered(
        &self,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> Vec<ToolDescriptor> {
        let mut out: Vec<ToolDescriptor> = self
            .static_tools
            .iter()
            .filter(|t| {
                (sandbox_enabled || !t.requires_sandbox)
                    && allowed.is_none_or(|a| a.contains(&t.name))
                    && is_task_tool_enabled(&self.disabled_tools, &t.name)
            })
            .cloned()
            .collect();

        let has_dynamic = !self
            .available_categories(sandbox_enabled, allowed)
            .is_empty();
        if has_dynamic {
            out.push(tool_find_tools());
            out.push(tool_call_tool());
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Return all eligible tool names across Tier 1 static tools and Tier 3 lazy namespaces
    /// (plus `FindTools` / `CallTool` when dynamic namespaces are present), respecting any
    /// capability-pruned namespaces (e.g. `browser`/`desktop` removed when unsupported).
    pub fn all_eligible_tool_names(&self, sandbox_enabled: bool) -> Vec<String> {
        let mut out: BTreeSet<String> = self
            .static_tools
            .iter()
            .filter(|t| sandbox_enabled || !t.requires_sandbox)
            .map(|t| t.name.clone())
            .collect();
        for tools in self.lazy_namespaces.values() {
            for t in tools {
                if sandbox_enabled || !t.requires_sandbox {
                    out.insert(t.name.clone());
                }
            }
        }
        if !self.available_categories(sandbox_enabled, None).is_empty() {
            out.insert(FIND_TOOLS_NAME.to_owned());
            out.insert(CALL_TOOL_NAME.to_owned());
        }
        out.into_iter().collect()
    }

    pub fn is_untrusted_tool(&self, tool_name: &str) -> bool {
        if matches!(tool_name, "WebFetch" | "WebSearch") || tool_name.starts_with("browser_") {
            return true;
        }
        self.static_tools
            .iter()
            .chain(self.lazy_namespaces.values().flatten())
            .any(|t| t.name == tool_name && t.untrusted_output)
    }
}

fn concise_tool_summary(description: &str) -> String {
    let trimmed = description.trim();
    let first_sentence = trimmed.split(". ").next().unwrap_or(trimmed).trim();
    if first_sentence.chars().count() <= 140 {
        first_sentence.to_owned()
    } else {
        let truncated: String = first_sentence.chars().take(137).collect();
        format!("{truncated}...")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImage>,
}

impl AgentTurnMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }
}

/// Structured tool execution output supporting optional inline multimodal images (e.g., `ReadFile`,
/// `WebFetch` on image URLs, or `UpdateAvatar` inspection/confirmation previews).
#[derive(Debug, Clone, Default)]
pub struct ToolExecutionOutput {
    pub text: String,
    pub images: Vec<MessageImage>,
}

impl ToolExecutionOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }

    pub fn with_image(text: impl Into<String>, image: MessageImage) -> Self {
        Self {
            text: text.into(),
            images: vec![image],
        }
    }
}

impl From<String> for ToolExecutionOutput {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

/// Optional domain-specific tool handler attached to `NativeAgentLoop` (e.g., `SendToUser`
/// message persistence, Spec 005 memory curation tools, or Spec 006 Outcome tools).
#[async_trait]
pub trait CustomToolHandler: Send + Sync {
    /// Additional tool descriptors surfaced to the model.
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        Vec::new()
    }

    /// Return `Ok(Some(output))` when this handler handled `tool_name`, or `Ok(None)` to let
    /// `NativeAgentLoop` fall through to built-in/plugin/sandbox tools.
    async fn handle_tool(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError>;

    /// Extended tool handler that also receives the active sandbox driver/handle and may return
    /// inline multimodal images alongside text output. Defaults to `handle_tool`.
    async fn handle_tool_rich(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
        _sandbox: &dyn SandboxExecutionDriver,
        _sandbox_handle: Option<&SandboxInstanceHandle>,
    ) -> Result<Option<ToolExecutionOutput>, CoreError> {
        self.handle_tool(call_id, tool_name, args, cfg)
            .await
            .map(|opt| opt.map(ToolExecutionOutput::text))
    }

    /// Optional decrypted `process_secrets` (`ENV_NAME -> value`) injected strictly in memory
    /// into sandbox `Shell` execution (never persisted to `run_items`, receipts, or logs, and
    /// scrubbed from `Shell` / `AwaitShell` output). Defaults to empty.
    async fn resolve_process_secrets_env(
        &self,
        _cfg: &AgentTurnConfig,
    ) -> BTreeMap<String, String> {
        BTreeMap::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolCall {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct ModelTurnInput {
    pub messages: Vec<AgentTurnMessage>,
    pub available_tools: Vec<ToolDescriptor>,
    /// Optional explicit output token cap. `None` defers to upstream model metadata / provider default.
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelTurnOutput {
    pub assistant_text: Option<String>,
    pub tool_calls: Vec<ModelToolCall>,
    pub waiting_for_user_input: bool,
    pub estimated_tokens_used: u32,
    pub finish_reason: Option<String>,
}

/// Pluggable worker-side model gateway (`Spec 008` `LlmGateway` in production, mocks in tests).
#[async_trait]
pub trait ModelTurnProvider: Send + Sync {
    async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError>;
}

/// Pluggable worker-side web search provider (`Spec 008` search providers in production).
/// When unconfigured, `WebSearch` honestly fails with `not_configured` (never fakes success).
#[async_trait]
pub trait WebSearchProvider: Send + Sync {
    async fn search(&self, query: &str, max_results: usize) -> Result<String, CoreError>;
}

#[derive(Debug, Clone)]
pub struct AgentTurnConfig {
    pub run_id: Uuid,
    pub bot_id: String,
    /// Optional channel ID owning this turn (propagated to background shells for quiet revival).
    pub channel_id: Option<String>,
    /// Optional computer row ID executing sandbox tools for this turn.
    pub computer_id: Option<String>,
    /// Optional context window limit override. `None` defers to user settings / upstream model metadata.
    pub context_window_limit: Option<u32>,
    pub compaction_reserve_tokens: u32,
    /// Optional explicit output token cap. `None` defers to upstream model metadata / provider default.
    pub requested_max_output_tokens: Option<u32>,
    pub max_steps: usize,
    /// Optional system prompt prepended ahead of conversation messages.
    pub system_prompt: Option<String>,
    /// Optional prior conversation history inserted before the current user prompt.
    pub initial_messages: Vec<AgentTurnMessage>,
    /// Optional strict tool whitelist (e.g. `apply_voice_digest_isolation` or `TurnAccessGuard`).
    pub allowed_tools: Option<Vec<String>>,
    /// Map of `namespace -> catalog_sha` for `FindTools` schemas verified present in `initial_messages`.
    pub visible_find_tools_in_history: BTreeMap<String, String>,
    /// Optional frozen sandbox-tool visibility flag pinned for the current Compaction Epoch so
    /// temporary sandbox disconnects never mutate top-level `tools`.
    pub freeze_sandbox_tools: Option<bool>,
    /// Globally disabled tool identifiers pinned for this Epoch/turn (`Spec 005.3`).
    pub disabled_tools: BTreeSet<String>,
    /// Optional per-task default sandbox working directory (e.g. `/workspace/tasks/<task_id>`).
    pub default_working_directory: Option<String>,
    /// Optional enterprise runtime policy for Spec 017 dynamic tool/step enforcement
    /// (strictly evaluated in `FindTools`/`CallTool` without mutating top-level `tools` or Layer 0/1).
    pub enterprise_policy: Option<Arc<botseat_core::enterprise::EnterpriseRuntimePolicy>>,
    pub is_enterprise: bool,
}

impl Default for AgentTurnConfig {
    fn default() -> Self {
        Self {
            run_id: new_uuid_v7(),
            bot_id: "bot-default".to_owned(),
            channel_id: None,
            computer_id: None,
            context_window_limit: None,
            compaction_reserve_tokens: 16_000,
            requested_max_output_tokens: None,
            max_steps: 32,
            system_prompt: None,
            initial_messages: Vec::new(),
            allowed_tools: None,
            visible_find_tools_in_history: BTreeMap::new(),
            freeze_sandbox_tools: None,
            disabled_tools: BTreeSet::new(),
            default_working_directory: None,
            enterprise_policy: None,
            is_enterprise: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentTurnOutcome {
    pub final_text: String,
    pub steps_executed: usize,
    pub end_turn_holds_triggered: usize,
    pub interrupted: bool,
    pub settled_interrupted_calls: Vec<SettledToolCall>,
    pub messages: Vec<AgentTurnMessage>,
    pub workspace_revision: Option<u64>,
    /// `namespace -> catalog_sha` delivered by `FindTools` during this turn (persisted into Epoch replay log).
    pub delivered_find_tools: BTreeMap<String, String>,
    /// True when the loop yielded cleanly because a subagent paused for pending user approval.
    pub paused_for_approval: bool,
    /// True when the foreground loop gracefully handed off remaining work to a background task.
    pub handed_off_to_background: bool,
}

/// Step-boundary control action returned by [`StepBoundaryHook`].
#[derive(Debug, Clone)]
pub enum StepBoundaryAction {
    Continue,
    /// Append one Layer 3 `role = "user"` `<system_reminder>` (NEVER `role = "system"`).
    InjectUserReminder(String),
    /// Foreground handed off remaining work to background; finish cleanly with `summary`.
    YieldWithSummary(String),
    /// Subagent paused waiting for user approval; checkpoint and exit cleanly.
    PauseForApproval(String),
}

/// Optional step-boundary hook invoked between agent loop steps and before terminal commit
/// (`Spec 023` §2.3.1 & §2.3.2): powers foreground mid-turn handoff, subagent steering inbox
/// consumption, and `waiting_approval` clean pause without mutating Layer 0–2 prefix caches.
#[async_trait]
pub trait StepBoundaryHook: Send + Sync {
    async fn before_step(
        &self,
        step_index: usize,
        steps_executed: usize,
        delegated_any: bool,
        messages: &[AgentTurnMessage],
    ) -> Result<StepBoundaryAction, CoreError>;

    /// Invoked right before the loop commits completion (`tool_calls.is_empty()`).
    /// Returning `InjectUserReminder` causes the loop to continue for another step (e.g. steering
    /// arrived just as the subagent was about to finish).
    async fn before_finish(
        &self,
        steps_executed: usize,
        delegated_any: bool,
        messages: &[AgentTurnMessage],
    ) -> Result<StepBoundaryAction, CoreError> {
        let _ = (steps_executed, delegated_any, messages);
        Ok(StepBoundaryAction::Continue)
    }
}

/// Optional slow-tool voice narrator hook for single-chat DM voice turns (`Spec 009`, `FP-058`).
/// Strictly receives ONLY `tool_name` (never arguments, file paths, commands, or output).
#[async_trait]
pub trait VoiceToolNarratorHook: Send + Sync {
    /// Called immediately before a tool starts; returns a cancellation token that the loop
    /// cancels as soon as the tool finishes so fast tools never speak unnecessary narration.
    async fn on_tool_start(&self, tool_name: &str) -> CancellationToken;
}

/// Worker-side `NativeAgentLoop` driving `ModelTurnProvider` + `SandboxExecutionDriver` + `AgentHomeStore`.
pub struct NativeAgentLoop {
    model: Arc<dyn ModelTurnProvider>,
    sandbox: Arc<dyn SandboxExecutionDriver>,
    web_search: Option<Arc<dyn WebSearchProvider>>,
    plugin_tools: Option<Arc<dyn PluginToolBridge>>,
    custom_tools: Option<Arc<dyn CustomToolHandler>>,
    voice_narrator: Option<Arc<dyn VoiceToolNarratorHook>>,
    step_hook: Option<Arc<dyn StepBoundaryHook>>,
    http: reqwest::Client,
    pool: Option<PgPool>,
    catalog: DynamicToolCatalog,
}

impl NativeAgentLoop {
    pub fn new(
        model: Arc<dyn ModelTurnProvider>,
        sandbox: Arc<dyn SandboxExecutionDriver>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(WEB_FETCH_TIMEOUT)
            .user_agent("BotSeat-Worker/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            model,
            sandbox,
            web_search: None,
            plugin_tools: None,
            custom_tools: None,
            voice_narrator: None,
            step_hook: None,
            http,
            pool: None,
            catalog: DynamicToolCatalog::with_defaults(),
        }
    }

    pub fn with_pg_pool(mut self, pool: PgPool) -> Self {
        self.pool = Some(pool);
        self
    }

    pub fn with_web_search_provider(mut self, provider: Arc<dyn WebSearchProvider>) -> Self {
        self.web_search = Some(provider);
        self
    }

    pub fn with_plugin_tool_bridge(mut self, bridge: Arc<dyn PluginToolBridge>) -> Self {
        self.plugin_tools = Some(bridge);
        self
    }

    pub fn with_custom_tool_handler(mut self, handler: Arc<dyn CustomToolHandler>) -> Self {
        self.custom_tools = Some(handler);
        self
    }

    pub fn with_voice_tool_narrator(mut self, narrator: Arc<dyn VoiceToolNarratorHook>) -> Self {
        self.voice_narrator = Some(narrator);
        self
    }

    pub fn with_step_boundary_hook(mut self, hook: Arc<dyn StepBoundaryHook>) -> Self {
        self.step_hook = Some(hook);
        self
    }

    pub fn catalog_mut(&mut self) -> &mut DynamicToolCatalog {
        &mut self.catalog
    }

    /// Execute a full multi-step native agent loop inside `worker`.
    pub async fn run_turn(
        &mut self,
        cfg: &AgentTurnConfig,
        user_prompt: &str,
        sandbox_handle: Option<&SandboxInstanceHandle>,
        home_store: Option<(&AgentHomeStore, &Path)>,
        cancel: CancellationToken,
    ) -> Result<AgentTurnOutcome, CoreError> {
        let mut messages = Vec::new();
        if let Some(sys) = cfg
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            messages.push(AgentTurnMessage::new("system", sys));
        }
        messages.extend(cfg.initial_messages.iter().cloned());
        if !user_prompt.is_empty() || messages.is_empty() {
            messages.push(AgentTurnMessage::new("user", user_prompt));
        }
        let mut used_tokens = (user_prompt.len() as u32 / 4).max(16);
        let mut hold_tracker = EndTurnHoldTracker::default();
        let mut steps_executed = 0usize;
        let mut final_text = String::new();
        let mut sequence = 0i32;
        let mut sent_to_user_in_turn = false;
        let mut delegated_any = false;
        let mut paused_for_approval = false;
        let mut handed_off_to_background = false;
        let mut empty_turn_retries = 0usize;
        let mut visible_find_tools = cfg.visible_find_tools_in_history.clone();
        let mut delivered_find_tools: BTreeMap<String, String> = BTreeMap::new();

        // Register plugin/MCP namespaces into Tier 3 dynamic catalog (NEVER append to top-level `tools`).
        if let Some(bridge) = &self.plugin_tools {
            match bridge.dynamic_plugin_namespaces(user_prompt).await {
                Ok(namespaces) => {
                    for ns in namespaces {
                        self.catalog.register_dynamic_namespace_with_status(
                            ns.name,
                            "mcp",
                            ns.status,
                            ns.status_message,
                            ns.description,
                            ns.tools,
                        );
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Failed loading dynamic plugin namespaces for agent turn");
                }
            }
        }

        let sandbox_enabled = cfg
            .freeze_sandbox_tools
            .unwrap_or_else(|| self.sandbox.exposes_sandbox_tools());
        if !self.sandbox.supports_browser() {
            self.catalog.remove_lazy_category("browser");
        }
        if !self.sandbox.supports_screen() {
            self.catalog.remove_lazy_category("desktop");
        }
        self.catalog.set_disabled_tools(cfg.disabled_tools.clone());
        self.catalog
            .set_enterprise_policy(cfg.enterprise_policy.clone(), cfg.is_enterprise);
        let allowed_set: Option<BTreeSet<String>> = cfg
            .allowed_tools
            .as_ref()
            .map(|list| list.iter().cloned().collect());

        // Build the immutable top-level Tier 1 tool array ONCE before the step loop so `tools_sha`
        // is guaranteed 100% byte-identical across every step in this turn (`Spec 004.2` §6.1).
        let mut static_available_tools = self
            .catalog
            .visible_tools_filtered(sandbox_enabled, allowed_set.as_ref());
        if let Some(custom) = &self.custom_tools {
            for extra in custom.extra_tools() {
                if !is_task_tool_enabled(&cfg.disabled_tools, &extra.name) {
                    continue;
                }
                if let Some(ref allow) = allowed_set
                    && !allow.contains(&extra.name)
                {
                    continue;
                }
                if let Some(slot) = static_available_tools
                    .iter_mut()
                    .find(|t| t.name == extra.name)
                {
                    *slot = extra;
                } else {
                    static_available_tools.push(extra);
                }
            }
        }
        static_available_tools.sort_by(|a, b| a.name.cmp(&b.name));

        let effective_max_steps = cfg
            .enterprise_policy
            .as_ref()
            .map(|p| p.max_agent_steps_per_turn(cfg.is_enterprise, cfg.max_steps))
            .unwrap_or(cfg.max_steps);
        for step_index in 0..effective_max_steps {
            if cancel.is_cancelled() {
                return self
                    .finish_with_checkpoint(
                        cfg,
                        sandbox_handle,
                        home_store,
                        AgentTurnOutcome {
                            final_text,
                            steps_executed,
                            end_turn_holds_triggered: hold_tracker.holds_used(),
                            interrupted: true,
                            settled_interrupted_calls: Vec::new(),
                            messages,
                            workspace_revision: None,
                            delivered_find_tools,
                            paused_for_approval,
                            handed_off_to_background,
                        },
                    )
                    .await;
            }

            if let Some(ref hook) = self.step_hook {
                match hook
                    .before_step(step_index, steps_executed, delegated_any, &messages)
                    .await?
                {
                    StepBoundaryAction::Continue => {}
                    StepBoundaryAction::InjectUserReminder(reminder) => {
                        messages.push(AgentTurnMessage::new("user", reminder));
                    }
                    StepBoundaryAction::YieldWithSummary(summary) => {
                        handed_off_to_background = true;
                        final_text = summary.clone();
                        messages.push(AgentTurnMessage::new("assistant", summary.clone()));
                        sequence += 1;
                        self.persist_run_item(
                            cfg.run_id,
                            sequence,
                            RunItemKind::AgentMessage,
                            "completed",
                            json!({ "text": summary }),
                        )
                        .await;
                        break;
                    }
                    StepBoundaryAction::PauseForApproval(summary) => {
                        paused_for_approval = true;
                        final_text = summary;
                        break;
                    }
                }
            }

            let max_output_tokens =
                match (cfg.context_window_limit, cfg.requested_max_output_tokens) {
                    (Some(ctx_limit), Some(req_max)) => Some(compute_output_token_budget(
                        ctx_limit,
                        used_tokens,
                        cfg.compaction_reserve_tokens,
                        req_max,
                    )),
                    (None, Some(req_max)) => Some(req_max),
                    (Some(ctx_limit), None) => {
                        let available = ctx_limit
                            .saturating_sub(used_tokens)
                            .saturating_sub(cfg.compaction_reserve_tokens);
                        Some(available.max(256))
                    }
                    (None, None) => None,
                };
            let available_tools = static_available_tools.clone();
            let model_out = self
                .model
                .next_turn(&ModelTurnInput {
                    messages: messages.clone(),
                    available_tools,
                    max_output_tokens,
                })
                .await?;
            steps_executed += 1;
            used_tokens = used_tokens.saturating_add(model_out.estimated_tokens_used.max(32));

            let has_visible_text = model_out
                .assistant_text
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty());

            if let Some(txt) = &model_out.assistant_text
                && !txt.trim().is_empty()
            {
                final_text = txt.clone();
                messages.push(AgentTurnMessage {
                    role: "assistant".to_owned(),
                    content: txt.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: model_out.tool_calls.clone(),
                    images: Vec::new(),
                });
                sequence += 1;
                self.persist_run_item(
                    cfg.run_id,
                    sequence,
                    RunItemKind::AgentMessage,
                    "completed",
                    json!({ "text": txt }),
                )
                .await;
            } else if !model_out.tool_calls.is_empty() {
                messages.push(AgentTurnMessage {
                    role: "assistant".to_owned(),
                    content: String::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: model_out.tool_calls.clone(),
                    images: Vec::new(),
                });
            }

            if model_out.tool_calls.is_empty() {
                let truncated_empty = !has_visible_text
                    && is_length_finish_reason(model_out.finish_reason.as_deref());
                let empty_without_progress =
                    !has_visible_text && !sent_to_user_in_turn && final_text.trim().is_empty();

                if truncated_empty || empty_without_progress {
                    let reason = model_out.finish_reason.as_deref().unwrap_or("unknown");
                    if empty_turn_retries < 1 {
                        empty_turn_retries += 1;
                        warn!(
                            run_id = %cfg.run_id,
                            step = steps_executed,
                            finish_reason = %reason,
                            "Model returned no visible text or tool calls; injecting recovery reminder and retrying once"
                        );
                        let reminder = if truncated_empty {
                            "Your previous response hit the output token limit before producing any tool call or visible answer. Keep reasoning concise and immediately execute the required tool call or reply directly to the user."
                        } else {
                            "Your previous response produced no visible text or tool calls. Please complete the user's request with a concrete reply or tool call."
                        };
                        // Append recovery reminder at the tail as a `user`-role `<system_reminder>`
                        // so Anthropic's gateway never merges it into top-level `system` (`Spec 004.2` §2.1).
                        messages.push(AgentTurnMessage::new(
                            "user",
                            format!("<system_reminder>\n{reminder}\n</system_reminder>"),
                        ));
                        continue;
                    }

                    let (code, err_msg) = if truncated_empty {
                        (
                            "model_output_truncated",
                            format!(
                                "Model response was truncated (finish_reason='{reason}') before producing any visible text or tool call"
                            ),
                        )
                    } else {
                        (
                            "empty_model_response",
                            format!(
                                "Model finished (finish_reason='{reason}') without producing any visible text or tool call"
                            ),
                        )
                    };
                    sequence += 1;
                    self.persist_run_item(
                        cfg.run_id,
                        sequence,
                        RunItemKind::Error,
                        "failed",
                        json!({
                            "errorCode": code,
                            "errorMessage": err_msg,
                            "finishReason": reason,
                            "step": steps_executed,
                        }),
                    )
                    .await;
                    return Err(CoreError::unavailable(code, err_msg));
                }
                // Before committing terminal completion, give `step_hook` one chance to inject
                // newly arrived steering instructions or pause for pending approval (`Spec 023` §2.3.2).
                if let Some(ref hook) = self.step_hook {
                    match hook
                        .before_finish(steps_executed, delegated_any, &messages)
                        .await?
                    {
                        StepBoundaryAction::Continue => {}
                        StepBoundaryAction::InjectUserReminder(reminder) => {
                            messages.push(AgentTurnMessage::new("user", reminder));
                            continue;
                        }
                        StepBoundaryAction::YieldWithSummary(summary) => {
                            handed_off_to_background = true;
                            final_text = summary;
                        }
                        StepBoundaryAction::PauseForApproval(summary) => {
                            paused_for_approval = true;
                            final_text = summary;
                        }
                    }
                }
                break;
            }

            let mut records: Vec<ToolCallRecord> = model_out
                .tool_calls
                .iter()
                .map(|c| ToolCallRecord {
                    call_id: c.call_id.clone(),
                    tool_name: c.tool_name.clone(),
                    completed: false,
                    interrupted_error: None,
                    output: None,
                })
                .collect();
            let mut batch_failures = 0usize;

            // Unwrap every `CallTool` invocation up front so logging, narration, untrusted fencing,
            // allowlist checks, and read-only concurrency decisions all observe the REAL target tool
            // while protocol tool results keep the original `call.call_id` (`Spec 004.2` §3.3.2 & §6.5).
            struct PreparedCall {
                idx: usize,
                raw_call_id: String,
                raw_tool_name: String,
                effective_namespace: String,
                effective_tool_name: String,
                effective_args: Value,
                is_mcp_target: bool,
                unwrap_error: Option<CoreError>,
            }
            let prepared_calls: Vec<PreparedCall> = model_out
                .tool_calls
                .iter()
                .enumerate()
                .map(|(idx, call)| {
                    let norm = normalize_tool_arguments(&call.arguments);
                    if call.tool_name == CALL_TOOL_NAME {
                        let ns = norm
                            .get("namespace")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default()
                            .to_owned();
                        let tname = norm
                            .get("toolName")
                            .or_else(|| norm.get("tool"))
                            .or_else(|| norm.get("name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default()
                            .to_owned();
                        if tname.is_empty() {
                            return PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: ns,
                                effective_tool_name: CALL_TOOL_NAME.to_owned(),
                                effective_args: norm,
                                is_mcp_target: false,
                                unwrap_error: Some(CoreError::validation(
                                    "invalid_tool_args",
                                    "CallTool requires non-empty 'toolName' (and 'namespace')",
                                )),
                            };
                        }
                        if matches!(tname.as_str(), FIND_TOOLS_NAME | CALL_TOOL_NAME) {
                            return PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: ns,
                                effective_tool_name: tname,
                                effective_args: norm,
                                is_mcp_target: false,
                                unwrap_error: Some(CoreError::validation(
                                    "invalid_tool_args",
                                    "FindTools and CallTool cannot be invoked recursively through CallTool",
                                )),
                            };
                        }
                        if !is_task_tool_enabled_in_namespace(&cfg.disabled_tools, &ns, &tname) {
                            return PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: ns,
                                effective_tool_name: tname.clone(),
                                effective_args: norm,
                                is_mcp_target: false,
                                unwrap_error: Some(CoreError::forbidden(
                                    "tool_disabled",
                                    format!("Tool '{tname}' is disabled by workspace task settings"),
                                )),
                            };
                        }
                        if let Some(ref ep) = cfg.enterprise_policy {
                            match ep.check_tool_allowed(cfg.is_enterprise, &ns, &tname) {
                                Err(denial) => {
                                    return PreparedCall {
                                        idx,
                                        raw_call_id: call.call_id.clone(),
                                        raw_tool_name: call.tool_name.clone(),
                                        effective_namespace: ns,
                                        effective_tool_name: tname,
                                        effective_args: norm,
                                        is_mcp_target: false,
                                        unwrap_error: Some(CoreError::forbidden(
                                            denial.code,
                                            denial.message,
                                        )),
                                    };
                                }
                                Ok(botseat_core::enterprise::ToolPolicyDecision::RequireApproval) => {
                                    return PreparedCall {
                                        idx,
                                        raw_call_id: call.call_id.clone(),
                                        raw_tool_name: call.tool_name.clone(),
                                        effective_namespace: ns,
                                        effective_tool_name: tname.clone(),
                                        effective_args: norm,
                                        is_mcp_target: false,
                                        unwrap_error: Some(CoreError::forbidden(
                                            "policy_approval_required",
                                            format!(
                                                "Tool '{tname}' requires explicit approval under enterprise policy"
                                            ),
                                        )),
                                    };
                                }
                                Ok(botseat_core::enterprise::ToolPolicyDecision::Allow) => {}
                            }
                        }
                        let is_mcp = self.catalog.is_mcp_namespace(&ns) || tname.contains(':');
                        match repair_lenient_tool_arguments(norm.get("arguments")) {
                            Ok(repaired) => PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: ns,
                                effective_tool_name: tname,
                                effective_args: repaired,
                                is_mcp_target: is_mcp,
                                unwrap_error: None,
                            },
                            Err(msg) => PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: ns,
                                effective_tool_name: tname,
                                effective_args: norm,
                                is_mcp_target: is_mcp,
                                unwrap_error: Some(CoreError::validation("invalid_tool_args", msg)),
                            },
                        }
                    } else {
                        if !is_task_tool_enabled(&cfg.disabled_tools, &call.tool_name) {
                            return PreparedCall {
                                idx,
                                raw_call_id: call.call_id.clone(),
                                raw_tool_name: call.tool_name.clone(),
                                effective_namespace: String::new(),
                                effective_tool_name: call.tool_name.clone(),
                                effective_args: norm,
                                is_mcp_target: false,
                                unwrap_error: Some(CoreError::forbidden(
                                    "tool_disabled",
                                    format!(
                                        "Tool '{}' is disabled by workspace task settings",
                                        call.tool_name
                                    ),
                                )),
                            };
                        }
                        if let Some(ref ep) = cfg.enterprise_policy
                            && !matches!(call.tool_name.as_str(), FIND_TOOLS_NAME | CALL_TOOL_NAME)
                        {
                            let resolved_ns = self
                                .catalog
                                .static_tools
                                .iter()
                                .find(|t| t.name == call.tool_name)
                                .map(|t| t.namespace.as_str())
                                .unwrap_or("builtin");
                            match ep.check_tool_allowed(
                                cfg.is_enterprise,
                                resolved_ns,
                                &call.tool_name,
                            ) {
                                Err(denial) => {
                                    return PreparedCall {
                                        idx,
                                        raw_call_id: call.call_id.clone(),
                                        raw_tool_name: call.tool_name.clone(),
                                        effective_namespace: String::new(),
                                        effective_tool_name: call.tool_name.clone(),
                                        effective_args: norm,
                                        is_mcp_target: false,
                                        unwrap_error: Some(CoreError::forbidden(
                                            denial.code,
                                            denial.message,
                                        )),
                                    };
                                }
                                Ok(botseat_core::enterprise::ToolPolicyDecision::RequireApproval) => {
                                    return PreparedCall {
                                        idx,
                                        raw_call_id: call.call_id.clone(),
                                        raw_tool_name: call.tool_name.clone(),
                                        effective_namespace: String::new(),
                                        effective_tool_name: call.tool_name.clone(),
                                        effective_args: norm,
                                        is_mcp_target: false,
                                        unwrap_error: Some(CoreError::forbidden(
                                            "policy_approval_required",
                                            format!(
                                                "Tool '{}' requires explicit approval under enterprise policy",
                                                call.tool_name
                                            ),
                                        )),
                                    };
                                }
                                Ok(botseat_core::enterprise::ToolPolicyDecision::Allow) => {}
                            }
                        }
                        let is_mcp = call.tool_name.contains(':')
                            || matches!(
                                call.tool_name.as_str(),
                                "catalog_search" | "catalog_load" | "catalog_execute"
                            );
                        PreparedCall {
                            idx,
                            raw_call_id: call.call_id.clone(),
                            raw_tool_name: call.tool_name.clone(),
                            effective_namespace: String::new(),
                            effective_tool_name: call.tool_name.clone(),
                            effective_args: norm,
                            is_mcp_target: is_mcp,
                            unwrap_error: None,
                        }
                    }
                })
                .collect();

            // Keep sequential execution as default (preserving Spec 004.1 cancel/settlement);
            // execute concurrently ONLY when the entire multi-call batch is strictly read-only.
            let can_run_batch_concurrently = prepared_calls.len() > 1
                && prepared_calls.iter().all(|p| {
                    p.unwrap_error.is_none()
                        && !p.is_mcp_target
                        && p.effective_tool_name != FIND_TOOLS_NAME
                        && is_strictly_read_only_tool(&p.effective_tool_name, &p.effective_args)
                });

            if can_run_batch_concurrently && !cancel.is_cancelled() {
                let mut live_ids = Vec::with_capacity(prepared_calls.len());
                let mut seqs = Vec::with_capacity(prepared_calls.len());
                for p in &prepared_calls {
                    sequence += 1;
                    seqs.push(sequence);
                    let logged_args = run_item_arguments(&p.effective_args);
                    let lid = self
                        .persist_run_item(
                            cfg.run_id,
                            sequence,
                            RunItemKind::Tool,
                            "running",
                            json!({
                                "callId": p.raw_call_id,
                                "toolName": p.effective_tool_name,
                                "arguments": logged_args,
                            }),
                        )
                        .await;
                    live_ids.push(lid);
                }

                let futs = prepared_calls.iter().map(|p| {
                    self.dispatch_tool_readonly_or_standard(
                        &p.raw_call_id,
                        &p.effective_namespace,
                        &p.effective_tool_name,
                        &p.effective_args,
                        cfg,
                        sandbox_handle,
                        &cancel,
                    )
                });
                let results = join_all(futs).await;

                for ((p, exec_res), (live_item_id, seq_num)) in prepared_calls
                    .into_iter()
                    .zip(results.into_iter())
                    .zip(live_ids.into_iter().zip(seqs.into_iter()))
                {
                    let logged_args = run_item_arguments(&p.effective_args);
                    match exec_res {
                        Ok(tool_out) => {
                            let is_untrusted =
                                self.catalog.is_untrusted_tool(&p.effective_tool_name)
                                    || p.is_mcp_target;
                            let fenced = format_bounded_tool_output(
                                &p.effective_tool_name,
                                &tool_out.text,
                                is_untrusted,
                            );
                            records[p.idx].completed = true;
                            records[p.idx].output = Some(fenced.clone());
                            messages.push(AgentTurnMessage {
                                role: "tool".to_owned(),
                                content: fenced.clone(),
                                tool_call_id: Some(p.raw_call_id.clone()),
                                tool_name: Some(p.raw_tool_name.clone()),
                                tool_calls: Vec::new(),
                                images: tool_out.images,
                            });
                            prune_older_tool_images(&mut messages, MAX_IN_TURN_TOOL_IMAGES);
                            self.settle_run_item(
                                live_item_id,
                                cfg.run_id,
                                seq_num,
                                RunItemKind::Tool,
                                "completed",
                                json!({
                                    "callId": p.raw_call_id,
                                    "toolName": p.effective_tool_name,
                                    "arguments": logged_args,
                                    "output": fenced,
                                }),
                            )
                            .await;
                        }
                        Err(err) => {
                            batch_failures += 1;
                            records[p.idx].completed = true;
                            records[p.idx].output =
                                Some(format!("ERROR({}): {}", err.code(), err.message()));
                            messages.push(AgentTurnMessage {
                                role: "tool".to_owned(),
                                content: format!(
                                    "Tool '{}' failed ({}): {}",
                                    p.effective_tool_name,
                                    err.code(),
                                    err.message()
                                ),
                                tool_call_id: Some(p.raw_call_id.clone()),
                                tool_name: Some(p.raw_tool_name.clone()),
                                tool_calls: Vec::new(),
                                images: Vec::new(),
                            });
                            self.settle_run_item(
                                live_item_id,
                                cfg.run_id,
                                seq_num,
                                RunItemKind::Tool,
                                "failed",
                                json!({
                                    "callId": p.raw_call_id,
                                    "toolName": p.effective_tool_name,
                                    "arguments": logged_args,
                                    "errorCode": err.code(),
                                    "errorMessage": err.message(),
                                }),
                            )
                            .await;
                        }
                    }
                }
            } else {
                for p in prepared_calls {
                    if cancel.is_cancelled() {
                        let settled = settle_interrupted_tool_calls(&records);
                        for s in &settled {
                            messages.push(AgentTurnMessage {
                                role: "tool".to_owned(),
                                content: s.message.clone(),
                                tool_call_id: Some(s.call_id.clone()),
                                tool_name: Some(s.tool_name.clone()),
                                tool_calls: Vec::new(),
                                images: Vec::new(),
                            });
                        }
                        return self
                            .finish_with_checkpoint(
                                cfg,
                                sandbox_handle,
                                home_store,
                                AgentTurnOutcome {
                                    final_text,
                                    steps_executed,
                                    end_turn_holds_triggered: hold_tracker.holds_used(),
                                    interrupted: true,
                                    settled_interrupted_calls: settled,
                                    messages,
                                    workspace_revision: None,
                                    delivered_find_tools,
                                    paused_for_approval,
                                    handed_off_to_background,
                                },
                            )
                            .await;
                    }

                    let logged_args = run_item_arguments(&p.effective_args);
                    sequence += 1;
                    let live_item_id = self
                        .persist_run_item(
                            cfg.run_id,
                            sequence,
                            RunItemKind::Tool,
                            "running",
                            json!({
                                "callId": p.raw_call_id,
                                "toolName": p.effective_tool_name,
                                "arguments": logged_args,
                            }),
                        )
                        .await;
                    let narration_cancel = if let Some(ref narrator) = self.voice_narrator {
                        Some(narrator.on_tool_start(&p.effective_tool_name).await)
                    } else {
                        None
                    };

                    let exec_res = if let Some(err) = p.unwrap_error {
                        Err(err)
                    } else if matches!(
                        p.effective_tool_name.as_str(),
                        FIND_TOOLS_NAME | "DiscoverTools" | "discover_tools"
                    ) {
                        let (out_text, delivered) = self.catalog.handle_find_tools(
                            &p.effective_args,
                            sandbox_enabled,
                            allowed_set.as_ref(),
                            &visible_find_tools,
                        );
                        if let Some((ns, sha)) = delivered {
                            visible_find_tools.insert(ns.clone(), sha.clone());
                            delivered_find_tools.insert(ns, sha);
                        }
                        Ok(ToolExecutionOutput::text(out_text))
                    } else {
                        self.dispatch_tool_readonly_or_standard(
                            &p.raw_call_id,
                            &p.effective_namespace,
                            &p.effective_tool_name,
                            &p.effective_args,
                            cfg,
                            sandbox_handle,
                            &cancel,
                        )
                        .await
                    };

                    if let Some(tok) = narration_cancel {
                        tok.cancel();
                    }

                    match exec_res {
                        Ok(tool_out) => {
                            if p.effective_tool_name == "SendToUser" {
                                sent_to_user_in_turn = true;
                            }
                            if p.effective_tool_name == "Task" {
                                delegated_any = true;
                            }
                            let is_untrusted =
                                self.catalog.is_untrusted_tool(&p.effective_tool_name)
                                    || p.is_mcp_target;
                            let fenced = format_bounded_tool_output(
                                &p.effective_tool_name,
                                &tool_out.text,
                                is_untrusted,
                            );
                            records[p.idx].completed = true;
                            records[p.idx].output = Some(fenced.clone());
                            messages.push(AgentTurnMessage {
                                role: "tool".to_owned(),
                                content: fenced.clone(),
                                tool_call_id: Some(p.raw_call_id.clone()),
                                tool_name: Some(p.raw_tool_name.clone()),
                                tool_calls: Vec::new(),
                                images: tool_out.images,
                            });
                            prune_older_tool_images(&mut messages, MAX_IN_TURN_TOOL_IMAGES);
                            self.settle_run_item(
                                live_item_id,
                                cfg.run_id,
                                sequence,
                                RunItemKind::Tool,
                                "completed",
                                json!({
                                    "callId": p.raw_call_id,
                                    "toolName": p.effective_tool_name,
                                    "arguments": logged_args,
                                    "output": fenced,
                                }),
                            )
                            .await;
                        }
                        Err(err) => {
                            batch_failures += 1;
                            records[p.idx].completed = true;
                            records[p.idx].output =
                                Some(format!("ERROR({}): {}", err.code(), err.message()));
                            messages.push(AgentTurnMessage {
                                role: "tool".to_owned(),
                                content: format!(
                                    "Tool '{}' failed ({}): {}",
                                    p.effective_tool_name,
                                    err.code(),
                                    err.message()
                                ),
                                tool_call_id: Some(p.raw_call_id.clone()),
                                tool_name: Some(p.raw_tool_name.clone()),
                                tool_calls: Vec::new(),
                                images: Vec::new(),
                            });
                            self.settle_run_item(
                                live_item_id,
                                cfg.run_id,
                                sequence,
                                RunItemKind::Tool,
                                "failed",
                                json!({
                                    "callId": p.raw_call_id,
                                    "toolName": p.effective_tool_name,
                                    "arguments": logged_args,
                                    "errorCode": err.code(),
                                    "errorMessage": err.message(),
                                }),
                            )
                            .await;
                        }
                    }
                }
            }

            if model_out.assistant_text.is_some()
                && let Some(reminder) =
                    hold_tracker.should_hold(batch_failures, model_out.waiting_for_user_input)
            {
                messages.push(AgentTurnMessage::new(
                    "user",
                    format!("<system_reminder>\n{reminder}\n</system_reminder>"),
                ));
                continue;
            }
        }

        // If the turn exhausted `max_steps` while still executing tools (common in multi-step
        // browser/desktop research), run one final tool-free wrap-up turn so the gathered findings
        // are summarized for the user instead of failing with `empty_agent_reply`.
        if final_text.trim().is_empty()
            && !sent_to_user_in_turn
            && !cancel.is_cancelled()
            && steps_executed >= effective_max_steps
        {
            messages.push(AgentTurnMessage::new(
                "user",
                "<system_reminder>\nTool step limit reached for this turn. Do not call any more tools; provide a clear final response summarizing what you accomplished and gathered so far.\n</system_reminder>",
            ));
            if let Ok(wrap_out) = self
                .model
                .next_turn(&ModelTurnInput {
                    messages: messages.clone(),
                    available_tools: Vec::new(),
                    max_output_tokens: cfg.requested_max_output_tokens,
                })
                .await
            {
                steps_executed += 1;
                if let Some(txt) = wrap_out.assistant_text
                    && !txt.trim().is_empty()
                {
                    final_text = txt.clone();
                    messages.push(AgentTurnMessage::new("assistant", txt.clone()));
                    sequence += 1;
                    self.settle_run_item(
                        None,
                        cfg.run_id,
                        sequence,
                        RunItemKind::AgentMessage,
                        "completed",
                        json!({ "text": txt }),
                    )
                    .await;
                }
            }
        }

        self.finish_with_checkpoint(
            cfg,
            sandbox_handle,
            home_store,
            AgentTurnOutcome {
                final_text,
                steps_executed,
                end_turn_holds_triggered: hold_tracker.holds_used(),
                interrupted: false,
                settled_interrupted_calls: Vec::new(),
                messages,
                workspace_revision: None,
                delivered_find_tools,
                paused_for_approval,
                handed_off_to_background,
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_tool_readonly_or_standard(
        &self,
        call_id: &str,
        namespace: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
        sandbox_handle: Option<&SandboxInstanceHandle>,
        cancel: &CancellationToken,
    ) -> Result<ToolExecutionOutput, CoreError> {
        if botseat_core::tool_contracts::is_deferred_unsupported_tool(tool_name) {
            return Err(CoreError::unavailable(
                "tool_unsupported",
                format!(
                    "Tool '{tool_name}' is unsupported in this BotSeat deployment (macOS iMessage / Contacts bridge is deferred)."
                ),
            ));
        }

        // If `CallTool` passed a bare MCP tool name (`{ namespace: "bitwarden", toolName: "search_bitwarden_items" }`),
        // resolve the canonical `namespace:toolName` (or catalog-registered `namespace@account:toolName`)
        // BEFORE checking `allowed_set` so allowlists containing canonical plugin tool IDs succeed (`Spec 004.2`).
        let canonical_tool_name: std::borrow::Cow<'_, str> = if !namespace.is_empty()
            && !tool_name.contains(':')
            && self.catalog.is_mcp_namespace(namespace)
        {
            if let Some(desc) = self.catalog.find_dynamic_tool(namespace, tool_name) {
                std::borrow::Cow::Owned(desc.name.clone())
            } else {
                std::borrow::Cow::Owned(format!("{namespace}:{tool_name}"))
            }
        } else {
            std::borrow::Cow::Borrowed(tool_name)
        };

        let allowed_set: Option<BTreeSet<String>> = cfg
            .allowed_tools
            .as_ref()
            .map(|list| list.iter().cloned().collect());
        if let Some(ref allow) = allowed_set
            && !allow.contains(tool_name)
            && !allow.contains(canonical_tool_name.as_ref())
        {
            return Err(CoreError::forbidden(
                "tool_not_allowed",
                format!("Tool '{tool_name}' is not permitted in this turn's allowedTools policy"),
            ));
        }

        // If `CallTool` targeted a non-ready MCP namespace, surface the exact auth/error status clearly.
        if !namespace.is_empty()
            && let Some(meta) = self.catalog.namespace_meta(namespace)
            && meta.status != "ready"
        {
            return Err(CoreError::unavailable(
                "namespace_unavailable",
                meta.status_message.clone().unwrap_or_else(|| {
                    format!(
                        "Namespace '{namespace}' is currently '{}' and cannot execute '{tool_name}'.",
                        meta.status
                    )
                }),
            ));
        }

        if let Some(custom) = &self.custom_tools
            && let Some(custom_out) = custom
                .handle_tool_rich(
                    call_id,
                    tool_name,
                    args,
                    cfg,
                    self.sandbox.as_ref(),
                    sandbox_handle,
                )
                .await?
        {
            return Ok(custom_out);
        }

        if tool_name == "SendToUser" {
            return Err(CoreError::unavailable(
                "send_to_user_not_bound",
                "SendToUser is not bound to a delivery channel handler in this turn",
            ));
        }

        if tool_name == "WebFetch" {
            return self.execute_web_fetch(args).await;
        }

        if tool_name == "WebSearch" {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation(
                        "invalid_tool_args",
                        "WebSearch requires non-empty 'query'",
                    )
                })?;
            let max_results = args
                .get("maxResults")
                .and_then(|v| v.as_u64())
                .unwrap_or(5)
                .clamp(1, 20) as usize;
            let Some(provider) = &self.web_search else {
                return Err(CoreError::unavailable(
                    "not_configured",
                    "WebSearch provider is not configured on this worker",
                ));
            };
            return provider
                .search(query, max_results)
                .await
                .map(ToolExecutionOutput::text);
        }

        if let Some(bridge) = &self.plugin_tools {
            if let Some(plugin_out) = bridge
                .execute_plugin_tool(call_id, canonical_tool_name.as_ref(), args, cfg)
                .await?
            {
                if let Ok(mut parsed) = serde_json::from_str::<Value>(&plugin_out)
                    && let Some(b64) = parsed
                        .get("dataBase64")
                        .or_else(|| parsed.get("imageBase64"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                    && let Some(mime) = parsed
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .filter(|m| m.starts_with("image/"))
                        .map(str::to_owned)
                {
                    if let Some(obj) = parsed.as_object_mut() {
                        obj.remove("dataBase64");
                        obj.remove("imageBase64");
                        obj.insert("imageAttached".to_owned(), json!(true));
                    }
                    let meta_text = serde_json::to_string(&parsed).unwrap_or(plugin_out);
                    return Ok(ToolExecutionOutput::with_image(
                        meta_text,
                        botseat_messaging::gateway::MessageImage {
                            mime_type: mime,
                            data_base64: b64,
                        },
                    ));
                }
                return Ok(ToolExecutionOutput::text(plugin_out));
            }
        }

        // Sandbox primitives routed through `SandboxExecutionDriver` (ZERO LLM keys passed!)
        let handle = sandbox_handle.ok_or_else(|| {
            CoreError::forbidden(
                "sandbox_handle_missing",
                format!("Tool '{tool_name}' requires an active sandbox handle"),
            )
        })?;

        match tool_name {
            "Shell" => {
                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CoreError::validation("invalid_tool_args", "Shell requires 'command'")
                    })?;
                let cwd = args
                    .get("cwd")
                    .or_else(|| args.get("working_directory"))
                    .and_then(|v| v.as_str())
                    .map(|p| resolve_task_scoped_path(p, cfg.default_working_directory.as_deref()))
                    .or_else(|| cfg.default_working_directory.clone());
                let effective_command = if let Some(ref task_dir) = cfg.default_working_directory
                    && cwd.as_deref() == Some(task_dir.as_str())
                {
                    // Ensure isolated per-task directory exists before running command
                    let escaped = task_dir.replace('\'', "'\\''");
                    format!("mkdir -p '{escaped}' && {command}")
                } else {
                    command.to_owned()
                };
                let timeout_ms = args
                    .get("timeoutMs")
                    .or_else(|| args.get("block_until_ms"))
                    .or_else(|| args.get("blockUntilMs"))
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
                    });
                let title = args
                    .get("description")
                    .or_else(|| args.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let process_env = if let Some(handler) = &self.custom_tools {
                    handler.resolve_process_secrets_env(cfg).await
                } else {
                    BTreeMap::new()
                };

                let mut resp = match self
                    .sandbox
                    .execute_command(
                        handle,
                        &SandboxExecRequest {
                            bot_id: cfg.bot_id.clone(),
                            run_id: Some(cfg.run_id.to_string()),
                            command: effective_command,
                            cwd,
                            timeout_ms,
                            channel_id: cfg.channel_id.clone(),
                            title: title.clone(),
                            env: process_env.clone(),
                        },
                    )
                    .await
                {
                    Ok(r) => r,
                    Err(err) => return Err(scrub_core_error(err, &process_env)),
                };

                if !process_env.is_empty() {
                    resp.stdout = scrub_process_secrets_text(&resp.stdout, &process_env);
                    resp.stderr = scrub_process_secrets_text(&resp.stderr, &process_env);
                }

                let is_bg = matches!(resp.status.as_str(), "running" | "background");
                if is_bg && let Some(ref sid) = resp.shell_id {
                    self.record_background_shell_started(
                        cfg,
                        handle,
                        sid,
                        command,
                        title.as_deref(),
                    )
                    .await;
                    let enriched = json!({
                        "status": resp.status,
                        "background": true,
                        "shellId": sid,
                        "exitCode": resp.exit_code,
                        "stdout": resp.stdout,
                        "stderr": resp.stderr,
                        "note": "Command did not finish before timeout and moved to the background. Call FindTools(\"sandbox\") + CallTool(\"sandbox\", \"AwaitShell\", {\"shell_id\": \"<shellId>\"}) if your next step is blocked on the result; otherwise finish your turn and you will be woken automatically once it completes. Never mention the Shell ID to the user.",
                    });
                    return Ok(ToolExecutionOutput::text(enriched.to_string()));
                }

                Ok(ToolExecutionOutput::text(
                    serde_json::to_string(&resp).unwrap_or(resp.stdout),
                ))
            }
            "AwaitShell" => {
                if let Some(mid) = args
                    .get("machineId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Err(CoreError::unavailable(
                        "host_machine_await_unsupported",
                        format!(
                            "AwaitShell with external host machineId '{mid}' is not supported in this sandbox runtime; omit machineId for cloud computer shells"
                        ),
                    ));
                }

                let raw_block = args
                    .get("block_until_ms")
                    .or_else(|| args.get("blockUntilMs"))
                    .or_else(|| args.get("timeoutMs"));
                let block_ms = match raw_block {
                    None | Some(Value::Null) => DEFAULT_AWAIT_SHELL_BLOCK_MS,
                    Some(v) => {
                        let parsed = v.as_u64().or_else(|| {
                            v.as_f64()
                                .filter(|f| f.is_finite() && *f >= 0.0)
                                .map(|f| f as u64)
                        });
                        parsed.ok_or_else(|| {
                            CoreError::validation(
                                "invalid_tool_args",
                                format!(
                                    "AwaitShell block_until_ms must be a non-negative number between 0 and {MAX_AWAIT_SHELL_BLOCK_MS}"
                                ),
                            )
                        })?
                    }
                };
                if block_ms > MAX_AWAIT_SHELL_BLOCK_MS {
                    return Err(CoreError::validation(
                        "invalid_tool_args",
                        format!(
                            "AwaitShell block_until_ms must be between 0 and {MAX_AWAIT_SHELL_BLOCK_MS}"
                        ),
                    ));
                }

                let shell_id_opt = args
                    .get("shell_id")
                    .or_else(|| args.get("shellId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let pattern = args
                    .get("pattern")
                    .and_then(Value::as_str)
                    .map(str::to_owned);

                // Sleep-only mode (no `shell_id`): sleep for `block_until_ms`, cancellable.
                let Some(shell_id) = shell_id_opt else {
                    if block_ms == 0 {
                        return Err(CoreError::validation(
                            "invalid_tool_args",
                            "shell_id is required when block_until_ms is 0",
                        ));
                    }
                    let started = std::time::Instant::now();
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(CoreError::unavailable(
                                "await_shell_cancelled",
                                "AwaitShell was interrupted before sleep completed",
                            ));
                        }
                        _ = tokio::time::sleep(Duration::from_millis(block_ms)) => {}
                    }
                    return Ok(ToolExecutionOutput::text(
                        json!({
                            "status": "slept",
                            "waitedMs": started.elapsed().as_millis() as u64,
                        })
                        .to_string(),
                    ));
                };

                let await_req = SandboxAwaitShellRequest {
                    bot_id: cfg.bot_id.clone(),
                    shell_id: shell_id.clone(),
                    block_until_ms: Some(block_ms),
                    pattern,
                };
                let process_env = if let Some(handler) = &self.custom_tools {
                    handler.resolve_process_secrets_env(cfg).await
                } else {
                    BTreeMap::new()
                };
                let mut resp = tokio::select! {
                    _ = cancel.cancelled() => {
                        return Err(CoreError::unavailable(
                            "await_shell_cancelled",
                            "AwaitShell was interrupted before completion",
                        ));
                    }
                    res = self.sandbox.await_shell(handle, &await_req) => match res {
                        Ok(r) => r,
                        Err(err) => return Err(scrub_core_error(err, &process_env)),
                    },
                };
                if !process_env.is_empty() {
                    resp.output = scrub_process_secrets_text(&resp.output, &process_env);
                    resp.error = resp
                        .error
                        .map(|e| scrub_process_secrets_text(&e, &process_env));
                    resp.regex_match = resp
                        .regex_match
                        .map(|m| scrub_process_secrets_text(&m, &process_env));
                }

                if matches!(resp.status.as_str(), "completed" | "failed" | "stopped") {
                    self.mark_background_shell_awaited(
                        &cfg.bot_id,
                        &shell_id,
                        &resp.status,
                        resp.exit_code,
                    )
                    .await;
                }

                Ok(ToolExecutionOutput::text(
                    serde_json::to_string(&resp).unwrap_or(resp.output),
                ))
            }
            "ReadFile" => {
                let raw_path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
                    CoreError::validation("invalid_tool_args", "ReadFile requires 'path'")
                })?;
                let path =
                    resolve_task_scoped_path(raw_path, cfg.default_working_directory.as_deref());
                let res = self
                    .sandbox
                    .fs_op(handle, &SandboxFsOp::ReadFile { path: path.clone() })
                    .await?;
                if res.ok {
                    if let Some(b64) = res.content_base64.as_deref() {
                        let bytes = B64.decode(b64.trim()).map_err(|e| {
                            CoreError::unavailable(
                                "read_file_decode_failed",
                                format!("Failed decoding sandbox image bytes: {e}"),
                            )
                        })?;
                        return format_inspected_image_output(
                            &format!("Read image file: {path}"),
                            &bytes,
                        );
                    }
                    Ok(ToolExecutionOutput::text(res.content.unwrap_or_default()))
                } else {
                    let err_text = res.error.unwrap_or_else(|| "ReadFile failed".to_owned());
                    // Fallback for older remote `botseat-computer` containers whose `ReadFile`
                    // still calls `fs::read_to_string` on binary image files.
                    if err_text.contains("valid UTF-8")
                        && let Ok(bytes) =
                            read_sandbox_binary_file(self.sandbox.as_ref(), handle, cfg, &path)
                                .await
                        && sniff_avatar_image(&bytes).is_some_and(|f| f.is_raster())
                    {
                        return format_inspected_image_output(
                            &format!("Read image file: {path}"),
                            &bytes,
                        );
                    }
                    Err(CoreError::unavailable("read_file_failed", err_text))
                }
            }
            "WriteFile" => {
                let raw_path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
                    CoreError::validation("invalid_tool_args", "WriteFile requires 'path'")
                })?;
                let path =
                    resolve_task_scoped_path(raw_path, cfg.default_working_directory.as_deref());
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                // Serialize concurrent writes to the same canonical path across workers (`Spec 023` §2.3.3).
                let file_guard = if let Some(ref pool) = self.pool {
                    let lock_key = format!("{}:{}", cfg.bot_id, path);
                    Some(
                        PgAdvisoryResourceGuard::acquire_with_wait(
                            pool,
                            SHARED_FILE_WRITE_LOCK_NS,
                            &lock_key,
                            Duration::from_secs(15),
                            cancel,
                            "shared_file_write_busy",
                            "Another task is currently writing to this file",
                        )
                        .await?,
                    )
                } else {
                    None
                };
                let res = self
                    .sandbox
                    .fs_op(
                        handle,
                        &SandboxFsOp::WriteFile {
                            path: path.clone(),
                            content: content.to_owned(),
                        },
                    )
                    .await;
                if let Some(g) = file_guard {
                    g.release().await;
                }
                let res = res?;
                if res.ok {
                    Ok(ToolExecutionOutput::text(format!("Wrote '{path}'")))
                } else {
                    Err(CoreError::unavailable(
                        "write_file_failed",
                        res.error.unwrap_or_else(|| "WriteFile failed".to_owned()),
                    ))
                }
            }
            "ListDir" => {
                let raw_path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let path =
                    resolve_task_scoped_path(raw_path, cfg.default_working_directory.as_deref());
                let res = self
                    .sandbox
                    .fs_op(handle, &SandboxFsOp::ListDir { path: path.clone() })
                    .await?;
                if res.ok {
                    Ok(ToolExecutionOutput::text(res.entries.join("\n")))
                } else {
                    Err(CoreError::unavailable(
                        "list_dir_failed",
                        res.error.unwrap_or_else(|| "ListDir failed".to_owned()),
                    ))
                }
            }
            "Screenshot" => {
                if self.catalog.namespace_meta("desktop").is_none() {
                    return Err(CoreError::forbidden(
                        "graphical_worker_unavailable",
                        "Desktop graphical tools are unavailable or disabled by workspace task settings",
                    ));
                }
                let gui_guard = self.acquire_gui_resource_guard(cfg, cancel).await?;
                let png = self.sandbox.screen_screenshot(handle).await;
                if let Some(g) = gui_guard {
                    g.release().await;
                }
                format_inspected_image_output("Captured cloud computer desktop screenshot", &png?)
            }
            "Computer" => {
                if self.catalog.namespace_meta("desktop").is_none() {
                    return Err(CoreError::forbidden(
                        "graphical_worker_unavailable",
                        "Desktop graphical tools are unavailable or disabled by workspace task settings",
                    ));
                }
                let gui_guard = self.acquire_gui_resource_guard(cfg, cancel).await?;
                let res: Result<ToolExecutionOutput, CoreError> = async {
                    let is_pure_screenshot = args
                        .get("action")
                        .and_then(|v| v.as_str())
                        .is_some_and(|a| a == "screenshot")
                        && args.get("actions").is_none();
                    if !is_pure_screenshot {
                        let _ = self.sandbox.screen_actions(handle, args).await?;
                        // Brief settle delay (500ms) so UI animations/menus paint
                        // before capturing the updated desktop screenshot.
                        let final_action = args
                            .get("actions")
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.last())
                            .and_then(|item| item.get("action"))
                            .and_then(|v| v.as_str())
                            .or_else(|| args.get("action").and_then(|v| v.as_str()));
                        if !matches!(final_action, Some("wait" | "screenshot")) {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    }
                    let png = self.sandbox.screen_screenshot(handle).await?;
                    format_inspected_image_output(
                        "Executed desktop action(s) and captured updated desktop screenshot",
                        &png,
                    )
                }
                .await;
                if let Some(g) = gui_guard {
                    g.release().await;
                }
                res
            }
            name if name.starts_with("browser_") => {
                if self.catalog.namespace_meta("browser").is_none() {
                    return Err(CoreError::forbidden(
                        "graphical_worker_unavailable",
                        "Browser tools are unavailable or disabled by workspace task settings",
                    ));
                }
                let gui_guard = self.acquire_gui_resource_guard(cfg, cancel).await?;
                let out = self.sandbox.browser_call(handle, name, args).await;
                if let Some(g) = gui_guard {
                    g.release().await;
                }
                let out = out?;
                if name == "browser_take_screenshot" {
                    let b64_opt = out
                        .get("data")
                        .and_then(|d| d.get("data").or_else(|| d.get("base64")))
                        .or_else(|| out.get("base64"))
                        .and_then(|v| v.as_str());
                    if let Some(b64) = b64_opt
                        && let Ok(bytes) = B64.decode(b64.trim())
                        && !bytes.is_empty()
                    {
                        return format_inspected_image_output(
                            "Captured sandbox browser screenshot",
                            &bytes,
                        );
                    }
                }
                Ok(ToolExecutionOutput::text(out.to_string()))
            }
            other => Err(CoreError::validation(
                "unknown_tool",
                format!("Unsupported tool '{other}'"),
            )),
        }
    }

    async fn record_background_shell_started(
        &self,
        cfg: &AgentTurnConfig,
        handle: &SandboxInstanceHandle,
        shell_id: &str,
        command: &str,
        title: Option<&str>,
    ) {
        let Some(pool) = &self.pool else {
            return;
        };
        let next_seq: i32 = match sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_items WHERE run_id = $1",
        )
        .bind(cfg.run_id)
        .fetch_one(pool)
        .await
        {
            Ok(s) => s,
            Err(err) => {
                warn!(run_id = %cfg.run_id, shell_id, error = %err, "Failed computing next run_items sequence for background shell");
                return;
            }
        };
        let payload = json!({
            "background": true,
            "shellId": shell_id,
            "command": command.chars().take(4000).collect::<String>(),
            "title": title,
            "botId": cfg.bot_id,
            "channelId": cfg.channel_id,
            "computerId": cfg.computer_id,
            "providerKind": handle.provider_kind.as_str(),
            "providerRef": handle.provider_ref,
            "endpointUrl": handle.endpoint_url,
        });
        let _ = sqlx::query(
            r#"
            INSERT INTO run_items (id, run_id, sequence, kind, status, payload, created_at, updated_at)
            VALUES ($1, $2, $3, 'command', 'running', $4, now(), now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(cfg.run_id)
        .bind(next_seq)
        .bind(payload)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            "UPDATE runs SET background_work_pending = true, updated_at = now() WHERE id = $1",
        )
        .bind(cfg.run_id)
        .execute(pool)
        .await;
    }

    async fn mark_background_shell_awaited(
        &self,
        bot_id_str: &str,
        shell_id: &str,
        status: &str,
        exit_code: Option<i32>,
    ) {
        let Some(pool) = &self.pool else {
            return;
        };
        let Ok(bot_uuid) = Uuid::parse_str(bot_id_str) else {
            return;
        };
        let item_status = if status == "stopped" {
            "cancelled"
        } else {
            "completed"
        };
        let patch = json!({
            "awaited": true,
            "revivalSuppressed": true,
            "status": status,
            "exitCode": exit_code,
        });
        let affected_runs: Vec<Uuid> = sqlx::query_scalar(
            r#"
            UPDATE run_items ri
            SET status = $3,
                payload = COALESCE(ri.payload, '{}'::jsonb) || $4::jsonb,
                updated_at = now()
            FROM runs r
            WHERE ri.run_id = r.id
              AND r.bot_id = $1
              AND ri.payload->>'shellId' = $2
              AND ri.status IN ('queued', 'running')
            RETURNING ri.run_id
            "#,
        )
        .bind(bot_uuid)
        .bind(shell_id)
        .bind(item_status)
        .bind(&patch)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for rid in affected_runs {
            let any_remaining: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1
                    FROM run_items
                    WHERE run_id = $1
                      AND kind IN ('command', 'tool')
                      AND status IN ('queued', 'running')
                      AND (
                          COALESCE((payload->>'background')::boolean, false) = true
                          OR payload ? 'shellId'
                      )
                )
                "#,
            )
            .bind(rid)
            .fetch_one(pool)
            .await
            .unwrap_or(false);
            let _ = sqlx::query(
                "UPDATE runs SET background_work_pending = $2, updated_at = now() WHERE id = $1",
            )
            .bind(rid)
            .bind(any_remaining)
            .execute(pool)
            .await;
        }
    }

    async fn execute_web_fetch(&self, args: &Value) -> Result<ToolExecutionOutput, CoreError> {
        let raw_url = args
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::validation("invalid_tool_args", "WebFetch requires 'url'"))?;
        let parsed = reqwest::Url::parse(raw_url).map_err(|e| {
            CoreError::validation(
                "invalid_url",
                format!("Invalid WebFetch URL '{raw_url}': {e}"),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(CoreError::validation(
                "unsupported_url_scheme",
                format!(
                    "WebFetch only permits http/https URLs (got '{}')",
                    parsed.scheme()
                ),
            ));
        }

        let mut resp = self
            .http
            .get(parsed)
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,image/avif,image/webp,image/png,image/jpeg,image/gif,*/*;q=0.8",
            )
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("web_fetch_failed", format!("WebFetch request failed: {e}"))
            })?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.starts_with("image/")
            && resp
                .content_length()
                .is_some_and(|n| n > MAX_AVATAR_BYTES as u64)
        {
            return Err(CoreError::validation(
                "image_too_large",
                "Fetched image exceeds the 5 MiB limit",
            ));
        }

        // Stream response bounded to MAX_AVATAR_BYTES + 1 so large remote bodies cannot exhaust memory.
        let mut bytes = Vec::new();
        let mut exceeded_avatar_cap = false;
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            CoreError::unavailable(
                "web_fetch_read_failed",
                format!("WebFetch body read failed: {e}"),
            )
        })? {
            if bytes.len() + chunk.len() > MAX_AVATAR_BYTES {
                let remaining = MAX_AVATAR_BYTES.saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..remaining]);
                exceeded_avatar_cap = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }

        if !status.is_success() {
            let slice = &bytes[..bytes.len().min(4096)];
            let body = String::from_utf8_lossy(slice);
            return Err(CoreError::unavailable(
                "web_fetch_http_error",
                format!("WebFetch returned HTTP {}: {}", status.as_u16(), body),
            ));
        }

        // Return raster images inline so vision models can visually inspect them (e.g. before cropping an avatar).
        if sniff_avatar_image(&bytes).is_some_and(|f| f.is_raster()) {
            if exceeded_avatar_cap {
                return Err(CoreError::validation(
                    "image_too_large",
                    "Fetched image exceeds the 5 MiB limit",
                ));
            }
            return format_inspected_image_output(&format!("Fetched image URL: {raw_url}"), &bytes);
        }

        let raw_truncated = exceeded_avatar_cap || bytes.len() > WEB_FETCH_MAX_RAW_BYTES;
        let slice = if bytes.len() > WEB_FETCH_MAX_RAW_BYTES {
            &bytes[..WEB_FETCH_MAX_RAW_BYTES]
        } else {
            &bytes[..]
        };
        let raw_body = String::from_utf8_lossy(slice);
        let extracted = format_web_fetch_body(&content_type, &raw_body);
        let orig_chars = extracted.chars().count();
        if orig_chars > WEB_FETCH_MAX_TEXT_CHARS {
            let head: String = extracted.chars().take(WEB_FETCH_MAX_TEXT_CHARS).collect();
            Ok(ToolExecutionOutput::text(format!(
                "{head}\n...[truncated from {orig_chars} to {WEB_FETCH_MAX_TEXT_CHARS} chars]"
            )))
        } else if raw_truncated {
            Ok(ToolExecutionOutput::text(format!(
                "{extracted}\n...[source response truncated at {WEB_FETCH_MAX_RAW_BYTES} bytes]"
            )))
        } else {
            Ok(ToolExecutionOutput::text(extracted))
        }
    }

    /// Update the live item inserted before a tool call, or insert a fresh one if that failed.
    async fn settle_run_item(
        &self,
        live_item_id: Option<Uuid>,
        run_id: Uuid,
        sequence: i32,
        kind: RunItemKind,
        status: &str,
        payload: Value,
    ) {
        if let (Some(pool), Some(item_id)) = (&self.pool, live_item_id) {
            match RuntimeRepo::new(pool.clone())
                .update_run_item(item_id, status, &payload)
                .await
            {
                Ok(true) => return,
                Ok(false) => {}
                Err(err) => {
                    warn!(run_id = %run_id, sequence, error = %err, "Failed to settle run_item");
                }
            }
        }
        self.persist_run_item(run_id, sequence, kind, status, payload)
            .await;
    }

    async fn persist_run_item(
        &self,
        run_id: Uuid,
        sequence: i32,
        kind: RunItemKind,
        status: &str,
        payload: Value,
    ) -> Option<Uuid> {
        let Some(pool) = &self.pool else {
            return None;
        };
        let now = Utc::now();
        let item = RunItem {
            id: new_uuid_v7(),
            run_id,
            sequence,
            kind,
            status: status.to_owned(),
            payload,
            created_at: now,
            updated_at: now,
        };
        let item_id = item.id;
        if let Err(err) = RuntimeRepo::new(pool.clone()).insert_run_item(&item).await {
            warn!(
                run_id = %run_id,
                sequence,
                kind = kind.as_str(),
                error = %err,
                "Failed to persist run_item to PostgreSQL"
            );
            return None;
        }
        Some(item_id)
    }

    /// Acquire exclusive cross-worker access to a graphical desktop/browser resource via
    /// PostgreSQL session advisory lock (NEVER inserting a second row into `bot_run_leases`).
    async fn acquire_gui_resource_guard(
        &self,
        cfg: &AgentTurnConfig,
        cancel: &CancellationToken,
    ) -> Result<Option<PgAdvisoryResourceGuard>, CoreError> {
        let Some(ref pool) = self.pool else {
            return Ok(None);
        };
        let resource_id = cfg
            .computer_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.bot_id);
        let guard = PgAdvisoryResourceGuard::acquire_with_wait(
            pool,
            GUI_RESOURCE_LOCK_NS,
            resource_id,
            Duration::from_secs(30),
            cancel,
            "gui_worker_busy",
            "The graphical desktop/browser resource is currently busy with another task",
        )
        .await?;
        Ok(Some(guard))
    }

    async fn finish_with_checkpoint(
        &self,
        cfg: &AgentTurnConfig,
        sandbox_handle: Option<&SandboxInstanceHandle>,
        home_store: Option<(&AgentHomeStore, &Path)>,
        mut outcome: AgentTurnOutcome,
    ) -> Result<AgentTurnOutcome, CoreError> {
        if let Some((store, workspace_dir)) = home_store {
            // Serialize cross-worker workspace archive export per `bot_id` (`Spec 023` §2.3.3).
            let cancel = CancellationToken::new();
            let archive_guard = if let Some(ref pool) = self.pool {
                PgAdvisoryResourceGuard::acquire_with_wait(
                    pool,
                    WORKSPACE_ARCHIVE_LOCK_NS,
                    &cfg.bot_id,
                    Duration::from_secs(30),
                    &cancel,
                    "workspace_archive_busy",
                    "Workspace archive export is currently locked by another worker",
                )
                .await
                .ok()
            } else {
                None
            };
            let export_res = if let Some(handle) = sandbox_handle {
                self.sandbox
                    .export_workspace(handle, workspace_dir, store)
                    .await
            } else {
                store.save_checkpoint(&cfg.bot_id, workspace_dir)
            };
            if let Some(g) = archive_guard {
                g.release().await;
            }
            let cp = export_res?;
            outcome.workspace_revision = Some(cp.revision);
        }
        Ok(outcome)
    }
}

/// Tool arguments as recorded in `run_items.payload.arguments` for the activity log; very large
/// argument objects (e.g. whole-file writes) are stored as a truncated JSON string.
fn run_item_arguments(args: &Value) -> Value {
    const MAX_LOGGED_ARG_CHARS: usize = 16_000;
    let text = args.to_string();
    if text.len() <= MAX_LOGGED_ARG_CHARS {
        return args.clone();
    }
    let mut cut = MAX_LOGGED_ARG_CHARS;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    Value::String(format!("{}…", &text[..cut]))
}

fn format_inspected_image_output(
    label: &str,
    bytes: &[u8],
) -> Result<ToolExecutionOutput, CoreError> {
    let info = inspect_image_for_vision(bytes)?;
    let dims = match (info.width, info.height) {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "unknown dimensions".to_owned(),
    };
    let text = format!(
        "{label} ({}, {dims}, {} bytes)",
        info.mime_type, info.byte_len
    );
    Ok(ToolExecutionOutput {
        text,
        images: info.preview_image.into_iter().collect(),
    })
}

/// Keep inline images only on the most recent `max_tool_messages` tool responses so multi-step
/// image searches do not resend stale base64 previews on every turn step.
/// Bound tool output to strictly `<= MAX_REPLAY_TOOL_OUTPUT_CHARS` before inserting it into the
/// in-loop `messages` buffer so `agent_messages_to_replay` is a guaranteed 0-byte no-op and never
/// diverges from the live KV cache prefix on the next turn.
///
/// For untrusted outputs, bounding happens inside the `<untrusted_tool_output>` wrapper so the
/// closing security fence is never sliced off.
pub(crate) fn format_bounded_tool_output(
    tool_name: &str,
    raw_text: &str,
    untrusted: bool,
) -> String {
    if !untrusted {
        return bound_replay_tool_output(raw_text);
    }
    if raw_text.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS {
        let wrapped = wrap_untrusted_tool_output(tool_name, raw_text);
        if wrapped.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS {
            return wrapped;
        }
    }
    let wrapper_overhead = wrap_untrusted_tool_output(tool_name, "").chars().count();
    let inner_budget = MAX_REPLAY_TOOL_OUTPUT_CHARS.saturating_sub(wrapper_overhead);
    let bounded_inner = bound_tool_output_chars(raw_text, inner_budget);
    let wrapped = wrap_untrusted_tool_output(tool_name, &bounded_inner);
    if wrapped.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS {
        return wrapped;
    }
    // Tag neutralization can expand spoofed closing tags slightly; shrink inner budget by the exact
    // overflow so the closing `</untrusted_tool_output>` tag remains intact within the cap.
    let overflow = wrapped
        .chars()
        .count()
        .saturating_sub(MAX_REPLAY_TOOL_OUTPUT_CHARS);
    let tighter_inner =
        bound_tool_output_chars(raw_text, inner_budget.saturating_sub(overflow + 16));
    wrap_untrusted_tool_output(tool_name, &tighter_inner)
}

/// Convert HTML `WebFetch` responses into concise Markdown (stripping `<script>`, `<style>`,
/// `<svg>`, and comments) while leaving non-HTML payloads (`text/plain`, JSON, XML) intact.
pub(crate) fn format_web_fetch_body(content_type: &str, raw_body: &str) -> String {
    let trimmed = raw_body.trim_start();
    let lower_head: String = trimmed
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    let is_html = content_type.contains("html")
        || lower_head.starts_with("<!doctype html")
        || lower_head.starts_with("<html");
    if !is_html {
        return raw_body.to_owned();
    }
    let (title, md) = html_to_markdown(raw_body);
    let title_trimmed = title.trim();
    if !title_trimmed.is_empty() && !md.starts_with(&format!("# {title_trimmed}")) {
        format!("# {title_trimmed}\n\n{md}")
    } else {
        md
    }
}

fn prune_older_tool_images(messages: &mut [AgentTurnMessage], max_tool_messages: usize) {
    let mut kept = 0usize;
    for msg in messages.iter_mut().rev() {
        if msg.role == "tool" && !msg.images.is_empty() {
            kept += 1;
            if kept > max_tool_messages {
                msg.images.clear();
            }
        }
    }
}

/// Read raw file bytes (binary image or text/SVG) from the active sandbox workspace via the
/// unified `SandboxExecutionDriver::read_file_bytes` method (which handles native streaming
/// reads plus legacy shell fallback automatically).
pub async fn read_sandbox_binary_file(
    sandbox: &dyn SandboxExecutionDriver,
    handle: &SandboxInstanceHandle,
    _cfg: &AgentTurnConfig,
    path: &str,
) -> Result<Vec<u8>, CoreError> {
    let bytes = sandbox
        .read_file_bytes(handle, path, MAX_AVATAR_BYTES as u64)
        .await?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(CoreError::validation(
            "invalid_avatar",
            "Image must be non-empty and under 5 MiB",
        ));
    }
    Ok(bytes)
}

fn is_length_finish_reason(reason: Option<&str>) -> bool {
    let Some(r) = reason else {
        return false;
    };
    matches!(
        r.trim().to_ascii_lowercase().as_str(),
        "length" | "max_tokens" | "max_output_tokens"
    )
}

/// Scrub decrypted `process_secrets` values (length >= 4, raw and base64 variants) from sandbox
/// `Shell` / `AwaitShell` outputs or errors so secrets injected into child processes never leak
/// back into LLM context, `run_items`, or chat history.
fn scrub_process_secrets_text(text: &str, secrets: &BTreeMap<String, String>) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_owned();
    }
    let mut variants: Vec<String> = Vec::new();
    let mut push_unique = |cand: String| {
        if cand.len() >= 4 && !variants.contains(&cand) {
            variants.push(cand);
        }
    };
    for val in secrets.values() {
        if val.len() < 4 {
            continue;
        }
        push_unique(val.clone());
        push_unique(B64.encode(val.as_bytes()));
        push_unique(base64::engine::general_purpose::STANDARD_NO_PAD.encode(val.as_bytes()));
        push_unique(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(val.as_bytes()));
    }
    if variants.is_empty() {
        return text.to_owned();
    }
    variants.sort_by_key(|v| std::cmp::Reverse(v.len()));
    let mut out = text.to_owned();
    for v in &variants {
        out = out.replace(v, "[REDACTED]");
    }
    out
}

fn scrub_core_error(err: CoreError, secrets: &BTreeMap<String, String>) -> CoreError {
    if secrets.is_empty() {
        return err;
    }
    let scrub = |m: String| scrub_process_secrets_text(&m, secrets);
    match err {
        CoreError::Validation { code, message, .. } => CoreError::validation(code, scrub(message)),
        CoreError::Unauthorized { code, message, .. } => {
            CoreError::unauthorized(code, scrub(message))
        }
        CoreError::Forbidden { code, message, .. } => CoreError::forbidden(code, scrub(message)),
        CoreError::NotFound { code, message, .. } => CoreError::not_found(code, scrub(message)),
        CoreError::Conflict { code, message, .. } => CoreError::conflict(code, scrub(message)),
        CoreError::Unprocessable { code, message, .. } => {
            CoreError::unprocessable(code, scrub(message))
        }
        CoreError::UpgradeRequired { code, message, .. } => {
            CoreError::upgrade_required(code, scrub(message))
        }
        CoreError::Unavailable { code, message, .. } => {
            CoreError::unavailable(code, scrub(message))
        }
    }
}

#[cfg(test)]
mod avatar_vision_tests {
    use super::*;
    use std::sync::Mutex;

    use crate::sandbox::{LocalVmConfig, LocalVmDriver};

    struct InspectingModel {
        calls: Mutex<Vec<Vec<AgentTurnMessage>>>,
    }

    #[async_trait]
    impl ModelTurnProvider for InspectingModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            let mut guard = self.calls.lock().unwrap();
            let turn = guard.len();
            guard.push(input.messages.clone());
            if turn == 0 {
                Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_read_img".to_owned(),
                        tool_name: "ReadFile".to_owned(),
                        arguments: json!({ "path": "coach.png" }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                })
            } else {
                Ok(ModelTurnOutput {
                    assistant_text: Some("Saw the image clearly.".to_owned()),
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                })
            }
        }
    }

    #[tokio::test]
    async fn read_file_returns_inline_image_and_dimensions_for_png() {
        let dir = tempfile::tempdir().unwrap();
        let driver = Arc::new(LocalVmDriver::new(LocalVmConfig {
            workspace_root: dir.path().to_path_buf(),
            ..LocalVmConfig::default()
        }));
        let handle = SandboxInstanceHandle {
            provider_kind: botseat_core::SandboxProviderKind::LocalVm,
            bot_id: "bot-img".to_owned(),
            provider_ref: "local-test".to_owned(),
            endpoint_url: None,
            workspace_revision: 0,
        };
        let bot_dir = dir.path().join("bot-img");
        std::fs::create_dir_all(&bot_dir).unwrap();
        // Valid 1x1 PNG
        let tiny_png = B64
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        std::fs::write(bot_dir.join("coach.png"), &tiny_png).unwrap();

        let model = Arc::new(InspectingModel {
            calls: Mutex::new(Vec::new()),
        });
        let mut agent_loop = NativeAgentLoop::new(model.clone(), driver);
        let cfg = AgentTurnConfig {
            bot_id: "bot-img".to_owned(),
            ..AgentTurnConfig::default()
        };

        let out = agent_loop
            .run_turn(
                &cfg,
                "Inspect coach.png",
                Some(&handle),
                None,
                CancellationToken::new(),
            )
            .await
            .expect("turn succeeds");
        assert_eq!(out.final_text, "Saw the image clearly.");

        let recorded = model.calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        let tool_msg = recorded[1]
            .iter()
            .find(|m| m.role == "tool")
            .expect("tool result message");
        assert!(tool_msg.content.contains("1x1"));
        assert!(tool_msg.content.contains("image/png"));
        assert_eq!(tool_msg.images.len(), 1);
        assert_eq!(tool_msg.images[0].mime_type, "image/png");
    }

    struct LazyDisclosureModel {
        seen_tool_names: Mutex<Vec<Vec<String>>>,
        seen_tool_shas: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ModelTurnProvider for LazyDisclosureModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            let mut guard = self.seen_tool_names.lock().unwrap();
            let step = guard.len();
            guard.push(
                input
                    .available_tools
                    .iter()
                    .map(|t| t.name.clone())
                    .collect(),
            );
            let tools_val = serde_json::to_value(&input.available_tools).unwrap();
            self.seen_tool_shas
                .lock()
                .unwrap()
                .push(sha256_short_hex(&canonical_json_string(&tools_val)));
            match step {
                0 => Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_find_1".to_owned(),
                        tool_name: FIND_TOOLS_NAME.to_owned(),
                        arguments: json!({ "namespace": "builtin" }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
                1 => Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_usage_1".to_owned(),
                        tool_name: CALL_TOOL_NAME.to_owned(),
                        // Deliberately pass stringified JSON arguments to verify lenient repair!
                        arguments: json!({
                            "namespace": "builtin",
                            "toolName": "GetTokenUsage",
                            "arguments": "{\"period\":\"today\"}"
                        }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
                _ => Ok(ModelTurnOutput {
                    assistant_text: Some("Today's total usage is 4200 tokens.".to_owned()),
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
            }
        }
    }

    struct MockUsageCustomHandler;

    #[async_trait]
    impl CustomToolHandler for MockUsageCustomHandler {
        fn extra_tools(&self) -> Vec<ToolDescriptor> {
            Vec::new()
        }

        async fn handle_tool(
            &self,
            _call_id: &str,
            tool_name: &str,
            args: &Value,
            _cfg: &AgentTurnConfig,
        ) -> Result<Option<String>, CoreError> {
            if tool_name == "GetTokenUsage" {
                return Ok(Some(
                    json!({
                        "ok": true,
                        "period": args.get("period").and_then(Value::as_str).unwrap_or("30d"),
                        "summary": { "totalTokens": 4200 }
                    })
                    .to_string(),
                ));
            }
            Ok(None)
        }
    }

    #[tokio::test]
    async fn find_tools_and_call_tool_keep_top_level_tools_sha_byte_identical_across_steps() {
        let model = Arc::new(LazyDisclosureModel {
            seen_tool_names: Mutex::new(Vec::new()),
            seen_tool_shas: Mutex::new(Vec::new()),
        });
        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver))
                .with_custom_tool_handler(Arc::new(MockUsageCustomHandler));

        agent_loop.catalog_mut().register_lazy_category(
            "builtin",
            "Built-in workspace tools",
            vec![ToolDescriptor {
                name: "GetTokenUsage".to_owned(),
                namespace: "builtin".to_owned(),
                description: "Query real workspace token usage.".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": { "period": { "type": "string" } }
                }),
                requires_sandbox: false,
                untrusted_output: false,
            }],
        );

        let out = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Analyze today's token usage",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("multi-step FindTools -> CallTool turn succeeds");
        assert_eq!(out.final_text, "Today's total usage is 4200 tokens.");
        assert_eq!(out.steps_executed, 3);
        assert!(out.delivered_find_tools.contains_key("builtin"));

        let seen = model.seen_tool_names.lock().unwrap();
        let shas = model.seen_tool_shas.lock().unwrap();
        assert_eq!(seen.len(), 3);
        // Top-level tools MUST contain FindTools + CallTool and NEVER mutate across steps!
        assert!(seen[0].iter().any(|t| t == FIND_TOOLS_NAME));
        assert!(seen[0].iter().any(|t| t == CALL_TOOL_NAME));
        assert!(!seen[0].iter().any(|t| t == "GetTokenUsage"));
        assert_eq!(seen[0], seen[1]);
        assert_eq!(seen[1], seen[2]);
        assert_eq!(shas[0], shas[1]);
        assert_eq!(shas[1], shas[2]);
    }

    #[test]
    fn dynamic_tool_catalog_never_mutates_top_level_and_deduplicates_only_when_visible() {
        let catalog = DynamicToolCatalog::with_defaults();
        let no_sandbox = catalog.visible_tools(false);
        assert!(!no_sandbox.iter().any(|t| t.name == FIND_TOOLS_NAME));
        assert!(!no_sandbox.iter().any(|t| t.name == "browser_navigate"));

        let with_sandbox = catalog.visible_tools(true);
        assert!(with_sandbox.iter().any(|t| t.name == "Shell"));
        assert!(with_sandbox.iter().any(|t| t.name == FIND_TOOLS_NAME));
        assert!(with_sandbox.iter().any(|t| t.name == CALL_TOOL_NAME));
        assert!(!with_sandbox.iter().any(|t| t.name == "browser_navigate"));

        // First FindTools returns full 18 browser tool schemas and a content SHA
        let mut visible = BTreeMap::new();
        let (first_out, delivered) =
            catalog.handle_find_tools(&json!({ "namespace": "browser" }), true, None, &visible);
        assert!(first_out.contains("browser_navigate"));
        assert!(first_out.contains("browser_run_code"));
        let (ns, sha) = delivered.expect("first lookup returns delivered sha");
        assert_eq!(ns, "browser");

        // Second lookup while still visible in history returns deduplicated short notice
        visible.insert(ns, sha);
        let (second_out, delivered2) =
            catalog.handle_find_tools(&json!({ "namespace": "browser" }), true, None, &visible);
        assert!(second_out.contains("\"deduplicated\":true"));
        assert!(delivered2.is_none());

        // If truncated out of history (`visible` empty), returns full schemas again!
        let (third_out, delivered3) = catalog.handle_find_tools(
            &json!({ "namespace": "browser" }),
            true,
            None,
            &BTreeMap::new(),
        );
        assert!(third_out.contains("browser_navigate"));
        assert!(delivered3.is_some());

        // Top-level visible_tools stayed 100% unchanged!
        assert_eq!(catalog.visible_tools(true), with_sandbox);

        // allowed_tools filtering hides FindTools/CallTool when no dynamic tool is allowed
        let mut allowed_only_shell = BTreeSet::new();
        allowed_only_shell.insert("Shell".to_owned());
        let restricted = catalog.visible_tools_filtered(true, Some(&allowed_only_shell));
        assert_eq!(restricted.len(), 1);
        assert_eq!(restricted[0].name, "Shell");
    }

    struct SequenceModel {
        outputs: Mutex<std::collections::VecDeque<ModelTurnOutput>>,
        seen_max_output_tokens: Mutex<Vec<Option<u32>>>,
    }

    #[async_trait]
    impl ModelTurnProvider for SequenceModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            self.seen_max_output_tokens
                .lock()
                .unwrap()
                .push(input.max_output_tokens);
            let next = self.outputs.lock().unwrap().pop_front().unwrap_or_default();
            Ok(next)
        }
    }

    #[tokio::test]
    async fn default_config_defers_max_output_tokens_and_retries_length_truncated_empty_turn() {
        let model = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: Some("Recovered after concise retry.".to_owned()),
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 120,
                    finish_reason: Some("stop".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });

        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver));
        let out = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Beautify the Word report",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("retry should recover");
        assert_eq!(out.final_text, "Recovered after concise retry.");
        assert_eq!(out.steps_executed, 2);
        assert_eq!(
            *model.seen_max_output_tokens.lock().unwrap(),
            vec![None, None]
        );
    }

    #[tokio::test]
    async fn repeated_length_truncated_empty_turn_returns_explicit_error() {
        let model = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });

        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver));
        let err = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Beautify the Word report",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect_err("repeated truncated empty turn must fail");
        assert_eq!(err.code(), "model_output_truncated");
    }

    struct StubBitwardenPluginBridge {
        called_names: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl PluginToolBridge for StubBitwardenPluginBridge {
        async fn visible_plugin_tools(
            &self,
            _task_context: &str,
        ) -> Result<Vec<ToolDescriptor>, CoreError> {
            Ok(vec![ToolDescriptor {
                name: "bitwarden:search_bitwarden_items".to_owned(),
                namespace: "plugin:bitwarden".to_owned(),
                description: "Search Bitwarden login metadata".to_owned(),
                parameters: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
                requires_sandbox: false,
                untrusted_output: true,
            }])
        }

        async fn execute_plugin_tool(
            &self,
            _call_id: &str,
            tool_name: &str,
            _args: &Value,
            _cfg: &AgentTurnConfig,
        ) -> Result<Option<String>, CoreError> {
            self.called_names.lock().unwrap().push(tool_name.to_owned());
            if tool_name == "bitwarden:search_bitwarden_items" {
                return Ok(Some(
                    json!({"ok": true, "items": [{"id": "bw-1"}]}).to_string(),
                ));
            }
            Ok(None)
        }
    }

    #[tokio::test]
    async fn call_tool_bare_mcp_name_checks_canonical_allowlist_for_computer_use_and_blocks_others()
    {
        let bridge = Arc::new(StubBitwardenPluginBridge {
            called_names: Mutex::new(Vec::new()),
        });

        // 1. `computerUse`-style allowlist includes canonical `bitwarden:search_bitwarden_items`;
        //    model invokes bare `CallTool("bitwarden", "search_bitwarden_items", ...)` -> succeeds!
        let model_ok = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: vec![ModelToolCall {
                        call_id: "call-bw-1".to_owned(),
                        tool_name: CALL_TOOL_NAME.to_owned(),
                        arguments: json!({
                            "namespace": "bitwarden",
                            "toolName": "search_bitwarden_items",
                            "arguments": { "query": "portal" }
                        }),
                    }],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 40,
                    finish_reason: Some("tool_calls".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: Some("Found item bw-1.".to_owned()),
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 20,
                    finish_reason: Some("stop".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });
        let mut loop_ok = NativeAgentLoop::new(model_ok, Arc::new(crate::sandbox::NoneDriver))
            .with_plugin_tool_bridge(bridge.clone());
        let cfg_ok = AgentTurnConfig {
            allowed_tools: Some(vec![
                FIND_TOOLS_NAME.to_owned(),
                CALL_TOOL_NAME.to_owned(),
                "bitwarden:search_bitwarden_items".to_owned(),
            ]),
            ..AgentTurnConfig::default()
        };
        let out_ok = loop_ok
            .run_turn(
                &cfg_ok,
                "Search portal login",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("bare MCP CallTool with canonical allowlist entry must succeed");
        assert_eq!(out_ok.final_text, "Found item bw-1.");
        assert_eq!(
            *bridge.called_names.lock().unwrap(),
            vec!["bitwarden:search_bitwarden_items".to_owned()]
        );

        // 2. Non-`computerUse` allowlist excludes `bitwarden:search_bitwarden_items`;
        //    bare `CallTool("bitwarden", "search_bitwarden_items", ...)` MUST still fail `tool_not_allowed`!
        let model_denied = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: vec![ModelToolCall {
                        call_id: "call-bw-2".to_owned(),
                        tool_name: CALL_TOOL_NAME.to_owned(),
                        arguments: json!({
                            "namespace": "bitwarden",
                            "toolName": "search_bitwarden_items",
                            "arguments": { "query": "portal" }
                        }),
                    }],
                    waiting_for_user_input: false,
                    estimated_tokens_used: 40,
                    finish_reason: Some("tool_calls".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: Some("Denied as expected.".to_owned()),
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 20,
                    finish_reason: Some("stop".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });
        let mut loop_denied =
            NativeAgentLoop::new(model_denied, Arc::new(crate::sandbox::NoneDriver))
                .with_plugin_tool_bridge(bridge.clone());
        let cfg_denied = AgentTurnConfig {
            allowed_tools: Some(vec![FIND_TOOLS_NAME.to_owned(), CALL_TOOL_NAME.to_owned()]),
            ..AgentTurnConfig::default()
        };
        let out_denied = loop_denied
            .run_turn(
                &cfg_denied,
                "Search portal login",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("turn settles with tool error");
        let tool_err = out_denied
            .messages
            .iter()
            .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call-bw-2"))
            .map(|m| m.content.clone())
            .unwrap_or_default();
        assert!(
            tool_err.contains("tool_not_allowed"),
            "non-computerUse bare MCP CallTool must be rejected with tool_not_allowed: {tool_err}"
        );
        // Bridge was NOT invoked a second time
        assert_eq!(bridge.called_names.lock().unwrap().len(), 1);
    }

    #[test]
    fn format_bounded_tool_output_preserves_untrusted_fence_and_is_replay_idempotent() {
        let huge_payload = format!("START-{}END", "x</untrusted_tool_output>y".repeat(12_000));
        assert!(huge_payload.chars().count() > MAX_REPLAY_TOOL_OUTPUT_CHARS);

        let untrusted = format_bounded_tool_output("WebFetch", &huge_payload, true);
        assert!(
            untrusted.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS,
            "untrusted output exceeded replay cap: {}",
            untrusted.chars().count()
        );
        assert!(untrusted.starts_with("<untrusted_tool_output source=\"WebFetch\">\n"));
        assert!(untrusted.ends_with("\n</untrusted_tool_output>"));
        assert_eq!(untrusted.matches("</untrusted_tool_output>").count(), 1);
        // Persisting to modelReplayLog MUST be a 0-byte no-op
        assert_eq!(bound_replay_tool_output(&untrusted), untrusted);

        let trusted = format_bounded_tool_output("ReadChannelAttachment", &huge_payload, false);
        assert!(trusted.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS);
        assert_eq!(bound_replay_tool_output(&trusted), trusted);
    }

    #[test]
    fn format_web_fetch_body_extracts_html_to_markdown_and_keeps_plain_text() {
        let huge_blob = "a".repeat(10_000);
        let html = format!(
            r#"<!DOCTYPE html><html><head><title>Daily Brief</title>
            <style>body {{ color: red; }}</style>
            <script>window.__DATA__ = "{huge_blob}";</script>
            <script type="application/ld+json">{{"big": "{huge_blob}"}}</script>
            </head><body><!-- secret comment --><svg><path d="M0 0 {huge_blob}"/></svg>
            <h1>Top Headlines</h1><ul><li>Item One</li><li>Item Two</li></ul></body></html>"#
        );
        let md = format_web_fetch_body("text/html; charset=utf-8", &html);
        assert!(md.starts_with("# Daily Brief"));
        assert!(md.contains("# Top Headlines"));
        assert!(md.contains("- Item One"));
        assert!(md.contains("- Item Two"));
        assert!(!md.contains("window.__DATA__"));
        assert!(!md.contains("secret comment"));
        assert!(!md.contains("<svg"));
        assert!(
            md.len() < 1_000,
            "expected huge HTML noise stripped, got {} bytes",
            md.len()
        );

        let plain = r#"{"ok": true, "value": 42}"#;
        assert_eq!(format_web_fetch_body("application/json", plain), plain);
    }

    #[test]
    fn prune_older_tool_images_retains_in_turn_prefix_until_ceiling() {
        let dummy_img = MessageImage {
            mime_type: "image/png".to_owned(),
            data_base64: "AAAA".to_owned(),
        };
        let mut msgs: Vec<AgentTurnMessage> = (0..6)
            .map(|i| AgentTurnMessage {
                role: "tool".to_owned(),
                content: format!("img {i}"),
                tool_call_id: Some(format!("c{i}")),
                tool_name: Some("Screenshot".to_owned()),
                tool_calls: Vec::new(),
                images: vec![dummy_img.clone()],
            })
            .collect();
        prune_older_tool_images(&mut msgs, MAX_IN_TURN_TOOL_IMAGES);
        assert!(
            msgs.iter().all(|m| m.images.len() == 1),
            "6 images must all remain untouched to avoid mid-turn KV cache invalidation"
        );

        for i in 6..10 {
            msgs.push(AgentTurnMessage {
                role: "tool".to_owned(),
                content: format!("img {i}"),
                tool_call_id: Some(format!("c{i}")),
                tool_name: Some("Screenshot".to_owned()),
                tool_calls: Vec::new(),
                images: vec![dummy_img.clone()],
            });
        }
        prune_older_tool_images(&mut msgs, MAX_IN_TURN_TOOL_IMAGES);
        assert!(msgs[0].images.is_empty());
        assert!(msgs[1].images.is_empty());
        assert!(msgs[2..].iter().all(|m| m.images.len() == 1));
    }

    #[test]
    fn scrub_process_secrets_text_redacts_raw_and_base64_values() {
        let mut env = BTreeMap::new();
        env.insert(
            "UNRAID_ROOT_PASSWORD".to_owned(),
            "MyUnraidPass#2026".to_owned(),
        );
        env.insert("SHORT_IGNORED".to_owned(), "ok".to_owned());

        let b64 = B64.encode(b"MyUnraidPass#2026");
        let raw = format!("status=ok pwd=MyUnraidPass#2026 encoded={b64}");
        let scrubbed = scrub_process_secrets_text(&raw, &env);
        assert!(!scrubbed.contains("MyUnraidPass#2026"));
        assert!(!scrubbed.contains(&b64));
        assert!(scrubbed.contains("status=ok"));
        assert_eq!(scrubbed.matches("[REDACTED]").count(), 2);
    }

    #[test]
    fn find_tools_supports_pipe_alternation_and_multi_term_queries() {
        let mut catalog = DynamicToolCatalog::with_defaults();
        catalog.register_lazy_category(
            "builtin",
            "Built-in workspace and Outcome tools",
            vec![default_contract_tool(
                "QueryOutcomes",
                "builtin",
                false,
                false,
            )],
        );
        let visible = BTreeMap::new();

        // Pipe-separated OR query (matches "note" inside QueryOutcomes description)
        let (raw_pipe, _) =
            catalog.handle_find_tools(&json!({ "query": "note|memo|笔记" }), false, None, &visible);
        let parsed_pipe: Value = serde_json::from_str(&raw_pipe).unwrap();
        let pipe_matches = parsed_pipe["matches"].as_array().unwrap();
        assert!(
            pipe_matches.iter().any(|m| m["tool"] == "QueryOutcomes"),
            "pipe query must match QueryOutcomes: {parsed_pipe}"
        );

        // Space-separated AND query across tool name + description
        let (raw_multi, _) =
            catalog.handle_find_tools(&json!({ "query": "query note" }), false, None, &visible);
        let parsed_multi: Value = serde_json::from_str(&raw_multi).unwrap();
        let multi_matches = parsed_multi["matches"].as_array().unwrap();
        assert!(
            multi_matches.iter().any(|m| m["tool"] == "QueryOutcomes"),
            "multi-term query must match QueryOutcomes: {parsed_multi}"
        );
    }
}
