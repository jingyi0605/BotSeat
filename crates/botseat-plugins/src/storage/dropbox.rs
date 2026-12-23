//! Dropbox HTTP API v2 `StorageProvider` (`api.dropboxapi.com/2/*` & `content.dropboxapi.com/2/*`).
//! Supports space quota, cursor-paginated folder listing, `search_v2`, thumbnails,
//! path-based ancestor verification, streaming download, upload, mkdir, move, and delete.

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
use serde_json::{Value, json};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const DROPBOX_DEFAULT_API_BASE: &str = "https://api.dropboxapi.com/2";
pub const DROPBOX_DEFAULT_CONTENT_BASE: &str = "https://content.dropboxapi.com/2";

pub struct DropboxStorageProvider {
    api_base: String,
    content_base: String,
    access_token: String,
    client: reqwest::Client,
}

/// Encode ASCII-safe JSON for the `Dropbox-API-Arg` HTTP header (escapes non-ASCII as `\uXXXX`).
fn encode_dropbox_api_arg(v: &Value) -> String {
    let raw = v.to_string();
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

impl DropboxStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_bases(
            DROPBOX_DEFAULT_API_BASE,
            DROPBOX_DEFAULT_CONTENT_BASE,
            access_token,
        )
    }

    pub fn with_bases(
        api_base: impl Into<String>,
        content_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Dropbox OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Dropbox HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            content_base: content_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    fn map_err(status: reqwest::StatusCode, op: &str) -> CoreError {
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return CoreError::unauthorized(
                "storage_auth_expired",
                format!("Dropbox authorization expired during {op}"),
            );
        }
        if status == reqwest::StatusCode::CONFLICT || status == reqwest::StatusCode::NOT_FOUND {
            return CoreError::not_found(
                "storage_item_not_found",
                format!("Dropbox item conflict/not found during {op}"),
            );
        }
        CoreError::unavailable(
            "storage_upstream_unavailable",
            format!("Dropbox {op} failed with HTTP {status}"),
        )
    }

    async fn rpc_post(
        &self,
        path: &str,
        body: Option<Value>,
        op: &str,
    ) -> Result<Value, CoreError> {
        let url = format!("{}{path}", self.api_base);
        let mut req = self.client.post(&url).bearer_auth(&self.access_token);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req.send().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Dropbox {op} request failed"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), op));
        }
        resp.json::<Value>().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Dropbox {op} invalid JSON"),
            )
        })
    }

    fn parse_entry(raw: &Value) -> Option<StorageEntry> {
        let tag = raw.get(".tag").and_then(Value::as_str).unwrap_or("file");
        if tag == "deleted" {
            return None;
        }
        let is_dir = tag == "folder";
        let path_disp = raw
            .get("path_display")
            .or_else(|| raw.get("path_lower"))
            .and_then(Value::as_str)?;
        let norm = normalize_storage_relative_path(path_disp).ok()?;
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_else(|| norm.rsplit('/').next().unwrap_or(&norm))
            .to_owned();
        let parent = norm
            .rsplit_once('/')
            .map(|(p, _)| if p.is_empty() { "/" } else { p })
            .unwrap_or("/")
            .to_owned();
        let size_bytes = if is_dir {
            None
        } else {
            raw.get("size").and_then(Value::as_u64)
        };
        let modified_at = raw
            .get("server_modified")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let lower_name = name.to_ascii_lowercase();
        let has_thumbnail = !is_dir
            && (lower_name.ends_with(".jpg")
                || lower_name.ends_with(".jpeg")
                || lower_name.ends_with(".png")
                || lower_name.ends_with(".webp")
                || lower_name.ends_with(".gif"));
        Some(StorageEntry {
            id: norm.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: Some(norm),
            size_bytes,
            mime_type: None,
            modified_at,
            etag: raw.get("rev").and_then(Value::as_str).map(str::to_owned),
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }
}

#[async_trait]
impl StorageProvider for DropboxStorageProvider {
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
        let usage = self
            .rpc_post("/users/get_space_usage", None, "get_space_usage")
            .await?;
        let used = usage.get("used").and_then(Value::as_u64);
        let allocated = usage
            .get("allocation")
            .and_then(|a| a.get("allocated"))
            .and_then(Value::as_u64);
        Ok(vec![StorageRoot {
            id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            name: "Dropbox".to_owned(),
            kind: "cloud_drive".to_owned(),
            read_only: false,
            quota_bytes: allocated,
            used_bytes: used,
        }])
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let norm_parent = if params.parent_id.trim().is_empty() || params.parent_id == "root" {
            "/".to_owned()
        } else {
            normalize_storage_relative_path(&params.parent_id)?
        };
        let body = if let Some(ref cursor) = params.cursor
            && !cursor.is_empty()
        {
            self.rpc_post(
                "/files/list_folder/continue",
                Some(json!({ "cursor": cursor })),
                "list_folder/continue",
            )
            .await?
        } else {
            let dbx_path = if norm_parent == "/" {
                ""
            } else {
                norm_parent.as_str()
            };
            self.rpc_post(
                "/files/list_folder",
                Some(json!({
                    "path": dbx_path,
                    "limit": params.limit.unwrap_or(100).clamp(1, 2000),
                })),
                "list_folder",
            )
            .await?
        };
        let entries = body
            .get("entries")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Self::parse_entry).collect())
            .unwrap_or_default();
        let has_more = body
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cursor = if has_more {
            body.get("cursor")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            parent_id: norm_parent,
            breadcrumbs: vec![StorageBreadcrumb {
                id: "/".to_owned(),
                name: "Dropbox".to_owned(),
            }],
            entries,
            has_more,
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let body = if let Some(ref cursor) = params.cursor
            && !cursor.is_empty()
        {
            self.rpc_post(
                "/files/search/continue_v2",
                Some(json!({ "cursor": cursor })),
                "search/continue_v2",
            )
            .await?
        } else {
            self.rpc_post(
                "/files/search_v2",
                Some(json!({
                    "query": params.query,
                    "options": {
                        "max_results": params.limit.unwrap_or(50).clamp(1, 1000),
                    }
                })),
                "search_v2",
            )
            .await?
        };
        let entries = body
            .get("matches")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("metadata").and_then(|md| md.get("metadata")))
                    .filter_map(Self::parse_entry)
                    .collect()
            })
            .unwrap_or_default();
        let has_more = body
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_cursor = if has_more {
            body.get("cursor")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        Ok(StorageSearchResult {
            entries,
            has_more,
            next_cursor,
        })
    }

    async fn get_thumbnail(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let norm = normalize_storage_relative_path(item_id)?;
        let url = format!("{}/files/get_thumbnail_v2", self.content_base);
        let arg = encode_dropbox_api_arg(&json!({
            "resource": { ".tag": "path", "path": norm },
            "format": "jpeg",
            "size": "w256h256"
        }));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header("Dropbox-API-Arg", arg)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Dropbox thumbnail request failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Dropbox thumbnail unavailable",
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Dropbox thumbnail bytes error",
                )
            })?
            .to_vec();
        Ok(StorageThumbnailSource::InlineBytes {
            bytes,
            mime_type: "image/jpeg".to_owned(),
        })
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
        let norm = normalize_storage_relative_path(&params.item_id)?;
        let url = format!("{}/files/download", self.content_base);
        let arg = encode_dropbox_api_arg(&json!({ "path": norm }));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header("Dropbox-API-Arg", arg)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Dropbox download request failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "download"));
        }
        let content_length = resp.content_length();
        if let Some(len) = content_length
            && len > params.max_bytes
        {
            return Err(CoreError::validation(
                "asset_too_large",
                format!("Remote file size {len} exceeds limit {}", params.max_bytes),
            ));
        }
        let file_name = norm.rsplit('/').next().map(str::to_owned);
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Dropbox download stream interrupted",
            )
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type: None,
            file_name,
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let safe_name = params.file_name.trim();
        if safe_name.is_empty() || safe_name.contains(['/', '\\', '\0']) {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid Dropbox file name",
            ));
        }
        let target = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let url = format!("{}/files/upload", self.content_base);
        let arg = encode_dropbox_api_arg(&json!({
            "path": target,
            "mode": if params.overwrite { "overwrite" } else { "add" },
            "autorename": !params.overwrite,
        }));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header("Dropbox-API-Arg", arg)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(params.bytes.clone())
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Dropbox upload request failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "upload"));
        }
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Dropbox upload JSON error")
        })?;
        Ok(Self::parse_entry(&val).unwrap_or(StorageEntry {
            id: target.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(target),
            size_bytes: Some(params.bytes.len() as u64),
            mime_type: params.mime_type,
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        }))
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent = normalize_storage_relative_path(&params.parent_id)?;
        let safe_name = params.name.trim();
        let target = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let _ = self
            .rpc_post(
                "/files/create_folder_v2",
                Some(json!({ "path": target, "autorename": false })),
                "create_folder_v2",
            )
            .await?;
        Ok(StorageEntry {
            id: target.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::Folder,
            path: Some(target),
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
        let dst_dir = normalize_storage_relative_path(&params.target_parent_id)?;
        let name = params
            .new_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| src.rsplit('/').next().unwrap_or("file"));
        let dst = if dst_dir == "/" {
            format!("/{name}")
        } else {
            format!("{dst_dir}/{name}")
        };
        let _ = self
            .rpc_post(
                "/files/move_v2",
                Some(json!({ "from_path": src, "to_path": dst })),
                "move_v2",
            )
            .await?;
        Ok(StorageEntry {
            id: dst.clone(),
            parent_id: Some(dst_dir),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(dst),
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
        let _ = self
            .rpc_post(
                "/files/delete_v2",
                Some(json!({ "path": target })),
                "delete_v2",
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::post;
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn dropbox_mock_roots_list_download_upload_and_delete() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let app = Router::new()
            .route(
                "/users/get_space_usage",
                post(|| async {
                    axum::Json(json!({
                        "used": 100,
                        "allocation": { ".tag": "individual", "allocated": 1000 }
                    }))
                }),
            )
            .route(
                "/files/list_folder",
                post(|| async {
                    axum::Json(json!({
                        "entries": [{
                            ".tag": "file",
                            "name": "brief.md",
                            "path_display": "/Work/brief.md",
                            "size": 13
                        }],
                        "has_more": false,
                        "cursor": "cur-1"
                    }))
                }),
            )
            .route("/files/download", post(|| async { "DROPBOX_BYTES" }))
            .route(
                "/files/upload",
                post(|| async {
                    axum::Json(json!({
                        ".tag": "file",
                        "name": "out.txt",
                        "path_display": "/Work/out.txt",
                        "size": 5
                    }))
                }),
            )
            .route(
                "/files/delete_v2",
                post(|| async { axum::Json(json!({ "metadata": { ".tag": "file" } })) }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = DropboxStorageProvider::with_bases(&base, &base, "dbx-tok").unwrap();
        assert_eq!(
            provider.list_roots().await.unwrap()[0].quota_bytes,
            Some(1000)
        );
        let listed = provider
            .list_entries(StorageListParams {
                parent_id: "/Work".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(listed.entries[0].path.as_deref(), Some("/Work/brief.md"));

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "/Work/brief.md".into(),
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
                assert_eq!(out, b"DROPBOX_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "/Work".into(),
                file_name: "out.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.path.as_deref(), Some("/Work/out.txt"));
        provider
            .delete_item(StorageDeleteParams {
                root_id: None,
                item_id: "/Work/out.txt".into(),
            })
            .await
            .unwrap();
    }
}
