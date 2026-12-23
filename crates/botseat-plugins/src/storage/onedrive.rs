//! Microsoft OneDrive / SharePoint Graph v1.0 `StorageProvider` (`Spec 017` Task 6.2).
//! Supports multi-drive roots (`/me/drives`), `@odata.nextLink` pagination, search, thumbnails,
//! reliable `parentReference` ancestor resolution, and `@microsoft.graph.downloadUrl` streaming.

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
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const ONEDRIVE_DEFAULT_API_BASE: &str = "https://graph.microsoft.com/v1.0";

const PATH_SEG_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn pct_enc(s: &str) -> String {
    utf8_percent_encode(s, PATH_SEG_ENCODE_SET).to_string()
}

pub struct OneDriveStorageProvider {
    api_base: String,
    access_token: String,
    client: reqwest::Client,
}

impl OneDriveStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_api_base(ONEDRIVE_DEFAULT_API_BASE, access_token)
    }

    pub fn with_api_base(
        api_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "OneDrive OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    fn map_http_err(status: reqwest::StatusCode, context: &str) -> CoreError {
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return CoreError::unauthorized(
                "storage_auth_expired",
                format!("OneDrive authorization expired during {context}"),
            );
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return CoreError::not_found(
                "storage_item_not_found",
                format!("OneDrive item not found during {context}"),
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            return CoreError::forbidden(
                "storage_access_denied",
                format!("OneDrive permission denied during {context}"),
            );
        }
        CoreError::unavailable(
            "storage_upstream_unavailable",
            format!("OneDrive {context} failed with HTTP {status}"),
        )
    }

    fn drive_prefix(&self, root_id: Option<&str>) -> String {
        match root_id.filter(|s| !s.is_empty() && *s != "root" && *s != "me") {
            Some(did) => format!("{}/drives/{}", self.api_base, pct_enc(did)),
            None => format!("{}/me/drive", self.api_base),
        }
    }

    fn validate_next_link(&self, next_link: &str) -> Result<String, CoreError> {
        let base = reqwest::Url::parse(&self.api_base).map_err(|_| {
            CoreError::validation("invalid_storage_config", "Invalid OneDrive api_base URL")
        })?;
        let target = reqwest::Url::parse(next_link).map_err(|_| {
            CoreError::validation("invalid_cursor", "Invalid OneDrive pagination cursor URL")
        })?;
        if target.scheme() != base.scheme()
            || target.host_str() != base.host_str()
            || target.port_or_known_default() != base.port_or_known_default()
        {
            return Err(CoreError::forbidden(
                "invalid_cursor",
                "OneDrive pagination cursor must match the configured API origin",
            ));
        }
        Ok(target.into())
    }

    fn parse_entry(raw: &Value, default_root_id: &str) -> Option<StorageEntry> {
        let id = raw.get("id")?.as_str()?.to_owned();
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let is_dir = raw.get("folder").is_some();
        let parent_ref = raw.get("parentReference");
        let root_id = parent_ref
            .and_then(|p| p.get("driveId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| default_root_id.to_owned());
        let parent_id = parent_ref
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let rel_path = parent_ref
            .and_then(|p| p.get("path"))
            .and_then(Value::as_str)
            .and_then(|p| p.split_once("root:").map(|(_, rest)| rest))
            .map(|rest| {
                let trimmed = rest.trim_end_matches('/');
                if trimmed.is_empty() {
                    format!("/{name}")
                } else {
                    format!("{trimmed}/{name}")
                }
            });
        let mime_type = raw
            .get("file")
            .and_then(|f| f.get("mimeType"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let size_bytes = raw.get("size").and_then(Value::as_u64);
        let modified_at = raw
            .get("lastModifiedDateTime")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let has_thumbnail = !is_dir
            && (raw.get("image").is_some()
                || raw.get("video").is_some()
                || mime_type
                    .as_deref()
                    .is_some_and(|m| m.starts_with("image/") || m == "application/pdf"));

        Some(StorageEntry {
            id,
            parent_id,
            root_id: Some(root_id),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: rel_path,
            size_bytes,
            mime_type,
            modified_at,
            etag: None,
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn fetch_item_meta(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<Value, CoreError> {
        let prefix = self.drive_prefix(root_id);
        let url = format!("{prefix}/items/{}", pct_enc(item_id));
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive metadata error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "metadata"));
        }
        resp.json::<Value>().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive metadata JSON error: {e}"),
            )
        })
    }
}

#[async_trait]
impl StorageProvider for OneDriveStorageProvider {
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
        let url = format!("{}/me/drives", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive list drives error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "list_roots"));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive drives JSON error: {e}"),
            )
        })?;
        let mut roots: Vec<StorageRoot> = body
            .get("value")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| {
                        let id = d.get("id")?.as_str()?.to_owned();
                        let name = d
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("OneDrive")
                            .to_owned();
                        let kind = d
                            .get("driveType")
                            .and_then(Value::as_str)
                            .unwrap_or("personal")
                            .to_owned();
                        let quota_bytes = d
                            .get("quota")
                            .and_then(|q| q.get("total"))
                            .and_then(Value::as_u64);
                        let used_bytes = d
                            .get("quota")
                            .and_then(|q| q.get("used"))
                            .and_then(Value::as_u64);
                        Some(StorageRoot {
                            id,
                            name,
                            kind,
                            read_only: false,
                            quota_bytes,
                            used_bytes,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if roots.is_empty() {
            roots.push(StorageRoot {
                id: "me".to_owned(),
                name: "OneDrive".to_owned(),
                kind: "personal".to_owned(),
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
        let root_id = params
            .root_id
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "root")
            .unwrap_or("me");
        let parent_clean = params.parent_id.trim();
        let is_root_dir = parent_clean.is_empty() || parent_clean == "/" || parent_clean == "root";

        let url = if let Some(ref next_link) = params.cursor {
            self.validate_next_link(next_link)?
        } else {
            let prefix = self.drive_prefix(Some(root_id));
            let top = params.limit.unwrap_or(100).clamp(1, 200);
            if is_root_dir {
                format!("{prefix}/root/children?$top={top}")
            } else {
                format!(
                    "{prefix}/items/{}/children?$top={top}",
                    pct_enc(parent_clean)
                )
            }
        };

        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive list error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "list_entries"));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive list JSON error: {e}"),
            )
        })?;
        let entries = body
            .get("value")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, root_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(StorageListResult {
            root_id: Some(root_id.to_owned()),
            parent_id: if is_root_dir {
                "root".to_owned()
            } else {
                parent_clean.to_owned()
            },
            breadcrumbs: vec![StorageBreadcrumb {
                id: "root".to_owned(),
                name: root_id.to_owned(),
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let root_id = params
            .root_id
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "root")
            .unwrap_or("me");
        let url = if let Some(ref next_link) = params.cursor {
            self.validate_next_link(next_link)?
        } else {
            let prefix = self.drive_prefix(Some(root_id));
            let escaped = params.query.replace('\'', "''");
            format!(
                "{prefix}/root/search(q='{}')?$top={}",
                pct_enc(&escaped),
                params.limit.unwrap_or(50).clamp(1, 200)
            )
        };
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive search error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "search"));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive search JSON error: {e}"),
            )
        })?;
        let entries = body
            .get("value")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, root_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("@odata.nextLink")
            .and_then(Value::as_str)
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
        let prefix = self.drive_prefix(root_id);
        let url = format!(
            "{prefix}/items/{}/thumbnails/0/medium/content",
            pct_enc(item_id)
        );
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive thumbnail error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "get_thumbnail"));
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
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive thumbnail bytes: {e}"),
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
        let mut chain = Vec::new();
        let mut visited = HashSet::new();
        let mut current = item_id.to_owned();
        let mut resolved_root = root_id.unwrap_or("me").to_owned();
        let mut canonical_path = None;

        for depth in 0..32 {
            if !visited.insert(current.clone()) {
                break;
            }
            let meta = self.fetch_item_meta(Some(&resolved_root), &current).await?;
            if depth == 0
                && let Some(entry) = Self::parse_entry(&meta, &resolved_root)
            {
                if let Some(r) = entry.root_id {
                    resolved_root = r;
                }
                canonical_path = entry.path;
            }
            let next_parent = meta
                .get("parentReference")
                .and_then(|p| p.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            match next_parent {
                Some(p) if !p.is_empty() && p != current => {
                    chain.push(p.clone());
                    current = p;
                }
                _ => break,
            }
        }
        chain.reverse();
        Ok(StorageAncestors {
            root_id: resolved_root,
            path: canonical_path,
            ancestor_folder_ids: chain,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let meta = self
            .fetch_item_meta(params.root_id.as_deref(), &params.item_id)
            .await?;
        let file_name = meta
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&params.item_id)
            .to_owned();
        let mime_type = meta
            .get("file")
            .and_then(|f| f.get("mimeType"))
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream")
            .to_owned();

        let resp = if let Some(dl_url) = meta
            .get("@microsoft.graph.downloadUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.client.get(dl_url).send().await.map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "OneDrive download stream request failed",
                )
            })?
        } else {
            let prefix = self.drive_prefix(params.root_id.as_deref());
            let url = format!("{prefix}/items/{}/content", pct_enc(&params.item_id));
            self.client
                .get(&url)
                .bearer_auth(&self.access_token)
                .send()
                .await
                .map_err(|e| {
                    CoreError::unavailable(
                        "storage_upstream_unavailable",
                        format!("OneDrive download error: {e}"),
                    )
                })?
        };
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "fetch_file"));
        }
        let content_length = resp.content_length();
        let stream = Box::pin(resp.bytes_stream().map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive stream error: {e}"),
            )
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream,
            content_length,
            mime_type: Some(mime_type),
            file_name: Some(file_name),
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let prefix = self.drive_prefix(params.root_id.as_deref());
        let encoded_name = pct_enc(&params.file_name);
        let parent_clean = params.parent_id.trim();
        let url = if parent_clean.is_empty() || parent_clean == "/" || parent_clean == "root" {
            format!("{prefix}/root:/{encoded_name}:/content")
        } else {
            format!(
                "{prefix}/items/{}:/{}:/content",
                pct_enc(parent_clean),
                encoded_name
            )
        };
        let mime = params
            .mime_type
            .as_deref()
            .unwrap_or("application/octet-stream");
        let resp = self
            .client
            .put(&url)
            .bearer_auth(&self.access_token)
            .header(reqwest::header::CONTENT_TYPE, mime)
            .body(params.bytes)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive upload error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "write_file"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive upload JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.root_id.as_deref().unwrap_or("me")).ok_or_else(|| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "OneDrive upload returned empty id",
            )
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let prefix = self.drive_prefix(params.root_id.as_deref());
        let parent_clean = params.parent_id.trim();
        let url = if parent_clean.is_empty() || parent_clean == "/" || parent_clean == "root" {
            format!("{prefix}/root/children")
        } else {
            format!("{prefix}/items/{}/children", pct_enc(parent_clean))
        };
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&json!({
                "name": params.name,
                "folder": {},
                "@microsoft.graph.conflictBehavior": "fail",
            }))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive mkdir error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "mkdir"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive mkdir JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.root_id.as_deref().unwrap_or("me")).ok_or_else(|| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "OneDrive mkdir returned empty id",
            )
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let prefix = self.drive_prefix(params.root_id.as_deref());
        let url = format!("{prefix}/items/{}", pct_enc(&params.item_id));
        let mut body = serde_json::Map::new();
        if let Some(ref name) = params.new_name {
            body.insert("name".to_owned(), json!(name));
        }
        let dst = params.target_parent_id.trim();
        if !dst.is_empty() {
            let mut pr = serde_json::Map::new();
            pr.insert("id".to_owned(), json!(dst));
            if let Some(ref dr) = params.target_root_id {
                pr.insert("driveId".to_owned(), json!(dr));
            }
            body.insert("parentReference".to_owned(), Value::Object(pr));
        }
        let resp = self
            .client
            .patch(&url)
            .bearer_auth(&self.access_token)
            .json(&Value::Object(body))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive move error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "move_item"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("OneDrive move JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.target_root_id.as_deref().unwrap_or("me")).ok_or_else(|| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "OneDrive move returned empty id",
            )
        })
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let prefix = self.drive_prefix(params.root_id.as_deref());
        let url = format!("{prefix}/items/{}", pct_enc(&params.item_id));
        let resp = self
            .client
            .delete(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("OneDrive delete error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "delete_item"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::Path;
    use axum::routing::{get, put};
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn onedrive_mock_drives_children_ancestors_download_and_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let dl_url = format!("{base}/preauth-download");

        let app = Router::new()
            .route(
                "/me/drives",
                get(|| async {
                    axum::Json(json!({
                        "value": [{ "id": "drv-1", "name": "Personal OneDrive", "driveType": "personal" }]
                    }))
                }),
            )
            .route(
                "/drives/{drive_id}/root/children",
                get(|| async {
                    axum::Json(json!({
                        "value": [{
                            "id": "item-1",
                            "name": "budget.xlsx",
                            "size": 12,
                            "file": { "mimeType": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" },
                            "parentReference": { "driveId": "drv-1", "id": "dir-1", "path": "/drives/drv-1/root:/Finance" }
                        }]
                    }))
                }),
            )
            .route(
                "/drives/{drive_id}/items/{item_id}",
                get(move |Path((_d, id)): Path<(String, String)>| {
                    let dl = dl_url.clone();
                    async move {
                        match id.as_str() {
                            "item-1" => axum::Json(json!({
                                "id": "item-1",
                                "name": "budget.xlsx",
                                "file": { "mimeType": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" },
                                "@microsoft.graph.downloadUrl": dl,
                                "parentReference": { "driveId": "drv-1", "id": "dir-1", "path": "/drives/drv-1/root:/Finance" }
                            })),
                            _ => axum::Json(json!({
                                "id": "dir-1",
                                "name": "Finance",
                                "folder": {},
                                "parentReference": { "driveId": "drv-1" }
                            })),
                        }
                    }
                }),
            )
            .route("/preauth-download", get(|| async { "ONEDRIVE_BYTES" }))
            .route(
                "/drives/{drive_id}/root:/hello.txt:/content",
                put(|| async {
                    axum::Json(json!({
                        "id": "up-1",
                        "name": "hello.txt",
                        "file": { "mimeType": "text/plain" },
                        "size": 5
                    }))
                }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = OneDriveStorageProvider::with_api_base(base, "od-tok").unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots[0].id, "drv-1");

        let list = provider
            .list_entries(StorageListParams {
                root_id: Some("drv-1".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            list.entries[0].path.as_deref(),
            Some("/Finance/budget.xlsx")
        );

        let anc = provider
            .resolve_ancestors(Some("drv-1"), "item-1")
            .await
            .unwrap();
        assert_eq!(anc.ancestor_folder_ids, vec!["dir-1"]);
        assert_eq!(anc.path.as_deref(), Some("/Finance/budget.xlsx"));

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: Some("drv-1".into()),
                item_id: "item-1".into(),
                export_mime_type: None,
                max_bytes: 1024 * 1024,
            })
            .await
            .unwrap();
        match src {
            StorageFileTransferSource::ByteStream { mut stream, .. } => {
                let mut out = Vec::new();
                while let Some(chunk) = stream.next().await {
                    out.extend_from_slice(&chunk.unwrap());
                }
                assert_eq!(out, b"ONEDRIVE_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let uploaded = provider
            .write_file(StorageWriteParams {
                root_id: Some("drv-1".into()),
                parent_id: "/".into(),
                file_name: "hello.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(uploaded.id, "up-1");

        // Reject cross-origin pagination cursors so Bearer tokens can never leak
        let cross_origin_err = provider
            .list_entries(StorageListParams {
                root_id: Some("drv-1".into()),
                cursor: Some("https://attacker.example/steal-token".into()),
                ..Default::default()
            })
            .await
            .expect_err("cross-origin cursor must be rejected");
        assert_eq!(cross_origin_err.code(), "invalid_cursor");
    }
}
