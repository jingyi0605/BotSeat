//! Box REST API v2.0 `StorageProvider` (`api.box.com/2.0/*` & `upload.box.com/api/2.0/*`).
//! Supports user quota root, paginated folder items, search, thumbnails, single-call
//! `path_collection` ancestor resolution, streaming download, multipart upload, mkdir, move, and delete.

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageBreadcrumb, StorageCapabilities,
    StorageEntry, StorageEntryKind, StorageListResult, StorageRoot, StorageSearchResult,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const BOX_DEFAULT_API_BASE: &str = "https://api.box.com/2.0";
pub const BOX_DEFAULT_UPLOAD_BASE: &str = "https://upload.box.com/api/2.0";

const PATH_SEG_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn pct_enc(s: &str) -> String {
    utf8_percent_encode(s, PATH_SEG_ENCODE_SET).to_string()
}

pub struct BoxStorageProvider {
    api_base: String,
    upload_base: String,
    access_token: String,
    client: reqwest::Client,
}

impl BoxStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_bases(BOX_DEFAULT_API_BASE, BOX_DEFAULT_UPLOAD_BASE, access_token)
    }

    pub fn with_bases(
        api_base: impl Into<String>,
        upload_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Box OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Box HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            upload_base: upload_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    fn map_err(status: reqwest::StatusCode, op: &str) -> CoreError {
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return CoreError::unauthorized(
                "storage_auth_expired",
                format!("Box authorization expired during {op}"),
            );
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return CoreError::not_found(
                "storage_item_not_found",
                format!("Box item not found during {op}"),
            );
        }
        CoreError::unavailable(
            "storage_upstream_unavailable",
            format!("Box {op} failed with HTTP {status}"),
        )
    }

    fn parse_entry(raw: &Value, default_parent: Option<&str>) -> Option<StorageEntry> {
        let id = raw.get("id")?.as_str()?.to_owned();
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let is_dir = raw.get("type").and_then(Value::as_str) == Some("folder");
        let parent_id = raw
            .get("parent")
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| default_parent.map(str::to_owned));
        let size_bytes = if is_dir {
            None
        } else {
            raw.get("size").and_then(Value::as_u64)
        };
        let modified_at = raw
            .get("modified_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let lower = name.to_ascii_lowercase();
        let has_thumbnail = !is_dir
            && (lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".pdf"));
        Some(StorageEntry {
            id,
            parent_id,
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: None,
            size_bytes,
            mime_type: None,
            modified_at,
            etag: raw.get("etag").and_then(Value::as_str).map(str::to_owned),
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }
}

#[async_trait]
impl StorageProvider for BoxStorageProvider {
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
        let url = format!("{}/users/me", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box /users/me failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "list_roots"));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box /users/me invalid JSON")
        })?;
        Ok(vec![StorageRoot {
            id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            name: "Box".to_owned(),
            kind: "cloud_drive".to_owned(),
            read_only: false,
            quota_bytes: body.get("space_amount").and_then(Value::as_u64),
            used_bytes: body.get("space_used").and_then(Value::as_u64),
        }])
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let folder_id = match params.parent_id.trim() {
            "" | "/" | "root" => "0",
            other => other,
        };
        let offset: u64 = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let limit = params.limit.unwrap_or(100).clamp(1, 1000);
        let url = format!("{}/folders/{}/items", self.api_base, pct_enc(folder_id));
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .query(&[
                ("fields", "id,name,type,size,modified_at,etag,parent"),
                ("offset", &offset.to_string()),
                ("limit", &limit.to_string()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box list folder failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "list_entries"));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box list folder JSON error")
        })?;
        let total = body.get("total_count").and_then(Value::as_u64).unwrap_or(0);
        let entries: Vec<StorageEntry> = body
            .get("entries")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, Some(folder_id)))
                    .collect()
            })
            .unwrap_or_default();
        let next_offset = offset + entries.len() as u64;
        let next_cursor = if next_offset < total {
            Some(next_offset.to_string())
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            parent_id: folder_id.to_owned(),
            breadcrumbs: vec![StorageBreadcrumb {
                id: "0".to_owned(),
                name: "Box".to_owned(),
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let offset: u64 = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let limit = params.limit.unwrap_or(50).clamp(1, 200);
        let url = format!("{}/search", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .query(&[
                ("query", params.query.as_str()),
                ("offset", &offset.to_string()),
                ("limit", &limit.to_string()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box search failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "search"));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box search JSON error")
        })?;
        let total = body.get("total_count").and_then(Value::as_u64).unwrap_or(0);
        let entries: Vec<StorageEntry> = body
            .get("entries")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, None))
                    .collect()
            })
            .unwrap_or_default();
        let next_offset = offset + entries.len() as u64;
        let next_cursor = if next_offset < total {
            Some(next_offset.to_string())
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
        let url = format!("{}/files/{}/thumbnail.png", self.api_base, pct_enc(item_id));
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .query(&[("min_height", "256"), ("min_width", "256")])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box thumbnail failed")
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Box thumbnail unavailable",
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box thumbnail bytes failed")
            })?
            .to_vec();
        Ok(StorageThumbnailSource::InlineBytes {
            bytes,
            mime_type: "image/png".to_owned(),
        })
    }

    async fn resolve_ancestors(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        if item_id == "0" || item_id == "root" || item_id == "/" {
            return Ok(StorageAncestors {
                root_id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                path: Some("/".to_owned()),
                ancestor_folder_ids: Vec::new(),
            });
        }
        // Try file endpoint first, then folder endpoint
        let file_url = format!("{}/files/{}", self.api_base, pct_enc(item_id));
        let mut resp = self
            .client
            .get(&file_url)
            .bearer_auth(&self.access_token)
            .query(&[("fields", "id,name,path_collection")])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Box resolve_ancestors failed",
                )
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            let folder_url = format!("{}/folders/{}", self.api_base, pct_enc(item_id));
            resp = self
                .client
                .get(&folder_url)
                .bearer_auth(&self.access_token)
                .query(&[("fields", "id,name,path_collection")])
                .send()
                .await
                .map_err(|_| {
                    CoreError::unavailable(
                        "storage_upstream_unavailable",
                        "Box resolve_ancestors folder failed",
                    )
                })?;
        }
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "resolve_ancestors"));
        }
        let meta: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Box resolve_ancestors JSON error",
            )
        })?;
        let mut ancestors = Vec::new();
        let mut parts = Vec::new();
        if let Some(entries) = meta
            .get("path_collection")
            .and_then(|pc| pc.get("entries"))
            .and_then(Value::as_array)
        {
            for e in entries {
                if let Some(id) = e.get("id").and_then(Value::as_str)
                    && id != "0"
                {
                    ancestors.push(id.to_owned());
                    if let Some(n) = e.get("name").and_then(Value::as_str) {
                        parts.push(n.to_owned());
                    }
                }
            }
        }
        if let Some(name) = meta.get("name").and_then(Value::as_str) {
            parts.push(name.to_owned());
        }
        let path = if parts.is_empty() {
            None
        } else {
            Some(format!("/{}", parts.join("/")))
        };
        Ok(StorageAncestors {
            root_id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            path,
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let url = format!(
            "{}/files/{}/content",
            self.api_base,
            pct_enc(&params.item_id)
        );
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box download failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "fetch_file"));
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
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Box download stream interrupted",
            )
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type,
            file_name: None,
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let safe_name = params.file_name.trim();
        if safe_name.is_empty() || safe_name.contains(['"', '\r', '\n', '/', '\\', '\0']) {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid Box upload file name",
            ));
        }
        let parent_id = match params.parent_id.trim() {
            "" | "/" | "root" => "0",
            other => other,
        };
        let boundary = format!("botseat-box-{}", uuid::Uuid::new_v4().simple());
        let attrs = json!({ "name": safe_name, "parent": { "id": parent_id } }).to_string();
        let mime = params
            .mime_type
            .as_deref()
            .filter(|m| !m.contains(['\r', '\n', '\0']))
            .unwrap_or("application/octet-stream");
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"attributes\"\r\n\r\n{attrs}\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&params.bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!("{}/files/content", self.upload_base);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box upload failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "write_file"));
        }
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box upload JSON error")
        })?;
        let created = val
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|e| Self::parse_entry(e, Some(parent_id)));
        Ok(created.unwrap_or(StorageEntry {
            id: safe_name.to_owned(),
            parent_id: Some(parent_id.to_owned()),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::File,
            path: None,
            size_bytes: Some(params.bytes.len() as u64),
            mime_type: Some(mime.to_owned()),
            modified_at: Some(Utc::now()),
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        }))
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent_id = match params.parent_id.trim() {
            "" | "/" | "root" => "0",
            other => other,
        };
        let url = format!("{}/folders", self.api_base);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&json!({ "name": params.name, "parent": { "id": parent_id } }))
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box mkdir failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "mkdir"));
        }
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box mkdir JSON error")
        })?;
        Ok(
            Self::parse_entry(&val, Some(parent_id)).unwrap_or(StorageEntry {
                id: "folder".to_owned(),
                parent_id: Some(parent_id.to_owned()),
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                name: params.name,
                kind: StorageEntryKind::Folder,
                path: None,
                size_bytes: None,
                mime_type: None,
                modified_at: Some(Utc::now()),
                etag: None,
                has_thumbnail: false,
                selectable: false,
                read_only: false,
                export_formats: Vec::new(),
            }),
        )
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let url = format!("{}/files/{}", self.api_base, pct_enc(&params.item_id));
        let mut body = json!({ "parent": { "id": params.target_parent_id } });
        if let Some(ref name) = params.new_name {
            body["name"] = json!(name);
        }
        let resp = self
            .client
            .put(&url)
            .bearer_auth(&self.access_token)
            .json(&body)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box move failed")
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_err(resp.status(), "move_item"));
        }
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Box move JSON error")
        })?;
        Ok(
            Self::parse_entry(&val, Some(&params.target_parent_id)).unwrap_or(StorageEntry {
                id: params.item_id,
                parent_id: Some(params.target_parent_id),
                root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
                name: params.new_name.unwrap_or_else(|| "moved".to_owned()),
                kind: StorageEntryKind::File,
                path: None,
                size_bytes: None,
                mime_type: None,
                modified_at: None,
                etag: None,
                has_thumbnail: false,
                selectable: true,
                read_only: false,
                export_formats: Vec::new(),
            }),
        )
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let url = format!("{}/files/{}", self.api_base, pct_enc(&params.item_id));
        let resp = self
            .client
            .delete(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Box delete failed")
            })?;
        if !resp.status().is_success() && resp.status() != reqwest::StatusCode::NO_CONTENT {
            return Err(Self::map_err(resp.status(), "delete_item"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::{delete, get, post};
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn box_mock_roots_list_ancestors_download_and_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let app = Router::new()
            .route(
                "/users/me",
                get(|| async { axum::Json(json!({ "space_amount": 10000, "space_used": 2500 })) }),
            )
            .route(
                "/folders/0/items",
                get(|| async {
                    axum::Json(json!({
                        "total_count": 1,
                        "entries": [{
                            "id": "9001",
                            "type": "file",
                            "name": "plan.docx",
                            "size": 9
                        }]
                    }))
                }),
            )
            .route(
                "/files/9001",
                get(|| async {
                    axum::Json(json!({
                        "id": "9001",
                        "name": "plan.docx",
                        "path_collection": {
                            "entries": [
                                { "id": "0", "name": "All Files" },
                                { "id": "500", "name": "Projects" }
                            ]
                        }
                    }))
                })
                .delete(|| async { axum::http::StatusCode::NO_CONTENT }),
            )
            .route("/files/9001/content", get(|| async { "BOX_BYTES" }))
            .route(
                "/files/content",
                post(|| async {
                    axum::Json(json!({
                        "entries": [{ "id": "9002", "type": "file", "name": "up.txt", "size": 5 }]
                    }))
                }),
            )
            .route(
                "/files/9002",
                delete(|| async { axum::http::StatusCode::NO_CONTENT }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = BoxStorageProvider::with_bases(&base, &base, "box-tok").unwrap();
        assert_eq!(
            provider.list_roots().await.unwrap()[0].quota_bytes,
            Some(10000)
        );
        let listed = provider
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(listed.entries[0].id, "9001");

        let anc = provider.resolve_ancestors(None, "9001").await.unwrap();
        assert_eq!(anc.ancestor_folder_ids, vec!["500"]);
        assert_eq!(anc.path.as_deref(), Some("/Projects/plan.docx"));

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "9001".into(),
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
                assert_eq!(out, b"BOX_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "0".into(),
                file_name: "up.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.id, "9002");
        provider
            .delete_item(StorageDeleteParams {
                root_id: None,
                item_id: "9002".into(),
            })
            .await
            .unwrap();
    }
}
