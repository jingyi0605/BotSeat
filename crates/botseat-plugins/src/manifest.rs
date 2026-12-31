//! Pure plugin manifest schema validation, path traversal & private file blocking,
//! ZIP archive verification (rejecting symlinks/hardlinks), SHA-256 asset checks,
//! and credential-free package export (`FP-071`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use botseat_core::CoreError;
use botseat_core::storage::{StorageCapabilities, StorageProviderKind};
use regex::Regex;
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::host_gate::validate_host_tool_roles_unique;
use crate::redactor::looks_like_secret_key;

/// Hard package size limit: 20 MiB.
pub const MAX_PACKAGE_BYTES: usize = 20 * 1024 * 1024;
/// Hard package file count limit: 1,000 files.
pub const MAX_PACKAGE_FILES: usize = 1_000;
/// Hard plugin icon limit: 256 KiB.
pub const MAX_ICON_BYTES: usize = 256 * 1024;
/// Hard single skill markdown content limit: 1 MiB.
pub const MAX_SKILL_BYTES: usize = 1024 * 1024;
/// Maximum connectors declared per plugin.
pub const MAX_CONNECTORS_PER_PLUGIN: usize = 50;
/// Maximum skills declared per plugin.
pub const MAX_SKILLS_PER_PLUGIN: usize = 200;

static PLUGIN_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9](?:[a-z0-9.-]{0,158}[a-z0-9])?$").unwrap());
static HEX_40_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{40}$").unwrap());
static HEX_64_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{64}$").unwrap());

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    Mcp,
    Skills,
    Rules,
    Commands,
    Agents,
    Hooks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorTransport {
    Http,
    Stdio,
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorAuth {
    None,
    Oauth,
    Token,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OAuthRegistrationKind {
    Dynamic,
    Manual,
}

/// Optional OAuth metadata for an HTTP or stdio OAuth connector (aligned with OutcomeGo).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorOAuthDef {
    /// `dynamic` (MCP OAuth 2.1 discovery + RFC 7591 DCR) or `manual` (user supplies client ID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration: Option<OAuthRegistrationKind>,
    /// `public` or `confidential`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<String>,
    /// `none` | `client_secret_post` | `client_secret_basic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint_auth_method: Option<String>,
    /// Whether the provider accepts `127.0.0.1` loopback redirects (defaults to true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_loopback_redirect: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl ConnectorOAuthDef {
    /// Standard MCP OAuth 2.1 public dynamic-registration client (e.g. Notion, Linear, Granola).
    pub fn dynamic_public() -> Self {
        Self {
            registration: Some(OAuthRegistrationKind::Dynamic),
            client_type: Some("public".to_owned()),
            token_endpoint_auth_method: Some("none".to_owned()),
            supports_loopback_redirect: Some(true),
            authorization_endpoint: None,
            token_endpoint: None,
            scope: None,
        }
    }

    pub fn is_dynamic(&self) -> bool {
        self.registration == Some(OAuthRegistrationKind::Dynamic)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    Read,
    Write,
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginEventSourceKind {
    Email,
    Plugin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginLocalizedText {
    pub en: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zh_cn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginFieldDef {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Neutral input placeholder (usually an example value) shown inside the empty input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Optional HTTP header name rendered from this field's value (used by managed/online HTTP MCP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    /// Optional value template (e.g. `Bearer {{value}}`) applied when rendering `header_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_template: Option<String>,
    /// Per-locale overrides keyed by locale tag (for example `zh-CN`), sourced from the
    /// plugin directory's `locales/<locale>.json`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i18n: BTreeMap<String, PluginFieldText>,
}

/// Localized presentation text for one setup field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginFieldText {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginToolDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub risk: ToolRisk,
    pub input_schema: Value,
    #[serde(default)]
    pub read_only_hint: Option<bool>,
    #[serde(default)]
    pub host_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorEventsDef {
    pub source: PluginEventSourceKind,
    pub poll_tool: String,
    #[serde(default)]
    pub interval_seconds: Option<u32>,
    #[serde(default)]
    pub long_poll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorDraftsDef {
    pub platform: String,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorNotificationsDef {
    pub deliver_tool: String,
    #[serde(default)]
    pub max_text_chars: Option<usize>,
    #[serde(default)]
    pub supports_priority: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorMessagingInboundDef {
    pub poll_tool: String,
    #[serde(default)]
    pub long_poll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorMessagingOutboundDef {
    pub deliver_tool: String,
    #[serde(default)]
    pub max_text_chars: Option<usize>,
    #[serde(default)]
    pub supports_media: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorMessagingDef {
    pub platform: String,
    pub inbound: ConnectorMessagingInboundDef,
    pub outbound: ConnectorMessagingOutboundDef,
    #[serde(default)]
    pub reply_window_hours: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorDeviceLinkDef {
    pub start_tool: String,
    pub finish_tool: String,
    pub status_tool: String,
    pub cancel_tool: String,
    pub remove_tool: String,
    #[serde(default)]
    pub max_qr_refreshes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorWorkTrackingDef {
    pub scope_tool: String,
    pub list_tool: String,
    #[serde(default)]
    pub questions_tool: Option<String>,
    #[serde(default)]
    pub history_tool: Option<String>,
    #[serde(default)]
    pub created_by_tool: Option<String>,
    #[serde(default)]
    pub webhook_supported: bool,
    #[serde(default)]
    pub agent_icons_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorStorageDef {
    pub provider_kind: StorageProviderKind,
    #[serde(default)]
    pub list_roots_tool: Option<String>,
    pub list_entries_tool: String,
    pub fetch_file_tool: String,
    #[serde(default)]
    pub search_tool: Option<String>,
    #[serde(default)]
    pub thumbnail_tool: Option<String>,
    #[serde(default)]
    pub resolve_ancestors_tool: Option<String>,
    #[serde(default)]
    pub upload_file_tool: Option<String>,
    #[serde(default)]
    pub mkdir_tool: Option<String>,
    #[serde(default)]
    pub move_tool: Option<String>,
    #[serde(default)]
    pub delete_tool: Option<String>,
    #[serde(default)]
    pub capabilities: StorageCapabilities,
}

impl ConnectorStorageDef {
    /// Derive effective capabilities by merging explicit flags with declared optional host tools.
    pub fn effective_capabilities(&self) -> StorageCapabilities {
        let mut caps = self.capabilities.clone();
        if self.list_roots_tool.is_some() {
            caps.multi_root = true;
        }
        if self.search_tool.is_some() {
            caps.search = true;
        }
        if self.thumbnail_tool.is_some() {
            caps.thumbnails = true;
        }
        if self.upload_file_tool.is_some() || self.mkdir_tool.is_some() {
            caps.writable = true;
        }
        if self.move_tool.is_some() {
            caps.supports_move = true;
        }
        if self.delete_tool.is_some() {
            caps.supports_delete = true;
        }
        if self.resolve_ancestors_tool.is_some() {
            caps.scoped_directory_grant = true;
        }
        caps
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSetupDef {
    #[serde(default)]
    pub fields: Vec<PluginFieldDef>,
    #[serde(default)]
    pub instructions: Option<String>,
    /// Per-locale setup instructions keyed by locale tag (for example `zh-CN`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions_i18n: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginConnectorDef {
    pub id: String,
    pub transport: ConnectorTransport,
    pub auth: ConnectorAuth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<ConnectorOAuthDef>,
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Non-sensitive static HTTP headers attached to requests for this connector.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub persistent_state: bool,
    #[serde(default)]
    pub setup: Option<ConnectorSetupDef>,
    #[serde(default)]
    pub tools: Vec<PluginToolDef>,
    #[serde(default)]
    pub events: Option<ConnectorEventsDef>,
    #[serde(default)]
    pub drafts: Option<ConnectorDraftsDef>,
    #[serde(default)]
    pub notifications: Option<ConnectorNotificationsDef>,
    #[serde(default)]
    pub messaging: Option<ConnectorMessagingDef>,
    #[serde(default)]
    pub device_link: Option<ConnectorDeviceLinkDef>,
    #[serde(default)]
    pub work_tracking: Option<ConnectorWorkTrackingDef>,
    #[serde(default)]
    pub storage: Option<ConnectorStorageDef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginSkillDef {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub agents: Vec<String>,
}

fn default_runtime_asset_format() -> String {
    "file".to_owned()
}

/// Platform-specific downloadable source for a managed runtime prerequisite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAssetSource {
    pub url: String,
    pub sha256: String,
    #[serde(alias = "bytes")]
    pub max_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_extracted_bytes: Option<u64>,
    #[serde(default = "default_runtime_asset_format")]
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAssetPin {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub max_bytes: u64,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, RuntimeAssetSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamPin {
    pub repository: String,
    pub commit_sha: String,
    pub files: BTreeMap<String, String>,
}

/// Complete `plugin.json` manifest structure (`schemaVersion == 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub schema_version: u8,
    pub key: String,
    pub version: String,
    pub name: PluginLocalizedText,
    pub description: PluginLocalizedText,
    pub components: Vec<ComponentKind>,
    #[serde(default)]
    pub icon_data_url: Option<String>,
    #[serde(default)]
    pub personal_mode_only: bool,
    /// Plugin author / publisher shown in the plugin detail page (built-ins use `BotSeat`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub connections: Vec<PluginConnectorDef>,
    #[serde(default)]
    pub skills: Vec<PluginSkillDef>,
    #[serde(default)]
    pub setup_fields: Vec<PluginFieldDef>,
    #[serde(default)]
    pub upstream: Option<UpstreamPin>,
    #[serde(default)]
    pub runtime_assets: Vec<RuntimeAssetPin>,
}

/// Author recorded on every built-in plugin manifest.
pub const BUILTIN_PLUGIN_AUTHOR: &str = "BotSeat";

/// Extracted and verified in-memory representation of a plugin package.
#[derive(Debug, Clone)]
pub struct ValidatedPluginPackage {
    pub manifest: PluginManifest,
    pub files: BTreeMap<String, Vec<u8>>,
    pub package_sha256: String,
    pub total_bytes: usize,
}

/// Validate a relative package path against traversal, control characters, colons,
/// backslashes, and forbidden private/generated files.
pub fn safe_package_path(raw: &str) -> Result<String, CoreError> {
    if raw.is_empty() {
        return Err(CoreError::validation(
            "unsafe_package_path",
            "Package file path must not be empty",
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(CoreError::validation(
            "unsafe_package_path",
            format!("Absolute package path is forbidden: '{raw}'"),
        ));
    }
    if raw.contains('\\') || raw.contains(':') {
        return Err(CoreError::validation(
            "unsafe_package_path",
            format!("Backslash or colon in package path is forbidden: '{raw}'"),
        ));
    }
    if raw.chars().any(|c| c.is_control() || c == '\0') {
        return Err(CoreError::validation(
            "unsafe_package_path",
            "Control characters in package path are forbidden",
        ));
    }

    let mut normalized_segments = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Path traversal or empty segment is forbidden: '{raw}'"),
            ));
        }
        let lower = seg.to_ascii_lowercase();
        if lower == ".git"
            || lower == "node_modules"
            || lower == ".env"
            || lower.starts_with(".env.")
            || lower == "credentials.json"
            || lower == "auth.json"
            || lower == ".npmrc"
            || lower == ".netrc"
        {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Private or generated file segment is forbidden in package: '{raw}'"),
            ));
        }
        normalized_segments.push(seg);
    }

    Ok(normalized_segments.join("/"))
}

/// Validate a `PluginManifest` against all Spec 010 schema, security, host-tool,
/// credential, and cross-plugin global environment uniqueness rules.
pub fn validate_manifest(
    manifest: &PluginManifest,
    existing_global_envs: &BTreeSet<String>,
) -> Result<(), CoreError> {
    if manifest.schema_version != 1 {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!(
                "Unsupported plugin manifest schemaVersion {}; expected 1",
                manifest.schema_version
            ),
        ));
    }

    if !PLUGIN_KEY_RE.is_match(&manifest.key) {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!("Invalid plugin key '{}'", manifest.key),
        ));
    }

    Version::parse(&manifest.version).map_err(|e| {
        CoreError::validation(
            "invalid_manifest",
            format!("Invalid SemVer plugin version '{}': {e}", manifest.version),
        )
    })?;

    if manifest.name.en.trim().is_empty() || manifest.description.en.trim().is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Plugin name.en and description.en must not be empty",
        ));
    }

    if manifest.components.is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Plugin manifest must declare at least one component",
        ));
    }

    // Check component completeness & mutual consistency
    let comp_set: BTreeSet<ComponentKind> = manifest.components.iter().copied().collect();
    if comp_set.contains(&ComponentKind::Mcp) && manifest.connections.is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Component 'mcp' declared but connections list is empty",
        ));
    }
    if !comp_set.contains(&ComponentKind::Mcp) && !manifest.connections.is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Connections declared without 'mcp' in components",
        ));
    }
    if comp_set.contains(&ComponentKind::Skills) && manifest.skills.is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Component 'skills' declared but skills list is empty",
        ));
    }

    if let Some(icon) = &manifest.icon_data_url
        && icon.len() > MAX_ICON_BYTES
    {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!(
                "Plugin icon exceeds maximum size of {} bytes",
                MAX_ICON_BYTES
            ),
        ));
    }

    if manifest.connections.len() > MAX_CONNECTORS_PER_PLUGIN {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!("Plugin declares more than {MAX_CONNECTORS_PER_PLUGIN} connections"),
        ));
    }
    if manifest.skills.len() > MAX_SKILLS_PER_PLUGIN {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!("Plugin declares more than {MAX_SKILLS_PER_PLUGIN} skills"),
        ));
    }

    // Validate top-level setup_fields and global environment uniqueness
    let mut declared_envs = BTreeSet::new();
    for field in &manifest.setup_fields {
        validate_setup_field(field, existing_global_envs, &mut declared_envs)?;
    }

    // Validate each connector
    let mut conn_ids = BTreeSet::new();
    let mut storage_connector_count = 0usize;
    for conn in &manifest.connections {
        if conn.id.trim().is_empty() || !conn_ids.insert(conn.id.clone()) {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Duplicate or empty connector id '{}'", conn.id),
            ));
        }
        if conn.storage.is_some() {
            storage_connector_count += 1;
            if storage_connector_count > 1 {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    "A plugin manifest may declare at most one storage connector",
                ));
            }
        }

        validate_connector(conn, existing_global_envs, &mut declared_envs)?;
    }

    // Validate skills
    let mut skill_slugs = BTreeSet::new();
    for skill in &manifest.skills {
        if skill.slug.trim().is_empty() || !skill_slugs.insert(skill.slug.clone()) {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Duplicate or empty skill slug '{}'", skill.slug),
            ));
        }
        if let Some(path) = &skill.path {
            safe_package_path(path)?;
        }
        if let Some(content) = &skill.content
            && content.len() > MAX_SKILL_BYTES
        {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Skill '{}' exceeds {} bytes", skill.slug, MAX_SKILL_BYTES),
            ));
        }
    }

    // Validate upstream pin
    if let Some(upstream) = &manifest.upstream {
        if !HEX_40_RE.is_match(&upstream.commit_sha) {
            return Err(CoreError::validation(
                "invalid_manifest",
                "Upstream commitSha must be a 40-character hexadecimal SHA",
            ));
        }
        if upstream.files.len() > MAX_PACKAGE_FILES {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Upstream file list exceeds {MAX_PACKAGE_FILES} files"),
            ));
        }
        for (path, digest) in &upstream.files {
            safe_package_path(path)?;
            if !HEX_64_RE.is_match(digest) {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("Upstream file '{path}' digest must be a 64-char SHA-256 hex string"),
                ));
            }
        }
    }

    // Validate runtime assets (supports both legacy flat URL pins and multi-platform `sources` map)
    for asset in &manifest.runtime_assets {
        if asset.name.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_manifest",
                "Runtime asset name must not be empty",
            ));
        }
        if !asset.sources.is_empty() {
            for (platform, src) in &asset.sources {
                if platform.trim().is_empty() {
                    return Err(CoreError::validation(
                        "invalid_manifest",
                        format!("Runtime asset '{}' has empty platform key", asset.name),
                    ));
                }
                if !HEX_64_RE.is_match(&src.sha256) {
                    return Err(CoreError::validation(
                        "invalid_manifest",
                        format!(
                            "Runtime asset '{}' ({platform}) sha256 must be a 64-character hex string",
                            asset.name
                        ),
                    ));
                }
                if src.max_bytes == 0 || src.max_bytes > 512 * 1024 * 1024 {
                    return Err(CoreError::validation(
                        "invalid_manifest",
                        format!(
                            "Runtime asset '{}' ({platform}) has invalid maxBytes",
                            asset.name
                        ),
                    ));
                }
                if !matches!(src.format.as_str(), "file" | "tar.gz") {
                    return Err(CoreError::validation(
                        "invalid_manifest",
                        format!(
                            "Runtime asset '{}' ({platform}) format must be 'file' or 'tar.gz'",
                            asset.name
                        ),
                    ));
                }
                if let Some(ref rel) = src.path {
                    safe_package_path(rel)?;
                }
                let parsed = Url::parse(&src.url).map_err(|e| {
                    CoreError::validation(
                        "invalid_manifest",
                        format!("Invalid runtime asset URL '{}': {e}", src.url),
                    )
                })?;
                if parsed.scheme() != "https" {
                    return Err(CoreError::validation(
                        "invalid_manifest",
                        format!("Runtime asset '{}' URL must use https", asset.name),
                    ));
                }
                validate_url_no_embedded_secrets(&parsed)?;
            }
        } else {
            if asset.version.trim().is_empty() {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    "Runtime asset version must not be empty",
                ));
            }
            if !HEX_64_RE.is_match(&asset.sha256) {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!(
                        "Runtime asset '{}' sha256 must be a 64-character hex string",
                        asset.name
                    ),
                ));
            }
            if asset.max_bytes == 0 || asset.max_bytes > 512 * 1024 * 1024 {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("Runtime asset '{}' has invalid maxBytes", asset.name),
                ));
            }
            let parsed = Url::parse(&asset.url).map_err(|e| {
                CoreError::validation(
                    "invalid_manifest",
                    format!("Invalid runtime asset URL '{}': {e}", asset.url),
                )
            })?;
            if parsed.scheme() != "https" {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("Runtime asset '{}' URL must use https", asset.name),
                ));
            }
            validate_url_no_embedded_secrets(&parsed)?;
        }
    }

    Ok(())
}

fn validate_setup_field(
    field: &PluginFieldDef,
    existing_global_envs: &BTreeSet<String>,
    declared_envs: &mut BTreeSet<String>,
) -> Result<(), CoreError> {
    if field.name.trim().is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Setup field name must not be empty",
        ));
    }
    if looks_like_secret_key(&field.name) && !field.secret {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!(
                "Credential-like setup field '{}' must declare secret: true",
                field.name
            ),
        ));
    }
    if field.secret && field.default.is_some() {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!(
                "Secret setup field '{}' must not specify a default value",
                field.name
            ),
        ));
    }
    if let Some(env_name) = &field.environment {
        let trimmed = env_name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!(
                    "Setup field '{}' has empty environment variable name",
                    field.name
                ),
            ));
        }
        if existing_global_envs.contains(trimmed) || !declared_envs.insert(trimmed.to_owned()) {
            return Err(CoreError::conflict(
                "plugin_env_conflict",
                format!(
                    "Global plugin environment variable '{trimmed}' conflicts with an existing plugin"
                ),
            ));
        }
    }
    Ok(())
}

fn validate_connector(
    conn: &PluginConnectorDef,
    existing_global_envs: &BTreeSet<String>,
    declared_envs: &mut BTreeSet<String>,
) -> Result<(), CoreError> {
    // Transport & auth compatibility
    match (conn.transport, conn.auth) {
        (
            ConnectorTransport::Http,
            ConnectorAuth::None | ConnectorAuth::Oauth | ConnectorAuth::Token,
        ) => {
            if let Some(endpoint) = &conn.endpoint {
                let trimmed = endpoint.trim();
                let is_whole_placeholder = trimmed.starts_with("${")
                    && trimmed.ends_with('}')
                    && trimmed[2..trimmed.len() - 1]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !is_whole_placeholder {
                    let placeholder_re = Regex::new(r"\$\{[A-Za-z_][A-Za-z0-9_]*\}").unwrap();
                    let sample = placeholder_re.replace_all(trimmed, "placeholder");
                    let parsed = Url::parse(&sample).map_err(|e| {
                        CoreError::validation(
                            "invalid_manifest",
                            format!("Invalid connector endpoint URL: {e}"),
                        )
                    })?;
                    if !matches!(parsed.scheme(), "http" | "https") {
                        return Err(CoreError::validation(
                            "invalid_manifest",
                            "HTTP connector endpoint must use http or https scheme",
                        ));
                    }
                    validate_url_no_embedded_secrets(&parsed)?;
                }
            }
        }
        (ConnectorTransport::Stdio, ConnectorAuth::None | ConnectorAuth::Oauth) => {
            if conn
                .command
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("Stdio connector '{}' must specify a command", conn.id),
                ));
            }
        }
        (ConnectorTransport::Stdio, ConnectorAuth::Token) => {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!(
                    "Stdio connector '{}' cannot use 'token' auth directly; declare secret setup fields instead",
                    conn.id
                ),
            ));
        }
        (ConnectorTransport::Builtin, _) => {
            if let Some(endpoint) = &conn.endpoint
                && !endpoint.starts_with("botseat://")
            {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!(
                        "Builtin connector '{}' endpoint must use botseat:// scheme",
                        conn.id
                    ),
                ));
            }
        }
    }

    if let Some(setup) = &conn.setup {
        for field in &setup.fields {
            validate_setup_field(field, existing_global_envs, declared_envs)?;
        }
    }

    // Validate tool schemas
    let mut tool_names = BTreeSet::new();
    for tool in &conn.tools {
        if tool.name.trim().is_empty() || !tool_names.insert(tool.name.clone()) {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Duplicate or empty tool name '{}'", tool.name),
            ));
        }
        if !tool.input_schema.is_object()
            || tool.input_schema.as_object().is_none_or(|m| m.is_empty())
        {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!(
                    "Tool '{}' must declare a non-empty JSON object inputSchema",
                    tool.name
                ),
            ));
        }
    }

    // Validate events config
    if let Some(events) = &conn.events {
        if events.source == PluginEventSourceKind::Email
            && conn.transport != ConnectorTransport::Stdio
        {
            return Err(CoreError::validation(
                "invalid_manifest",
                "Event source 'email' is only allowed for stdio connectors",
            ));
        }
        if events.long_poll {
            if conn.transport != ConnectorTransport::Stdio {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    "events.longPoll is only allowed for stdio connectors",
                ));
            }
            if events.interval_seconds.is_some() {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    "events.longPoll and events.intervalSeconds are mutually exclusive",
                ));
            }
        } else if let Some(interval) = events.interval_seconds
            && !(30..=3600).contains(&interval)
        {
            return Err(CoreError::validation(
                "invalid_manifest",
                "events.intervalSeconds must be between 30 and 3600",
            ));
        }
    }

    // Ensure no tool occupies two distinct host-only roles
    validate_host_tool_roles_unique(conn)?;

    Ok(())
}

/// Reject URLs carrying embedded username/password or sensitive query parameters.
pub fn validate_url_no_embedded_secrets(url: &Url) -> Result<(), CoreError> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CoreError::validation(
            "invalid_manifest",
            "URL must not embed username or password credentials",
        ));
    }
    for (k, _v) in url.query_pairs() {
        if looks_like_secret_key(&k) {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("URL query parameter '{k}' must not embed sensitive credentials"),
            ));
        }
    }
    Ok(())
}

/// Validate a file map package (e.g. directory import or unpacked ZIP) and verify all SHA-256 pins.
/// Locale overlay stored in a plugin directory as `locales/<locale>.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginLocaleOverlay {
    #[serde(default)]
    setup: PluginLocaleSetup,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginLocaleSetup {
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    fields: BTreeMap<String, PluginFieldText>,
}

/// Locale tag whose overlay replaces the base (English) manifest text instead of being
/// stored under `i18n`.
pub const BASE_LOCALE: &str = "en";

/// Settings-UI display text for one plugin tool (`locales/<locale>.json` → `tools.<name>`).
///
/// Display-only: never merged into `PluginToolDef.description`, so model-facing tool
/// contracts and prompt prefixes stay byte-identical.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginToolLocaleText {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// Bilingual settings-UI display text for one plugin tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginToolDisplayText {
    pub title: PluginLocalizedText,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<PluginLocalizedText>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginToolLocaleOverlay {
    #[serde(default)]
    tools: BTreeMap<String, PluginToolLocaleText>,
}

/// Parse the display-only `tools` section of one plugin locale file.
pub fn parse_locale_tool_texts(
    overlay_json: &str,
) -> Result<BTreeMap<String, PluginToolLocaleText>, CoreError> {
    serde_json::from_str::<PluginToolLocaleOverlay>(overlay_json)
        .map(|o| o.tools)
        .map_err(|e| CoreError::validation("invalid_manifest", format!("Invalid locale file: {e}")))
}

/// Merge one `locales/<locale>.json` overlay into the manifest's setup fields and instructions.
///
/// The base locale (`en`) rewrites the default text; every other locale is stored under the
/// field's `i18n` map so the desktop client can pick it by UI locale.
pub fn apply_locale_overlay(
    manifest: &mut PluginManifest,
    locale: &str,
    overlay_json: &str,
) -> Result<(), CoreError> {
    let overlay: PluginLocaleOverlay = serde_json::from_str(overlay_json).map_err(|e| {
        CoreError::validation(
            "invalid_manifest",
            format!(
                "Invalid locale file for '{locale}' in plugin '{}': {e}",
                manifest.key
            ),
        )
    })?;
    let is_base = locale == BASE_LOCALE;
    for connector in &mut manifest.connections {
        let Some(setup) = connector.setup.as_mut() else {
            continue;
        };
        if let Some(text) = overlay.setup.instructions.as_ref() {
            if is_base {
                setup.instructions = Some(text.clone());
            } else {
                setup
                    .instructions_i18n
                    .insert(locale.to_owned(), text.clone());
            }
        }
        for field in &mut setup.fields {
            let Some(text) = overlay.setup.fields.get(&field.name) else {
                continue;
            };
            if is_base {
                if let Some(v) = &text.label {
                    field.label = Some(v.clone());
                }
                if let Some(v) = &text.description {
                    field.description = Some(v.clone());
                }
                if let Some(v) = &text.placeholder {
                    field.placeholder = Some(v.clone());
                }
            } else {
                field.i18n.insert(locale.to_owned(), text.clone());
            }
        }
    }
    Ok(())
}

pub fn validate_package_files(
    files: BTreeMap<String, Vec<u8>>,
    existing_global_envs: &BTreeSet<String>,
) -> Result<ValidatedPluginPackage, CoreError> {
    if files.len() > MAX_PACKAGE_FILES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("Package contains more than {MAX_PACKAGE_FILES} files"),
        ));
    }

    let mut total_bytes = 0usize;
    let mut normalized = BTreeMap::new();
    for (raw_path, bytes) in files {
        let safe = safe_package_path(&raw_path)?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_PACKAGE_BYTES {
            return Err(CoreError::validation(
                "plugin_package_too_large",
                format!("Package exceeds maximum uncompressed size of {MAX_PACKAGE_BYTES} bytes"),
            ));
        }
        if normalized.insert(safe.clone(), bytes).is_some() {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Duplicate normalized path in package: '{safe}'"),
            ));
        }
    }

    let manifest_bytes = normalized.get("plugin.json").ok_or_else(|| {
        CoreError::validation("invalid_manifest", "Plugin package is missing plugin.json")
    })?;
    let mut manifest: PluginManifest = serde_json::from_slice(manifest_bytes).map_err(|e| {
        CoreError::validation(
            "invalid_manifest",
            format!("Failed to parse plugin.json: {e}"),
        )
    })?;

    validate_manifest(&manifest, existing_global_envs)?;

    // Merge `locales/<locale>.json` overlays shipped inside the plugin directory.
    for (path, bytes) in &normalized {
        let Some(locale) = path
            .strip_prefix("locales/")
            .and_then(|rest| rest.strip_suffix(".json"))
        else {
            continue;
        };
        if locale.is_empty() || locale.contains('/') {
            continue;
        }
        let text = std::str::from_utf8(bytes).map_err(|_| {
            CoreError::validation(
                "invalid_manifest",
                format!("Locale file '{path}' must be UTF-8"),
            )
        })?;
        apply_locale_overlay(&mut manifest, locale, text)?;
    }

    // Verify upstream per-file SHA-256 digests when declared
    if let Some(upstream) = &manifest.upstream {
        for (rel_path, expected_sha) in &upstream.files {
            let file_bytes = normalized.get(rel_path).ok_or_else(|| {
                CoreError::validation(
                    "invalid_manifest",
                    format!("Upstream pinned file '{rel_path}' is missing from package"),
                )
            })?;
            let actual_sha = sha256_hex_bytes(file_bytes);
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Err(CoreError::validation(
                    "sha256_mismatch",
                    format!(
                        "SHA-256 mismatch for '{rel_path}': expected {expected_sha}, got {actual_sha}"
                    ),
                ));
            }
        }
    }

    // Verify skill referenced files exist (supports both direct file path and `<dir>/SKILL.md`)
    for skill in &manifest.skills {
        if let Some(path) = &skill.path {
            let trimmed = path.trim().trim_end_matches('/');
            let nested = format!("{trimmed}/SKILL.md");
            let bytes = normalized
                .get(trimmed)
                .or_else(|| normalized.get(&nested))
                .ok_or_else(|| {
                    CoreError::validation(
                        "invalid_manifest",
                        format!("Skill '{}' references missing file '{path}'", skill.slug),
                    )
                })?;
            if bytes.len() > MAX_SKILL_BYTES {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("Skill file '{path}' exceeds {MAX_SKILL_BYTES} bytes"),
                ));
            }
        }
    }

    // Deterministic package content SHA-256
    let mut hasher = Sha256::new();
    for (k, v) in &normalized {
        hasher.update(k.as_bytes());
        hasher.update(b"\0");
        hasher.update((v.len() as u64).to_be_bytes());
        hasher.update(v);
    }
    let package_sha256 = hex::encode(hasher.finalize());

    Ok(ValidatedPluginPackage {
        manifest,
        files: normalized,
        package_sha256,
        total_bytes,
    })
}

/// Parse and validate a ZIP archive strictly enforcing:
/// - raw archive size ≤ 20 MiB
/// - uncompressed total size ≤ 20 MiB and file count ≤ 1,000
/// - rejection of symlinks (Unix mode `0o120000`) and unsafe paths / private files
/// - full `plugin.json` and SHA-256 verification.
pub fn validate_zip_package(
    zip_bytes: &[u8],
    existing_global_envs: &BTreeSet<String>,
) -> Result<ValidatedPluginPackage, CoreError> {
    if zip_bytes.len() > MAX_PACKAGE_BYTES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("ZIP archive exceeds maximum size of {MAX_PACKAGE_BYTES} bytes"),
        ));
    }

    let cursor = Cursor::new(zip_bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| {
        CoreError::validation("invalid_archive", format!("Invalid ZIP archive: {e}"))
    })?;

    if archive.len() > MAX_PACKAGE_FILES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("ZIP archive contains more than {MAX_PACKAGE_FILES} entries"),
        ));
    }

    let mut files = BTreeMap::new();
    let mut total_uncompressed = 0usize;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| {
            CoreError::validation("invalid_archive", format!("Failed reading ZIP entry: {e}"))
        })?;

        let raw_name = entry
            .name()
            .map_err(|e| {
                CoreError::validation(
                    "unsafe_package_path",
                    format!("Invalid ZIP entry name: {e}"),
                )
            })?
            .into_owned();

        // Reject ZIP symlinks (via ZipFile::is_symlink and Unix mode S_IFLNK = 0o120000)
        // and special device/fifo entries.
        if entry.is_symlink() {
            return Err(CoreError::validation(
                "unsafe_archive_link",
                format!("ZIP symlink entry is forbidden: '{raw_name}'"),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type == 0o120000 {
                return Err(CoreError::validation(
                    "unsafe_archive_link",
                    format!("ZIP symlink entry is forbidden: '{raw_name}'"),
                ));
            }
            if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
                return Err(CoreError::validation(
                    "unsafe_archive_link",
                    format!("ZIP special file entry is forbidden: '{raw_name}'"),
                ));
            }
        }

        if entry.is_dir() {
            let trimmed = raw_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                safe_package_path(trimmed)?;
            }
            continue;
        }

        let safe_name = safe_package_path(&raw_name)?;
        let mut buf = Vec::new();
        let remaining = MAX_PACKAGE_BYTES.saturating_sub(total_uncompressed);
        let mut limited = (&mut entry).take((remaining as u64) + 1);
        limited.read_to_end(&mut buf).map_err(|e| {
            CoreError::validation(
                "invalid_archive",
                format!("Failed reading ZIP entry '{safe_name}': {e}"),
            )
        })?;
        total_uncompressed = total_uncompressed.saturating_add(buf.len());
        if total_uncompressed > MAX_PACKAGE_BYTES {
            return Err(CoreError::validation(
                "plugin_package_too_large",
                format!("ZIP archive uncompressed size exceeds {MAX_PACKAGE_BYTES} bytes"),
            ));
        }

        if files.insert(safe_name.clone(), buf).is_some() {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Duplicate file entry in ZIP archive: '{safe_name}'"),
            ));
        }
    }

    validate_package_files(files, existing_global_envs)
}

/// Safely extract a validated plugin package into `dest_root`, verifying `canonicalize` + `starts_with`
/// on every destination parent directory to defeat any filesystem symlink escape.
pub fn extract_validated_package_to_dir(
    pkg: &ValidatedPluginPackage,
    dest_root: &Path,
) -> Result<PathBuf, CoreError> {
    std::fs::create_dir_all(dest_root).map_err(|e| {
        CoreError::unavailable(
            "plugin_install_io",
            format!("Failed creating install dir: {e}"),
        )
    })?;
    let canonical_root = std::fs::canonicalize(dest_root).map_err(|e| {
        CoreError::unavailable(
            "plugin_install_io",
            format!("Failed canonicalizing install dir: {e}"),
        )
    })?;

    for (rel_path, content) in &pkg.files {
        let safe = safe_package_path(rel_path)?;
        let target = canonical_root.join(&safe);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CoreError::unavailable(
                    "plugin_install_io",
                    format!("Failed creating parent dir: {e}"),
                )
            })?;
            let canonical_parent = std::fs::canonicalize(parent).map_err(|e| {
                CoreError::unavailable(
                    "plugin_install_io",
                    format!("Failed canonicalizing parent: {e}"),
                )
            })?;
            if !canonical_parent.starts_with(&canonical_root) {
                return Err(CoreError::validation(
                    "unsafe_package_path",
                    format!("Resolved path escapes install root: '{safe}'"),
                ));
            }
        }
        std::fs::write(&target, content).map_err(|e| {
            CoreError::unavailable("plugin_install_io", format!("Failed writing '{safe}': {e}"))
        })?;
    }

    Ok(canonical_root)
}

/// Export a plugin manifest and optional package files into a credential-free ZIP archive.
/// Strips any secret default values or forbidden private files.
pub fn export_sanitized_zip(
    manifest: &PluginManifest,
    extra_files: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, CoreError> {
    let mut sanitized = manifest.clone();
    for field in &mut sanitized.setup_fields {
        if field.secret {
            field.default = None;
        }
    }
    for conn in &mut sanitized.connections {
        if let Some(setup) = &mut conn.setup {
            for field in &mut setup.fields {
                if field.secret {
                    field.default = None;
                }
            }
        }
    }

    let manifest_json = serde_json::to_vec_pretty(&sanitized).map_err(|e| {
        CoreError::validation("export_failed", format!("Failed serializing manifest: {e}"))
    })?;

    let mut out = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut out);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer
            .start_file("plugin.json", opts)
            .map_err(|e| CoreError::unavailable("export_failed", e.to_string()))?;
        writer
            .write_all(&manifest_json)
            .map_err(|e| CoreError::unavailable("export_failed", e.to_string()))?;

        for (path, bytes) in extra_files {
            if path == "plugin.json" {
                continue;
            }
            let safe = safe_package_path(path)?;
            writer
                .start_file(&safe, opts)
                .map_err(|e| CoreError::unavailable("export_failed", e.to_string()))?;
            writer
                .write_all(bytes)
                .map_err(|e| CoreError::unavailable("export_failed", e.to_string()))?;
        }
        writer
            .finish()
            .map_err(|e| CoreError::unavailable("export_failed", e.to_string()))?;
    }
    Ok(out.into_inner())
}

/// Verify a downloaded runtime asset's byte size limit and SHA-256 checksum.
pub fn verify_runtime_asset_bytes(pin: &RuntimeAssetPin, bytes: &[u8]) -> Result<(), CoreError> {
    if bytes.len() as u64 > pin.max_bytes {
        return Err(CoreError::validation(
            "runtime_asset_too_large",
            format!(
                "Runtime asset '{}' exceeds maxBytes {} (got {})",
                pin.name,
                pin.max_bytes,
                bytes.len()
            ),
        ));
    }
    let actual = sha256_hex_bytes(bytes);
    if !actual.eq_ignore_ascii_case(&pin.sha256) {
        return Err(CoreError::validation(
            "sha256_mismatch",
            format!(
                "Runtime asset '{}' SHA-256 mismatch: expected {}, got {}",
                pin.name, pin.sha256, actual
            ),
        ));
    }
    Ok(())
}

/// Return the canonical JSON Schema for `PluginManifest` (`Spec 010.6`).
pub fn plugin_manifest_json_schema() -> Value {
    let schema = schemars::schema_for!(PluginManifest);
    serde_json::to_value(schema).unwrap_or_else(|_| serde_json::json!({}))
}

/// Compute lowercase hexadecimal SHA-256 digest of a byte slice.
pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
