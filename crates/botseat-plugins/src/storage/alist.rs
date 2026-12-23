//! AList / OpenList cloud-drive aggregator `StorageProvider` (`/api/fs/*`).
//! Unifies 115, Quark (夸克), Tianyi (天翼), 123Pan, PikPak, Thunder (迅雷), WebDAV, and local
//! mounts behind a single AList / OpenList endpoint via JWT login or static API token.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageBreadcrumb, StorageCapabilities,
    StorageEntry, StorageEntryKind, StorageListResult, StorageRoot, StorageSearchResult,
    normalize_storage_relative_path,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};
use crate::url_guard::validate_self_hosted_endpoint;

const HEADER_PATH_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub struct AlistStorageProvider {
    base_url: String,
    username: String,
    password: String,
    static_token: Option<String>,
    root_path: String,
    cached_token: Arc<Mutex<Option<String>>>,
    client: reqwest::Client,
}

impl AlistStorageProvider {
    pub fn new(
        base_url: &str,
        username: Option<&str>,
        password: Option<&str>,
        static_token: Option<&str>,
        root_path: Option<&str>,
    ) -> Result<Self, CoreError> {
        let validated = validate_self_hosted_endpoint(base_url, true)?;
        let base = validated.as_str().trim_end_matches('/').to_owned();
        let root = match root_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => normalize_storage_relative_path(r)?,
            None => "/".to_owned(),
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("AList HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            base_url: base,
            username: username.unwrap_or_default().to_owned(),
            password: password.unwrap_or_default().to_owned(),
            static_token: static_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            root_path: root,
            cached_token: Arc::new(Mutex::new(None)),
            client,
        })
    }

    fn full_path(&self, rel: &str) -> Result<String, CoreError> {
        let norm = normalize_storage_relative_path(rel)?;
        if self.root_path == "/" {
            Ok(norm)
        } else if norm == "/" {
            Ok(self.root_path.clone())
        } else {
            Ok(format!("{}{}", self.root_path.trim_end_matches('/'), norm))
        }
    }

    fn strip_root(&self, full: &str) -> String {
        if self.root_path == "/" {
            return full.to_owned();
        }
        let prefix = self.root_path.trim_end_matches('/');
        if full == prefix {
            "/".to_owned()
        } else if let Some(rest) = full.strip_prefix(prefix) {
            if rest.starts_with('/') {
                rest.to_owned()
            } else {
                format!("/{rest}")
            }
        } else {
            full.to_owned()
        }
    }

    async fn ensure_token(&self) -> Result<Option<String>, CoreError> {
        if let Some(ref tok) = self.static_token {
            return Ok(Some(tok.clone()));
        }
        if self.username.is_empty() {
            return Ok(None);
        }
        let mut guard = self.cached_token.lock().await;
        if let Some(ref tok) = *guard {
            return Ok(Some(tok.clone()));
        }
        let url = format!("{}/api/auth/login", self.base_url);
        let resp = self
            .client
            .post(&url)
            .json(&json!({ "username": self.username, "password": self.password }))
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "AList login request failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "AList login invalid JSON")
        })?;
        let code = val.get("code").and_then(Value::as_i64).unwrap_or(500);
        if code != 200 {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("AList login rejected (code {code})"),
            ));
        }
        let tok = val
            .get("data")
            .and_then(|d| d.get("token"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CoreError::unauthorized("storage_auth_expired", "AList login missing token")
            })?
            .to_owned();
        *guard = Some(tok.clone());
        Ok(Some(tok))
    }

    async fn post_api(&self, path: &str, payload: Value, op: &str) -> Result<Value, CoreError> {
        let tok = self.ensure_token().await?;
        let url = format!("{}{path}", self.base_url);
        let mut req = self.client.post(&url).json(&payload);
        if let Some(ref t) = tok {
            req = req.header(reqwest::header::AUTHORIZATION, t.as_str());
        }
        let resp = req.send().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("AList {op} request failed"),
            )
        })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("AList {op} invalid JSON"),
            )
        })?;
        let code = val.get("code").and_then(Value::as_i64).unwrap_or(500);
        if code == 401 {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("AList authorization expired during {op}"),
            ));
        }
        if code == 403 {
            return Err(CoreError::forbidden(
                "storage_access_denied",
                format!("AList access denied during {op}"),
            ));
        }
        if code == 404 {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("AList item not found during {op}"),
            ));
        }
        if code != 200 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("AList {op} failed (code {code})"),
            ));
        }
        Ok(val.get("data").cloned().unwrap_or(Value::Null))
    }

    fn parse_entry(&self, raw: &Value, parent_rel: &str) -> Option<StorageEntry> {
        let name = raw.get("name")?.as_str()?.to_owned();
        let is_dir = raw.get("is_dir").and_then(Value::as_bool).unwrap_or(false);
        let rel = if let Some(parent_raw) = raw.get("parent").and_then(Value::as_str) {
            let p_rel = self.strip_root(parent_raw);
            if p_rel == "/" {
                format!("/{name}")
            } else {
                format!("{}/{name}", p_rel.trim_end_matches('/'))
            }
        } else if parent_rel == "/" {
            format!("/{name}")
        } else {
            format!("{}/{name}", parent_rel.trim_end_matches('/'))
        };
        let size_bytes = if is_dir {
            None
        } else {
            raw.get("size").and_then(Value::as_u64)
        };
        let modified_at = raw
            .get("modified")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let has_thumbnail = raw
            .get("thumb")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        Some(StorageEntry {
            id: rel.clone(),
            parent_id: Some(parent_rel.to_owned()),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: Some(rel),
            size_bytes,
            mime_type: None,
            modified_at,
            etag: None,
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }
}

#[async_trait]
impl StorageProvider for AlistStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            multi_root: false,
            search: true,
            thumbnails: true,
            cursor_pagination: true,
            export_formats: false,
            writable: true,
            supports_move: true,
            supports_delete: true,
            scoped_directory_grant: true,
        }
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        let full = self.full_path("/")?;
        let _ = self
            .post_api(
                "/api/fs/list",
                json!({ "path": full, "page": 1, "per_page": 1 }),
                "probe_root",
            )
            .await?;
        Ok(vec![StorageRoot {
            id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            name: "AList / OpenList".to_owned(),
            kind: "aggregator".to_owned(),
            read_only: false,
            quota_bytes: None,
            used_bytes: None,
        }])
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let parent_rel = if params.parent_id.trim().is_empty() || params.parent_id == "root" {
            "/".to_owned()
        } else {
            normalize_storage_relative_path(&params.parent_id)?
        };
        let full = self.full_path(&parent_rel)?;
        let page: u64 = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(1);
        let per_page = params.limit.unwrap_or(100).clamp(1, 500) as u64;
        let data = self
            .post_api(
                "/api/fs/list",
                json!({
                    "path": full,
                    "page": page,
                    "per_page": per_page,
                    "refresh": false,
                }),
                "list",
            )
            .await?;
        let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
        let entries: Vec<StorageEntry> = data
            .get("content")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| self.parse_entry(v, &parent_rel))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = if page * per_page < total {
            Some((page + 1).to_string())
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            parent_id: parent_rel,
            breadcrumbs: vec![StorageBreadcrumb {
                id: "/".to_owned(),
                name: "AList".to_owned(),
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let parent = self.full_path("/")?;
        let page: u64 = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(1);
        let per_page = params.limit.unwrap_or(50).clamp(1, 200) as u64;
        let data = self
            .post_api(
                "/api/fs/search",
                json!({
                    "parent": parent,
                    "keywords": params.query,
                    "scope": 0,
                    "page": page,
                    "per_page": per_page,
                }),
                "search",
            )
            .await?;
        let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
        let entries: Vec<StorageEntry> = data
            .get("content")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| self.parse_entry(v, "/"))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = if page * per_page < total {
            Some((page + 1).to_string())
        } else {
            None
        };
        Ok(StorageSearchResult {
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn get_thumbnail(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let full = self.full_path(item_id)?;
        let data = self
            .post_api("/api/fs/get", json!({ "path": full }), "get")
            .await?;
        let thumb = data
            .get("thumb")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::not_found("storage_thumbnail_not_found", "AList thumbnail unavailable")
            })?;
        let resp = self.client.get(thumb).send().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "AList thumb fetch failed")
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "AList thumbnail unavailable",
            ));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_owned();
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "AList thumb bytes failed")
            })?
            .to_vec();
        Ok(StorageThumbnailSource::InlineBytes { bytes, mime_type })
    }

    async fn resolve_ancestors(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let norm = normalize_storage_relative_path(item_id)?;
        let mut ancestors = Vec::new();
        let mut cur = String::new();
        let segs: Vec<&str> = norm
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        for seg in segs.iter().take(segs.len().saturating_sub(1)) {
            cur.push('/');
            cur.push_str(seg);
            ancestors.push(cur.clone());
        }
        Ok(StorageAncestors {
            root_id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            path: Some(norm),
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let full = self.full_path(&params.item_id)?;
        let data = self
            .post_api("/api/fs/get", json!({ "path": full }), "get")
            .await?;
        let raw_url = data
            .get("raw_url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("storage_upstream_unavailable", "AList missing raw_url")
            })?;
        let size = data.get("size").and_then(Value::as_u64);
        if let Some(len) = size
            && len > params.max_bytes
        {
            return Err(CoreError::validation(
                "asset_too_large",
                format!("Remote file size {len} exceeds limit {}", params.max_bytes),
            ));
        }
        let file_name = data.get("name").and_then(Value::as_str).map(str::to_owned);
        let resp = self.client.get(raw_url).send().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "AList download failed")
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("AList download HTTP {}", resp.status()),
            ));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_length = resp.content_length().or(size);
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "AList download stream interrupted",
            )
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type,
            file_name,
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let safe_name = params.file_name.trim();
        if safe_name.is_empty() || safe_name.contains(['/', '\\', '\0']) {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid AList file name",
            ));
        }
        let rel = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let full = self.full_path(&rel)?;
        let tok = self.ensure_token().await?;
        let url = format!("{}/api/fs/put", self.base_url);
        let encoded_path = utf8_percent_encode(&full, HEADER_PATH_ENCODE_SET).to_string();
        let mut req = self
            .client
            .put(&url)
            .header("File-Path", encoded_path)
            .header(
                reqwest::header::CONTENT_TYPE,
                params
                    .mime_type
                    .as_deref()
                    .unwrap_or("application/octet-stream"),
            )
            .body(params.bytes.clone());
        if let Some(ref t) = tok {
            req = req.header(reqwest::header::AUTHORIZATION, t.as_str());
        }
        let resp = req.send().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "AList upload failed")
        })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "AList upload JSON error")
        })?;
        if val.get("code").and_then(Value::as_i64).unwrap_or(500) != 200 {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                "AList upload rejected",
            ));
        }
        Ok(StorageEntry {
            id: rel.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(rel),
            size_bytes: Some(params.bytes.len() as u64),
            mime_type: params.mime_type,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let rel = if parent == "/" {
            format!("/{}", params.name.trim())
        } else {
            format!("{parent}/{}", params.name.trim())
        };
        let full = self.full_path(&rel)?;
        let _ = self
            .post_api("/api/fs/mkdir", json!({ "path": full }), "mkdir")
            .await?;
        Ok(StorageEntry {
            id: rel.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: params.name,
            kind: StorageEntryKind::Folder,
            path: Some(rel),
            size_bytes: None,
            mime_type: None,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: false,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let src = normalize_storage_relative_path(&params.item_id)?;
        let (src_dir_rel, src_name) = src
            .rsplit_once('/')
            .map(|(d, n)| (if d.is_empty() { "/" } else { d }, n))
            .unwrap_or(("/", src.trim_start_matches('/')));
        let dst_dir_rel = normalize_storage_relative_path(&params.target_parent_id)?;
        let src_dir_full = self.full_path(src_dir_rel)?;
        let dst_dir_full = self.full_path(&dst_dir_rel)?;
        let _ = self
            .post_api(
                "/api/fs/move",
                json!({
                    "src_dir": src_dir_full,
                    "dst_dir": dst_dir_full,
                    "names": [src_name],
                }),
                "move",
            )
            .await?;
        let dst_rel = if dst_dir_rel == "/" {
            format!("/{src_name}")
        } else {
            format!("{dst_dir_rel}/{src_name}")
        };
        Ok(StorageEntry {
            id: dst_rel.clone(),
            parent_id: Some(dst_dir_rel),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: src_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(dst_rel),
            size_bytes: None,
            mime_type: None,
            modified_at: None,
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let target = normalize_storage_relative_path(&params.item_id)?;
        let (dir_rel, name) = target
            .rsplit_once('/')
            .map(|(d, n)| (if d.is_empty() { "/" } else { d }, n))
            .unwrap_or(("/", target.trim_start_matches('/')));
        let dir_full = self.full_path(dir_rel)?;
        let _ = self
            .post_api(
                "/api/fs/remove",
                json!({ "dir": dir_full, "names": [name] }),
                "remove",
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::{get, post, put};
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn alist_mock_login_list_download_upload_and_remove() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_dl = base.clone();

        let app = Router::new()
            .route(
                "/api/auth/login",
                post(|| async {
                    axum::Json(json!({ "code": 200, "data": { "token": "jwt-al" } }))
                }),
            )
            .route(
                "/api/fs/list",
                post(|| async {
                    axum::Json(json!({
                        "code": 200,
                        "data": {
                            "total": 1,
                            "content": [{ "name": "quark-doc.txt", "is_dir": false, "size": 11 }]
                        }
                    }))
                }),
            )
            .route(
                "/api/fs/get",
                post(move || {
                    let dl = format!("{base_dl}/raw-dl");
                    async move {
                        axum::Json(json!({
                            "code": 200,
                            "data": { "name": "quark-doc.txt", "size": 11, "raw_url": dl }
                        }))
                    }
                }),
            )
            .route("/raw-dl", get(|| async { "ALIST_BYTES" }))
            .route(
                "/api/fs/put",
                put(|| async { axum::Json(json!({ "code": 200, "data": {} })) }),
            )
            .route(
                "/api/fs/remove",
                post(|| async { axum::Json(json!({ "code": 200, "data": {} })) }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider =
            AlistStorageProvider::new(&base, Some("admin"), Some("pass"), None, None).unwrap();
        let listed = provider
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(listed.entries[0].name, "quark-doc.txt");

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "/quark-doc.txt".into(),
                export_mime_type: None,
                max_bytes: 1024 * 1024,
            })
            .await
            .unwrap();
        match src {
            StorageFileTransferSource::ByteStream { mut stream, .. } => {
                let mut out = Vec::new();
                while let Some(c) = stream.next().await {
                    out.extend_from_slice(&c.unwrap());
                }
                assert_eq!(out, b"ALIST_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "/".into(),
                file_name: "up.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hi".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.path.as_deref(), Some("/up.txt"));
        provider
            .delete_item(StorageDeleteParams {
                root_id: None,
                item_id: "/up.txt".into(),
            })
            .await
            .unwrap();
    }
}
