//! Pipedream Connect pure Rust REST client + Remote HTTP MCP v3 delegation (zero Node SDK).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::host_gate::DiscoveredMcpTool;
use crate::mcp_client::{DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpCallResult, McpTransport};
use crate::redactor::redact_text;

pub const PIPEDREAM_DEFAULT_API_BASE: &str = "https://api.pipedream.com";
pub const PIPEDREAM_DEFAULT_MCP_URL: &str = "https://remote.mcp.pipedream.net/v3";
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct PipedreamConfig {
    pub client_id: String,
    pub client_secret: String,
    pub project_id: String,
    pub environment: String,
    pub api_base_url: String,
    pub remote_mcp_url: String,
}

impl PipedreamConfig {
    pub fn from_env() -> Option<Self> {
        let client_id = std::env::var("PIPEDREAM_CLIENT_ID").ok()?;
        let client_secret = std::env::var("PIPEDREAM_CLIENT_SECRET").ok()?;
        let project_id = std::env::var("PIPEDREAM_PROJECT_ID").ok()?;
        if client_id.trim().is_empty()
            || client_secret.trim().is_empty()
            || project_id.trim().is_empty()
        {
            return None;
        }
        let environment = std::env::var("PIPEDREAM_ENVIRONMENT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "production".to_owned());
        Some(Self {
            client_id,
            client_secret,
            project_id,
            environment,
            api_base_url: PIPEDREAM_DEFAULT_API_BASE.to_owned(),
            remote_mcp_url: PIPEDREAM_DEFAULT_MCP_URL.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipedreamAppInfo {
    pub name_slug: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub auth_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipedreamConnectToken {
    pub token: String,
    pub connect_link_url: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipedreamAccount {
    pub id: String,
    pub app_slug: String,
    pub name: String,
    pub healthy: bool,
}

#[derive(Debug)]
struct CachedCatalog {
    fetched_at: Instant,
    apps: Vec<PipedreamAppInfo>,
}

#[derive(Debug, Clone)]
pub struct PipedreamConnector {
    config: PipedreamConfig,
    client: reqwest::Client,
    catalog_cache: Arc<RwLock<Option<CachedCatalog>>>,
}

impl PipedreamConnector {
    pub fn new(config: PipedreamConfig) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_HTTP_MCP_TIMEOUT)
            .build()
            .map_err(|e| {
                CoreError::unavailable("pipedream_client_init", format!("HTTP client error: {e}"))
            })?;
        Ok(Self {
            config,
            client,
            catalog_cache: Arc::new(RwLock::new(None)),
        })
    }

    /// Obtain an OAuth2 client-credentials bearer token from Pipedream REST API.
    pub async fn fetch_access_token(&self) -> Result<String, CoreError> {
        let url = format!(
            "{}/v1/oauth/token",
            self.config.api_base_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(&url)
            .json(&json!({
                "grant_type": "client_credentials",
                "client_id": self.config.client_id,
                "client_secret": self.config.client_secret,
            }))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "pipedream_auth_failed",
                    redact_text(&e.to_string(), &[&self.config.client_secret]),
                )
            })?;

        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "pipedream_auth_failed",
                format!("Pipedream OAuth token endpoint returned {}", resp.status()),
            ));
        }

        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable("pipedream_auth_failed", format!("Invalid JSON: {e}"))
        })?;
        body.get("access_token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                CoreError::unavailable("pipedream_auth_failed", "Missing access_token in response")
            })
    }

    /// List Pipedream apps with 10-minute in-memory cache.
    pub async fn list_apps(&self, query: Option<&str>) -> Result<Vec<PipedreamAppInfo>, CoreError> {
        let q = query.map(str::trim).filter(|s| !s.is_empty());
        if q.is_none()
            && let Some(cached) = self.catalog_cache.read().await.as_ref()
            && cached.fetched_at.elapsed() < CATALOG_CACHE_TTL
        {
            return Ok(cached.apps.clone());
        }

        let token = self.fetch_access_token().await?;
        let mut url = format!("{}/v1/apps", self.config.api_base_url.trim_end_matches('/'));
        if let Some(q_str) = q {
            url.push_str(&format!(
                "?q={}",
                percent_encoding::utf8_percent_encode(q_str, percent_encoding::NON_ALPHANUMERIC)
            ));
        }

        let resp = self
            .client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "pipedream_catalog_error",
                    redact_text(&e.to_string(), &[&token, &self.config.client_secret]),
                )
            })?;

        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "pipedream_catalog_error",
                format!("Pipedream catalog returned {}", resp.status()),
            ));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable("pipedream_catalog_error", format!("Invalid JSON: {e}"))
        })?;

        let apps: Vec<PipedreamAppInfo> = body
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let slug = item
                            .get("name_slug")
                            .or_else(|| item.get("nameSlug"))
                            .and_then(Value::as_str)?;
                        let name = item.get("name").and_then(Value::as_str).unwrap_or(slug);
                        Some(PipedreamAppInfo {
                            name_slug: slug.to_owned(),
                            name: name.to_owned(),
                            description: item
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            auth_type: item
                                .get("auth_type")
                                .or_else(|| item.get("authType"))
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if q.is_none() {
            *self.catalog_cache.write().await = Some(CachedCatalog {
                fetched_at: Instant::now(),
                apps: apps.clone(),
            });
        }
        Ok(apps)
    }

    /// Issue a short-lived Pipedream Connect Token for `external_user_id`.
    pub async fn create_connect_token(
        &self,
        external_user_id: &str,
        allowed_origins: &[String],
    ) -> Result<PipedreamConnectToken, CoreError> {
        let token = self.fetch_access_token().await?;
        let url = format!(
            "{}/v1/connect/{}/tokens",
            self.config.api_base_url.trim_end_matches('/'),
            self.config.project_id
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&token)
            .header("X-PD-Environment", &self.config.environment)
            .json(&json!({
                "external_user_id": external_user_id,
                "allowed_origins": allowed_origins,
            }))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "pipedream_connect_token_failed",
                    redact_text(&e.to_string(), &[&token, &self.config.client_secret]),
                )
            })?;

        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "pipedream_connect_token_failed",
                format!("Pipedream connect token failed with {}", resp.status()),
            ));
        }

        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "pipedream_connect_token_failed",
                format!("Invalid JSON: {e}"),
            )
        })?;
        Ok(PipedreamConnectToken {
            token: body
                .get("token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            connect_link_url: body
                .get("connect_link_url")
                .or_else(|| body.get("connectLinkUrl"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            expires_at: body
                .get("expires_at")
                .or_else(|| body.get("expiresAt"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    /// List connected OAuth accounts for `external_user_id`.
    pub async fn list_accounts(
        &self,
        external_user_id: &str,
    ) -> Result<Vec<PipedreamAccount>, CoreError> {
        let token = self.fetch_access_token().await?;
        let url = format!(
            "{}/v1/connect/{}/accounts?external_user_id={}",
            self.config.api_base_url.trim_end_matches('/'),
            self.config.project_id,
            percent_encoding::utf8_percent_encode(
                external_user_id,
                percent_encoding::NON_ALPHANUMERIC
            )
        );
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&token)
            .header("X-PD-Environment", &self.config.environment)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "pipedream_accounts_error",
                    redact_text(&e.to_string(), &[&token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "pipedream_accounts_error",
                format!("Pipedream accounts returned {}", resp.status()),
            ));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable("pipedream_accounts_error", format!("Invalid JSON: {e}"))
        })?;
        let accounts = body
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        Some(PipedreamAccount {
                            id: item.get("id")?.as_str()?.to_owned(),
                            app_slug: item
                                .get("app")
                                .and_then(|a| a.get("name_slug"))
                                .or_else(|| item.get("app_slug"))
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                                .to_owned(),
                            name: item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("Account")
                                .to_owned(),
                            healthy: item.get("healthy").and_then(Value::as_bool).unwrap_or(true),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(accounts)
    }

    /// Build a reusable Remote HTTP MCP v3 client for `(external_user_id, app_slug)` — zero Node SDK.
    pub async fn remote_mcp_client(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> Result<HttpMcpClient, CoreError> {
        let token = self.fetch_access_token().await?;
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_owned(), format!("Bearer {token}"));
        headers.insert("x-pd-project-id".to_owned(), self.config.project_id.clone());
        headers.insert(
            "x-pd-environment".to_owned(),
            self.config.environment.clone(),
        );
        headers.insert(
            "x-pd-external-user-id".to_owned(),
            external_user_id.to_owned(),
        );
        headers.insert("x-pd-app-slug".to_owned(), app_slug.to_owned());

        HttpMcpClient::new(
            self.config.remote_mcp_url.clone(),
            headers,
            DEFAULT_HTTP_MCP_TIMEOUT,
        )
        .map_err(|e| e.to_core_error())
    }

    /// Discover tools via Pipedream Remote MCP v3.
    pub async fn discover_app_tools(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> Result<Vec<DiscoveredMcpTool>, CoreError> {
        let mcp = self.remote_mcp_client(external_user_id, app_slug).await?;
        mcp.list_tools().await.map_err(|e| e.to_core_error())
    }

    /// Execute a tool via Pipedream Remote MCP v3.
    pub async fn call_app_tool(
        &self,
        external_user_id: &str,
        app_slug: &str,
        tool_name: &str,
        args: Value,
    ) -> Result<McpCallResult, CoreError> {
        let mcp = self.remote_mcp_client(external_user_id, app_slug).await?;
        mcp.call_tool(tool_name, args)
            .await
            .map_err(|e| e.to_core_error())
    }
}
