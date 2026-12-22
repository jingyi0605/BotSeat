//! Composio dual-mode connector (`FP-075`, Requirement 9.1):
//! 1. Personal BYO Connect MCP (`https://connect.composio.dev/mcp` via OAuth / API Key)
//! 2. Deployment-managed catalog (`COMPOSIO_API_KEY` pure Rust REST client for apps, auth, and execution).

use std::collections::BTreeMap;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::host_gate::DiscoveredMcpTool;
use crate::mcp_client::{DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpCallResult, McpTransport};
use crate::redactor::redact_text;

pub const COMPOSIO_PERSONAL_MCP_URL: &str = "https://connect.composio.dev/mcp";
pub const COMPOSIO_DEFAULT_API_BASE: &str = "https://backend.composio.dev/api/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComposioMode {
    PersonalMcp,
    ManagedCatalog,
}

#[derive(Debug, Clone)]
pub struct ComposioConfig {
    pub mode: ComposioMode,
    pub api_key: String,
    pub mcp_url: String,
    pub api_base_url: String,
}

impl ComposioConfig {
    pub fn personal_mcp(api_key_or_bearer: impl Into<String>) -> Self {
        Self {
            mode: ComposioMode::PersonalMcp,
            api_key: api_key_or_bearer.into(),
            mcp_url: COMPOSIO_PERSONAL_MCP_URL.to_owned(),
            api_base_url: COMPOSIO_DEFAULT_API_BASE.to_owned(),
        }
    }

    pub fn managed_from_env() -> Option<Self> {
        let api_key = std::env::var("COMPOSIO_API_KEY").ok()?;
        if api_key.trim().is_empty() {
            return None;
        }
        Some(Self {
            mode: ComposioMode::ManagedCatalog,
            api_key,
            mcp_url: COMPOSIO_PERSONAL_MCP_URL.to_owned(),
            api_base_url: COMPOSIO_DEFAULT_API_BASE.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioAppInfo {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ComposioConnector {
    config: ComposioConfig,
    client: reqwest::Client,
}

impl ComposioConnector {
    pub fn new(config: ComposioConfig) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_HTTP_MCP_TIMEOUT)
            .build()
            .map_err(|e| {
                CoreError::unavailable("composio_client_init", format!("HTTP client error: {e}"))
            })?;
        Ok(Self { config, client })
    }

    pub fn mode(&self) -> ComposioMode {
        self.config.mode
    }

    /// Connect via Personal Connect Remote MCP (`https://connect.composio.dev/mcp`).
    pub fn personal_mcp_client(&self) -> Result<HttpMcpClient, CoreError> {
        let mut headers = BTreeMap::new();
        headers.insert(
            "Authorization".to_owned(),
            format!("Bearer {}", self.config.api_key),
        );
        headers.insert("x-api-key".to_owned(), self.config.api_key.clone());
        HttpMcpClient::new(
            self.config.mcp_url.clone(),
            headers,
            DEFAULT_HTTP_MCP_TIMEOUT,
        )
        .map_err(|e| e.to_core_error())
    }

    /// List managed apps via Composio REST API (`COMPOSIO_API_KEY`).
    pub async fn list_managed_apps(&self) -> Result<Vec<ComposioAppInfo>, CoreError> {
        let url = format!("{}/apps", self.config.api_base_url.trim_end_matches('/'));
        let resp = self
            .client
            .get(&url)
            .header("x-api-key", &self.config.api_key)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "composio_catalog_error",
                    redact_text(&e.to_string(), &[&self.config.api_key]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "composio_catalog_error",
                format!("Composio catalog returned {}", resp.status()),
            ));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable("composio_catalog_error", format!("Invalid JSON: {e}"))
        })?;
        let apps = body
            .get("items")
            .or_else(|| body.get("data"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let key = item.get("key").or_else(|| item.get("slug"))?.as_str()?;
                        let name = item.get("name").and_then(Value::as_str).unwrap_or(key);
                        Some(ComposioAppInfo {
                            key: key.to_owned(),
                            name: name.to_owned(),
                            description: item
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(apps)
    }

    /// Initiate OAuth connection for a managed Composio app and return the redirect URL.
    pub async fn initiate_connection(
        &self,
        entity_id: &str,
        app_key: &str,
        redirect_uri: &str,
    ) -> Result<Value, CoreError> {
        let url = format!(
            "{}/connectedAccounts",
            self.config.api_base_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(&url)
            .header("x-api-key", &self.config.api_key)
            .json(&json!({
                "entityId": entity_id,
                "appName": app_key,
                "redirectUri": redirect_uri,
            }))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "composio_auth_error",
                    redact_text(&e.to_string(), &[&self.config.api_key]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "composio_auth_error",
                format!("Composio initiate connection returned {}", resp.status()),
            ));
        }
        resp.json().await.map_err(|e| {
            CoreError::unavailable("composio_auth_error", format!("Invalid JSON: {e}"))
        })
    }

    /// Execute an action via either Personal MCP or Managed REST API.
    pub async fn execute_action(
        &self,
        entity_id: &str,
        action_name: &str,
        arguments: Value,
    ) -> Result<McpCallResult, CoreError> {
        match self.config.mode {
            ComposioMode::PersonalMcp => {
                let mcp = self.personal_mcp_client()?;
                mcp.call_tool(action_name, arguments)
                    .await
                    .map_err(|e| e.to_core_error())
            }
            ComposioMode::ManagedCatalog => {
                let url = format!(
                    "{}/actions/{}/execute",
                    self.config.api_base_url.trim_end_matches('/'),
                    percent_encoding::utf8_percent_encode(
                        action_name,
                        percent_encoding::NON_ALPHANUMERIC
                    )
                );
                let resp = self
                    .client
                    .post(&url)
                    .header("x-api-key", &self.config.api_key)
                    .json(&json!({
                        "entityId": entity_id,
                        "input": arguments,
                    }))
                    .send()
                    .await
                    .map_err(|e| {
                        CoreError::unavailable(
                            "composio_execute_error",
                            redact_text(&e.to_string(), &[&self.config.api_key]),
                        )
                    })?;
                if !resp.status().is_success() {
                    return Err(CoreError::unavailable(
                        "composio_execute_error",
                        format!("Composio action execute returned {}", resp.status()),
                    ));
                }
                let raw: Value = resp.json().await.map_err(|e| {
                    CoreError::unavailable("composio_execute_error", format!("Invalid JSON: {e}"))
                })?;
                Ok(McpCallResult {
                    content: raw.get("data").cloned().unwrap_or_else(|| raw.clone()),
                    is_error: raw.get("successful").and_then(Value::as_bool) == Some(false),
                    raw,
                })
            }
        }
    }

    /// Discover tools via Personal MCP (or list actions for Managed Catalog).
    pub async fn discover_tools(&self) -> Result<Vec<DiscoveredMcpTool>, CoreError> {
        match self.config.mode {
            ComposioMode::PersonalMcp => {
                let mcp = self.personal_mcp_client()?;
                mcp.list_tools().await.map_err(|e| e.to_core_error())
            }
            ComposioMode::ManagedCatalog => {
                let url = format!("{}/actions", self.config.api_base_url.trim_end_matches('/'));
                let resp = self
                    .client
                    .get(&url)
                    .header("x-api-key", &self.config.api_key)
                    .send()
                    .await
                    .map_err(|e| {
                        CoreError::unavailable(
                            "composio_actions_error",
                            redact_text(&e.to_string(), &[&self.config.api_key]),
                        )
                    })?;
                if !resp.status().is_success() {
                    return Err(CoreError::unavailable(
                        "composio_actions_error",
                        format!("Composio actions returned {}", resp.status()),
                    ));
                }
                let raw: Value = resp.json().await.map_err(|e| {
                    CoreError::unavailable("composio_actions_error", format!("Invalid JSON: {e}"))
                })?;
                let tools = raw
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                let name = item.get("name")?.as_str()?;
                                let read_only =
                                    item.get("tags").and_then(Value::as_array).is_some_and(
                                        |tags| tags.iter().any(|t| t.as_str() == Some("read_only")),
                                    );
                                Some(DiscoveredMcpTool {
                                    name: name.to_owned(),
                                    description: item
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                    input_schema: item
                                        .get("parameters")
                                        .cloned()
                                        .unwrap_or_else(|| json!({"type": "object"})),
                                    risk: Some(if read_only {
                                        crate::manifest::ToolRisk::Read
                                    } else {
                                        crate::manifest::ToolRisk::Write
                                    }),
                                    annotations: Some(crate::host_gate::McpToolAnnotations {
                                        read_only_hint: Some(read_only),
                                        ..Default::default()
                                    }),
                                    meta: None,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(tools)
            }
        }
    }
}
