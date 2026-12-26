//! Rustls-backed HTTP client injecting BotSeat mobile space headers and enforcing enterprise guards.

use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Response};

use crate::error::MobileError;
use crate::space_guard::{build_space_headers, check_enterprise_write_allowed};
use crate::types::{MobileSpaceKind, MobileSpaceSession};

/// Shared HTTP client wrapper used by auth, sync, and outbox engines.
#[derive(Clone)]
pub struct MobileHttpClient {
    client: Client,
    platform: String,
    client_version: String,
}

impl MobileHttpClient {
    pub fn new(
        platform: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, MobileError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| {
                MobileError::transport(
                    "http_client_init_failed",
                    "初始化网络客户端失败。",
                    format!("Failed initializing HTTP client: {e}"),
                )
            })?;
        Ok(Self {
            client,
            platform: platform.into(),
            client_version: client_version.into(),
        })
    }

    pub fn raw(&self) -> &Client {
        &self.client
    }

    pub fn build_url(server_url: &str, api_path: &str) -> String {
        let base = server_url.trim().trim_end_matches('/');
        let path = api_path.trim_start_matches('/');
        if path.starts_with("api/v0/") {
            format!("{base}/{path}")
        } else if let Some(rest) = path.strip_prefix("api/") {
            format!("{base}/api/v0/{rest}")
        } else {
            format!("{base}/api/v0/{path}")
        }
    }

    pub fn headers_for(
        &self,
        space_kind: MobileSpaceKind,
        token: Option<&str>,
    ) -> Result<HeaderMap, MobileError> {
        let mut map = HeaderMap::new();
        for (k, v) in build_space_headers(space_kind, &self.platform, &self.client_version) {
            let name = HeaderName::from_bytes(k.as_bytes()).map_err(|e| {
                MobileError::validation("invalid_header_name", "请求头名称无效。", e.to_string())
            })?;
            let val = HeaderValue::from_str(&v).map_err(|e| {
                MobileError::validation("invalid_header_value", "请求头内容无效。", e.to_string())
            })?;
            map.insert(name, val);
        }
        if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
            let val = HeaderValue::from_str(&format!("Bearer {tok}")).map_err(|e| {
                MobileError::validation("invalid_token_header", "会话凭据格式无效。", e.to_string())
            })?;
            map.insert(AUTHORIZATION, val);
        }
        Ok(map)
    }

    /// Execute a JSON request against a space session, enforcing enterprise write guards up front.
    pub async fn request_json(
        &self,
        session: &MobileSpaceSession,
        token: Option<&str>,
        method: Method,
        api_path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), MobileError> {
        check_enterprise_write_allowed(session, method.as_str(), api_path)?;

        let url = Self::build_url(&session.server_url, api_path);
        let headers = self.headers_for(session.space_kind, token)?;
        let mut req = self
            .client
            .request(method, &url)
            .headers(headers)
            .timeout(timeout);
        if let Some(json_body) = body {
            req = req.json(json_body);
        }

        let resp = req.send().await.map_err(|e| {
            MobileError::transport(
                "network_request_failed",
                "网络请求失败，请检查网络连接。",
                format!("HTTP request failed: {e}"),
            )
            .with_diagnostic(e.to_string())
        })?;

        Self::decode_json_response(resp).await
    }

    /// Execute an authenticated request with a raw binary body (e.g. `PUT /api/bots/{id}/avatar`),
    /// returning the decoded JSON response. Bodies are capped at 10 MiB.
    #[allow(clippy::too_many_arguments)]
    pub async fn request_upload(
        &self,
        session: &MobileSpaceSession,
        token: Option<&str>,
        method: Method,
        api_path: &str,
        content_type: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), MobileError> {
        const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
        check_enterprise_write_allowed(session, method.as_str(), api_path)?;
        if body.is_empty() || body.len() > MAX_UPLOAD_BYTES {
            return Err(MobileError::validation(
                "invalid_upload_size",
                "上传文件体积无效。",
                format!("Upload body {} bytes is outside 1 B..10 MiB", body.len()),
            ));
        }
        let url = Self::build_url(&session.server_url, api_path);
        let mut headers = self.headers_for(session.space_kind, token)?;
        let content_type = reqwest::header::HeaderValue::from_str(content_type).map_err(|e| {
            MobileError::validation(
                "invalid_content_type",
                "上传文件类型无效。",
                format!("Invalid content-type '{content_type}': {e}"),
            )
        })?;
        headers.insert(reqwest::header::CONTENT_TYPE, content_type);
        let resp = self
            .client
            .request(method, &url)
            .headers(headers)
            .timeout(timeout)
            .body(body)
            .send()
            .await
            .map_err(|e| {
                MobileError::transport(
                    "network_request_failed",
                    "网络请求失败，请检查网络连接。",
                    format!("HTTP upload failed: {e}"),
                )
                .with_diagnostic(e.to_string())
            })?;
        Self::decode_json_response(resp).await
    }

    /// Execute an authenticated GET returning raw bytes (e.g. bot/channel avatars, capped at 10 MiB).
    pub async fn request_bytes(
        &self,
        session: &MobileSpaceSession,
        token: Option<&str>,
        api_path: &str,
        timeout: Duration,
    ) -> Result<Vec<u8>, MobileError> {
        const MAX_BYTES: usize = 10 * 1024 * 1024;
        let url = Self::build_url(&session.server_url, api_path);
        let headers = self.headers_for(session.space_kind, token)?;
        let resp = self
            .client
            .request(Method::GET, &url)
            .headers(headers)
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| {
                MobileError::transport(
                    "network_request_failed",
                    "网络请求失败，请检查网络连接。",
                    format!("HTTP bytes request failed: {e}"),
                )
                .with_diagnostic(e.to_string())
            })?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let text = resp.text().await.unwrap_or_default();
            return Err(MobileError::from_http_error(status, &text));
        }
        let data = resp.bytes().await.map_err(|e| {
            MobileError::transport(
                "response_read_failed",
                "读取二进制响应失败。",
                format!("Failed reading binary HTTP body: {e}"),
            )
        })?;
        if data.len() > MAX_BYTES {
            return Err(MobileError::validation(
                "payload_too_large",
                "文件体积超过限制。",
                format!("Binary response {} bytes exceeds 10 MiB cap", data.len()),
            ));
        }
        Ok(data.to_vec())
    }

    /// Execute an unauthenticated JSON request (e.g. `POST /api/v0/auth/login`).
    pub async fn request_public_json(
        &self,
        server_url: &str,
        space_kind: MobileSpaceKind,
        method: Method,
        api_path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), MobileError> {
        let url = Self::build_url(server_url, api_path);
        let headers = self.headers_for(space_kind, None)?;
        let mut req = self
            .client
            .request(method, &url)
            .headers(headers)
            .timeout(timeout);
        if let Some(json_body) = body {
            req = req.json(json_body);
        }
        let resp = req.send().await.map_err(|e| {
            MobileError::transport(
                "network_request_failed",
                "无法连接到服务器，请检查地址与网络。",
                format!("HTTP request failed: {e}"),
            )
            .with_diagnostic(e.to_string())
        })?;
        Self::decode_json_response(resp).await
    }

    async fn decode_json_response(resp: Response) -> Result<(u16, serde_json::Value), MobileError> {
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| {
            MobileError::transport(
                "response_read_failed",
                "读取服务端响应失败。",
                format!("Failed reading HTTP body: {e}"),
            )
        })?;
        if !(200..300).contains(&status) {
            return Err(MobileError::from_http_error(status, &text));
        }
        let val = if text.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&text).map_err(|e| {
                MobileError::validation(
                    "invalid_json_response",
                    "服务端返回的数据格式异常。",
                    format!("Failed parsing JSON response: {e}"),
                )
                .with_diagnostic(&text)
            })?
        };
        Ok((status, val))
    }
}
