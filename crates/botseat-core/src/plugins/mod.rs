//! Pure plugin policy hook and space-isolation contracts (zero IO/async/DB).

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::SpaceType;
use crate::error::CoreError;

/// Canonical error code shared with Spec 011 when an enterprise space blocks a plugin action.
pub const ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE: &str = "enterprise_plugin_not_authorized";

/// Action being evaluated against `EnterprisePluginPolicyHook`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginPolicyAction {
    InstallPlugin,
    UninstallPlugin,
    UpdatePlugin,
    RollbackPlugin,
    ManageSource,
    ManageDraft,
    ImportCustomMcp,
    ImportOpenApi,
    ManageManagedCatalog,
    ConfigureConnection,
    Connect,
    Disconnect,
    TestConnection,
    InvokeTool,
    ConfigureMessaging,
    ConfigureNotifications,
}

/// Request context passed to `EnterprisePluginPolicyHook`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginPolicyRequest {
    pub space_type: SpaceType,
    pub enterprise_id: Option<String>,
    pub user_id: String,
    pub plugin_key: Option<String>,
    pub action: PluginPolicyAction,
}

impl PluginPolicyRequest {
    pub fn new(
        space_type: SpaceType,
        enterprise_id: Option<String>,
        user_id: impl Into<String>,
        plugin_key: Option<String>,
        action: PluginPolicyAction,
    ) -> Self {
        Self {
            space_type,
            enterprise_id,
            user_id: user_id.into(),
            plugin_key,
            action,
        }
    }
}

/// Pure synchronous policy hook injected across all plugin management and runtime entrypoints.
///
/// Personal space defaults to allowing built-in and user-managed plugins (including `t3-code`).
/// Enterprise space delegates authorization to Hub-configured allowlists and defaults to denying
/// unauthorized plugins (including `t3-code` unless explicitly authorized by Hub) with
/// `403 enterprise_plugin_not_authorized`.
pub trait EnterprisePluginPolicyHook: Send + Sync {
    fn authorize(&self, req: &PluginPolicyRequest) -> Result<(), CoreError>;
}

/// Default policy hook:
/// - In `SpaceType::Personal`, all actions are allowed.
/// - In `SpaceType::Enterprise`, custom MCP / source / draft / OpenAPI / managed catalog writes
///   and any plugin key not present in `allowed_enterprise_plugins` (notably `t3-code` by default)
///   are denied with `403 enterprise_plugin_not_authorized`.
#[derive(Debug, Clone, Default)]
pub struct DefaultEnterprisePluginPolicyHook {
    pub allowed_enterprise_plugins: BTreeSet<String>,
    pub allow_enterprise_custom_mcp: bool,
    pub allow_enterprise_sources: bool,
    pub allow_enterprise_managed_catalog: bool,
}

impl DefaultEnterprisePluginPolicyHook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_allowed_plugins<I, S>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_enterprise_plugins
            .extend(keys.into_iter().map(Into::into));
        self
    }

    pub fn with_custom_mcp_allowed(mut self, allowed: bool) -> Self {
        self.allow_enterprise_custom_mcp = allowed;
        self
    }
}

impl EnterprisePluginPolicyHook for DefaultEnterprisePluginPolicyHook {
    fn authorize(&self, req: &PluginPolicyRequest) -> Result<(), CoreError> {
        if req.space_type == SpaceType::Personal {
            return Ok(());
        }

        match req.action {
            PluginPolicyAction::ImportCustomMcp | PluginPolicyAction::ImportOpenApi => {
                if !self.allow_enterprise_custom_mcp {
                    return Err(CoreError::forbidden(
                        ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                        "Custom MCP or OpenAPI connectors are not authorized by enterprise policy",
                    ));
                }
            }
            PluginPolicyAction::ManageSource | PluginPolicyAction::ManageDraft => {
                if !self.allow_enterprise_sources {
                    return Err(CoreError::forbidden(
                        ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                        "Plugin sources and custom drafts are not authorized by enterprise policy",
                    ));
                }
            }
            PluginPolicyAction::ManageManagedCatalog => {
                if !self.allow_enterprise_managed_catalog {
                    return Err(CoreError::forbidden(
                        ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                        "Managed external connector catalogs are not authorized by enterprise policy",
                    ));
                }
            }
            _ => {}
        }

        if let Some(plugin_key) = req.plugin_key.as_deref()
            && !self.allowed_enterprise_plugins.contains(plugin_key)
        {
            return Err(CoreError::forbidden(
                ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                format!("Plugin '{plugin_key}' is not authorized by enterprise policy"),
            )
            .with_details(serde_json::json!({
                "pluginKey": plugin_key,
                "enterpriseId": req.enterprise_id,
            })));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_allows_t3_code_while_enterprise_blocks_by_default() {
        let hook = DefaultEnterprisePluginPolicyHook::new();

        let personal_req = PluginPolicyRequest::new(
            SpaceType::Personal,
            None,
            "owner-1",
            Some("t3-code".to_owned()),
            PluginPolicyAction::InvokeTool,
        );
        assert!(hook.authorize(&personal_req).is_ok());

        let ent_req = PluginPolicyRequest::new(
            SpaceType::Enterprise,
            Some("ent-1".to_owned()),
            "emp-1",
            Some("t3-code".to_owned()),
            PluginPolicyAction::InvokeTool,
        );
        let err = hook.authorize(&ent_req).unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert_eq!(err.code(), ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE);

        let allowed_hook =
            DefaultEnterprisePluginPolicyHook::new().with_allowed_plugins(["t3-code"]);
        assert!(allowed_hook.authorize(&ent_req).is_ok());
    }
}
