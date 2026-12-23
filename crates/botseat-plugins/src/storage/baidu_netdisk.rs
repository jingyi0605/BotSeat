//! Baidu Netdisk (百度网盘) Open API `StorageProvider` (`pan.baidu.com/rest/2.0/xpan/*`).
//! Supports quota root info, paginated directory listing, search, streaming downloads via
//! `filemetas` (`dlink`), single-part upload (`precreate` + `superfile2` + `create`), mkdir,
//! move, and delete.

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
use sha2::Digest;

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};

pub const BAIDU_NETDISK_DEFAULT_API_BASE: &str = "https://pan.baidu.com";
pub const BAIDU_NETDISK_DEFAULT_UPLOAD_BASE: &str = "https://d.pcs.baidu.com";

pub struct BaiduNetdiskStorageProvider {
    api_base: String,
    upload_base: String,
    access_token: String,
    client: reqwest::Client,
}

impl BaiduNetdiskStorageProvider {
    pub fn new(access_token: impl Into<String>) -> Result<Self, CoreError> {
        Self::with_bases(
            BAIDU_NETDISK_DEFAULT_API_BASE,
            BAIDU_NETDISK_DEFAULT_UPLOAD_BASE,
            access_token,
        )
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
                "Baidu Netdisk OAuth access token is missing",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("pan.baidu.com")
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Baidu Netdisk HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            upload_base: upload_base.into().trim_end_matches('/').to_owned(),
            access_token: token,
            client,
        })
    }

    fn check_errno(val: &Value, op: &str) -> Result<(), CoreError> {
        let errno = val.get("errno").and_then(Value::as_i64).unwrap_or(0);
        match errno {
            0 => Ok(()),
            -6 | 110 | 111 => Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("Baidu Netdisk authorization expired during {op} (errno {errno})"),
            )),
            -9 | -7 | 31066 => Err(CoreError::not_found(
                "storage_item_not_found",
                format!("Baidu Netdisk path not found during {op} (errno {errno})"),
            )),
            other => Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Baidu Netdisk {op} failed (errno {other})"),
            )),
        }
    }

    fn parse_entry(raw: &Value) -> Option<StorageEntry> {
        let path_str = raw.get("path")?.as_str()?;
        let norm = normalize_storage_relative_path(path_str).ok()?;
        let name = raw
            .get("server_filename")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| norm.rsplit('/').next().unwrap_or(&norm))
            .to_owned();
        let is_dir = raw.get("isdir").and_then(Value::as_i64).unwrap_or(0) != 0;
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
            .get("server_mtime")
            .and_then(Value::as_i64)
            .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0));
        let has_thumbnail = raw
            .get("thumbs")
            .and_then(|t| t.get("url3").or_else(|| t.get("url2")))
            .and_then(Value::as_str)
            .is_some_and(|u| !u.is_empty());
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
            etag: raw.get("md5").and_then(Value::as_str).map(str::to_owned),
            has_thumbnail,
            selectable: !is_dir,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn resolve_fs_id(&self, path: &str) -> Result<(u64, Option<String>), CoreError> {
        let norm = normalize_storage_relative_path(path)?;
        let (parent, target_name) = norm
            .rsplit_once('/')
            .map(|(p, n)| (if p.is_empty() { "/" } else { p }, n))
            .unwrap_or(("/", norm.trim_start_matches('/')));
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("method", "list"),
                ("dir", parent),
                ("limit", "1000"),
                ("access_token", self.access_token.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk list error")
            })?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Baidu Netdisk token rejected",
            ));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk invalid JSON")
        })?;
        Self::check_errno(&body, "resolve_fs_id")?;
        if let Some(arr) = body.get("list").and_then(Value::as_array) {
            for item in arr {
                let item_path = item.get("path").and_then(Value::as_str).unwrap_or("");
                let item_name = item
                    .get("server_filename")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if item_path == norm || item_name == target_name {
                    let fs_id = item.get("fs_id").and_then(Value::as_u64).ok_or_else(|| {
                        CoreError::not_found("storage_item_not_found", "Missing fs_id")
                    })?;
                    let thumb = item
                        .get("thumbs")
                        .and_then(|t| t.get("url3").or_else(|| t.get("url2")))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    return Ok((fs_id, thumb));
                }
            }
        }
        Err(CoreError::not_found(
            "storage_item_not_found",
            format!("Baidu Netdisk file '{norm}' not found"),
        ))
    }
}

#[async_trait]
impl StorageProvider for BaiduNetdiskStorageProvider {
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
        let url = format!("{}/api/quota", self.api_base);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("checkfree", "1"),
                ("access_token", self.access_token.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk quota failed")
            })?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Baidu Netdisk token expired",
            ));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk quota JSON error",
            )
        })?;
        Self::check_errno(&body, "quota")?;
        Ok(vec![StorageRoot {
            id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
            name: "百度网盘".to_owned(),
            kind: "cloud_drive".to_owned(),
            read_only: false,
            quota_bytes: body.get("total").and_then(Value::as_u64),
            used_bytes: body.get("used").and_then(Value::as_u64),
        }])
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let dir = if params.parent_id.trim().is_empty() || params.parent_id == "root" {
            "/".to_owned()
        } else {
            normalize_storage_relative_path(&params.parent_id)?
        };
        let start: usize = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let limit = params.limit.unwrap_or(100).clamp(1, 1000);
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("method", "list"),
                ("dir", dir.as_str()),
                ("start", &start.to_string()),
                ("limit", &limit.to_string()),
                ("access_token", self.access_token.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk list failed")
            })?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Baidu Netdisk token expired",
            ));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk list JSON error",
            )
        })?;
        Self::check_errno(&body, "list")?;
        let entries: Vec<StorageEntry> = body
            .get("list")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Self::parse_entry).collect())
            .unwrap_or_default();
        let next_cursor = if entries.len() >= limit {
            Some((start + entries.len()).to_string())
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            parent_id: dir,
            breadcrumbs: vec![StorageBreadcrumb {
                id: "/".to_owned(),
                name: "百度网盘".to_owned(),
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let page: usize = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(1);
        let limit = params.limit.unwrap_or(50).clamp(1, 500);
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("method", "search"),
                ("key", params.query.as_str()),
                ("recursion", "1"),
                ("page", &page.to_string()),
                ("num", &limit.to_string()),
                ("access_token", self.access_token.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk search failed",
                )
            })?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Baidu Netdisk token expired",
            ));
        }
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk search JSON error",
            )
        })?;
        Self::check_errno(&body, "search")?;
        let entries: Vec<StorageEntry> = body
            .get("list")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Self::parse_entry).collect())
            .unwrap_or_default();
        let has_more = body.get("has_more").and_then(Value::as_i64).unwrap_or(0) != 0;
        Ok(StorageSearchResult {
            entries,
            has_more,
            next_cursor: if has_more {
                Some((page + 1).to_string())
            } else {
                None
            },
        })
    }

    async fn get_thumbnail(
        &self,
        _root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let (_, thumb_url) = self.resolve_fs_id(item_id).await?;
        let url = thumb_url.ok_or_else(|| {
            CoreError::not_found(
                "storage_thumbnail_not_found",
                "Thumbnail unavailable for this Baidu Netdisk item",
            )
        })?;
        let resp = self.client.get(&url).send().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk thumbnail fetch failed",
            )
        })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Baidu Netdisk thumbnail unavailable",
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
                    "Baidu Netdisk thumbnail bytes error",
                )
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
        let norm = normalize_storage_relative_path(&params.item_id)?;
        let (fs_id, _) = self.resolve_fs_id(&norm).await?;
        let url = format!("{}/rest/2.0/xpan/multimedia", self.api_base);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("method", "filemetas"),
                ("fsids", &format!("[{fs_id}]")),
                ("dlink", "1"),
                ("access_token", self.access_token.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk filemetas failed",
                )
            })?;
        let body: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk filemetas JSON error",
            )
        })?;
        Self::check_errno(&body, "filemetas")?;
        let item = body
            .get("list")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .ok_or_else(|| {
                CoreError::not_found("storage_item_not_found", "Baidu Netdisk filemeta empty")
            })?;
        let dlink = item
            .get("dlink")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("storage_upstream_unavailable", "Missing dlink")
            })?;
        let file_name = item
            .get("filename")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| norm.rsplit('/').next().map(str::to_owned));
        let size = item.get("size").and_then(Value::as_u64);
        if let Some(len) = size
            && len > params.max_bytes
        {
            return Err(CoreError::validation(
                "asset_too_large",
                format!("Remote file size {len} exceeds limit {}", params.max_bytes),
            ));
        }

        let dl_resp = self
            .client
            .get(dlink)
            .query(&[("access_token", self.access_token.as_str())])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk dlink download failed",
                )
            })?;
        if !dl_resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Baidu Netdisk download HTTP {}", dl_resp.status()),
            ));
        }
        let mime_type = dl_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_length = dl_resp.content_length().or(size);
        let stream = Box::pin(dl_resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk download stream interrupted",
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
        if safe_name.is_empty()
            || safe_name == "."
            || safe_name == ".."
            || safe_name.contains(['/', '\\', '\0'])
        {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid Baidu Netdisk file name",
            ));
        }
        let target_path = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let block_hash = hex::encode(sha2::Sha256::digest(&params.bytes));
        let block_list = json!([block_hash]).to_string();
        let rtype = if params.overwrite { "3" } else { "0" };

        // 1. Precreate
        let pre_url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let pre_resp = self
            .client
            .post(&pre_url)
            .query(&[
                ("method", "precreate"),
                ("access_token", self.access_token.as_str()),
            ])
            .form(&[
                ("path", target_path.as_str()),
                ("size", &params.bytes.len().to_string()),
                ("isdir", "0"),
                ("autoinit", "1"),
                ("rtype", rtype),
                ("block_list", block_list.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk precreate failed",
                )
            })?;
        let pre_val: Value = pre_resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk precreate JSON error",
            )
        })?;
        Self::check_errno(&pre_val, "precreate")?;
        let upload_id = pre_val
            .get("uploadid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        // 2. Single-part upload
        let up_url = format!("{}/rest/2.0/pcs/superfile2", self.upload_base);
        let up_resp = self
            .client
            .post(&up_url)
            .query(&[
                ("method", "upload"),
                ("type", "tmpfile"),
                ("path", target_path.as_str()),
                ("uploadid", upload_id.as_str()),
                ("partseq", "0"),
                ("access_token", self.access_token.as_str()),
            ])
            .body(params.bytes.clone())
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk upload failed",
                )
            })?;
        if !up_resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Baidu Netdisk upload HTTP {}", up_resp.status()),
            ));
        }

        // 3. Create
        let create_resp = self
            .client
            .post(&pre_url)
            .query(&[
                ("method", "create"),
                ("access_token", self.access_token.as_str()),
            ])
            .form(&[
                ("path", target_path.as_str()),
                ("size", &params.bytes.len().to_string()),
                ("isdir", "0"),
                ("rtype", rtype),
                ("uploadid", upload_id.as_str()),
                ("block_list", block_list.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk create failed",
                )
            })?;
        let create_val: Value = create_resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk create JSON error",
            )
        })?;
        Self::check_errno(&create_val, "create")?;

        Ok(StorageEntry {
            id: target_path.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(target_path),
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
        let safe_name = params.name.trim();
        if safe_name.is_empty() || safe_name.contains(['/', '\\', '\0']) {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid directory name",
            ));
        }
        let target_path = if parent == "/" {
            format!("/{safe_name}")
        } else {
            format!("{parent}/{safe_name}")
        };
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .post(&url)
            .query(&[
                ("method", "create"),
                ("access_token", self.access_token.as_str()),
            ])
            .form(&[
                ("path", target_path.as_str()),
                ("size", "0"),
                ("isdir", "1"),
                ("rtype", "0"),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk mkdir failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk mkdir JSON error",
            )
        })?;
        Self::check_errno(&val, "mkdir")?;
        Ok(StorageEntry {
            id: target_path.clone(),
            parent_id: Some(parent),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: safe_name.to_owned(),
            kind: StorageEntryKind::Folder,
            path: Some(target_path),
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
        let new_name = params
            .new_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| src.rsplit('/').next().unwrap_or("file"));
        let filelist = json!([{ "path": src, "dest": dst_dir, "newname": new_name }]).to_string();
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .post(&url)
            .query(&[
                ("method", "filemanager"),
                ("opera", "move"),
                ("access_token", self.access_token.as_str()),
            ])
            .form(&[("async", "0"), ("filelist", filelist.as_str())])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Baidu Netdisk move failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk move JSON error",
            )
        })?;
        Self::check_errno(&val, "move")?;
        let dst = if dst_dir == "/" {
            format!("/{new_name}")
        } else {
            format!("{dst_dir}/{new_name}")
        };
        Ok(StorageEntry {
            id: dst.clone(),
            parent_id: Some(dst_dir),
            root_id: Some(DEFAULT_STORAGE_ROOT_ID.to_owned()),
            name: new_name.to_owned(),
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
        let filelist = json!([target]).to_string();
        let url = format!("{}/rest/2.0/xpan/file", self.api_base);
        let resp = self
            .client
            .post(&url)
            .query(&[
                ("method", "filemanager"),
                ("opera", "delete"),
                ("access_token", self.access_token.as_str()),
            ])
            .form(&[("async", "0"), ("filelist", filelist.as_str())])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Baidu Netdisk delete failed",
                )
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Baidu Netdisk delete JSON error",
            )
        })?;
        Self::check_errno(&val, "delete")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::Query;
    use axum::routing::{get, post};
    use futures_util::StreamExt;
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn baidu_netdisk_mock_quota_list_download_upload_and_delete() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_dl = base.clone();

        let app = Router::new()
            .route(
                "/api/quota",
                get(|| async { axum::Json(json!({ "errno": 0, "total": 2048, "used": 512 })) }),
            )
            .route(
                "/rest/2.0/xpan/file",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("method").map(String::as_str) {
                        Some("list") => axum::Json(json!({
                            "errno": 0,
                            "list": [{
                                "fs_id": 1001,
                                "path": "/文档/合同.txt",
                                "server_filename": "合同.txt",
                                "isdir": 0,
                                "size": 12,
                                "server_mtime": 1700000000
                            }]
                        })),
                        Some("search") => axum::Json(json!({
                            "errno": 0,
                            "has_more": 0,
                            "list": [{
                                "fs_id": 1001,
                                "path": "/文档/合同.txt",
                                "server_filename": "合同.txt",
                                "isdir": 0,
                                "size": 12
                            }]
                        })),
                        _ => axum::Json(json!({ "errno": 0 })),
                    }
                })
                .post(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("method").map(String::as_str) {
                        Some("precreate") => {
                            axum::Json(json!({ "errno": 0, "uploadid": "up-bd-1" }))
                        }
                        _ => axum::Json(json!({ "errno": 0 })),
                    }
                }),
            )
            .route(
                "/rest/2.0/xpan/multimedia",
                get(move || {
                    let dl = format!("{base_dl}/dl-raw");
                    async move {
                        axum::Json(json!({
                            "errno": 0,
                            "list": [{
                                "fs_id": 1001,
                                "filename": "合同.txt",
                                "size": 12,
                                "dlink": dl
                            }]
                        }))
                    }
                }),
            )
            .route("/dl-raw", get(|| async { "BAIDU_STREAM" }))
            .route(
                "/rest/2.0/pcs/superfile2",
                post(|| async { axum::Json(json!({ "md5": "abc" })) }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider = BaiduNetdiskStorageProvider::with_bases(&base, &base, "bd-tok").unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots[0].quota_bytes, Some(2048));

        let listed = provider
            .list_entries(StorageListParams {
                parent_id: "/文档".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(listed.entries[0].name, "合同.txt");

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: None,
                item_id: "/文档/合同.txt".into(),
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
                assert_eq!(out, b"BAIDU_STREAM");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: None,
                parent_id: "/文档".into(),
                file_name: "new.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"hello".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.path.as_deref(), Some("/文档/new.txt"));
        provider
            .delete_item(StorageDeleteParams {
                root_id: None,
                item_id: "/文档/new.txt".into(),
            })
            .await
            .unwrap();
    }
}
