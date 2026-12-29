//! Enterprise policy directives (`FP-081`) and enterprise plugin center wire models (`FP-082`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical set of mandatory policy types recognized by employee instances (`hub-protocol-contract.md` §6.2).
pub const KNOWN_MANDATORY_POLICY_TYPES: &[&str] = &[
    "plugin_disabled",
    "plugin_suspended",
    "asset_suspended",
    "approval_gate_required",
    "external_egress_restricted",
    "template_force_revoked",
    "reauth_required",
    "compliance_rule_updated",
    "app_plugin_policy_changed",
    "tool_suspended",
    "member_revoked",
    "pause_active",
    "block_new_import",
    "space_policy_state_changed",
    "client_capabilities_updated",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEnforcement {
    Advisory,
    Mandatory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnterprisePolicyDirective {
    pub directive_id: String,
    pub policy_type: String,
    #[serde(default = "default_enforcement")]
    pub enforcement: PolicyEnforcement,
    #[serde(default)]
    pub policy_version: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub target_asset_key: Option<String>,
    #[serde(default)]
    pub target_entity_type: Option<String>,
    #[serde(default)]
    pub target_entity_id: Option<String>,
    #[serde(default)]
    pub plugin_key: Option<String>,
    #[serde(default)]
    pub payload: Value,
}

fn default_enforcement() -> PolicyEnforcement {
    PolicyEnforcement::Mandatory
}

pub fn is_known_mandatory_policy_type(policy_type: &str) -> bool {
    let norm = policy_type.trim().to_ascii_lowercase();
    KNOWN_MANDATORY_POLICY_TYPES.contains(&norm.as_str())
}

/// Return all directives that declare `enforcement = mandatory` with an unrecognized `policy_type`.
pub fn find_unknown_mandatory_policies(
    directives: &[EnterprisePolicyDirective],
) -> Vec<&EnterprisePolicyDirective> {
    directives
        .iter()
        .filter(|d| {
            d.enforcement == PolicyEnforcement::Mandatory
                && !is_known_mandatory_policy_type(&d.policy_type)
        })
        .collect()
}

pub const MIN_ENTERPRISE_PLUGIN_POLICY_TTL_MS: u64 = 5_000;
pub const MAX_ENTERPRISE_PLUGIN_POLICY_TTL_MS: u64 = 60_000;
pub const DEFAULT_ENTERPRISE_PLUGIN_POLICY_TTL_MS: u64 = 30_000;

/// Plugins blocked by default in enterprise mode unless explicitly allowed by Hub policy (`FP-082`).
pub const DEFAULT_BLOCKED_ENTERPRISE_PLUGINS: &[&str] =
    &["codex-host", "dsh-web", "t3-code", "x-search"];

pub fn clamp_plugin_policy_ttl_ms(raw_ms: Option<u64>) -> u64 {
    raw_ms
        .unwrap_or(DEFAULT_ENTERPRISE_PLUGIN_POLICY_TTL_MS)
        .clamp(
            MIN_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
            MAX_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
        )
}

pub fn normalize_enterprise_plugin_key(key: &str) -> String {
    key.trim().to_ascii_lowercase()
}

pub fn is_default_blocked_enterprise_plugin(key: &str) -> bool {
    let norm = normalize_enterprise_plugin_key(key);
    DEFAULT_BLOCKED_ENTERPRISE_PLUGINS.contains(&norm.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnterprisePluginPolicyStatus {
    Synced,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseMcpConfig {
    pub endpoint: String,
    #[serde(default = "default_http_transport")]
    pub transport: String,
    #[serde(default = "default_mcp_auth")]
    pub auth: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

fn default_http_transport() -> String {
    "http".to_owned()
}

fn default_mcp_auth() -> String {
    "none".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HubEffectivePluginItem {
    pub plugin_key: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_name_zh: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub description_zh: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    /// `"builtin"` | `"enterprise_custom"` | `"enterprise_mcp"`
    #[serde(default = "default_source_origin")]
    pub source_origin: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub package_download_path: Option<String>,
    #[serde(default)]
    pub package_sha256: Option<String>,
    #[serde(default)]
    pub mcp_config: Option<EnterpriseMcpConfig>,
}

fn default_source_origin() -> String {
    "builtin".to_owned()
}

fn default_true() -> bool {
    true
}

/// Real-time install check response from Hub `POST /api/v1/app-plugins/:pluginKey/install-check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallCheckResponse {
    /// `"ALLOW"` | `"DENY"`
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub policy_version: Option<i64>,
}
