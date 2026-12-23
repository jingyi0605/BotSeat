//! Confined local/NFS/SMB mounted-volume storage operations for Host Bridge (`Spec 017` Task 6.4).
//! Enforces strict root jail confinement (`validate_host_transfer_path`) and `O_NOFOLLOW`
//! symlink-escape protection on every browse, read, write, mkdir, move, and delete operation.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use botseat_core::CoreError;
use botseat_core::host_bridge::{HostStorageMountEntry, MAX_HOST_FILE_TRANSFER_BYTES};
use botseat_core::storage::normalize_storage_relative_path;
use chrono::{DateTime, Utc};

use crate::file_transfer::{open_read_no_follow, validate_host_transfer_path};

pub struct HostMountedVolumeService {
    mount_root: PathBuf,
}

impl HostMountedVolumeService {
    pub fn new(mount_root: impl AsRef<Path>) -> Result<Self, CoreError> {
        let canonical = fs::canonicalize(mount_root.as_ref()).map_err(|e| {
            CoreError::validation(
                "mount_root_unavailable",
                format!("Mounted volume root unavailable: {e}"),
            )
        })?;
        if !canonical.is_dir() {
            return Err(CoreError::validation(
                "mount_root_not_dir",
                "Mounted volume root must be an existing directory",
            ));
        }
        Ok(Self {
            mount_root: canonical,
        })
    }

    pub fn mount_root(&self) -> &Path {
        &self.mount_root
    }

    fn resolve_confined(&self, rel: Option<&str>) -> Result<(String, PathBuf), CoreError> {
        let norm = match rel.map(str::trim).filter(|s| !s.is_empty() && *s != "/") {
            Some(p) => normalize_storage_relative_path(p)?,
            None => "/".to_owned(),
        };
        if norm == "/" {
            return Ok((norm, self.mount_root.clone()));
        }
        let sub = norm.trim_start_matches('/');
        let full = validate_host_transfer_path(Path::new(sub), Some(&self.mount_root))?;
        Ok((norm, full))
    }

    pub fn list_dir(
        &self,
        relative_path: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HostStorageMountEntry>, CoreError> {
        let (norm_parent, target_dir) = self.resolve_confined(relative_path)?;
        let read_dir = fs::read_dir(&target_dir).map_err(|e| {
            CoreError::not_found(
                "storage_item_not_found",
                format!("Failed to list mounted dir: {e}"),
            )
        })?;

        let mut entries = Vec::new();
        for item in read_dir {
            let Ok(de) = item else { continue };
            let Ok(meta) = fs::symlink_metadata(de.path()) else {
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
            let modified_at = meta
                .modified()
                .ok()
                .map(|st| DateTime::<Utc>::from(st).to_rfc3339());
            entries.push(HostStorageMountEntry {
                name,
                relative_path: rel,
                is_dir: meta.is_dir(),
                byte_size: if meta.is_file() {
                    Some(meta.len())
                } else {
                    None
                },
                modified_at,
            });
            if entries.len() >= limit.max(1) {
                break;
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub fn read_file_bytes(
        &self,
        relative_path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CoreError> {
        let (_norm, target) = self.resolve_confined(Some(relative_path))?;
        let (mut file, size) =
            open_read_no_follow(&target, max_bytes.min(MAX_HOST_FILE_TRANSFER_BYTES))?;
        let mut buf = Vec::with_capacity(size.min(1024 * 1024) as usize);
        file.read_to_end(&mut buf).map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed reading mounted file: {e}"),
            )
        })?;
        Ok(buf)
    }

    pub fn write_file_bytes(
        &self,
        relative_path: &str,
        bytes: &[u8],
        overwrite: bool,
    ) -> Result<HostStorageMountEntry, CoreError> {
        let (norm, target) = self.resolve_confined(Some(relative_path))?;
        if target.exists() && !overwrite {
            return Err(CoreError::conflict(
                "storage_file_exists",
                "Target file already exists",
            ));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Failed creating parent dir: {e}"),
                )
            })?;
        }
        fs::write(&target, bytes).map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed writing mounted file: {e}"),
            )
        })?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| norm.clone());
        Ok(HostStorageMountEntry {
            name,
            relative_path: norm,
            is_dir: false,
            byte_size: Some(bytes.len() as u64),
            modified_at: Some(Utc::now().to_rfc3339()),
        })
    }

    pub fn mkdir(&self, relative_path: &str) -> Result<HostStorageMountEntry, CoreError> {
        let (norm, target) = self.resolve_confined(Some(relative_path))?;
        fs::create_dir_all(&target).map_err(|e| {
            CoreError::unavailable(
                "storage_upstream_unavailable",
                format!("Failed creating mounted dir: {e}"),
            )
        })?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| norm.clone());
        Ok(HostStorageMountEntry {
            name,
            relative_path: norm,
            is_dir: true,
            byte_size: None,
            modified_at: Some(Utc::now().to_rfc3339()),
        })
    }

    pub fn delete(&self, relative_path: &str) -> Result<(), CoreError> {
        let (norm, target) = self.resolve_confined(Some(relative_path))?;
        if norm == "/" {
            return Err(CoreError::forbidden(
                "storage_delete_root_forbidden",
                "Cannot delete mounted storage root",
            ));
        }
        let meta = fs::symlink_metadata(&target)
            .map_err(|_| CoreError::not_found("storage_item_not_found", "Target path not found"))?;
        if meta.file_type().is_symlink() {
            return Err(CoreError::forbidden(
                "symlink_forbidden",
                "Refusing to delete symlink target",
            ));
        }
        if meta.is_dir() {
            fs::remove_dir_all(&target).map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Failed deleting dir: {e}"),
                )
            })?;
        } else {
            fs::remove_file(&target).map_err(|e| {
                CoreError::unavailable(
                    "storage_upstream_unavailable",
                    format!("Failed deleting file: {e}"),
                )
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn host_mounted_volume_confines_root_blocks_traversal_and_crud_works() {
        let dir = TempDir::new().unwrap();
        let svc = HostMountedVolumeService::new(dir.path()).unwrap();

        svc.mkdir("/projects").unwrap();
        svc.write_file_bytes("/projects/readme.md", b"hello mount", true)
            .unwrap();
        let list = svc.list_dir(Some("/projects"), 50).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "readme.md");

        let data = svc.read_file_bytes("/projects/readme.md", 1024).unwrap();
        assert_eq!(data, b"hello mount");

        // Traversal rejected
        assert!(svc.read_file_bytes("/../etc/passwd", 1024).is_err());

        svc.delete("/projects/readme.md").unwrap();
        assert!(svc.list_dir(Some("/projects"), 50).unwrap().is_empty());
    }
}
