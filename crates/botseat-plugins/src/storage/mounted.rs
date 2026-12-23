//! Confined mounted-directory `StorageProvider` shared by `nfs-nas` and `smb-nas`
//! for OS-mounted or Docker-bind-mounted LAN volumes (`Spec 017` Task 6.4).
//! Strictly jails every path inside configured root(s), refuses symlinks, and streams file reads.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::storage::{
    DEFAULT_STORAGE_ROOT_ID, StorageAncestors, StorageBreadcrumb, StorageCapabilities,
    StorageEntry, StorageEntryKind, StorageListResult, StorageRoot, StorageSearchResult,
    normalize_storage_relative_path,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::stream;
use tokio::io::AsyncReadExt;

use crate::storage::{
    StorageDeleteParams, StorageFetchParams, StorageFileTransferSource, StorageListParams,
    StorageMkdirParams, StorageMoveParams, StorageProvider, StorageSearchParams,
    StorageWriteParams,
};

#[derive(Debug, Clone)]
pub struct MountedRootSpec {
    pub id: String,
    pub name: String,
    pub local_path: PathBuf,
    pub read_only: bool,
}

pub struct MountedDirStorageProvider {
    roots: Vec<MountedRootSpec>,
    kind_label: String,
}

impl MountedDirStorageProvider {
    pub fn single(
        local_path: impl AsRef<Path>,
        name: impl Into<String>,
        kind_label: impl Into<String>,
        read_only: bool,
    ) -> Result<Self, CoreError> {
        let canonical = std::fs::canonicalize(local_path.as_ref()).map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!(
                    "Mounted storage path '{}' is unavailable: {e}",
                    local_path.as_ref().display()
                ),
            )
        })?;
        if !canonical.is_dir() {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "Mounted storage root must be an existing directory",
            ));
        }
        Ok(Self {
            roots: vec![MountedRootSpec {
                id: DEFAULT_STORAGE_ROOT_ID.to_owned(),
                name: name.into(),
                local_path: canonical,
                read_only,
            }],
            kind_label: kind_label.into(),
        })
    }

    pub fn multi(
        specs: Vec<MountedRootSpec>,
        kind_label: impl Into<String>,
    ) -> Result<Self, CoreError> {
        if specs.is_empty() {
            return Err(CoreError::validation(
                "storage_path_invalid",
                "At least one mounted root directory is required",
            ));
        }
        let mut validated = Vec::with_capacity(specs.len());
        for s in specs {
            let canonical = std::fs::canonicalize(&s.local_path).map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Mounted root '{}' unavailable: {e}", s.local_path.display()),
                )
            })?;
            if !canonical.is_dir() {
                return Err(CoreError::validation(
                    "storage_path_invalid",
                    format!("Mounted root '{}' is not a directory", s.name),
                ));
            }
            validated.push(MountedRootSpec {
                local_path: canonical,
                ..s
            });
        }
        Ok(Self {
            roots: validated,
            kind_label: kind_label.into(),
        })
    }

    fn resolve_root(&self, root_id: Option<&str>) -> Result<&MountedRootSpec, CoreError> {
        if let Some(rid) = root_id.filter(|s| !s.is_empty()) {
            if let Some(found) = self.roots.iter().find(|r| r.id == rid) {
                return Ok(found);
            }
            if rid != DEFAULT_STORAGE_ROOT_ID {
                return Err(CoreError::not_found(
                    "storage_root_not_found",
                    format!("Mounted root '{rid}' not configured"),
                ));
            }
        }
        self.roots.first().ok_or_else(|| {
            CoreError::not_found(
                "storage_root_not_found",
                "No mounted storage roots configured",
            )
        })
    }

    fn resolve_confined(
        &self,
        root_id: Option<&str>,
        rel_path: Option<&str>,
    ) -> Result<(&MountedRootSpec, String, PathBuf), CoreError> {
        let root = self.resolve_root(root_id)?;
        let norm = match rel_path
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "/")
        {
            Some(p) => normalize_storage_relative_path(p)?,
            None => "/".to_owned(),
        };
        if norm == "/" {
            return Ok((root, norm, root.local_path.clone()));
        }
        let candidate = root.local_path.join(norm.trim_start_matches('/'));
        if let Some(parent) = candidate.parent()
            && parent.exists()
        {
            let cp = std::fs::canonicalize(parent).map_err(|e| {
                CoreError::forbidden(
                    "storage_path_invalid",
                    format!("Parent dir unavailable: {e}"),
                )
            })?;
            if !cp.starts_with(&root.local_path) {
                return Err(CoreError::forbidden(
                    "storage_path_invalid",
                    "Path escapes mounted storage root",
                ));
            }
        }
        if candidate.exists() {
            let meta = std::fs::symlink_metadata(&candidate).map_err(|e| {
                CoreError::unavailable("storage_upstream_unavailable", e.to_string())
            })?;
            if meta.file_type().is_symlink() {
                return Err(CoreError::forbidden(
                    "storage_path_invalid",
                    "Symlink targets are forbidden",
                ));
            }
            let canon = std::fs::canonicalize(&candidate).map_err(|e| {
                CoreError::unavailable("storage_upstream_unavailable", e.to_string())
            })?;
            if !canon.starts_with(&root.local_path) {
                return Err(CoreError::forbidden(
                    "storage_path_invalid",
                    "Path escapes mounted storage root",
                ));
            }
        }
        Ok((root, norm, candidate))
    }

    fn metadata_to_entry(
        root_id: &str,
        rel_path: String,
        meta: &std::fs::Metadata,
        read_only: bool,
    ) -> StorageEntry {
        let name = rel_path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&rel_path)
            .to_owned();
        let parent_id = rel_path.rsplit_once('/').map(|(p, _)| {
            if p.is_empty() {
                "/".to_owned()
            } else {
                p.to_owned()
            }
        });
        let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);
        let is_dir = meta.is_dir();
        StorageEntry {
            id: rel_path.clone(),
            parent_id,
            root_id: Some(root_id.to_owned()),
            name,
            kind: if is_dir {
                StorageEntryKind::Folder
            } else {
                StorageEntryKind::File
            },
            path: Some(rel_path),
            size_bytes: if meta.is_file() {
                Some(meta.len())
            } else {
                None
            },
            mime_type: None,
            modified_at,
            etag: None,
            has_thumbnail: false,
            selectable: !is_dir,
            read_only,
            export_formats: Vec::new(),
        }
    }
}

#[async_trait]
impl StorageProvider for MountedDirStorageProvider {
    fn capabilities(&self) -> StorageCapabilities {
        let any_writable = self.roots.iter().any(|r| !r.read_only);
        StorageCapabilities {
            multi_root: self.roots.len() > 1,
            search: true,
            thumbnails: false,
            cursor_pagination: true,
            export_formats: false,
            writable: any_writable,
            supports_move: any_writable,
            supports_delete: any_writable,
            scoped_directory_grant: true,
        }
    }

    async fn list_roots(&self) -> Result<Vec<StorageRoot>, CoreError> {
        Ok(self
            .roots
            .iter()
            .map(|r| StorageRoot {
                id: r.id.clone(),
                name: r.name.clone(),
                kind: self.kind_label.clone(),
                read_only: r.read_only,
                quota_bytes: None,
                used_bytes: None,
            })
            .collect())
    }

    async fn list_entries(
        &self,
        params: StorageListParams,
    ) -> Result<StorageListResult, CoreError> {
        let (root, norm_parent, dir_path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&params.parent_id))?;
        let root_id = root.id.clone();
        let ro = root.read_only;
        let limit = params.limit.unwrap_or(200).clamp(1, 500);
        let offset = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);

        let mut all = Vec::new();
        let mut rd = tokio::fs::read_dir(&dir_path).await.map_err(|e| {
            CoreError::not_found(
                "storage_item_not_found",
                format!("Failed to read directory: {e}"),
            )
        })?;
        while let Some(de) = rd
            .next_entry()
            .await
            .map_err(|e| CoreError::unavailable("storage_upstream_unavailable", e.to_string()))?
        {
            let Ok(meta) = tokio::fs::symlink_metadata(de.path()).await else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = de.file_name().to_string_lossy().into_owned();
            let rel = if norm_parent == "/" {
                format!("/{name}")
            } else {
                format!("{norm_parent}/{name}")
            };
            all.push(Self::metadata_to_entry(&root_id, rel, &meta, ro));
        }
        all.sort_by(|a, b| a.name.cmp(&b.name));
        let total = all.len();
        let page: Vec<StorageEntry> = all.into_iter().skip(offset).take(limit).collect();
        let next_cursor = if offset + page.len() < total {
            Some((offset + page.len()).to_string())
        } else {
            None
        };
        Ok(StorageListResult {
            root_id: Some(root_id),
            parent_id: norm_parent,
            breadcrumbs: vec![StorageBreadcrumb {
                id: "/".to_owned(),
                name: root.name.clone(),
            }],
            entries: page,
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
        let entries = listed
            .entries
            .into_iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&needle))
            .collect();
        Ok(StorageSearchResult {
            entries,
            has_more: listed.has_more,
            next_cursor: listed.next_cursor,
        })
    }

    async fn resolve_ancestors(
        &self,
        root_id: Option<&str>,
        item_id: &str,
    ) -> Result<StorageAncestors, CoreError> {
        let (root, norm, _path) = self.resolve_confined(root_id, Some(item_id))?;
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
            root_id: root.id.clone(),
            path: Some(norm),
            ancestor_folder_ids: ancestors,
        })
    }

    async fn fetch_file(
        &self,
        params: StorageFetchParams,
    ) -> Result<StorageFileTransferSource, CoreError> {
        let (_root, norm, path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&params.item_id))?;
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| CoreError::not_found("storage_item_not_found", "File not found"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(CoreError::forbidden(
                "storage_path_invalid",
                "Target must be a regular non-symlink file",
            ));
        }
        let file = tokio::fs::File::open(&path).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed opening file: {e}"),
            )
        })?;
        let content_length = Some(meta.len());
        let file_name = norm
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_owned();
        let byte_stream = Box::pin(stream::unfold(file, |mut f| async move {
            let mut buf = vec![0u8; 64 * 1024];
            match f.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(Bytes::from(buf)), f))
                }
                Err(e) => Some((
                    Err(CoreError::unavailable(
                        "storage_upstream_unavailable",
                        format!("Mounted read error: {e}"),
                    )),
                    f,
                )),
            }
        }));
        Ok(StorageFileTransferSource::ByteStream {
            stream: byte_stream,
            content_length,
            mime_type: Some("application/octet-stream".to_owned()),
            file_name: Some(file_name),
        })
    }

    async fn write_file(&self, params: StorageWriteParams) -> Result<StorageEntry, CoreError> {
        let parent_str = params.parent_id.trim();
        let target_rel = if parent_str == "/" || parent_str.is_empty() {
            format!("/{}", params.file_name)
        } else {
            format!("{}/{}", parent_str.trim_end_matches('/'), params.file_name)
        };
        let (root, norm, path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&target_rel))?;
        if root.read_only {
            return Err(CoreError::forbidden(
                "storage_root_readonly",
                "Mounted storage root is read-only",
            ));
        }
        if path.exists() && !params.overwrite {
            return Err(CoreError::conflict(
                "storage_file_exists",
                "Target file already exists",
            ));
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                CoreError::unavailable("storage_upstream_unavailable", e.to_string())
            })?;
        }
        tokio::fs::write(&path, &params.bytes).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed writing file: {e}"),
            )
        })?;
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| CoreError::unavailable("storage_upstream_unavailable", e.to_string()))?;
        Ok(Self::metadata_to_entry(
            &root.id,
            norm,
            &meta,
            root.read_only,
        ))
    }

    async fn mkdir(&self, params: StorageMkdirParams) -> Result<StorageEntry, CoreError> {
        let parent_str = params.parent_id.trim();
        let target_rel = if parent_str == "/" || parent_str.is_empty() {
            format!("/{}", params.name)
        } else {
            format!("{}/{}", parent_str.trim_end_matches('/'), params.name)
        };
        let (root, norm, path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&target_rel))?;
        if root.read_only {
            return Err(CoreError::forbidden(
                "storage_root_readonly",
                "Mounted storage root is read-only",
            ));
        }
        tokio::fs::create_dir_all(&path)
            .await
            .map_err(|e| CoreError::unavailable("storage_upstream_unavailable", e.to_string()))?;
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| CoreError::unavailable("storage_upstream_unavailable", e.to_string()))?;
        Ok(Self::metadata_to_entry(
            &root.id,
            norm,
            &meta,
            root.read_only,
        ))
    }

    async fn move_item(&self, params: StorageMoveParams) -> Result<StorageEntry, CoreError> {
        let (src_root, src_norm, src_path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&params.item_id))?;
        if src_root.read_only {
            return Err(CoreError::forbidden(
                "storage_root_readonly",
                "Source root is read-only",
            ));
        }
        let dst_parent = params.target_parent_id.trim();
        let file_name = params
            .new_name
            .unwrap_or_else(|| src_norm.rsplit('/').next().unwrap_or("item").to_owned());
        let dst_rel = if dst_parent == "/" || dst_parent.is_empty() {
            format!("/{file_name}")
        } else {
            format!("{}/{file_name}", dst_parent.trim_end_matches('/'))
        };
        let (dst_root, dst_norm, dst_path) = self.resolve_confined(
            params
                .target_root_id
                .as_deref()
                .or(params.root_id.as_deref()),
            Some(&dst_rel),
        )?;
        if dst_root.read_only {
            return Err(CoreError::forbidden(
                "storage_root_readonly",
                "Destination root is read-only",
            ));
        }
        tokio::fs::rename(&src_path, &dst_path).await.map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed moving entry: {e}"),
            )
        })?;
        let meta = tokio::fs::metadata(&dst_path)
            .await
            .map_err(|e| CoreError::unavailable("storage_upstream_unavailable", e.to_string()))?;
        Ok(Self::metadata_to_entry(
            &dst_root.id,
            dst_norm,
            &meta,
            dst_root.read_only,
        ))
    }

    async fn delete_item(&self, params: StorageDeleteParams) -> Result<(), CoreError> {
        let (root, norm, path) =
            self.resolve_confined(params.root_id.as_deref(), Some(&params.item_id))?;
        if root.read_only || norm == "/" {
            return Err(CoreError::forbidden(
                "storage_root_readonly",
                "Cannot delete mounted root or read-only entry",
            ));
        }
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| CoreError::not_found("storage_item_not_found", "Entry not found"))?;
        if meta.is_dir() {
            tokio::fs::remove_dir_all(&path).await.map_err(|e| {
                CoreError::unavailable("storage_upstream_unavailable", e.to_string())
            })?;
        } else {
            tokio::fs::remove_file(&path).await.map_err(|e| {
                CoreError::unavailable("storage_upstream_unavailable", e.to_string())
            })?;
        }
        Ok(())
    }
}
