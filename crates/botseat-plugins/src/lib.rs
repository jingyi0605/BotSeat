//! BotSeat plugin host, enterprise plugin center policy enforcement (`FP-082`),
//! Pathway 3 private `.zip` package verification, and Pathway 4 intranet HTTP-MCP integration.

pub mod enterprise_policy;

pub use botseat_core;
pub use enterprise_policy::{
    BuiltinPluginCatalogItem, EnterprisePluginHubConfig, EnterprisePluginPolicyService,
    InstalledPrivatePackage, call_enterprise_mcp_jsonrpc, default_builtin_plugin_catalog,
    extract_and_verify_private_zip_bytes,
};
