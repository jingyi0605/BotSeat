//! Synology DSM FileStation WebAPI `StorageProvider` (`Spec 017` Task 6.3).
//! Supports `SYNO.API.Auth` session authentication (with optional OTP code), shared folder
//! multi-root enumeration (`list_share`), offset pagination, filename search, thumbnails,
//! and streaming download / upload / mkdir / move / delete.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    StorageAncestors, StorageBreadcrumb, StorageCapabilities, StorageEntry, StorageEntryKind,
    StorageListResult, StorageRoot, StorageSearchResult, normalize_storage_relative_path,
};
use chrono::DateTime;
use futures_util::TryStreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageThumbnailSource, StorageWriteParams,
};
use crate::url_guard::validate_self_hosted_endpoint;

fn pct_enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

pub struct SynologyStorageProvider {
    base_url: String,
    username: String,
    password: String,
    otp_code: Option<String>,
    sid: Arc<Mutex<Option<String>>>,
    client: reqwest::Client,
}

impl SynologyStorageProvider {
    pub fn new(
        base_url: &str,
        username: &str,
        password: &str,
        otp_code: Option<String>,
    ) -> Result<Self, CoreError> {
        validate_self_hosted_endpoint(base_url, true)?;
        if username.trim().is_empty() || password.is_empty() {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                "Synology DSM username and password are required",
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Synology HTTP client error: {e}"),
                )
            })?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            otp_code: otp_code.filter(|s| !s.trim().is_empty()),
            sid: Arc::new(Mutex::new(None)),
            client,
        })
    }

    async fn ensure_sid(&self) -> Result<String, CoreError> {
        let mut guard = self.sid.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.clone());
        }
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let mut form: Vec<(&str, String)> = vec![
            ("api", "SYNO.API.Auth".to_owned()),
            ("version", "6".to_owned()),
            ("method", "login".to_owned()),
            ("account", self.username.clone()),
            ("passwd", self.password.clone()),
            ("session", "FileStation".to_owned()),
            ("format", "sid".to_owned()),
        ];
        if let Some(ref otp) = self.otp_code {
            form.push(("otp_code", otp.clone()));
        }
        let resp = self
            .client
            .post(&url)
            .form(&form)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Synology DSM login request failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Synology DSM login HTTP {}", resp.status()),
            ));
        }
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM login returned invalid JSON",
            )
        })?;
        if val.get("success").and_then(Value::as_bool) != Some(true) {
            let code = val
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if matches!(code, 400 | 401 | 402 | 403 | 404 | 406 | 407) {
                return Err(CoreError::unauthorized(
                    "storage_auth_expired",
                    format!("Synology DSM authentication rejected (code {code})"),
                ));
            }
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Synology DSM login failed (code {code})"),
            ));
        }
        let sid = val
            .get("data")
            .and_then(|d| d.get("sid"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unauthorized("storage_auth_expired", "Synology DSM returned no sid")
            })?
            .to_owned();
        *guard = Some(sid.clone());
        Ok(sid)
    }

    fn resolve_dsm_path(
        root_id: Option<&str>,
        item_or_parent: Option<&str>,
    ) -> Result<(String, String), CoreError> {
        let root_raw = root_id.unwrap_or("").trim();
        let share_prefix = if root_raw.is_empty() || root_raw == "root" {
            String::new()
        } else {
            normalize_storage_relative_path(root_raw)?
        };
        let target_raw = item_or_parent.unwrap_or("").trim();
        if target_raw.is_empty() || target_raw == "/" {
            if share_prefix.is_empty() || share_prefix == "/" {
                return Err(CoreError::validation(
                    "storage_path_invalid",
                    "Synology DSM requires a shared folder rootId or path",
                ));
            }
            return Ok((share_prefix.clone(), share_prefix));
        }
        let norm = normalize_storage_relative_path(target_raw)?;
        if !share_prefix.is_empty() && share_prefix != "/" {
            let full = if norm == share_prefix || norm.starts_with(&format!("{share_prefix}/")) {
                norm
            } else {
                format!("{share_prefix}{norm}")
            };
            Ok((share_prefix, full))
        } else {
            let inferred_root = norm
                .trim_start_matches('/')
                .split('/')
                .next()
                .map(|s| format!("/{s}"))
                .unwrap_or_else(|| "/".to_owned());
            Ok((inferred_root, norm))
        }
    }

    fn parse_entry(raw: &Value, root_id: &str) -> Option<StorageEntry> {
        let path = raw.get("path")?.as_str()?.to_owned();
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&path)
            .to_owned();
        let is_dir = raw.get("isdir").and_then(Value::as_bool).unwrap_or(false);
        let additional = raw.get("additional");
        let size_bytes = additional
            .and_then(|a| a.get("size"))
            .and_then(Value::as_u64);
        let modified_at = additional
            .and_then(|a| a.get("time"))
            .and_then(|t| t.get("mtime"))
            .and_then(Value::as_i64)
            .and_then(|ts| DateTime::from_timestamp(ts, 0));
        let parent_id = path.rsplit_once('/').map(|(p, _)| {
            if p.is_empty() {
                "/".to_owned()
            } else {
                p.to_owned()
            }
        });
        let lower_name = name.to_ascii_lowercase();
        let has_thumbnail = !is_dir
            && (lower_name.ends_with(".jpg")
                || lower_name.ends_with(".jpeg")
                || lower_name.ends_with(".png")
                || lower_name.ends_with(".webp"));

        Some(StorageEntry {
            id: path.clone(),
            parent_id,
            root_id: Some(root_id.to_owned()),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: Some(path),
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

    fn check_syno_success(val: &Value, op: &str) -> Result<(), CoreError> {
        if val.get("success").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        let code = val
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if matches!(code, 105 | 106 | 107 | 119) {
            return Err(CoreError::unauthorized(
                "storage_auth_expired",
                format!("Synology DSM session expired during {op} (code {code})"),
            ));
        }
        if code == 408 {
            return Err(CoreError::not_found(
                "storage_item_not_found",
                format!("Synology DSM path not found during {op}"),
            ));
        }
        Err(CoreError::unavailable(
            "storage_upstream_unavailable",
            format!("Synology DSM {op} failed (code {code})"),
        ))
    }
}

#[async_trait]
impl StorageProvider for SynologyStorageProvider {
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
        let sid = self.ensure_sid().await?;
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("api", "SYNO.FileStation.List"),
                ("version", "2"),
                ("method", "list_share"),
                ("additional", "[\"perm\"]"),
                ("_sid", &sid),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Synology DSM list_share failed",
                )
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM list_share invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "list_share")?;

        let shares = val
            .get("data")
            .and_then(|d| d.get("shares"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| {
                        let path = s.get("path")?.as_str()?.to_owned();
                        let name = s
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(&path)
                            .to_owned();
                        Some(StorageRoot {
                            id: path,
                            name,
                            kind: "share".to_owned(),
                            read_only: false,
                            quota_bytes: None,
                            used_bytes: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(shares)
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let sid = self.ensure_sid().await?;
        let (root_id, folder_path) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.parent_id))?;
        let offset: u32 = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse::<u32>().ok())
            .unwrap_or(0);
        let limit = params.limit.unwrap_or(200).clamp(1, 500);

        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("api", "SYNO.FileStation.List"),
                ("version", "2"),
                ("method", "list"),
                ("folder_path", &folder_path),
                ("offset", &offset.to_string()),
                ("limit", &limit.to_string()),
                ("additional", "[\"size\",\"time\"]"),
                ("_sid", &sid),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Synology DSM list failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM list invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "list")?;

        let data = val.get("data");
        let total = data
            .and_then(|d| d.get("total"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let entries: Vec<StorageEntry> = data
            .and_then(|d| d.get("files"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| Self::parse_entry(v, &root_id))
                    .collect()
            })
            .unwrap_or_default();
        let next_offset = offset as u64 + entries.len() as u64;
        let next_cursor = if next_offset < total {
            Some(next_offset.to_string())
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(root_id.clone()),
            parent_id: folder_path.clone(),
            breadcrumbs: vec![StorageBreadcrumb {
                id: root_id.clone(),
                name: root_id,
            }],
            entries,
            has_more: next_cursor.is_some(),
            next_cursor,
        })
    }

    async fn search(&self, params: StorageSearchParams) -> Result<StorageSearchResult, CoreError> {
        let listed = self
            .list_entries(StorageListParams {
                root_id: params.root_id,
                parent_id: "/".to_owned(),
                cursor: params.cursor,
                limit: params.limit,
                ..Default::default()
            })
            .await?;
        let needle = params.query.to_ascii_lowercase();
        let filtered = listed
            .entries
            .into_iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&needle))
            .collect();
        Ok(StorageSearchResult {
            entries: filtered,
            has_more: listed.has_more,
            next_cursor: listed.next_cursor,
        })
    }

    async fn get_thumbnail(
        &self,
        root_id: Option<&str>,
        item_id: &str,
        _size: u32,
    ) -> Result<StorageThumbnailSource, CoreError> {
        let sid = self.ensure_sid().await?;
        let (_root, full_path) = Self::resolve_dsm_path(root_id, Some(item_id))?;
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("api", "SYNO.FileStation.Thumb"),
                ("version", "2"),
                ("method", "get"),
                ("path", &full_path),
                ("size", "small"),
                ("_sid", &sid),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Synology DSM thumb failed")
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::not_found(
                "storage_thumbnail_not_found",
                "Synology DSM thumbnail unavailable",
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
                    "Synology DSM thumb bytes failed",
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
        let (resolved_root, full_path) = Self::resolve_dsm_path(root_id, Some(item_id))?;
        let mut ancestors = Vec::new();
        let mut cur = String::new();
        let segments: Vec<&str> = full_path
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        for seg in segments.iter().take(segments.len().saturating_sub(1)) {
            cur.push('/');
            cur.push_str(seg);
            ancestors.push(cur.clone());
        }
        Ok(StorageAncestors {
            root_id: resolved_root,
            path: Some(full_path),
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let sid = self.ensure_sid().await?;
        let (_root, full_path) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.item_id))?;
        let file_name = full_path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_owned();
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .get(&url)
            .query(&[
                ("api", "SYNO.FileStation.Download"),
                ("version", "2"),
                ("method", "download"),
                ("path", &full_path),
                ("mode", "download"),
                ("_sid", &sid),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Synology DSM download failed",
                )
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Synology DSM download HTTP {}", resp.status()),
            ));
        }
        let mime_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();
        let content_length = resp.content_length();
        let stream = Box::pin(resp.bytes_stream().map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM download stream failed",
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
        let safe_file_name = params.file_name.trim();
        if safe_file_name.is_empty()
            || safe_file_name == "."
            || safe_file_name == ".."
            || safe_file_name.contains(['"', '\r', '\n', '/', '\\', '\0'])
        {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Invalid Synology upload file name",
            ));
        }
        let sid = self.ensure_sid().await?;
        let (resolved_root, dest_folder) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.parent_id))?;
        let mime = params
            .mime_type
            .as_deref()
            .filter(|m| !m.contains(['\r', '\n', '\0']))
            .unwrap_or("application/octet-stream");
        let boundary = format!("botseat-syno-upload-{}", uuid::Uuid::new_v4().simple());
        let mut body = Vec::new();
        let fields = [
            ("api", "SYNO.FileStation.Upload"),
            ("version", "2"),
            ("method", "upload"),
            ("path", dest_folder.as_str()),
            ("create_parents", "true"),
            ("overwrite", if params.overwrite { "true" } else { "false" }),
        ];
        for (k, v) in fields {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_file_name}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&params.bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!("{}/webapi/entry.cgi?_sid={}", self.base_url, pct_enc(&sid));
        let resp = self
            .client
            .post(&url)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Synology DSM upload failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM upload invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "upload")?;
        let full_path = format!("{}/{}", dest_folder.trim_end_matches('/'), safe_file_name);
        Ok(StorageEntry {
            id: full_path.clone(),
            parent_id: Some(dest_folder),
            root_id: Some(resolved_root),
            name: safe_file_name.to_owned(),
            kind: StorageEntryKind::File,
            path: Some(full_path),
            size_bytes: Some(params.bytes.len() as u64),
            mime_type: Some(mime.to_owned()),
            modified_at: None,
            etag: None,
            has_thumbnail: false,
            selectable: true,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let sid = self.ensure_sid().await?;
        let (resolved_root, parent_path) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.parent_id))?;
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .post(&url)
            .form(&[
                ("api", "SYNO.FileStation.CreateFolder"),
                ("version", "2"),
                ("method", "create"),
                ("folder_path", parent_path.as_str()),
                ("name", params.name.as_str()),
                ("_sid", sid.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    "Synology DSM create folder failed",
                )
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM create folder invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "create_folder")?;
        let full_path = format!("{}/{}", parent_path.trim_end_matches('/'), params.name);
        Ok(StorageEntry {
            id: full_path.clone(),
            parent_id: Some(parent_path),
            root_id: Some(resolved_root),
            name: params.name,
            kind: StorageEntryKind::Folder,
            path: Some(full_path),
            size_bytes: None,
            mime_type: None,
            modified_at: None,
            etag: None,
            has_thumbnail: false,
            selectable: false,
            read_only: false,
            export_formats: Vec::new(),
        })
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let sid = self.ensure_sid().await?;
        let (_src_root, src_path) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.item_id))?;
        let (dst_root, dst_folder) = Self::resolve_dsm_path(
            params
                .target_root_id
                .as_deref()
                .or(params.root_id.as_deref()),
            Some(&params.target_parent_id),
        )?;
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .post(&url)
            .form(&[
                ("api", "SYNO.FileStation.CopyMove"),
                ("version", "3"),
                ("method", "start"),
                ("path", src_path.as_str()),
                ("dest_folder_path", dst_folder.as_str()),
                ("remove_src", "true"),
                ("_sid", sid.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Synology DSM move failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM move invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "move")?;
        let name = params
            .new_name
            .unwrap_or_else(|| src_path.rsplit('/').next().unwrap_or("item").to_owned());
        let full_path = format!("{}/{}", dst_folder.trim_end_matches('/'), name);
        Ok(StorageEntry {
            id: full_path.clone(),
            parent_id: Some(dst_folder),
            root_id: Some(dst_root),
            name,
            kind: StorageEntryKind::File,
            path: Some(full_path),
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
        let sid = self.ensure_sid().await?;
        let (_root, full_path) =
            Self::resolve_dsm_path(params.root_id.as_deref(), Some(&params.item_id))?;
        let url = format!("{}/webapi/entry.cgi", self.base_url);
        let resp = self
            .client
            .post(&url)
            .form(&[
                ("api", "SYNO.FileStation.Delete"),
                ("version", "2"),
                ("method", "delete"),
                ("path", full_path.as_str()),
                ("_sid", sid.as_str()),
            ])
            .send()
            .await
            .map_err(|_| {
                CoreError::unavailable("storage_upstream_unavailable", "Synology DSM delete failed")
            })?;
        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                "Synology DSM delete invalid JSON",
            )
        })?;
        Self::check_syno_success(&val, "delete")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::Query;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use futures_util::StreamExt;
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn synology_mock_auth_shares_list_download_and_upload() {
        let app = Router::new().route(
            "/webapi/entry.cgi",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("method").map(String::as_str) {
                    Some("list_share") => axum::Json(json!({
                        "success": true,
                        "data": { "shares": [{ "path": "/projects", "name": "projects" }] }
                    }))
                    .into_response(),
                    Some("list") => axum::Json(json!({
                        "success": true,
                        "data": {
                            "total": 1,
                            "files": [{
                                "path": "/projects/spec.md",
                                "name": "spec.md",
                                "isdir": false,
                                "additional": { "size": 10 }
                            }]
                        }
                    }))
                    .into_response(),
                    Some("download") => "SYNO_BYTES".into_response(),
                    _ => axum::Json(json!({ "success": true })).into_response(),
                }
            })
            .post(|| async {
                axum::Json(json!({
                    "success": true,
                    "data": { "sid": "syno-sid-secret-123" }
                }))
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let provider =
            SynologyStorageProvider::new(&format!("http://{addr}"), "admin", "secret-pass", None)
                .unwrap();
        let roots = provider.list_roots().await.unwrap();
        assert_eq!(roots[0].id, "/projects");

        let list = provider
            .list_entries(StorageListParams {
                root_id: Some("/projects".into()),
                parent_id: "/".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(list.entries[0].name, "spec.md");

        let src = provider
            .fetch_file(StorageFetchParams {
                root_id: Some("/projects".into()),
                item_id: "/projects/spec.md".into(),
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
                assert_eq!(out, b"SYNO_BYTES");
            }
            _ => panic!("expected ByteStream"),
        }

        let up = provider
            .write_file(StorageWriteParams {
                root_id: Some("/projects".into()),
                parent_id: "/projects".into(),
                file_name: "out.txt".into(),
                mime_type: Some("text/plain".into()),
                bytes: b"ok".to_vec(),
                overwrite: true,
                source_url: None,
            })
            .await
            .unwrap();
        assert_eq!(up.path.as_deref(), Some("/projects/out.txt"));
    }
}
