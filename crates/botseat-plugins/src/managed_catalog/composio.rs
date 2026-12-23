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
    #[serde(default)]
    pub icon_url: Option<String>,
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

    /// Root of the Composio v3 API derived from the configured base URL. The legacy
    /// `/api/v2/apps` listing was sunset upstream (HTTP 410), so the catalog always uses v3.
    fn v3_root(&self) -> String {
        let base = self.config.api_base_url.trim_end_matches('/');
        let root = base
            .strip_suffix("/v2")
            .or_else(|| base.strip_suffix("/v3"))
            .unwrap_or(base);
        format!("{root}/v3")
    }

    /// List managed apps (toolkits) via the Composio v3 REST API (`COMPOSIO_API_KEY`).
    pub async fn list_managed_apps(&self) -> Result<Vec<ComposioAppInfo>, CoreError> {
        const PAGE_LIMIT: &str = "100";
        const MAX_PAGES: usize = 50;

        let url = format!("{}/toolkits", self.v3_root());
        let mut apps: Vec<ComposioAppInfo> = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..MAX_PAGES {
            let mut req = self
                .client
                .get(&url)
                .header("x-api-key", &self.config.api_key)
                .query(&[("limit", PAGE_LIMIT)]);
            if let Some(c) = cursor.as_deref() {
                req = req.query(&[("cursor", c)]);
            }
            let resp = req.send().await.map_err(|e| {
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
            apps.extend(parse_composio_toolkits(&body));
            let next_cursor = body
                .get("next_cursor")
                .or_else(|| body.get("nextCursor"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if next_cursor.is_none() || next_cursor == cursor {
                break;
            }
            cursor = next_cursor;
        }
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

/// Parse a Composio v3 `GET /toolkits` page (`items[]` with `slug`, `name`, `meta.description`,
/// `meta.logo`); tolerates the older flat `key` / `description` shape.
fn parse_composio_toolkits(body: &Value) -> Vec<ComposioAppInfo> {
    body.get("items")
        .or_else(|| body.get("data"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let key = item
                        .get("slug")
                        .or_else(|| item.get("key"))?
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let meta = item.get("meta");
                    let text = |v: Option<&Value>| {
                        v.and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    };
                    Some(ComposioAppInfo {
                        key: key.to_owned(),
                        name: text(item.get("name")).unwrap_or_else(|| key.to_owned()),
                        description: text(meta.and_then(|m| m.get("description")))
                            .or_else(|| text(item.get("description"))),
                        icon_url: text(meta.and_then(|m| m.get("logo")))
                            .or_else(|| text(item.get("logo"))),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v3_toolkits_with_meta_and_legacy_flat_shapes() {
        let body = json!({
            "items": [
                {
                    "slug": "notion",
                    "name": "Notion",
                    "meta": { "description": "Pages and databases", "logo": "https://logos.composio.dev/notion.svg" }
                },
                { "key": "legacy", "name": "Legacy", "description": "Old shape" },
                { "slug": "  " },
                { "name": "no slug" }
            ],
            "next_cursor": "abc"
        });
        let apps = parse_composio_toolkits(&body);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].key, "notion");
        assert_eq!(apps[0].description.as_deref(), Some("Pages and databases"));
        assert_eq!(
            apps[0].icon_url.as_deref(),
            Some("https://logos.composio.dev/notion.svg")
        );
        assert_eq!(apps[1].key, "legacy");
        assert_eq!(apps[1].name, "Legacy");
    }

    #[test]
    fn v3_root_replaces_legacy_v2_base() {
        let mk = |base: &str| {
            ComposioConnector::new(ComposioConfig {
                mode: ComposioMode::ManagedCatalog,
                api_key: "k".to_owned(),
                mcp_url: COMPOSIO_PERSONAL_MCP_URL.to_owned(),
                api_base_url: base.to_owned(),
            })
            .unwrap()
            .v3_root()
        };
        assert_eq!(
            mk("https://backend.composio.dev/api/v2"),
            "https://backend.composio.dev/api/v3"
        );
        assert_eq!(
            mk("https://backend.composio.dev/api/v3/"),
            "https://backend.composio.dev/api/v3"
        );
        assert_eq!(mk("http://127.0.0.1:9/api"), "http://127.0.0.1:9/api/v3");
    }
}
