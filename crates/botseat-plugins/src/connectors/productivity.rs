//! Native Rust implementations for Productivity, Smart Home, Dev Host, Maps, and `T3 Code` (`FP-099`)
//! connectors: #8 NAS/WebDAV, #9 SiYuan Note, #10 HomeAssistant, #12 CodexHost, #13 Amap/OSM, #15 `T3 Code`.

use std::time::Duration;

use botseat_core::{
    CoreError, EnterprisePluginPolicyHook, PluginPolicyAction, PluginPolicyRequest, SpaceType,
};
use reqwest::Method;
use serde_json::{Value, json};

use crate::host_gate::{DiscoveredMcpTool, ToolInvocationContext, enforce_tool_invocation_gate};
use crate::redactor::redact_text;
use crate::storage::StorageByteStream;
use crate::url_guard::validate_self_hosted_endpoint;
use botseat_core::storage::normalize_storage_relative_path;
use futures_util::StreamExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

pub use super::codex_host::CodexHostClient;
pub use super::home_assistant::HomeAssistantClient;
pub use super::maps::{AmapClient, OsmClient, gcj02_to_wgs84, wgs84_to_gcj02};
pub use super::siyuan::{SiYuanClient, validate_siyuan_readonly_sql};

const WEBDAV_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

// =============================================================================
// #8 NAS / WebDAV (RFC 4918)
// =============================================================================

#[derive(Debug, Clone)]
pub struct WebDavClient {
    base_url: String,
    root_path: String,
    username: String,
    password: String,
    client: reqwest::Client,
}

impl WebDavClient {
    pub fn new(
        base_url: &str,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self, CoreError> {
        Self::new_with_root(base_url, username, password, None)
    }

    pub fn new_with_root(
        base_url: &str,
        username: impl Into<String>,
        password: impl Into<String>,
        root_path: Option<&str>,
    ) -> Result<Self, CoreError> {
        let parsed = validate_self_hosted_endpoint(base_url, true)?;
        let norm_root = match root_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => normalize_storage_relative_path(r)?,
            None => "/".to_owned(),
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("webdav_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            root_path: norm_root,
            username: username.into(),
            password: password.into(),
            client,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn root_path(&self) -> &str {
        &self.root_path
    }

    fn effective_logical_path(&self, rel: &str) -> Result<String, CoreError> {
        let rel_norm = normalize_storage_relative_path(rel)?;
        if self.root_path == "/" {
            Ok(rel_norm)
        } else if rel_norm == "/" {
            Ok(self.root_path.clone())
        } else {
            Ok(format!("{}{}", self.root_path, rel_norm))
        }
    }

    fn resolve_path(&self, rel: &str, trailing_slash: bool) -> Result<String, CoreError> {
        let full = self.effective_logical_path(rel)?;
        if full == "/" {
            return Ok(format!("{}/", self.base_url));
        }
        let encoded_segments: Vec<String> = full
            .trim_start_matches('/')
            .split('/')
            .map(|seg| utf8_percent_encode(seg, WEBDAV_SEGMENT_ENCODE_SET).to_string())
            .collect();
        let mut out = format!("{}/{}", self.base_url, encoded_segments.join("/"));
        if trailing_slash {
            out.push('/');
        }
        Ok(out)
    }

    /// Verify real connectivity & credentials against the configured WebDAV root (`PROPFIND Depth: 0`).
    pub async fn probe_root(&self) -> Result<(), CoreError> {
        let url = self.resolve_path("/", true)?;
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let resp = self
            .client
            .request(method, &url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Depth", "0")
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("WebDAV authentication failed with {status}"),
            ));
        }
        if !status.is_success() && status != reqwest::StatusCode::MULTI_STATUS {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV root probe failed with {status}"),
            ));
        }
        Ok(())
    }

    pub async fn propfind(&self, rel_path: &str) -> Result<String, CoreError> {
        let url = self.resolve_path(rel_path, true)?;
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let resp = self
            .client
            .request(method, &url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Depth", "1")
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "WebDAV credentials rejected (401)",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("WebDAV directory '{rel_path}' not found"),
            ));
        }
        if !status.is_success() && status != reqwest::StatusCode::MULTI_STATUS {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV PROPFIND failed with {status}"),
            ));
        }
        resp.text()
            .await
            .map_err(|e| CoreError::unavailable("webdav_error", e.to_string()))
    }

    pub async fn get_file(&self, rel_path: &str) -> Result<Vec<u8>, CoreError> {
        let url = self.resolve_path(rel_path, false)?;
        let resp = self
            .client
            .get(&url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("WebDAV file '{rel_path}' not found"),
            ));
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV GET failed with {}", resp.status()),
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| CoreError::unavailable("webdav_error", e.to_string()))?;
        Ok(bytes.to_vec())
    }

    /// True streaming download (`reqwest::Response::bytes_stream`) avoiding full-file RAM buffering.
    pub async fn get_file_stream(
        &self,
        rel_path: &str,
    ) -> Result<(StorageByteStream, Option<u64>, Option<String>), CoreError> {
        let url = self.resolve_path(rel_path, false)?;
        let stream_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("webdav_client_init", e.to_string()))?;
        let resp = stream_client
            .get(&url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "WebDAV credentials rejected (401)",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("WebDAV file '{rel_path}' not found"),
            ));
        }
        if !status.is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV GET failed with {status}"),
            ));
        }
        let content_length = resp.content_length();
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let password_owned = self.password.clone();
        let byte_stream: StorageByteStream = Box::pin(resp.bytes_stream().map(move |chunk| {
            chunk.map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&password_owned]),
                )
            })
        }));
        Ok((byte_stream, content_length, mime_type))
    }

    pub async fn put_file(&self, rel_path: &str, data: Vec<u8>) -> Result<(), CoreError> {
        let url = self.resolve_path(rel_path, false)?;
        let resp = self
            .client
            .put(&url)
            .basic_auth(&self.username, Some(&self.password))
            .body(data)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV PUT failed with {}", resp.status()),
            ));
        }
        Ok(())
    }

    pub async fn mkcol(&self, rel_path: &str) -> Result<(), CoreError> {
        let url = self.resolve_path(rel_path, true)?;
        let method = Method::from_bytes(b"MKCOL").unwrap();
        let resp = self
            .client
            .request(method, &url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        if resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            return Err(CoreError::conflict(
                "storage_conflict",
                format!("WebDAV directory '{rel_path}' already exists"),
            ));
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV MKCOL failed with {}", resp.status()),
            ));
        }
        Ok(())
    }

    pub async fn move_item(
        &self,
        src_rel_path: &str,
        dst_rel_path: &str,
        overwrite: bool,
    ) -> Result<(), CoreError> {
        let src_url = self.resolve_path(src_rel_path, false)?;
        let dst_url = self.resolve_path(dst_rel_path, false)?;
        let method = Method::from_bytes(b"MOVE").unwrap();
        let resp = self
            .client
            .request(method, &src_url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Destination", dst_url)
            .header("Overwrite", if overwrite { "T" } else { "F" })
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("WebDAV source '{src_rel_path}' not found"),
            ));
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV MOVE failed with {}", resp.status()),
            ));
        }
        Ok(())
    }

    pub async fn delete_item(&self, rel_path: &str) -> Result<(), CoreError> {
        let url = self.resolve_path(rel_path, false)?;
        let resp = self
            .client
            .delete(&url)
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "webdav_error",
                    redact_text(&e.to_string(), &[&self.password]),
                )
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("WebDAV item '{rel_path}' not found"),
            ));
        }
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "webdav_error",
                format!("WebDAV DELETE failed with {}", resp.status()),
            ));
        }
        Ok(())
    }
}

// =============================================================================
// #15 T3 Code (`t3-code`, `FP-099` — personal-mode built-in, enterprise blocked by default)
// =============================================================================

#[derive(Debug, Clone)]
pub struct T3CodeClient {
    base_url: String,
    access_token: String,
    client: reqwest::Client,
}

impl T3CodeClient {
    pub fn new(base_url: &str, access_token: impl Into<String>) -> Result<Self, CoreError> {
        let parsed = validate_self_hosted_endpoint(base_url, true)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("t3_code_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            access_token: access_token.into(),
            client,
        })
    }

    /// Enforce `EnterprisePluginPolicyHook` (`FP-099`): allowed in Personal mode, blocked in
    /// Enterprise mode with `403 enterprise_plugin_not_authorized` unless explicitly allowed by Hub.
    pub fn check_space_policy(
        hook: &dyn EnterprisePluginPolicyHook,
        space_type: SpaceType,
        enterprise_id: Option<String>,
        user_id: &str,
        action: PluginPolicyAction,
    ) -> Result<(), CoreError> {
        let req = PluginPolicyRequest::new(
            space_type,
            enterprise_id,
            user_id,
            Some("t3-code".to_owned()),
            action,
        );
        hook.authorize(&req)
    }

    pub async fn discover_bot_visible_tools(&self) -> Result<Vec<DiscoveredMcpTool>, CoreError> {
        let url = format!("{}/api/tools", self.base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "t3_code_api_error",
                    redact_text(&e.to_string(), &[&self.access_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "t3_code_api_error",
                format!("T3 Code tool discovery failed with {}", resp.status()),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("t3_code_api_error", e.to_string()))?;
        let raw_tools: Vec<DiscoveredMcpTool> =
            serde_json::from_value(body.get("tools").cloned().unwrap_or_else(|| json!([])))
                .map_err(|e| CoreError::unavailable("t3_code_api_error", e.to_string()))?;

        let manifest = crate::connectors::find_builtin_manifest("t3-code");
        let conn_def = manifest.as_ref().and_then(|m| m.connections.first());
        Ok(crate::host_gate::filter_bot_visible_tools(
            conn_def, &raw_tools,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_tool(
        &self,
        hook: &dyn EnterprisePluginPolicyHook,
        space_type: SpaceType,
        enterprise_id: Option<String>,
        user_id: &str,
        discovered: &[DiscoveredMcpTool],
        tool_name: &str,
        args: Value,
    ) -> Result<Value, CoreError> {
        Self::check_space_policy(
            hook,
            space_type,
            enterprise_id,
            user_id,
            PluginPolicyAction::InvokeTool,
        )?;
        let manifest = crate::connectors::find_builtin_manifest("t3-code");
        let conn_def = manifest.as_ref().and_then(|m| m.connections.first());
        enforce_tool_invocation_gate(
            conn_def,
            discovered,
            tool_name,
            ToolInvocationContext::BotAgent,
        )?;

        let url = format!("{}/api/tools/{tool_name}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&args)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "t3_code_api_error",
                    redact_text(&e.to_string(), &[&self.access_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "t3_code_api_error",
                format!("T3 Code tool '{tool_name}' failed with {}", resp.status()),
            ));
        }
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("t3_code_api_error", e.to_string()))
    }
}
