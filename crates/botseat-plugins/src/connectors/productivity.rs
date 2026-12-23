//! Native Rust implementations for Productivity, Smart Home, Dev Host, Maps, and `T3 Code` (`FP-099`)
//! connectors: #8 NAS/WebDAV, #9 SiYuan Note, #10 HomeAssistant, #12 CodexHost, #13 Amap/OSM, #15 `T3 Code`.

use std::sync::LazyLock;
use std::time::Duration;

use botseat_core::{
    CoreError, EnterprisePluginPolicyHook, PluginPolicyAction, PluginPolicyRequest, SpaceType,
};
use regex::Regex;
use reqwest::Method;
use serde_json::{Value, json};

use crate::host_gate::{DiscoveredMcpTool, ToolInvocationContext, enforce_tool_invocation_gate};
use crate::redactor::redact_text;
use crate::storage::StorageByteStream;
use crate::url_guard::validate_self_hosted_endpoint;
use crate::work_tracking::validate_agent_icon_data_url;
use botseat_core::storage::normalize_storage_relative_path;
use futures_util::StreamExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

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
// #9 SiYuan Note (Kernel HTTP API + strict read-only SQL guard)
// =============================================================================

static FORBIDDEN_SQL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(INSERT|UPDATE|DELETE|DROP|ALTER|CREATE|REPLACE|ATTACH|DETACH|PRAGMA|VACUUM|REINDEX|BEGIN|COMMIT|ROLLBACK)\b").unwrap()
});

/// Strictly allow only single-statement `SELECT` or `WITH ... SELECT` queries on SiYuan SQLite.
pub fn validate_siyuan_readonly_sql(sql: &str) -> Result<(), CoreError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "siyuan_sql_forbidden",
            "SQL query must not be empty",
        ));
    }
    if trimmed.contains(';') {
        return Err(CoreError::forbidden(
            "siyuan_sql_forbidden",
            "Multi-statement SQL queries are strictly forbidden",
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    if !upper.starts_with("SELECT") && !upper.starts_with("WITH") {
        return Err(CoreError::forbidden(
            "siyuan_sql_forbidden",
            "SiYuan SQL tool only permits read-only SELECT / WITH ... SELECT statements",
        ));
    }
    if FORBIDDEN_SQL_RE.is_match(trimmed) {
        return Err(CoreError::forbidden(
            "siyuan_sql_forbidden",
            "Write or DDL SQL keywords are strictly forbidden in SiYuan read-only SQL",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SiYuanClient {
    base_url: String,
    api_token: String,
    client: reqwest::Client,
}

impl SiYuanClient {
    pub fn new(base_url: &str, api_token: impl Into<String>) -> Result<Self, CoreError> {
        let parsed = validate_self_hosted_endpoint(base_url, true)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("siyuan_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            api_token: api_token.into(),
            client,
        })
    }

    pub async fn list_notebooks(&self) -> Result<Value, CoreError> {
        self.post_kernel("/api/notebook/lsNotebooks", json!({}))
            .await
    }

    pub async fn query_sql(&self, stmt: &str) -> Result<Value, CoreError> {
        validate_siyuan_readonly_sql(stmt)?;
        self.post_kernel("/api/query/sql", json!({ "stmt": stmt }))
            .await
    }

    async fn post_kernel(&self, path: &str, body: Value) -> Result<Value, CoreError> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Token {}", self.api_token))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "siyuan_api_error",
                    redact_text(&e.to_string(), &[&self.api_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "siyuan_api_error",
                format!("SiYuan API returned {}", resp.status()),
            ));
        }
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("siyuan_api_error", e.to_string()))
    }
}

// =============================================================================
// #10 HomeAssistant (REST + WebSocket + long-poll state events)
// =============================================================================

#[derive(Debug, Clone)]
pub struct HomeAssistantClient {
    base_url: String,
    access_token: String,
    client: reqwest::Client,
}

impl HomeAssistantClient {
    pub fn new(base_url: &str, access_token: impl Into<String>) -> Result<Self, CoreError> {
        let parsed = validate_self_hosted_endpoint(base_url, true)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("ha_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            access_token: access_token.into(),
            client,
        })
    }

    pub async fn list_states(&self) -> Result<Value, CoreError> {
        let url = format!("{}/api/states", self.base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "ha_api_error",
                    redact_text(&e.to_string(), &[&self.access_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "ha_api_error",
                format!("Home Assistant returned {}", resp.status()),
            ));
        }
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("ha_api_error", e.to_string()))
    }

    pub async fn call_service(
        &self,
        domain: &str,
        service: &str,
        payload: Value,
    ) -> Result<Value, CoreError> {
        if matches!(domain, "homeassistant") && matches!(service, "stop" | "restart") {
            return Err(CoreError::forbidden(
                "ha_guardrail_blocked",
                "High-impact Home Assistant core stop/restart is blocked by default safety guardrail",
            ));
        }
        let url = format!("{}/api/services/{domain}/{service}", self.base_url);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "ha_api_error",
                    redact_text(&e.to_string(), &[&self.access_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "ha_api_error",
                format!("Home Assistant service call returned {}", resp.status()),
            ));
        }
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("ha_api_error", e.to_string()))
    }
}

// =============================================================================
// #12 CodexHost (18 bot tools + 5 `_host_*` tools + agentIconsPath)
// =============================================================================

#[derive(Debug, Clone)]
pub struct CodexHostClient {
    base_url: String,
    client_token: String,
    client: reqwest::Client,
}

impl CodexHostClient {
    pub fn new(base_url: &str, client_token: impl Into<String>) -> Result<Self, CoreError> {
        let parsed = validate_self_hosted_endpoint(base_url, true)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("codexhost_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            client_token: client_token.into(),
            client,
        })
    }

    pub async fn list_work_sessions(&self) -> Result<Value, CoreError> {
        let url = format!("{}/api/v1/work/sessions", self.base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.client_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "codexhost_api_error",
                    redact_text(&e.to_string(), &[&self.client_token]),
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "codexhost_api_error",
                format!("CodexHost returned {}", resp.status()),
            ));
        }
        let mut val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("codexhost_api_error", e.to_string()))?;

        // Sanitize dynamic agentIcons map: keep only valid Base64 Data URLs
        if let Some(icons) = val.get_mut("agentIcons").and_then(Value::as_object_mut) {
            icons.retain(|_, v| v.as_str().and_then(validate_agent_icon_data_url).is_some());
        }
        Ok(val)
    }
}

// =============================================================================
// #13 Amap & OpenStreetMap (with GCJ-02 <-> WGS-84 coordinate conversion)
// =============================================================================

const PI: f64 = std::f64::consts::PI;
const A: f64 = 6_378_245.0;
const EE: f64 = 0.006_693_421_622_965_943;

fn transform_lat(x: f64, y: f64) -> f64 {
    let mut ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (y * PI).sin() + 40.0 * (y / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (160.0 * (y / 12.0 * PI).sin() + 320.0 * (y * PI / 30.0).sin()) * 2.0 / 3.0;
    ret
}

fn transform_lng(x: f64, y: f64) -> f64 {
    let mut ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (x * PI).sin() + 40.0 * (x / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (150.0 * (x / 12.0 * PI).sin() + 300.0 * (x / 30.0 * PI).sin()) * 2.0 / 3.0;
    ret
}

fn out_of_china(lat: f64, lng: f64) -> bool {
    !(72.004..=137.8347).contains(&lng) || !(0.8293..=55.8271).contains(&lat)
}

/// Convert WGS-84 `(lat, lng)` to GCJ-02 `(lat, lng)`.
pub fn wgs84_to_gcj02(lat: f64, lng: f64) -> (f64, f64) {
    if out_of_china(lat, lng) {
        return (lat, lng);
    }
    let mut dlat = transform_lat(lng - 105.0, lat - 35.0);
    let mut dlng = transform_lng(lng - 105.0, lat - 35.0);
    let radlat = lat / 180.0 * PI;
    let mut magic = radlat.sin();
    magic = 1.0 - EE * magic * magic;
    let sqrtmagic = magic.sqrt();
    dlat = (dlat * 180.0) / ((A * (1.0 - EE)) / (magic * sqrtmagic) * PI);
    dlng = (dlng * 180.0) / (A / sqrtmagic * radlat.cos() * PI);
    (lat + dlat, lng + dlng)
}

/// Convert GCJ-02 `(lat, lng)` returned by Amap into standard WGS-84 `(lat, lng)`.
pub fn gcj02_to_wgs84(lat: f64, lng: f64) -> (f64, f64) {
    if out_of_china(lat, lng) {
        return (lat, lng);
    }
    let (mg_lat, mg_lng) = wgs84_to_gcj02(lat, lng);
    (lat * 2.0 - mg_lat, lng * 2.0 - mg_lng)
}

#[derive(Debug, Clone)]
pub struct AmapClient {
    api_base: String,
    api_key: String,
    client: reqwest::Client,
}

impl AmapClient {
    pub fn new(
        api_base: impl Into<String>,
        api_key: impl Into<String>,
        accept_terms: bool,
    ) -> Result<Self, CoreError> {
        if !accept_terms {
            return Err(CoreError::validation(
                "amap_terms_not_accepted",
                "Amap connector requires explicit acceptance of Amap Web Service terms (acceptAmapTerms: true)",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| CoreError::unavailable("amap_client_init", e.to_string()))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            client,
        })
    }

    pub async fn search_places(&self, keywords: &str) -> Result<Value, CoreError> {
        let url = format!(
            "{}/v3/place/text?keywords={}&key={}",
            self.api_base,
            percent_encoding::utf8_percent_encode(keywords, percent_encoding::NON_ALPHANUMERIC),
            percent_encoding::utf8_percent_encode(
                &self.api_key,
                percent_encoding::NON_ALPHANUMERIC
            )
        );
        let resp = self.client.get(&url).send().await.map_err(|e| {
            CoreError::unavailable(
                "amap_api_error",
                redact_text(&e.to_string(), &[&self.api_key]),
            )
        })?;
        let mut val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("amap_api_error", e.to_string()))?;

        // Convert GCJ-02 locations to WGS-84 at plugin boundary
        if let Some(pois) = val.get_mut("pois").and_then(Value::as_array_mut) {
            for poi in pois {
                if let Some(loc) = poi.get("location").and_then(Value::as_str)
                    && let Some((lng_s, lat_s)) = loc.split_once(',')
                    && let (Ok(lng), Ok(lat)) = (lng_s.parse::<f64>(), lat_s.parse::<f64>())
                {
                    let (w_lat, w_lng) = gcj02_to_wgs84(lat, lng);
                    poi["wgs84Location"] = json!({ "lat": w_lat, "lng": w_lng });
                }
            }
        }
        Ok(val)
    }
}

#[derive(Debug, Clone)]
pub struct OsmClient {
    nominatim_base: String,
    client: reqwest::Client,
}

impl OsmClient {
    pub fn new(nominatim_base: impl Into<String>) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("BotSeat-OSM-Connector/1.0")
            .build()
            .map_err(|e| CoreError::unavailable("osm_client_init", e.to_string()))?;
        Ok(Self {
            nominatim_base: nominatim_base.into().trim_end_matches('/').to_owned(),
            client,
        })
    }

    pub async fn search_places(&self, query: &str) -> Result<Value, CoreError> {
        let url = format!(
            "{}/search?format=json&q={}",
            self.nominatim_base,
            percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC)
        );
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("osm_api_error", e.to_string()))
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
