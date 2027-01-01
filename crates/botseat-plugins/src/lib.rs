//! BotSeat plugin host:
//! - Spec 010: manifest validation, Custom MCP-JSON, Host-Only Tool Isolation Gate, MCP clients,
//!   14 core native connectors + T3 Code (`FP-099`), OpenAPI 3.x zero-code connector, Pipedream +
//!   Composio dual-track managed catalog, smart `LazyToolCatalog`, and tiered `ToolPermissionGate`
//! - Spec 011: Enterprise Plugin Center policy enforcement (`FP-082`), Pathway 3 private `.zip`
//!   package verification, and Pathway 4 intranet HTTP-MCP integration.

pub mod connectors;
pub mod custom_mcp;
pub mod dingtalk_runtime;
pub mod enterprise_policy;
pub mod external_messaging;
pub mod google_calendar;
pub mod host_gate;
pub mod lazy_catalog;
pub mod managed_catalog;
pub mod manifest;
pub mod mcp_client;
pub mod mcp_oauth;
pub mod notifications;
pub mod oauth_refresh;
pub mod openapi;
pub mod package_cache;
pub mod package_import;
pub mod permission_gate;
pub mod process_guard;
pub mod redactor;
pub mod storage;
pub mod supervisor;
pub mod url_guard;
pub mod work_tracking;

pub use botseat_core;
pub use dingtalk_runtime::DingTalkRuntime;
pub use enterprise_policy::{
    BuiltinPluginCatalogItem, EnterprisePluginHubConfig, EnterprisePluginPolicyService,
    HubEnterprisePluginPolicyHook, InstalledPrivatePackage, call_enterprise_mcp_jsonrpc,
    default_builtin_plugin_catalog, extract_and_verify_private_zip_bytes,
    has_enterprise_stdio_config_override, is_verified_enterprise_custom_installation,
    synthesize_enterprise_plugin_manifest, verify_extracted_package_integrity,
};
pub use mcp_client::{build_http_mcp_headers, collect_secret_values, resolve_mcp_bearer_token};
pub use supervisor::{PersistentConnectorSupervisor, SupervisedConnectorTransport};
