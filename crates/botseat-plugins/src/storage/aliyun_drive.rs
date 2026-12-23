//! Aliyun Drive (阿里云盘) OpenAPI `StorageProvider` (`openapi.alipan.com/adrive/v1.0/*`).
//! Supports multi-drive roots (备份盘 `backup_drive_id` & 资源库 `resource_drive_id`),
//! cursor pagination, search, thumbnails, authoritative `parent_file_id` ancestor chains,
//! streaming download via `/openFile/getDownloadUrl`, presigned PUT upload, mkdir, move, and trash.

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    StorageAncestors, StorageBreadcrumb, StorageCapabilities, StorageEntry, StorageEntryKind,
    StorageListResult, StorageRoot, StorageSearchResult,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde_json::{Value, json};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const ALIYUN_DRIVE_DEFAULT_API_BASE: &str = "https://openapi.alipan.com";

pub struct AliyunDriveStorageProvider {
    api_base: String,
    access_token: String,
    client: reqwest::Client,
}

impl AliyunDriveStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_api_base(ALIYUN_DRIVE_DEFAULT_API_BASE, access_token)
    }

    pub fn with_api_base(
        api_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Aliyun Drive OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Aliyun Drive HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    async fn post_json(&self, path: &str, payload: Value, op: &str) -> Result<Value, CoreError> {
        let url = format!("{}{path}", self.api_base);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&payload)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Aliyun Drive {op} request failed"),
                )
            })?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("Aliyun Drive authorization expired during {op}"),
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("Aliyun Drive item not found during {op}"),
            ));
        }
        if !status.is_success() {
            let body_text = resp.text().await.unwrap_or_default();
            if body_text.contains("AccessTokenInvalid") || body_text.contains("AccessTokenExpired")
            {
                return Err(CoreError::unauthorized(
                    "storage_auth_expired",
                    format!("Aliyun Drive token invalid during {op}"),
                ));
            }
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Aliyun Drive {op} failed with HTTP {status}"),
            ));
        }
        resp.json::<Value>().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Aliyun Drive {op} invalid JSON"),
            )
        })
    }

    async fn resolve_drive_id(&self, root_id: Option<&str>) -> Result<String, CoreError> {
        if let Some(id) = root_id.filter(|s| !s.is_empty() && *s != "root") {
            return Ok(id.to_owned());
        }
        let roots = self.list_roots().await?;
        roots
            .into_iter()
            .next()
            .map(|r| r.id)
            .ok_or_else(|| CoreError::unavailable("storage_upstream_unavailable", "No drive found"))
    }

    fn parse_entry(raw: &Value, default_drive_id: &str) -> Option<StorageEntry> {
        let id = raw.get("file_id")?.as_str()?.to_owned();
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let is_dir = raw.get("type").and_then(Value::as_str) == Some("folder");
        let drive_id = raw
            .get("drive_id")
            .and_then(Value::as_str)
            .unwrap_or(default_drive_id)
            .to_owned();
        let parent_id = raw
            .get("parent_file_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let size_bytes = if is_dir {
            None
        } else {
            raw.get("size").and_then(Value::as_u64)
        };
        let mime_type = raw
            .get("mime_type")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let modified_at = raw
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let has_thumbnail = raw
            .get("thumbnail")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        Some(StorageEntry {
            id,
            parent_id,
            root_id: Some(drive_id),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: None,
            size_bytes,
            mime_type,
            modified_at,
            etag: raw
                .get("content_hash")
                .and_then(Value::as_str)
                .map(str::to_owned),
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }
}

#[async_trait]
impl StorageProvider for AliyunDriveStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            multi_root: true,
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
        let info = self
            .post_json("/adrive/v1.0/user/getDriveInfo", json!({}), "getDriveInfo")
            .await?;
        let mut roots = Vec::new();
        if let Some(backup) = info
            .get("backup_drive_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            roots.push(StorageRoot {
                id: backup.to_owned(),
                name: "备份盘".to_owned(),
                kind: "backup_drive".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            });
        }
        if let Some(resource) = info
            .get("resource_drive_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && !roots.iter().any(|r| r.id == resource)
        {
            roots.push(StorageRoot {
                id: resource.to_owned(),
                name: "资源库".to_owned(),
                kind: "resource_drive".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            });
        }
        if roots.is_empty()
            && let Some(def) = info
                .get("default_drive_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            roots.push(StorageRoot {
                id: def.to_owned(),
                name: "阿里云盘".to_owned(),
                kind: "cloud_drive".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            });
        }
        Ok(roots)
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let parent_file_id = match params.parent_id.trim() {
            "" | "/" | "root" => "root",
            other => other,
        };
        let limit = params.limit.unwrap_or(100).clamp(1, 200);
        let mut req = json!({
            "drive_id": drive_id,
            "parent_file_id": parent_file_id,
            "limit": limit,
        });
        if let Some(ref marker) = params.cursor
            && !marker.is_empty()
        {
            req["marker"] = json!(marker);
        }
        let body = self
            .post_json("/adrive/v1.0/openFile/list", req, "list")
            .await?;
        let entries = body
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, &drive_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("next_marker")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(StorageListResult {
            root_id: Some(drive_id.clone()),
            parent_id: parent_file_id.to_owned(),
            breadcrumbs: vec![StorageBreadcrumb {
                id: "root".to_owned(),
                name: drive_id,
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let escaped = params.query.replace('\'', "\\'");
        let mut req = json!({
            "drive_id": drive_id,
            "query": format!("name match '{escaped}'"),
            "limit": params.limit.unwrap_or(50).clamp(1, 100),
        });
        if let Some(ref marker) = params.cursor
            && !marker.is_empty()
        {
            req["marker"] = json!(marker);
        }
        let body = self
            .post_json("/adrive/v1.0/openFile/search", req, "search")
            .await?;
        let entries = body
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, &drive_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("next_marker")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(StorageSearchResult {
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn get_thumbnail(
        &self,
        root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let drive_id = self.resolve_drive_id(root_id).await?;
        let meta = self
            .post_json(
                "/adrive/v1.0/openFile/get",
                json!({ "drive_id": drive_id, "file_id": item_id }),
                "get",
            )
            .await?;
        let url = meta
            .get("thumbnail")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::not_found(
                    "storage_thumbnail_not_found",
                    "Aliyun Drive thumbnail unavailable",
                )
            })?;
        let resp = self.client.get(url).send().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Aliyun Drive thumbnail download failed",
            )
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Aliyun Drive thumbnail unavailable",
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
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Aliyun Drive thumbnail bytes failed",
                )
            })?
            .to_vec();
        Ok(StorageThumbnailSource::InlineBytes { bytes, mime_type })
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let drive_id = self.resolve_drive_id(root_id).await?;
        if item_id == "root" || item_id == "/" {
            return Ok(StorageAncestors {
                root_id: drive_id,
                path: Some("/".to_owned()),
                ancestor_folder_ids: Vec::new(),
            });
        }
        let mut ancestors = Vec::new();
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = item_id.to_owned();
        for _ in 0..32 {
            if !seen.insert(cur.clone()) || cur == "root" {
                break;
            }
            let meta = self
                .post_json(
                    "/adrive/v1.0/openFile/get",
                    json!({ "drive_id": drive_id, "file_id": cur }),
                    "resolve_ancestors",
                )
                .await?;
            if let Some(name) = meta.get("name").and_then(Value::as_str) {
                names.push(name.to_owned());
            }
            let Some(parent) = meta
                .get("parent_file_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "root")
            else {
                break;
            };
            ancestors.push(parent.to_owned());
            cur = parent.to_owned();
        }
        names.reverse();
        let path = if names.is_empty() {
            None
        } else {
            Some(format!("/{}", names.join("/")))
        };
        Ok(StorageAncestors {
            root_id: drive_id,
            path,
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let meta = self
            .post_json(
                "/adrive/v1.0/openFile/get",
                json!({ "drive_id": drive_id, "file_id": params.item_id }),
                "get",
            )
            .await?;
        let file_name = meta.get("name").and_then(Value::as_str).map(str::to_owned);
        let mime_type = meta
            .get("mime_type")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let size = meta.get("size").and_then(Value::as_u64);
        if let Some(len) = size
            && len > params.max_bytes
        {
            return Err(CoreError::validation(
                "asset_too_large",
                format!("Remote file size {len} exceeds limit {}", params.max_bytes),
            ));
        }

        let dl_meta = self
            .post_json(
                "/adrive/v1.0/openFile/getDownloadUrl",
                json!({ "drive_id": drive_id, "file_id": params.item_id }),
                "getDownloadUrl",
            )
            .await?;
        let url = dl_meta
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("storage_upstream_unavailable", "Missing download URL")
            })?;
        let resp = self.client.get(url).send().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Aliyun Drive download failed",
            )
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Aliyun Drive download HTTP {}", resp.status()),
            ));
        }
        let content_length = resp.content_length().or(size);
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Aliyun Drive download stream interrupted",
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
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let parent_file_id = match params.parent_id.trim() {
            "" | "/" | "root" => "root",
            other => other,
        };
        let check_name_mode = if params.overwrite {
            "refuse"
        } else {
            "auto_rename"
        };
        let created = self
            .post_json(
                "/adrive/v1.0/openFile/create",
                json!({
                    "drive_id": drive_id,
                    "parent_file_id": parent_file_id,
                    "name": params.file_name,
                    "type": "file",
                    "check_name_mode": check_name_mode,
                    "size": params.bytes.len(),
                    "part_info_list": [{ "part_number": 1 }]
                }),
                "create_file",
            )
            .await?;
        let file_id = created
            .get("file_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CoreError::unavailable("storage_upstream_unavailable", "Missing file_id")
            })?
            .to_owned();
        let upload_id = created
            .get("upload_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if let Some(put_url) = created
            .get("part_info_list")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|p| p.get("upload_url"))
            .and_then(Value::as_str)
        {
            let up = self
                .client
                .put(put_url)
                .body(params.bytes.clone())
                .send()
                .await
                .map_err(|_| {
                    CoreError::unavailable(
                        "storage_upstream_unavailable",
                        "Aliyun Drive part upload failed",
                    )
                })?;
            if !up.status().is_success() {
                return Err(CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Aliyun Drive part upload HTTP {}", up.status()),
                ));
            }
            let _ = self
                .post_json(
                    "/adrive/v1.0/openFile/complete",
                    json!({
                        "drive_id": drive_id,
                        "file_id": file_id,
                        "upload_id": upload_id,
                    }),
                    "complete",
                )
                .await?;
        }
        Ok(StorageEntry {
            id: file_id,
            parent_id: Some(parent_file_id.to_owned()),
            root_id: Some(drive_id),
            name: params.file_name,
            kind: StorageEntryKind::File,
            path: None,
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
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let parent_file_id = match params.parent_id.trim() {
            "" | "/" | "root" => "root",
            other => other,
        };
        let created = self
            .post_json(
                "/adrive/v1.0/openFile/create",
                json!({
                    "drive_id": drive_id,
                    "parent_file_id": parent_file_id,
                    "name": params.name,
                    "type": "folder",
                    "check_name_mode": "refuse"
                }),
                "mkdir",
            )
            .await?;
        let file_id = created
            .get("file_id")
            .and_then(Value::as_str)
            .unwrap_or("folder")
            .to_owned();
        Ok(StorageEntry {
            id: file_id,
            parent_id: Some(parent_file_id.to_owned()),
            root_id: Some(drive_id),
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
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let to_drive = self
            .resolve_drive_id(
                params
                    .target_root_id
                    .as_deref()
                    .or(params.root_id.as_deref()),
            )
            .await?;
        let _ = self
            .post_json(
                "/adrive/v1.0/openFile/move",
                json!({
                    "drive_id": drive_id,
                    "file_id": params.item_id,
                    "to_drive_id": to_drive,
                    "to_parent_file_id": params.target_parent_id,
                    "new_name": params.new_name,
                }),
                "move",
            )
            .await?;
        Ok(StorageEntry {
            id: params.item_id,
            parent_id: Some(params.target_parent_id),
            root_id: Some(to_drive),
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
        })
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let drive_id = self.resolve_drive_id(params.root_id.as_deref()).await?;
        let _ = self
            .post_json(
                "/adrive/v1.0/openFile/recyclebin/trash",
                json!({ "drive_id": drive_id, "file_id": params.item_id }),
                "trash",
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
    async fn aliyun_drive_mock_multi_root_list_ancestors_download_and_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_dl = base.clone();
        let base_up = base.clone();

        let app = Router::new()
            .route(
                "/adrive/v1.0/user/getDriveInfo",
                post(|| async {
                    axum::Json(json!({
                        "backup_drive_id": "drv-backup",
                        "resource_drive_id": "drv-res"
                    }))
                }),
            )
            .route(
                "/adrive/v1.0/openFile/list",
                post(|| async {
                    axum::Json(json!({
                        "items": [{
                            "drive_id": "drv-res",
                            "file_id": "f-1",
                            "parent_file_id": "dir-1",
                            "name": "设计稿.pdf",
                            "type": "file",
                            "size": 12,
                            "mime_type": "application/pdf"
                        }],
                        "next_marker": ""
                    }))
                }),
            )
            .route(
                "/adrive/v1.0/openFile/get",
                post(|axum::Json(body): axum::Json<Value>| async move {
                    match body["file_id"].as_str() {
                        Some("f-1") => axum::Json(json!({
                            "drive_id": "drv-res",
                            "file_id": "f-1",
                            "parent_file_id": "dir-1",
                            "name": "设计稿.pdf",
                            "size": 12,
                            "mime_type": "application/pdf"
                        })),
                        _ => axum::Json(json!({
                            "drive_id": "drv-res",
                            "file_id": "dir-1",
                            "parent_file_id": "root",
                            "name": "项目",
                            "type": "folder"
                        })),
                    }
                }),
            )
            .route(
                "/adrive/v1.0/openFile/getDownloadUrl",
                post(move || {
                    let dl = format!("{base_dl}/oss-dl");
                    async move { axum::Json(json!({ "url": dl })) }
                }),
            )
            .route("/oss-dl", get(|| async { "ALIYUN_BYTES" }))
            .route(
                "/adrive/v1.0/openFile/create",
                post(move || {
                    let up = format!("{base_up}/oss-put");
                    async move {
                        axum::Json(json!({
                            "file_id": "f-up-1",
                            "upload_id": "u-1",
                            "part_info_list": [{ "part_number": 1, "upload_url": up }]
                        }))
                    }
                }),
            )
            .route("/oss-put", put(|| async { axum::http::StatusCode::OK }))
            .route(
                "/adrive/v1.0/openFile/complete",
                post(|| async { axum::Json(json!({ "file_id": "f-up-1" })) }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = AliyunDriveStorageProvider::with_api_base(&base, "ali-tok").unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].id, "drv-backup");
        assert_eq!(roots[1].id, "drv-res");

        let anc = provider
            .resolve_ancestors(Some("drv-res"), "f-1")
            .await
            .unwrap();
        assert_eq!(anc.ancestor_folder_ids, vec!["dir-1"]);
        assert_eq!(anc.path.as_deref(), Some("/项目/设计稿.pdf"));

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: Some("drv-res".into()),
                item_id: "f-1".into(),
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
                assert_eq!(out, b"ALIYUN_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: Some("drv-res".into()),
                parent_id: "dir-1".into(),
                file_name: "notes.md".into(),
                mime_type: Some("text/markdown".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.id, "f-up-1");
    }
}
