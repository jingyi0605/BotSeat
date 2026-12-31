//! Pure enterprise plugin center policy models, Default-Deny rules, and intranet HTTP-MCP
//! definition synthesis (`FP-082`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::CoreError;

pub use botseat_hub_protocol::policy::{
    DEFAULT_BLOCKED_ENTERPRISE_PLUGINS, DEFAULT_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
    EnterpriseMcpConfig, EnterpriseMcpSetupField, EnterprisePluginPolicyStatus,
    HubEffectivePluginItem, MAX_ENTERPRISE_PLUGIN_POLICY_TTL_MS,
    MIN_ENTERPRISE_PLUGIN_POLICY_TTL_MS, clamp_plugin_policy_ttl_ms,
    is_default_blocked_enterprise_plugin, normalize_enterprise_plugin_key,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveEnterprisePluginPolicy {
    pub managed: bool,
    pub policy_status: EnterprisePluginPolicyStatus,
    #[serde(default)]
    pub policy_version: Option<i64>,
    pub allow_custom_mcp: bool,
    pub allow_custom_plugin_sources: bool,
    pub allowed_plugins: BTreeMap<String, HubEffectivePluginItem>,
}

impl EffectiveEnterprisePluginPolicy {
    /// Zero-overhead bypass policy for personal spaces.
    pub fn personal_bypass() -> Self {
        Self {
            managed: false,
            policy_status: EnterprisePluginPolicyStatus::Synced,
            policy_version: None,
            allow_custom_mcp: true,
            allow_custom_plugin_sources: true,
            allowed_plugins: BTreeMap::new(),
        }
    }

    /// Fail-Closed default-deny policy when Hub is unreachable or returns an error.
    pub fn enterprise_unavailable() -> Self {
        Self {
            managed: true,
            policy_status: EnterprisePluginPolicyStatus::Unavailable,
            policy_version: None,
            allow_custom_mcp: false,
            allow_custom_plugin_sources: false,
            allowed_plugins: BTreeMap::new(),
        }
    }

    /// Check whether a plugin is authorized for viewing/connecting/invocation under this policy.
    pub fn check_plugin_allowed(
        &self,
        plugin_key: &str,
    ) -> Result<Option<&HubEffectivePluginItem>, CoreError> {
        if !self.managed {
            return Ok(None);
        }
        if self.policy_status != EnterprisePluginPolicyStatus::Synced {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise plugin policy is currently unavailable (fail-closed)",
            ));
        }
        let norm = normalize_enterprise_plugin_key(plugin_key);
        match self.allowed_plugins.get(&norm) {
            Some(item) if item.enabled => Ok(Some(item)),
            Some(_) => Err(CoreError::conflict(
                "enterprise_plugin_disabled",
                format!("Plugin '{plugin_key}' is disabled by enterprise policy"),
            )),
            None => Err(CoreError::forbidden(
                "enterprise_plugin_not_authorized",
                format!("Plugin '{plugin_key}' is not authorized by enterprise Hub"),
            )),
        }
    }

    /// Check whether adding an unmanaged custom MCP server is permitted.
    pub fn check_custom_mcp_allowed(&self) -> Result<(), CoreError> {
        if !self.managed {
            return Ok(());
        }
        if self.policy_status != EnterprisePluginPolicyStatus::Synced {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise plugin policy is unavailable",
            ));
        }
        if !self.allow_custom_mcp {
            return Err(CoreError::forbidden(
                "enterprise_custom_mcp_blocked",
                "Custom MCP servers are blocked by enterprise policy",
            ));
        }
        Ok(())
    }

    /// Check whether importing third-party plugin sources or local archives is permitted.
    pub fn check_custom_plugin_source_allowed(&self) -> Result<(), CoreError> {
        if !self.managed {
            return Ok(());
        }
        if self.policy_status != EnterprisePluginPolicyStatus::Synced {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise plugin policy is unavailable",
            ));
        }
        if !self.allow_custom_plugin_sources {
            return Err(CoreError::forbidden(
                "enterprise_plugin_source_blocked",
                "Third-party plugin sources and local archives are blocked by enterprise policy",
            ));
        }
        Ok(())
    }
}

/// Synthesized `PluginDefinition` for Pathway 4 intranet HTTP-MCP items (`sourceOrigin = "enterprise_mcp"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SynthesizedEnterpriseMcpDefinition {
    pub plugin_key: String,
    pub name: String,
    pub display_name_zh: String,
    pub description: String,
    pub description_zh: String,
    pub version: String,
    pub source_origin: String,
    pub transport: String,
    pub endpoint: String,
    pub auth_mode: String,
    pub headers: BTreeMap<String, String>,
    pub requires_personal_credentials: bool,
    pub can_uninstall: bool,
    pub manifest: Value,
}

/// Synthesize a standard `PluginDefinition` from an `enterprise_mcp` policy item (`FP-082` Pathway 4).
pub fn synthesize_enterprise_mcp_definition(
    item: &HubEffectivePluginItem,
) -> Result<SynthesizedEnterpriseMcpDefinition, CoreError> {
    if !matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp") {
        return Err(CoreError::validation(
            "invalid_request",
            "Item is not a managed enterprise/online MCP plugin",
        ));
    }
    let mcp = item.mcp_config.as_ref().ok_or_else(|| {
        CoreError::validation(
            "invalid_request",
            "enterprise_mcp item is missing mcpConfig",
        )
    })?;

    let endpoint = mcp.endpoint.trim();
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        return Err(CoreError::validation(
            "invalid_request",
            "enterprise_mcp endpoint must use http:// or https://",
        ));
    }
    let auth_mode = match mcp.auth.trim().to_ascii_lowercase().as_str() {
        "" | "none" => "none",
        "token" | "bearer" | "bearer_personal" | "api_key" => "token",
        "oauth" | "oauth2" => "oauth",
        other => {
            return Err(CoreError::validation(
                "invalid_request",
                format!("Unsupported enterprise_mcp auth mode '{other}'"),
            ));
        }
    };
    let transport = match mcp.transport.trim().to_ascii_lowercase().as_str() {
        "sse" => "sse",
        _ => "http",
    };

    let plugin_key = normalize_enterprise_plugin_key(&item.plugin_key);
    let name = item.name.clone().unwrap_or_else(|| plugin_key.clone());
    let display_name_zh = item.display_name_zh.clone().unwrap_or_else(|| name.clone());
    let description = item
        .description
        .clone()
        .unwrap_or_else(|| format!("Enterprise intranet HTTP-MCP plugin ({name})"));
    let description_zh = item
        .description_zh
        .clone()
        .unwrap_or_else(|| format!("企业内网 HTTP-MCP 服务（{display_name_zh}）"));
    let version = item.version.clone().unwrap_or_else(|| "1.0.0".to_owned());
    let requires_personal_credentials =
        auth_mode != "none" && mcp.credential_mode != "enterprise_shared";

    let manifest = json!({
        "pluginKey": plugin_key,
        "name": name,
        "displayNameZh": display_name_zh,
        "description": description,
        "descriptionZh": description_zh,
        "version": version,
        "sourceOrigin": item.source_origin,
        "mcp": {
            "transport": transport,
            "endpoint": endpoint,
            "auth": auth_mode,
            "headers": mcp.headers,
            "credentialMode": mcp.credential_mode,
        },
        "credentialGuidanceZh": match auth_mode {
            "token" if mcp.credential_mode == "enterprise_shared" => "企业管理员已配置共享凭据，安装后将自动连通",
            "token" => "请输入您本人的企业内网访问令牌（仅加密保存在您的个人实例，绝不与他人共享）",
            "oauth" => "请完成本人企业账号 OAuth 授权以连接此内网 MCP 服务",
            _ => "无需额外个人凭据，可直接连接使用",
        },
        "canUninstall": true,
    });

    Ok(SynthesizedEnterpriseMcpDefinition {
        plugin_key,
        name,
        display_name_zh,
        description,
        description_zh,
        version,
        source_origin: item.source_origin.clone(),
        transport: transport.to_owned(),
        endpoint: endpoint.to_owned(),
        auth_mode: auth_mode.to_owned(),
        headers: mcp.headers.clone(),
        requires_personal_credentials,
        can_uninstall: true,
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_deny_and_intranet_mcp_synthesis() {
        let unavailable = EffectiveEnterprisePluginPolicy::enterprise_unavailable();
        assert_eq!(
            unavailable
                .check_plugin_allowed("feishu")
                .unwrap_err()
                .code(),
            "enterprise_plugin_policy_unavailable"
        );
        assert_eq!(
            unavailable.check_custom_mcp_allowed().unwrap_err().code(),
            "enterprise_plugin_policy_unavailable"
        );

        let mut allowed = BTreeMap::new();
        let mcp_item = HubEffectivePluginItem {
            plugin_key: "corp-erp-mcp".to_owned(),
            name: Some("Corp ERP".to_owned()),
            display_name_zh: Some("企业 ERP 内网 MCP".to_owned()),
            description: None,
            description_zh: None,
            version: Some("1.2.0".to_owned()),
            category: Some("enterprise".to_owned()),
            source_origin: "enterprise_mcp".to_owned(),
            enabled: true,
            package_download_path: None,
            package_sha256: None,
            mcp_config: Some(EnterpriseMcpConfig {
                endpoint: "http://erp-mcp.intranet.local:8080/mcp".to_owned(),
                transport: "http".to_owned(),
                auth: "token".to_owned(),
                headers: BTreeMap::new(),
                ..Default::default()
            }),
            ..Default::default()
        };
        allowed.insert("corp-erp-mcp".to_owned(), mcp_item.clone());

        let policy = EffectiveEnterprisePluginPolicy {
            managed: true,
            policy_status: EnterprisePluginPolicyStatus::Synced,
            policy_version: Some(3),
            allow_custom_mcp: false,
            allow_custom_plugin_sources: false,
            allowed_plugins: allowed,
        };
        assert!(policy.check_plugin_allowed("corp-erp-mcp").is_ok());
        assert_eq!(
            policy
                .check_plugin_allowed("codex-host")
                .unwrap_err()
                .code(),
            "enterprise_plugin_not_authorized"
        );
        assert_eq!(
            policy.check_custom_mcp_allowed().unwrap_err().code(),
            "enterprise_custom_mcp_blocked"
        );
        assert_eq!(
            policy
                .check_custom_plugin_source_allowed()
                .unwrap_err()
                .code(),
            "enterprise_plugin_source_blocked"
        );

        let synth = synthesize_enterprise_mcp_definition(&mcp_item).unwrap();
        assert_eq!(synth.transport, "http");
        assert!(synth.requires_personal_credentials);
        assert!(synth.can_uninstall);
    }
}
