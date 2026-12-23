//! Google Drive v3 `StorageProvider` (`Spec 017` Task 6.2).
//! Supports My Drive / Shared with me / Shared Drives multi-root browsing, `pageToken` pagination,
//! filename search, thumbnails, reliable `parents` ancestor resolution for ID-based folder grants,
//! Google Docs/Sheets/Slides export format conversion, and streaming read/write.

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    StorageAncestors, StorageBreadcrumb, StorageCapabilities, StorageEntry, StorageEntryKind,
    StorageExportFormat, StorageListResult, StorageRoot, StorageSearchResult,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const GOOGLE_DRIVE_DEFAULT_API_BASE: &str = "https://www.googleapis.com";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

fn pct_enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

pub struct GoogleDriveStorageProvider {
    api_base: String,
    access_token: String,
    client: reqwest::Client,
}

impl GoogleDriveStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_api_base(GOOGLE_DRIVE_DEFAULT_API_BASE, access_token)
    }

    pub fn with_api_base(
        api_base: impl Into<String>,
        access_token: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Google Drive OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive HTTP client error: {e}"),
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
                format!("Google Drive authorization expired during {context}"),
            );
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return CoreError::not_found(
                "storage_item_not_found",
                format!("Google Drive item not found during {context}"),
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            return CoreError::forbidden(
                "storage_access_denied",
                format!("Google Drive permission denied during {context}"),
            );
        }
        CoreError::unavailable(
            "storage_upstream_unavailable",
            format!("Google Drive {context} failed with HTTP {status}"),
        )
    }

    fn export_formats_for_mime(mime: Option<&str>) -> Vec<StorageExportFormat> {
        match mime {
            Some("application/vnd.google-apps.document") => vec![
                StorageExportFormat {
                    mime_type: "application/pdf".to_owned(),
                    extension: "pdf".to_owned(),
                    label: "PDF".to_owned(),
                },
                StorageExportFormat {
                    mime_type:
                        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                            .to_owned(),
                    extension: "docx".to_owned(),
                    label: "DOCX".to_owned(),
                },
                StorageExportFormat {
                    mime_type: "text/plain".to_owned(),
                    extension: "txt".to_owned(),
                    label: "TXT".to_owned(),
                },
            ],
            Some("application/vnd.google-apps.spreadsheet") => vec![
                StorageExportFormat {
                    mime_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                        .to_owned(),
                    extension: "xlsx".to_owned(),
                    label: "XLSX".to_owned(),
                },
                StorageExportFormat {
                    mime_type: "text/csv".to_owned(),
                    extension: "csv".to_owned(),
                    label: "CSV".to_owned(),
                },
                StorageExportFormat {
                    mime_type: "application/pdf".to_owned(),
                    extension: "pdf".to_owned(),
                    label: "PDF".to_owned(),
                },
            ],
            Some("application/vnd.google-apps.presentation") => vec![
                StorageExportFormat {
                    mime_type: "application/pdf".to_owned(),
                    extension: "pdf".to_owned(),
                    label: "PDF".to_owned(),
                },
                StorageExportFormat {
                    mime_type:
                        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                            .to_owned(),
                    extension: "pptx".to_owned(),
                    label: "PPTX".to_owned(),
                },
            ],
            _ => Vec::new(),
        }
    }

    fn parse_entry(raw: &Value, default_root_id: &str) -> Option<StorageEntry> {
        let id = raw.get("id")?.as_str()?.to_owned();
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let mime = raw
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let is_dir = mime.as_deref() == Some(FOLDER_MIME);
        let root_id = raw
            .get("driveId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| default_root_id.to_owned());
        let parent_id = raw
            .get("parents")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .map(str::to_owned);
        let size_bytes = raw.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let modified_at = raw
            .get("modifiedTime")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let has_thumbnail = raw
            .get("hasThumbnail")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || raw.get("thumbnailLink").and_then(Value::as_str).is_some();
        let export_formats = Self::export_formats_for_mime(mime.as_deref());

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
            path: None,
            size_bytes,
            mime_type: mime,
            modified_at,
            etag: None,
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats,
        })
    }

    async fn fetch_file_meta(&self, item_id: &str) -> Result<Value, CoreError> {
        let url = format!(
            "{}/drive/v3/files/{}?fields=id,name,mimeType,size,parents,driveId,modifiedTime,hasThumbnail,thumbnailLink&supportsAllDrives=true",
            self.api_base,
            pct_enc(item_id),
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
                    format!("Google Drive metadata error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "metadata"));
        }
        resp.json::<Value>().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive invalid JSON: {e}"),
            )
        })
    }
}

#[async_trait]
impl StorageProvider for GoogleDriveStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            multi_root: true,
            search: true,
            thumbnails: true,
            cursor_pagination: true,
            export_formats: true,
            writable: true,
            supports_move: true,
            supports_delete: true,
            scoped_directory_grant: true,
        }
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        let mut roots = vec![
            StorageRoot {
                id: "my_drive".to_owned(),
                name: "My Drive".to_owned(),
                kind: "personal".to_owned(),
                read_only: false,
                quota_bytes: None,
                used_bytes: None,
            },
            StorageRoot {
                id: "shared_with_me".to_owned(),
                name: "Shared with me".to_owned(),
                kind: "shared_with_me".to_owned(),
                read_only: true,
                quota_bytes: None,
                used_bytes: None,
            },
        ];

        let url = format!("{}/drive/v3/drives?pageSize=100", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive list drives error: {e}"),
                )
            })?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Self::map_http_err(resp.status(), "list_roots"));
        }
        if resp.status().is_success()
            && let Ok(body) = resp.json::<Value>().await
            && let Some(drives) = body.get("drives").and_then(Value::as_array)
        {
            for d in drives {
                if let Some(id) = d.get("id").and_then(Value::as_str) {
                    let name = d.get("name").and_then(Value::as_str).unwrap_or(id);
                    roots.push(StorageRoot {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        kind: "shared_drive".to_owned(),
                        read_only: false,
                        quota_bytes: None,
                        used_bytes: None,
                    });
                }
            }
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
            .unwrap_or("my_drive");
        let page_size = params.limit.unwrap_or(100).clamp(1, 100);
        let parent_clean = params.parent_id.trim();
        let is_root_dir = parent_clean.is_empty() || parent_clean == "/" || parent_clean == "root";

        let q = if root_id == "shared_with_me" && is_root_dir {
            "sharedWithMe = true and trashed = false".to_owned()
        } else {
            let parent = if is_root_dir {
                if root_id == "my_drive" {
                    "root"
                } else {
                    root_id
                }
            } else {
                parent_clean
            };
            let escaped = parent.replace('\'', "\\'");
            format!("'{escaped}' in parents and trashed = false")
        };

        let mut query: Vec<(&str, String)> = vec![
            ("q", q),
            (
                "fields",
                "nextPageToken,files(id,name,mimeType,size,parents,driveId,modifiedTime,hasThumbnail,thumbnailLink)"
                    .to_owned(),
            ),
            ("pageSize", page_size.to_string()),
            ("supportsAllDrives", "true".to_owned()),
            ("includeItemsFromAllDrives", "true".to_owned()),
        ];
        if root_id != "my_drive" && root_id != "shared_with_me" {
            query.push(("corpora", "drive".to_owned()));
            query.push(("driveId", root_id.to_owned()));
        }
        if let Some(ref token) = params.cursor {
            query.push(("pageToken", token.clone()));
        }

        let url = format!("{}/drive/v3/files", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .query(&query)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive list error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "list_entries"));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive list JSON error: {e}"),
            )
        })?;
        let entries = body
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, root_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let has_more = next_cursor.is_some();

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
            next_cursor,
            has_more,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let root_id = params
            .root_id
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "root")
            .unwrap_or("my_drive");
        let escaped_q = params.query.replace('\'', "\\'");
        let q = format!("name contains '{escaped_q}' and trashed = false");
        let mut query: Vec<(&str, String)> = vec![
            ("q", q),
            (
                "fields",
                "nextPageToken,files(id,name,mimeType,size,parents,driveId,modifiedTime,hasThumbnail,thumbnailLink)"
                    .to_owned(),
            ),
            ("pageSize", params.limit.unwrap_or(50).clamp(1, 100).to_string()),
            ("supportsAllDrives", "true".to_owned()),
            ("includeItemsFromAllDrives", "true".to_owned()),
        ];
        if root_id != "my_drive" && root_id != "shared_with_me" {
            query.push(("corpora", "drive".to_owned()));
            query.push(("driveId", root_id.to_owned()));
        }
        if let Some(ref token) = params.cursor {
            query.push(("pageToken", token.clone()));
        }

        let url = format!("{}/drive/v3/files", self.api_base);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
            .query(&query)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive search error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "search"));
        }
        let body: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive search JSON error: {e}"),
            )
        })?;
        let entries = body
            .get("files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, root_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_cursor = body
            .get("nextPageToken")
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
        _root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let meta = self.fetch_file_meta(item_id).await?;
        let link = meta
            .get("thumbnailLink")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CoreError::not_found(
                    "storage_thumbnail_not_found",
                    "Google Drive item has no thumbnail",
                )
            })?;
        let resp = self
            .client
            .get(link)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive thumbnail error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "get_thumbnail"));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("image/png")
            .to_owned();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive thumbnail bytes: {e}"),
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
        let mut resolved_root = root_id.unwrap_or("my_drive").to_owned();

        for _ in 0..32 {
            if !visited.insert(current.clone()) {
                break;
            }
            let meta = self.fetch_file_meta(&current).await?;
            if let Some(did) = meta.get("driveId").and_then(Value::as_str) {
                resolved_root = did.to_owned();
            }
            let next_parent = meta
                .get("parents")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::to_owned);
            match next_parent {
                Some(p) if !p.is_empty() => {
                    chain.push(p.clone());
                    if p == resolved_root || p == "root" {
                        break;
                    }
                    current = p;
                }
                _ => break,
            }
        }
        chain.reverse();
        Ok(StorageAncestors {
            root_id: resolved_root,
            path: None,
            ancestor_folder_ids: chain,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let meta = self.fetch_file_meta(&params.item_id).await?;
        let base_name = meta
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&params.item_id)
            .to_owned();
        let orig_mime = meta
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream");
        let export_formats = Self::export_formats_for_mime(Some(orig_mime));

        let (url, file_name, mime_type) = if let Some(ref req_export) = params.export_mime_type {
            let ext = export_formats
                .iter()
                .find(|f| f.mime_type == *req_export)
                .map(|f| f.extension.as_str())
                .unwrap_or("bin");
            (
                format!(
                    "{}/drive/v3/files/{}/export?mimeType={}",
                    self.api_base,
                    pct_enc(&params.item_id),
                    pct_enc(req_export),
                ),
                format!("{base_name}.{ext}"),
                req_export.clone(),
            )
        } else if let Some(first_fmt) = export_formats.first() {
            (
                format!(
                    "{}/drive/v3/files/{}/export?mimeType={}",
                    self.api_base,
                    pct_enc(&params.item_id),
                    pct_enc(&first_fmt.mime_type),
                ),
                format!("{base_name}.{}", first_fmt.extension),
                first_fmt.mime_type.clone(),
            )
        } else {
            (
                format!(
                    "{}/drive/v3/files/{}?alt=media&supportsAllDrives=true",
                    self.api_base,
                    pct_enc(&params.item_id),
                ),
                base_name,
                orig_mime.to_owned(),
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
                    format!("Google Drive download error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "fetch_file"));
        }
        let content_length = resp.content_length();
        let stream = Box::pin(resp.bytes_stream().map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive stream error: {e}"),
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
        let parent = match params.parent_id.trim() {
            "" | "/" => "root",
            other => other,
        };
        let mime = params
            .mime_type
            .as_deref()
            .unwrap_or("application/octet-stream");
        let metadata = json!({
            "name": params.file_name,
            "parents": [parent],
        });
        let boundary = "botseat-gd-boundary-017";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n",
                metadata
            )
            .as_bytes(),
        );
        body.extend_from_slice(&params.bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!(
            "{}/upload/drive/v3/files?uploadType=multipart&supportsAllDrives=true&fields=id,name,mimeType,size,parents,driveId,modifiedTime",
            self.api_base
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/related; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive upload error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "write_file"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive upload JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.root_id.as_deref().unwrap_or("my_drive")).ok_or_else(|| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Google Drive upload returned empty id",
            )
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent = match params.parent_id.trim() {
            "" | "/" => "root",
            other => other,
        };
        let url = format!(
            "{}/drive/v3/files?supportsAllDrives=true&fields=id,name,mimeType,parents,driveId",
            self.api_base
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .json(&json!({
                "name": params.name,
                "mimeType": FOLDER_MIME,
                "parents": [parent],
            }))
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive mkdir error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "mkdir"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive mkdir JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.root_id.as_deref().unwrap_or("my_drive")).ok_or_else(|| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Google Drive mkdir returned empty id",
            )
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let existing = self.fetch_file_meta(&params.item_id).await?;
        let old_parents: String = existing
            .get("parents")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let mut url = format!(
            "{}/drive/v3/files/{}?supportsAllDrives=true&fields=id,name,mimeType,size,parents,driveId",
            self.api_base,
            pct_enc(&params.item_id),
        );
        let dst = params.target_parent_id.trim();
        if !dst.is_empty() {
            url.push_str(&format!("&addParents={}", pct_enc(dst)));
            if !old_parents.is_empty() {
                url.push_str(&format!("&removeParents={}", pct_enc(&old_parents)));
            }
        }
        let patch_body = match params.new_name {
            Some(ref name) => json!({ "name": name }),
            None => json!({}),
        };
        let resp = self
            .client
            .patch(&url)
            .bearer_auth(&self.access_token)
            .json(&patch_body)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive move error: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            return Err(Self::map_http_err(resp.status(), "move_item"));
        }
        let val: Value = resp.json().await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Google Drive move JSON: {e}"),
            )
        })?;
        Self::parse_entry(&val, params.target_root_id.as_deref().unwrap_or("my_drive")).ok_or_else(
            || {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Google Drive move returned empty id",
                )
            },
        )
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let url = format!(
            "{}/drive/v3/files/{}?supportsAllDrives=true",
            self.api_base,
            pct_enc(&params.item_id),
        );
        let resp = self
            .client
            .delete(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Google Drive delete error: {e}"),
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
    use axum::routing::{get, post};
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn google_drive_mock_roots_list_ancestors_export_and_upload() {
        let app = Router::new()
            .route(
                "/drive/v3/drives",
                get(|| async {
                    axum::Json(json!({ "drives": [{ "id": "sd-1", "name": "Engineering" }] }))
                }),
            )
            .route(
                "/drive/v3/files",
                get(|| async {
                    axum::Json(json!({
                        "nextPageToken": "tok-2",
                        "files": [
                            { "id": "doc-1", "name": "Design", "mimeType": "application/vnd.google-apps.document", "parents": ["folder-a"] }
                        ]
                    }))
                }),
            )
            .route(
                "/drive/v3/files/{id}",
                get(|Path(id): Path<String>| async move {
                    match id.as_str() {
                        "doc-1" => axum::Json(json!({
                            "id": "doc-1",
                            "name": "Design",
                            "mimeType": "application/vnd.google-apps.document",
                            "parents": ["folder-a"]
                        })),
                        "folder-a" => axum::Json(json!({
                            "id": "folder-a",
                            "name": "Projects",
                            "mimeType": "application/vnd.google-apps.folder",
                            "parents": ["root"]
                        })),
                        _ => axum::Json(json!({ "id": id, "name": "root", "parents": [] })),
                    }
                }),
            )
            .route(
                "/drive/v3/files/{id}/export",
                get(|| async { "EXPORTED_PDF_BYTES" }),
            )
            .route(
                "/upload/drive/v3/files",
                post(|| async {
                    axum::Json(json!({
                        "id": "new-file-1",
                        "name": "note.txt",
                        "mimeType": "text/plain",
                        "size": "5",
                        "parents": ["folder-a"]
                    }))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider =
            GoogleDriveStorageProvider::with_api_base(format!("http://{addr}"), "gd-tok").unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[2].id, "sd-1");

        let list = provider
            .list_entries(StorageListParams::default())
            .await
            .unwrap();
        assert_eq!(list.next_cursor.as_deref(), Some("tok-2"));
        assert_eq!(list.entries[0].export_formats.len(), 3);

        let anc = provider
            .resolve_ancestors(Some("my_drive"), "doc-1")
            .await
            .unwrap();
        assert_eq!(anc.ancestor_folder_ids, vec!["root", "folder-a"]);

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: Some("my_drive".into()),
                item_id: "doc-1".into(),
                export_mime_type: Some("application/pdf".into()),
                max_bytes: 1024 * 1024,
            })
            .await
            .unwrap();
        match src {
            StorageFileTransferSource::ByteStream {
                mut stream,
                file_name,
                mime_type,
                ..
            } => {
                assert_eq!(file_name.as_deref(), Some("Design.pdf"));
                assert_eq!(mime_type.as_deref(), Some("application/pdf"));
                let mut buf = Vec::new();
                while let Some(c) = stream.next().await {
                    buf.extend_from_slice(&c.unwrap());
                }
                assert_eq!(buf, b"EXPORTED_PDF_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let created = provider
            .write_file(StorageWriteParams {
                root_id: Some("my_drive".into()),
                parent_id: "folder-a".into(),
                file_name: "note.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(created.id, "new-file-1");
    }
}
