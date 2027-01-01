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

/// Guided credential / setup field for an enterprise or curated online MCP plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseMcpSetupField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `"header"` (default) or `"env"`
    #[serde(default = "default_field_target")]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_template: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

fn default_field_target() -> String {
    "header".to_owned()
}

fn default_credential_mode() -> String {
    "employee_personal".to_owned()
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseMcpConfig {
    pub endpoint: String,
    #[serde(default = "default_http_transport")]
    pub transport: String,
    #[serde(default = "default_mcp_auth")]
    pub auth: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// `"employee_personal"` (default) | `"enterprise_shared"`
    #[serde(default = "default_credential_mode")]
    pub credential_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documentation_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_fields: Vec<EnterpriseMcpSetupField>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_shared_secrets: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_secret_header_names: Vec<String>,
    /// Decrypted enterprise-shared headers — ONLY delivered on real-time `install-check`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shared_headers: BTreeMap<String, String>,
}

fn default_http_transport() -> String {
    "http".to_owned()
}

fn default_mcp_auth() -> String {
    "none".to_owned()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_app_id: Option<String>,
    /// `"builtin"` | `"enterprise_custom"` | `"enterprise_mcp"` | `"online_mcp"` | `"online_package"`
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
    #[serde(default)]
    pub plugin: Option<HubEffectivePluginItem>,
}

// ============================================================================
// Unified CVAD-Style Effective Policy Wire Contract (`Hub Spec 017`)
// ============================================================================

/// Canonical client types recognized by Hub login & per-client-type policy buckets.
pub const CLIENT_TYPE_DESKTOP: &str = "desktop";
pub const CLIENT_TYPE_WEB: &str = "web";
pub const CLIENT_TYPE_MOBILE: &str = "mobile";
pub const CLIENT_TYPE_ADMIN_WEB: &str = "admin_web";

pub const EMPLOYEE_CLIENT_TYPES: &[&str] =
    &[CLIENT_TYPE_DESKTOP, CLIENT_TYPE_WEB, CLIENT_TYPE_MOBILE];

/// Normalize a client type string into one of the canonical values (`desktop`, `web`, `mobile`, `admin_web`).
pub fn normalize_client_type(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "desktop" | "tauri" | "macos" | "windows" | "linux" => Some(CLIENT_TYPE_DESKTOP),
        "web" | "browser" => Some(CLIENT_TYPE_WEB),
        "mobile" | "ios" | "android" | "flutter" | "mobile-ios" | "mobile-android"
        | "mobile-flutter" => Some(CLIENT_TYPE_MOBILE),
        "admin_web" | "admin-web" => Some(CLIENT_TYPE_ADMIN_WEB),
        _ if lower.starts_with("mobile-") || lower.starts_with("mobile_") => {
            Some(CLIENT_TYPE_MOBILE)
        }
        _ if lower.starts_with("desktop-") || lower.starts_with("desktop_") => {
            Some(CLIENT_TYPE_DESKTOP)
        }
        _ => None,
    }
}

/// Canonical standard tool namespaces shared between `botseat-core` and Hub `PolicySettingCatalog`.
pub const STANDARD_TOOL_NAMESPACES: &[&str] = &[
    "builtin",
    "sandbox",
    "browser",
    "desktop",
    "web",
    "host",
    "enterprise",
    "mcp",
    "plugins",
    "routines",
    "memory",
    "voice",
    "calendar",
    "storage",
];

fn default_tools_mode() -> String {
    "allow_all_except_denied".to_owned()
}

fn default_watermark_template() -> String {
    "{displayName} ({email}) · {date}".to_owned()
}

fn default_watermark_opacity() -> f64 {
    0.10
}

fn default_watermark_angle() -> i32 {
    -25
}

fn default_watermark_font_size() -> u32 {
    14
}

fn default_watermark_spacing() -> u32 {
    220
}

fn default_watermark_scope() -> String {
    "full_app".to_owned()
}

fn default_min_client_version() -> String {
    "0.1.0".to_owned()
}

fn default_max_active_sessions() -> Option<u32> {
    Some(5)
}

fn default_max_download_size_mb() -> Option<u32> {
    Some(100)
}

fn default_blocked_extensions() -> Vec<String> {
    vec![".pem".to_owned(), ".key".to_owned(), ".p12".to_owned()]
}

fn default_plugin_refresh_ttl_sec() -> u32 {
    30
}

fn default_denied_plugin_keys() -> Vec<String> {
    DEFAULT_BLOCKED_ENTERPRISE_PLUGINS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

fn default_max_concurrent_delegations() -> Option<u32> {
    Some(10)
}

fn default_max_auto_accept_rules() -> Option<u32> {
    Some(20)
}

fn default_max_grant_ttl_hours() -> Option<u32> {
    Some(24)
}

fn default_max_enrolled_devices() -> Option<u32> {
    Some(3)
}

fn default_allowed_credential_grant_modes() -> Option<Vec<String>> {
    Some(vec!["once".to_owned(), "temporary".to_owned()])
}

fn default_max_temporary_grant_hours() -> Option<u32> {
    Some(8)
}

fn default_max_cron_schedules() -> Option<u32> {
    Some(8)
}

fn default_min_schedule_interval_seconds() -> u32 {
    300
}

fn default_max_agent_steps() -> Option<u32> {
    Some(32)
}

fn default_blocked_cidrs() -> Vec<String> {
    vec!["169.254.0.0/16".to_owned()]
}

fn default_public_egress_mode() -> String {
    "deny".to_owned()
}

fn default_egress_enforcement_mode() -> String {
    "legacy_direct".to_owned()
}

fn default_worker_public_egress_mode() -> String {
    "inherit".to_owned()
}

fn default_allowed_egress_ports() -> Vec<String> {
    vec!["80".to_owned(), "443".to_owned()]
}

fn default_egress_pool_code() -> String {
    "default".to_owned()
}

fn default_voice_max_concurrent() -> Option<u32> {
    Some(3)
}

fn default_voice_max_minutes() -> Option<u32> {
    Some(30)
}

fn default_voice_max_group_participants() -> Option<u32> {
    Some(6)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientAccessEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_desktop: bool,
    #[serde(default = "default_true")]
    pub allow_web: bool,
    #[serde(default = "default_true")]
    pub allow_mobile: bool,
    #[serde(default = "default_max_active_sessions")]
    pub max_active_sessions: Option<u32>,
    #[serde(default)]
    pub session_idle_timeout_minutes: Option<u32>,
    #[serde(default = "default_min_client_version")]
    pub min_client_version_floor: String,
}

impl Default for ClientAccessEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_desktop: true,
            allow_web: true,
            allow_mobile: true,
            max_active_sessions: default_max_active_sessions(),
            session_idle_timeout_minutes: None,
            min_client_version_floor: default_min_client_version(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkEffectivePolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_watermark_template")]
    pub text_template: String,
    #[serde(default = "default_watermark_opacity")]
    pub opacity: f64,
    #[serde(default = "default_watermark_angle")]
    pub angle_deg: i32,
    #[serde(default = "default_watermark_font_size")]
    pub font_size_px: u32,
    #[serde(default = "default_watermark_spacing")]
    pub spacing_px: u32,
    /// `"full_app"` | `"chat_and_files"` | `"remote_desktop_only"`
    #[serde(default = "default_watermark_scope")]
    pub scope: String,
    #[serde(default = "default_true")]
    pub include_mobile: bool,
}

impl Default for WatermarkEffectivePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            text_template: default_watermark_template(),
            opacity: default_watermark_opacity(),
            angle_deg: default_watermark_angle(),
            font_size_px: default_watermark_font_size(),
            spacing_px: default_watermark_spacing(),
            scope: default_watermark_scope(),
            include_mobile: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_file_download: bool,
    #[serde(default = "default_true")]
    pub allow_file_upload: bool,
    #[serde(default = "default_true")]
    pub allow_file_share_internal: bool,
    #[serde(default)]
    pub allow_file_share_external: bool,
    #[serde(default = "default_max_download_size_mb")]
    pub max_download_size_mb: Option<u32>,
    #[serde(default = "default_blocked_extensions")]
    pub blocked_extensions: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_clipboard_copy: bool,
    #[serde(default = "default_true")]
    pub allow_clipboard_paste: bool,
}

impl Default for FileTransferEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_file_download: true,
            allow_file_upload: true,
            allow_file_share_internal: true,
            allow_file_share_external: false,
            max_download_size_mb: default_max_download_size_mb(),
            blocked_extensions: default_blocked_extensions(),
            allow_clipboard_copy: true,
            allow_clipboard_paste: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerAccessEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_view: bool,
    #[serde(default = "default_true")]
    pub allow_control: bool,
    #[serde(default = "default_true")]
    pub allow_takeover: bool,
    #[serde(default = "default_true")]
    pub allow_frame_capture: bool,
    #[serde(default = "default_true")]
    pub allow_vnc: bool,
    #[serde(default = "default_true")]
    pub allow_handoff: bool,
}

impl Default for ComputerAccessEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_view: true,
            allow_control: true,
            allow_takeover: true,
            allow_frame_capture: true,
            allow_vnc: true,
            allow_handoff: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_realtime: bool,
    #[serde(default = "default_true")]
    pub allow_group_calls: bool,
    #[serde(default = "default_true")]
    pub allow_note_transcription: bool,
    #[serde(default = "default_voice_max_concurrent")]
    pub max_concurrent_sessions: Option<u32>,
    #[serde(default = "default_voice_max_minutes")]
    pub max_session_minutes: Option<u32>,
    #[serde(default = "default_voice_max_group_participants")]
    pub max_group_participants: Option<u32>,
}

impl Default for VoiceSessionEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_realtime: true,
            allow_group_calls: true,
            allow_note_transcription: true,
            max_concurrent_sessions: default_voice_max_concurrent(),
            max_session_minutes: default_voice_max_minutes(),
            max_group_participants: default_voice_max_group_participants(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyClientEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_location_submission: bool,
    #[serde(default = "default_true")]
    pub allow_location_use_by_bots: bool,
}

impl Default for PrivacyClientEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_location_submission: true,
            allow_location_use_by_bots: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotificationClientEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_message_preview: bool,
}

impl Default for NotificationClientEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_message_preview: true,
        }
    }
}

/// Client-scoped effective policy bucket evaluated for a specific client type (`desktop`/`web`/`mobile`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientScopedPolicyBucket {
    #[serde(default)]
    pub client_access: ClientAccessEffectivePolicy,
    #[serde(default)]
    pub watermark: WatermarkEffectivePolicy,
    #[serde(default)]
    pub file_transfer: FileTransferEffectivePolicy,
    #[serde(default)]
    pub computer_access: ComputerAccessEffectivePolicy,
    #[serde(default)]
    pub voice: VoiceSessionEffectivePolicy,
    #[serde(default)]
    pub privacy: PrivacyClientEffectivePolicy,
    #[serde(default)]
    pub notifications: NotificationClientEffectivePolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolPermissionEffectivePolicy {
    /// `"allow_all_except_denied"` | `"allowlist_only"`
    #[serde(default = "default_tools_mode")]
    pub default_mode: String,
    #[serde(default)]
    pub disabled_namespaces: Vec<String>,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
    #[serde(default)]
    pub require_approval_tools: Vec<String>,
    #[serde(default)]
    pub web_search_enabled: bool,
    #[serde(default)]
    pub web_fetch_enabled: bool,
    #[serde(default)]
    pub web_allowed_domains: Option<Vec<String>>,
    #[serde(default)]
    pub web_blocked_domains: Vec<String>,
    #[serde(default)]
    pub acp_allowed_runtimes: Option<Vec<String>>,
    #[serde(default)]
    pub allow_local_skill_import: bool,
}

impl Default for ToolPermissionEffectivePolicy {
    fn default() -> Self {
        Self {
            default_mode: default_tools_mode(),
            disabled_namespaces: Vec::new(),
            disabled_tools: Vec::new(),
            allowed_tools: None,
            require_approval_tools: Vec::new(),
            web_search_enabled: false,
            web_fetch_enabled: false,
            web_allowed_domains: None,
            web_blocked_domains: Vec::new(),
            acp_allowed_runtimes: None,
            allow_local_skill_import: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginGuardrailEffectivePolicy {
    #[serde(default)]
    pub allow_custom_mcp: bool,
    #[serde(default)]
    pub allow_custom_sources: bool,
    #[serde(default = "default_plugin_refresh_ttl_sec")]
    pub policy_refresh_ttl_sec: u32,
    #[serde(default)]
    pub allowed_keys: Vec<String>,
    #[serde(default = "default_denied_plugin_keys")]
    pub denied_keys: Vec<String>,
    #[serde(default)]
    pub denied_categories: Vec<String>,
}

impl Default for PluginGuardrailEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_custom_mcp: false,
            allow_custom_sources: false,
            policy_refresh_ttl_sec: default_plugin_refresh_ttl_sec(),
            allowed_keys: Vec::new(),
            denied_keys: default_denied_plugin_keys(),
            denied_categories: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CollabCapabilityEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_org_directory_search: bool,
    #[serde(default = "default_true")]
    pub allow_cross_employee_delegation: bool,
    #[serde(default = "default_true")]
    pub allow_create_channel: bool,
    #[serde(default = "default_true")]
    pub allow_project_space_join: bool,
    #[serde(default)]
    pub allow_delegation_auto_accept: bool,
    #[serde(default = "default_true")]
    pub allow_forward_delegation: bool,
    #[serde(default = "default_max_concurrent_delegations")]
    pub max_concurrent_delegations: Option<u32>,
    #[serde(default = "default_max_auto_accept_rules")]
    pub max_auto_accept_rules: Option<u32>,
}

impl Default for CollabCapabilityEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_org_directory_search: true,
            allow_cross_employee_delegation: true,
            allow_create_channel: true,
            allow_project_space_join: true,
            allow_delegation_auto_accept: false,
            allow_forward_delegation: true,
            max_concurrent_delegations: default_max_concurrent_delegations(),
            max_auto_accept_rules: default_max_auto_accept_rules(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostBridgeEffectivePolicy {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub allow_enrollment: bool,
    #[serde(default)]
    pub allowed_device_kinds: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_grant_scopes: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_capabilities: Option<Vec<String>>,
    #[serde(default)]
    pub denied_capabilities: Vec<String>,
    #[serde(default)]
    pub allow_shell: bool,
    #[serde(default = "default_true")]
    pub allow_file_transfer: bool,
    #[serde(default)]
    pub allow_browser_egress: bool,
    #[serde(default)]
    pub allow_permanent_grants: bool,
    #[serde(default = "default_max_grant_ttl_hours")]
    pub max_grant_ttl_hours: Option<u32>,
    #[serde(default = "default_max_enrolled_devices")]
    pub max_enrolled_devices: Option<u32>,
    #[serde(default)]
    pub allow_cookie_import: bool,
    #[serde(default)]
    pub cookie_allowed_domains: Option<Vec<String>>,
}

impl Default for HostBridgeEffectivePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_enrollment: true,
            allowed_device_kinds: None,
            allowed_grant_scopes: None,
            allowed_capabilities: None,
            denied_capabilities: Vec::new(),
            allow_shell: false,
            allow_file_transfer: true,
            allow_browser_egress: false,
            allow_permanent_grants: false,
            max_grant_ttl_hours: default_max_grant_ttl_hours(),
            max_enrolled_devices: default_max_enrolled_devices(),
            allow_cookie_import: false,
            cookie_allowed_domains: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMessagingEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_external_bindings: bool,
    #[serde(default)]
    pub allowed_connectors: Option<Vec<String>>,
    #[serde(default)]
    pub denied_connectors: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_inbound: bool,
    #[serde(default = "default_true")]
    pub allow_outbound: bool,
    #[serde(default = "default_true")]
    pub allow_automatic_replies: bool,
    #[serde(default = "default_true")]
    pub allow_proactive_reminders: bool,
    #[serde(default = "default_true")]
    pub allow_outbound_media: bool,
    #[serde(default)]
    pub allow_send_without_review: bool,
    #[serde(default)]
    pub allow_unattended_send: bool,
    #[serde(default)]
    pub allow_personal_account_connectors: bool,
    #[serde(default)]
    pub max_bindings: Option<u32>,
    #[serde(default)]
    pub allow_persistent_always_allow: bool,
}

impl Default for ExternalMessagingEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_external_bindings: true,
            allowed_connectors: None,
            denied_connectors: Vec::new(),
            allow_inbound: true,
            allow_outbound: true,
            allow_automatic_replies: true,
            allow_proactive_reminders: true,
            allow_outbound_media: true,
            allow_send_without_review: false,
            allow_unattended_send: false,
            allow_personal_account_connectors: false,
            max_bindings: None,
            allow_persistent_always_allow: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalStorageEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_external_connections: bool,
    #[serde(default)]
    pub allowed_connectors: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_operations: Option<Vec<String>>,
    #[serde(default)]
    pub denied_operations: Vec<String>,
    #[serde(default)]
    pub allow_unapproved_writes: bool,
    #[serde(default = "default_true")]
    pub allow_external_import: bool,
}

impl Default for ExternalStorageEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_external_connections: true,
            allowed_connectors: None,
            allowed_operations: None,
            denied_operations: Vec::new(),
            allow_unapproved_writes: false,
            allow_external_import: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CredentialsGuardrailEffectivePolicy {
    #[serde(default)]
    pub allowed_providers: Option<Vec<String>>,
    #[serde(default = "default_allowed_credential_grant_modes")]
    pub allowed_grant_modes: Option<Vec<String>>,
    #[serde(default)]
    pub allow_permanent_grants: bool,
    #[serde(default)]
    pub allow_routine_unattended_read: bool,
    #[serde(default = "default_max_temporary_grant_hours")]
    pub max_temporary_grant_hours: Option<u32>,
    #[serde(default)]
    pub allowed_fields: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub allow_browser_autofill: bool,
    #[serde(default = "default_true")]
    pub allow_desktop_autofill: bool,
    #[serde(default = "default_true")]
    pub allow_process_secret_injection: bool,
}

impl Default for CredentialsGuardrailEffectivePolicy {
    fn default() -> Self {
        Self {
            allowed_providers: None,
            allowed_grant_modes: default_allowed_credential_grant_modes(),
            allow_permanent_grants: false,
            allow_routine_unattended_read: false,
            max_temporary_grant_hours: default_max_temporary_grant_hours(),
            allowed_fields: None,
            allow_browser_autofill: true,
            allow_desktop_autofill: true,
            allow_process_secret_injection: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutomationEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_routines: bool,
    #[serde(default = "default_true")]
    pub allow_background_execution: bool,
    #[serde(default)]
    pub allowed_schedule_kinds: Option<Vec<String>>,
    #[serde(default)]
    pub max_active_routines: Option<u32>,
    #[serde(default = "default_max_cron_schedules")]
    pub max_cron_schedules_per_routine: Option<u32>,
    #[serde(default = "default_min_schedule_interval_seconds")]
    pub min_schedule_interval_seconds: u32,
    #[serde(default)]
    pub allow_inbound_webhooks: bool,
    #[serde(default)]
    pub allowed_webhook_sources: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub allow_external_im_triggers: bool,
    #[serde(default = "default_true")]
    pub allow_project_schedules: bool,
}

impl Default for AutomationEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_routines: true,
            allow_background_execution: true,
            allowed_schedule_kinds: None,
            max_active_routines: None,
            max_cron_schedules_per_routine: default_max_cron_schedules(),
            min_schedule_interval_seconds: default_min_schedule_interval_seconds(),
            allow_inbound_webhooks: false,
            allowed_webhook_sources: None,
            allow_external_im_triggers: true,
            allow_project_schedules: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentsScaleEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_companion_creation: bool,
    #[serde(default)]
    pub max_companion_bots: Option<u32>,
    #[serde(default = "default_true")]
    pub allow_subagents: bool,
    #[serde(default)]
    pub allowed_subagent_types: Option<Vec<String>>,
    #[serde(default)]
    pub max_concurrent_subagents: Option<u32>,
    #[serde(default)]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default = "default_max_agent_steps")]
    pub max_agent_steps_per_turn: Option<u32>,
    #[serde(default = "default_true")]
    pub allow_graphical_workers: bool,
    #[serde(default = "default_true")]
    pub allow_coordinated_groups: bool,
}

impl Default for AgentsScaleEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_companion_creation: true,
            max_companion_bots: None,
            allow_subagents: true,
            allowed_subagent_types: None,
            max_concurrent_subagents: None,
            max_concurrent_tasks: None,
            max_agent_steps_per_turn: default_max_agent_steps(),
            allow_graphical_workers: true,
            allow_coordinated_groups: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerNetworkEffectivePolicy {
    #[serde(default)]
    pub allow_lan_mode: bool,
    #[serde(default)]
    pub permitted_cidrs: Option<Vec<String>>,
    #[serde(default = "default_blocked_cidrs")]
    pub blocked_cidrs: Vec<String>,
    #[serde(default = "default_true")]
    pub allow_bot_proposals: bool,
    /// Cloud computer public internet egress mode: `deny` (default), `allowlist`, or `open`.
    /// Unknown values must be treated as `deny` by consumers.
    #[serde(default = "default_public_egress_mode")]
    pub public_egress_mode: String,
    /// Public domains reachable in `allowlist` mode (`example.com` or `*.example.com`).
    #[serde(default)]
    pub allowed_domains: Option<Vec<String>>,
    /// Domains always blocked regardless of `public_egress_mode`.
    #[serde(default)]
    pub blocked_domains: Vec<String>,
    /// Unified egress enforcement mode (`Spec 020`): `proxy_enforced` | `legacy_direct`.
    /// Defaults to `legacy_direct` when absent from legacy Hub snapshots.
    #[serde(default = "default_egress_enforcement_mode")]
    pub egress_enforcement_mode: String,
    /// Worker public egress override (`Spec 020`): `inherit` | `deny` | `allowlist` | `open`.
    #[serde(default = "default_worker_public_egress_mode")]
    pub worker_public_egress_mode: String,
    /// Worker-specific public domain allowlist when `worker_public_egress_mode == "allowlist"`.
    #[serde(default)]
    pub worker_allowed_domains: Option<Vec<String>>,
    /// Allowed outbound TCP port specs (`"80"`, `"443"`, `"8000-8999"`).
    #[serde(default = "default_allowed_egress_ports")]
    pub allowed_egress_ports: Vec<String>,
    /// Whether business access to intranet SMB/NFSv4 shares via Hub Gateway is permitted.
    #[serde(default)]
    pub allow_intranet_smb_nfs: bool,
    /// Permitted intranet SMB/NFSv4 targets (`smb://host[:445]`, `nfs4://host[:2049]`).
    #[serde(default)]
    pub permitted_smb_nfs_targets: Option<Vec<String>>,
    /// Bound Gateway egress pool code (`default` in Community; custom pool code in Enterprise).
    #[serde(default = "default_egress_pool_code")]
    pub egress_pool_code: String,
}

impl Default for ComputerNetworkEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_lan_mode: false,
            permitted_cidrs: None,
            blocked_cidrs: default_blocked_cidrs(),
            allow_bot_proposals: true,
            public_egress_mode: default_public_egress_mode(),
            allowed_domains: None,
            blocked_domains: Vec::new(),
            egress_enforcement_mode: default_egress_enforcement_mode(),
            worker_public_egress_mode: default_worker_public_egress_mode(),
            worker_allowed_domains: None,
            allowed_egress_ports: default_allowed_egress_ports(),
            allow_intranet_smb_nfs: false,
            permitted_smb_nfs_targets: None,
            egress_pool_code: default_egress_pool_code(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PushAndExternalNotifyEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_external_subscriptions: bool,
    #[serde(default)]
    pub allowed_connectors: Option<Vec<String>>,
    #[serde(default)]
    pub denied_connectors: Vec<String>,
    #[serde(default)]
    pub allowed_providers: Option<Vec<String>>,
    #[serde(default)]
    pub allowed_route_modes: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub allow_vendor_delivery: bool,
    #[serde(default = "default_true")]
    pub allow_unifiedpush: bool,
}

impl Default for PushAndExternalNotifyEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_external_subscriptions: true,
            allowed_connectors: None,
            denied_connectors: Vec::new(),
            allowed_providers: None,
            allowed_route_modes: None,
            allow_vendor_delivery: true,
            allow_unifiedpush: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEgressEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_ics_feeds: bool,
    #[serde(default = "default_true")]
    pub allow_caldav: bool,
    #[serde(default)]
    pub allow_caldav_writeback: bool,
    #[serde(default = "default_true")]
    pub allow_external_calendar: bool,
    #[serde(default)]
    pub max_sync_accounts: Option<u32>,
}

impl Default for CalendarEgressEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_ics_feeds: true,
            allow_caldav: true,
            allow_caldav_writeback: false,
            allow_external_calendar: true,
            max_sync_accounts: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryGovernanceEffectivePolicy {
    #[serde(default = "default_true")]
    pub allow_automatic_learning: bool,
    #[serde(default = "default_true")]
    pub allow_dream: bool,
    #[serde(default = "default_true")]
    pub allow_dream_auto_apply: bool,
    #[serde(default = "default_true")]
    pub allow_user_scope: bool,
    #[serde(default = "default_true")]
    pub allow_note_sync: bool,
    #[serde(default = "default_true")]
    pub allow_cross_bot_transcript: bool,
    #[serde(default = "default_true")]
    pub allow_cross_channel_transcript: bool,
    #[serde(default = "default_true")]
    pub allow_sibling_activity_read: bool,
    #[serde(default = "default_true")]
    pub allow_voice_memory_digest: bool,
}

impl Default for MemoryGovernanceEffectivePolicy {
    fn default() -> Self {
        Self {
            allow_automatic_learning: true,
            allow_dream: true,
            allow_dream_auto_apply: true,
            allow_user_scope: true,
            allow_note_sync: true,
            allow_cross_bot_transcript: true,
            allow_cross_channel_transcript: true,
            allow_sibling_activity_read: true,
            allow_voice_memory_digest: true,
        }
    }
}

/// Complete, strongly-typed effective policy snapshot distributed by Hub to clients and instances.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EffectivePolicySnapshot {
    #[serde(default)]
    pub enterprise_id: String,
    #[serde(default)]
    pub member_id: String,
    #[serde(default)]
    pub content_etag: String,
    #[serde(default)]
    pub policy_revision: i64,
    #[serde(default)]
    pub catalog_version: String,
    #[serde(default)]
    pub evaluated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<String>,
    // Top-level client-scoped effective view (default / matched to requesting client)
    #[serde(default)]
    pub client_access: ClientAccessEffectivePolicy,
    #[serde(default)]
    pub watermark: WatermarkEffectivePolicy,
    #[serde(default)]
    pub file_transfer: FileTransferEffectivePolicy,
    #[serde(default)]
    pub computer_access: ComputerAccessEffectivePolicy,
    #[serde(default)]
    pub voice: VoiceSessionEffectivePolicy,
    #[serde(default)]
    pub privacy: PrivacyClientEffectivePolicy,
    #[serde(default)]
    pub notifications: NotificationClientEffectivePolicy,
    // Instance-scoped effective view
    #[serde(default)]
    pub tools: ToolPermissionEffectivePolicy,
    #[serde(default)]
    pub plugins: PluginGuardrailEffectivePolicy,
    #[serde(default)]
    pub collab: CollabCapabilityEffectivePolicy,
    #[serde(default)]
    pub host_bridge: HostBridgeEffectivePolicy,
    #[serde(default)]
    pub messaging: ExternalMessagingEffectivePolicy,
    #[serde(default)]
    pub storage: ExternalStorageEffectivePolicy,
    #[serde(default)]
    pub credentials: CredentialsGuardrailEffectivePolicy,
    #[serde(default)]
    pub automation: AutomationEffectivePolicy,
    #[serde(default)]
    pub agents: AgentsScaleEffectivePolicy,
    #[serde(default)]
    pub computer_network: ComputerNetworkEffectivePolicy,
    #[serde(default)]
    pub push: PushAndExternalNotifyEffectivePolicy,
    #[serde(default)]
    pub calendar: CalendarEgressEffectivePolicy,
    #[serde(default)]
    pub memory: MemoryGovernanceEffectivePolicy,
    /// Per-client-type buckets (`desktop`, `web`, `mobile`) populated on the instance endpoint so
    /// `botseat-server` enforces per-request client-type differences accurately.
    #[serde(default)]
    pub by_client_type: BTreeMap<String, ClientScopedPolicyBucket>,
}

impl EffectivePolicySnapshot {
    /// Resolve the effective client-scoped bucket for a given verified client type,
    /// falling back to the top-level fields when no per-client bucket is present.
    pub fn bucket_for_client_type(&self, client_type: Option<&str>) -> ClientScopedPolicyBucket {
        if let Some(norm) = client_type.and_then(normalize_client_type) {
            if let Some(bucket) = self.by_client_type.get(norm) {
                return bucket.clone();
            }
        }
        ClientScopedPolicyBucket {
            client_access: self.client_access.clone(),
            watermark: self.watermark.clone(),
            file_transfer: self.file_transfer.clone(),
            computer_access: self.computer_access.clone(),
            voice: self.voice.clone(),
            privacy: self.privacy.clone(),
            notifications: self.notifications.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_policy_snapshot_defaults_and_bucket_lookup_work() {
        let minimal: EffectivePolicySnapshot =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(minimal.client_access.allow_desktop);
        assert!(!minimal.watermark.enabled);
        assert!(!minimal.host_bridge.allow_cookie_import);
        assert!(!minimal.credentials.allow_routine_unattended_read);
        assert!(!minimal.computer_network.allow_lan_mode);
        assert_eq!(
            minimal.computer_network.blocked_cidrs,
            vec!["169.254.0.0/16".to_owned()]
        );
        assert_eq!(minimal.computer_network.public_egress_mode, "deny");
        assert!(minimal.computer_network.allowed_domains.is_none());
        assert!(minimal.computer_network.blocked_domains.is_empty());

        let mut snap = minimal;
        let mut web_bucket = ClientScopedPolicyBucket::default();
        web_bucket.file_transfer.allow_file_download = false;
        web_bucket.computer_access.allow_takeover = false;
        snap.by_client_type
            .insert(CLIENT_TYPE_WEB.to_owned(), web_bucket);

        let resolved_web = snap.bucket_for_client_type(Some("browser"));
        assert!(!resolved_web.file_transfer.allow_file_download);
        assert!(!resolved_web.computer_access.allow_takeover);

        let resolved_desktop = snap.bucket_for_client_type(Some("desktop"));
        assert!(resolved_desktop.file_transfer.allow_file_download);
        assert!(resolved_desktop.computer_access.allow_takeover);
    }

    #[test]
    fn deserializes_hub_spec014_superset_json_payloads_and_legacy_payloads() {
        // Cross-repo contract test: Hub Spec 014 `HubEffectivePluginItemView` output
        let hub_json = serde_json::json!({
            "pluginKey": "online-mcp-crm",
            "name": "Acme CRM",
            "displayNameZh": "Acme 客户管理",
            "description": "Remote CRM",
            "descriptionZh": "远程 CRM",
            "version": "1.3.0",
            "category": "mcp",
            "components": ["mcp"],
            "iconUrl": "https://cdn.example/crm.png",
            "onlineSource": "mcp_registry",
            "onlineAppId": "mcp:io.acme/crm",
            "sourceOrigin": "online_mcp",
            "enabled": true,
            "mcpConfig": {
                "endpoint": "https://crm.acme.example/sse",
                "transport": "sse",
                "auth": "token",
                "headers": { "X-Tenant": "hq" },
                "credentialMode": "enterprise_shared",
                "setupTitle": "连接 Acme CRM",
                "setupDescription": "由企业统一配置共享密钥",
                "documentationUrl": "https://docs.acme.example",
                "setupFields": [{
                    "key": "API_KEY",
                    "label": "API Key",
                    "target": "header",
                    "headerName": "X-API-Key",
                    "valueTemplate": "Key {{value}}",
                    "required": true,
                    "secret": true
                }],
                "hasSharedSecrets": true,
                "sharedHeaders": { "Authorization": "Bearer shared-123" }
            }
        });
        let item: HubEffectivePluginItem = serde_json::from_value(hub_json).unwrap();
        assert_eq!(item.source_origin, "online_mcp");
        assert_eq!(item.online_source.as_deref(), Some("mcp_registry"));
        let mcp = item.mcp_config.unwrap();
        assert_eq!(mcp.transport, "sse");
        assert_eq!(mcp.credential_mode, "enterprise_shared");
        assert!(mcp.has_shared_secrets);
        assert_eq!(
            mcp.shared_headers.get("Authorization").map(String::as_str),
            Some("Bearer shared-123")
        );
        assert_eq!(mcp.setup_fields.len(), 1);
        assert_eq!(
            mcp.setup_fields[0].header_name.as_deref(),
            Some("X-API-Key")
        );

        // Legacy 4-field payload stays compatible
        let legacy_json = serde_json::json!({
            "pluginKey": "legacy-mcp",
            "sourceOrigin": "enterprise_mcp",
            "mcpConfig": { "endpoint": "https://legacy.internal/mcp" }
        });
        let legacy: HubEffectivePluginItem = serde_json::from_value(legacy_json).unwrap();
        let lmcp = legacy.mcp_config.unwrap();
        assert_eq!(lmcp.credential_mode, "employee_personal");
        assert_eq!(lmcp.transport, "http");
        assert!(lmcp.shared_headers.is_empty());
    }

    #[test]
    fn computer_network_egress_fields_use_camel_case_and_ignore_unknown() {
        let json = serde_json::json!({
            "computerNetwork": {
                "publicEgressMode": "allowlist",
                "allowedDomains": ["*.ifeng.com"],
                "blockedDomains": ["pastebin.com"],
                "futureField": 1
            }
        });
        let snap: EffectivePolicySnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(snap.computer_network.public_egress_mode, "allowlist");
        assert_eq!(
            snap.computer_network.allowed_domains,
            Some(vec!["*.ifeng.com".to_owned()])
        );
        assert_eq!(snap.computer_network.blocked_domains, vec!["pastebin.com"]);
        let out = serde_json::to_value(&snap.computer_network).unwrap();
        assert_eq!(out["publicEgressMode"], "allowlist");
        assert_eq!(out["blockedDomains"][0], "pastebin.com");
        // Legacy snapshots omitting Spec 020 fields must deserialize with safe backward-compatible defaults
        assert_eq!(
            snap.computer_network.egress_enforcement_mode,
            "legacy_direct"
        );
        assert_eq!(snap.computer_network.worker_public_egress_mode, "inherit");
        assert_eq!(
            snap.computer_network.allowed_egress_ports,
            vec!["80", "443"]
        );
        assert!(!snap.computer_network.allow_intranet_smb_nfs);
        assert_eq!(snap.computer_network.egress_pool_code, "default");

        // Full Spec 020 payload round-trip
        let full_json = serde_json::json!({
            "computerNetwork": {
                "egressEnforcementMode": "proxy_enforced",
                "workerPublicEgressMode": "allowlist",
                "workerAllowedDomains": ["api.github.com"],
                "allowedEgressPorts": ["80", "443", "8000-8999"],
                "allowIntranetSmbNfs": true,
                "permittedSmbNfsTargets": ["smb://10.20.0.10:445", "nfs4://10.20.0.20:2049"],
                "egressPoolCode": "finance-nat"
            }
        });
        let full_snap: EffectivePolicySnapshot = serde_json::from_value(full_json).unwrap();
        assert_eq!(
            full_snap.computer_network.egress_enforcement_mode,
            "proxy_enforced"
        );
        assert_eq!(
            full_snap.computer_network.worker_public_egress_mode,
            "allowlist"
        );
        assert_eq!(
            full_snap.computer_network.worker_allowed_domains,
            Some(vec!["api.github.com".to_owned()])
        );
        assert_eq!(
            full_snap.computer_network.allowed_egress_ports,
            vec!["80", "443", "8000-8999"]
        );
        assert!(full_snap.computer_network.allow_intranet_smb_nfs);
        assert_eq!(
            full_snap.computer_network.permitted_smb_nfs_targets,
            Some(vec![
                "smb://10.20.0.10:445".to_owned(),
                "nfs4://10.20.0.20:2049".to_owned()
            ])
        );
        assert_eq!(full_snap.computer_network.egress_pool_code, "finance-nat");
    }
}
