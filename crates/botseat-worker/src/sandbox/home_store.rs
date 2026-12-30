//! Portable, cache-excluded workspace persistence (`AgentHomeStore`, 2026-12-22 architecture).
//!
//! Persists bot workspaces across cloud sandbox suspend/rebuild/migration while excluding
//! heavy transient caches (`node_modules`, `.venv`, `.cache`, Chromium `GPUCache`/`Code Cache`,
//! etc.). Uses an extensible `HomeStoreBackend` trait (local persistent volume by default,
//! S3/R2 encrypted object storage extension point).

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use botseat_core::CoreError;
use botseat_core::sandbox::{WorkspaceCheckpoint, is_excluded_workspace_path};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tar::{Archive, Builder};

/// Pluggable storage backend for `AgentHomeStore` (local volume today; S3/R2 ready).
pub trait HomeStoreBackend: Send + Sync {
    fn put_archive(&self, key: &str, bytes: &[u8]) -> Result<(), CoreError>;
    fn get_archive(&self, key: &str) -> Result<Option<Vec<u8>>, CoreError>;
    fn delete_archive(&self, key: &str) -> Result<(), CoreError>;
}

/// Default local-volume backend storing `.tar.gz` workspace archives atomically on disk.
pub struct LocalVolumeHomeBackend {
    root: PathBuf,
}

impl LocalVolumeHomeBackend {
    pub fn new(root: PathBuf) -> Result<Self, CoreError> {
        fs::create_dir_all(&root).map_err(|e| {
            CoreError::unavailable(
                "home_store_init_failed",
                format!(
                    "Failed to create AgentHomeStore root '{}': {e}",
                    root.display()
                ),
            )
        })?;
        Ok(Self { root })
    }

    fn key_path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
}

impl HomeStoreBackend for LocalVolumeHomeBackend {
    fn put_archive(&self, key: &str, bytes: &[u8]) -> Result<(), CoreError> {
        let target = self.key_path(key);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
        }
        let tmp = target.with_extension(format!("tmp.{}", uuid::Uuid::now_v7()));
        {
            let mut f = File::create(&tmp)
                .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
            f.write_all(bytes)
                .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
            f.sync_all()
                .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
        }
        fs::rename(&tmp, &target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            CoreError::unavailable("home_store_io", e.to_string())
        })?;
        Ok(())
    }

    fn get_archive(&self, key: &str) -> Result<Option<Vec<u8>>, CoreError> {
        let target = self.key_path(key);
        if !target.is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        File::open(&target)
            .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?
            .read_to_end(&mut bytes)
            .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
        Ok(Some(bytes))
    }

    fn delete_archive(&self, key: &str) -> Result<(), CoreError> {
        let target = self.key_path(key);
        if target.exists() {
            fs::remove_file(&target)
                .map_err(|e| CoreError::unavailable("home_store_io", e.to_string()))?;
        }
        Ok(())
    }
}

/// Manages monotonic `workspace_revision` checkpoints for each bot across sandbox migrations.
/// Serializes archive writes per `bot_id` and guards against overwriting a non-empty archive
/// with an empty snapshot after a container crash.
pub struct AgentHomeStore {
    backend: Arc<dyn HomeStoreBackend>,
    revisions: Mutex<std::collections::HashMap<String, WorkspaceCheckpoint>>,
    bot_locks: Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>,
}

impl AgentHomeStore {
    pub fn local(root: PathBuf) -> Result<Self, CoreError> {
        let backend = Arc::new(LocalVolumeHomeBackend::new(root)?);
        Ok(Self::with_backend(backend))
    }

    pub fn with_backend(backend: Arc<dyn HomeStoreBackend>) -> Self {
        Self {
            backend,
            revisions: Mutex::new(std::collections::HashMap::new()),
            bot_locks: Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn bot_mutex(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.bot_locks.lock().expect("home store bot locks");
        Arc::clone(
            map.entry(bot_id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    fn archive_key(bot_id: &str) -> String {
        format!("{bot_id}/workspace.tar.gz")
    }

    fn manifest_key(bot_id: &str) -> String {
        format!("{bot_id}/checkpoint.json")
    }

    /// Archive `workspace_dir` into `.tar.gz`, skipping excluded cache/dependency folders,
    /// and advance `workspace_revision`.
    pub fn save_checkpoint(
        &self,
        bot_id: &str,
        workspace_dir: &Path,
    ) -> Result<WorkspaceCheckpoint, CoreError> {
        let mut gz_buf = Vec::new();
        let mut file_count = 0u64;
        {
            let encoder = GzEncoder::new(&mut gz_buf, Compression::fast());
            let mut tar = Builder::new(encoder);
            if workspace_dir.is_dir() {
                append_filtered_dir(workspace_dir, workspace_dir, &mut tar, &mut file_count)?;
            }
            let encoder = tar
                .into_inner()
                .map_err(|e| CoreError::unavailable("home_store_tar", e.to_string()))?;
            encoder
                .finish()
                .map_err(|e| CoreError::unavailable("home_store_gzip", e.to_string()))?;
        }

        let sha256 = hex::encode(Sha256::digest(&gz_buf));
        let byte_size = gz_buf.len() as u64;
        self.save_archive_bytes_with_meta(bot_id, &gz_buf, sha256, byte_size, file_count)
    }

    /// Persist a pre-built `.tar.gz` workspace archive fetched from a remote sandbox (`P0-4`).
    pub fn save_archive_bytes(
        &self,
        bot_id: &str,
        gz_bytes: &[u8],
        file_count: u64,
    ) -> Result<WorkspaceCheckpoint, CoreError> {
        let sha256 = hex::encode(Sha256::digest(gz_bytes));
        let byte_size = gz_bytes.len() as u64;
        self.save_archive_bytes_with_meta(bot_id, gz_bytes, sha256, byte_size, file_count)
    }

    fn save_archive_bytes_with_meta(
        &self,
        bot_id: &str,
        gz_buf: &[u8],
        sha256: String,
        byte_size: u64,
        file_count: u64,
    ) -> Result<WorkspaceCheckpoint, CoreError> {
        let bot_lock = self.bot_mutex(bot_id);
        let _guard = bot_lock.lock().expect("home store bot export lock");

        // Crash-recovery guard (`Spec 023` §2.3.3): never overwrite a previously populated
        // workspace archive with an empty snapshot (0 files).
        if file_count == 0
            && let Some(prev) = self.latest_checkpoint(bot_id)?
            && prev.file_count > 0
        {
            return Ok(prev);
        }

        self.backend
            .put_archive(&Self::archive_key(bot_id), gz_buf)?;

        let prev_rev = self
            .latest_checkpoint(bot_id)?
            .map(|c| c.revision)
            .unwrap_or(0);
        let checkpoint = WorkspaceCheckpoint {
            bot_id: bot_id.to_owned(),
            revision: prev_rev + 1,
            sha256,
            byte_size,
            file_count,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&checkpoint)
            .map_err(|e| CoreError::unavailable("home_store_manifest", e.to_string()))?;
        self.backend
            .put_archive(&Self::manifest_key(bot_id), &manifest_bytes)?;
        self.revisions
            .lock()
            .expect("home store revisions")
            .insert(bot_id.to_owned(), checkpoint.clone());
        Ok(checkpoint)
    }

    /// Load the latest persisted `.tar.gz` bytes for remote sandbox push (`P0-4`), verifying SHA-256.
    pub fn load_latest_archive_bytes(
        &self,
        bot_id: &str,
    ) -> Result<Option<(WorkspaceCheckpoint, Vec<u8>)>, CoreError> {
        let Some(cp) = self.latest_checkpoint(bot_id)? else {
            return Ok(None);
        };
        let Some(gz_bytes) = self.backend.get_archive(&Self::archive_key(bot_id))? else {
            return Ok(None);
        };
        let actual_sha = hex::encode(Sha256::digest(&gz_bytes));
        if actual_sha != cp.sha256 {
            return Err(CoreError::conflict(
                "home_store_checksum_mismatch",
                format!(
                    "Workspace archive checksum mismatch for bot '{bot_id}': expected {}, got {actual_sha}",
                    cp.sha256
                ),
            ));
        }
        Ok(Some((cp, gz_bytes)))
    }

    /// Read latest checkpoint metadata for `bot_id`.
    pub fn latest_checkpoint(
        &self,
        bot_id: &str,
    ) -> Result<Option<WorkspaceCheckpoint>, CoreError> {
        if let Some(cached) = self
            .revisions
            .lock()
            .expect("home store revisions")
            .get(bot_id)
            .cloned()
        {
            return Ok(Some(cached));
        }
        let Some(bytes) = self.backend.get_archive(&Self::manifest_key(bot_id))? else {
            return Ok(None);
        };
        let cp: WorkspaceCheckpoint = serde_json::from_slice(&bytes)
            .map_err(|e| CoreError::unavailable("home_store_manifest", e.to_string()))?;
        Ok(Some(cp))
    }

    /// Restore latest persisted archive into `dest_dir`, verifying SHA-256 integrity and
    /// blocking any path traversal entries inside the tar stream.
    pub fn restore_latest(
        &self,
        bot_id: &str,
        dest_dir: &Path,
    ) -> Result<Option<WorkspaceCheckpoint>, CoreError> {
        let Some(cp) = self.latest_checkpoint(bot_id)? else {
            return Ok(None);
        };
        let Some(gz_bytes) = self.backend.get_archive(&Self::archive_key(bot_id))? else {
            return Ok(None);
        };
        let actual_sha = hex::encode(Sha256::digest(&gz_bytes));
        if actual_sha != cp.sha256 {
            return Err(CoreError::conflict(
                "home_store_checksum_mismatch",
                format!(
                    "Workspace archive checksum mismatch for bot '{bot_id}': expected {}, got {actual_sha}",
                    cp.sha256
                ),
            ));
        }

        fs::create_dir_all(dest_dir)
            .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?;
        let decoder = GzDecoder::new(gz_bytes.as_slice());
        let mut archive = Archive::new(decoder);
        for entry_res in archive
            .entries()
            .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?
        {
            let mut entry = entry_res
                .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?;
            let rel = entry
                .path()
                .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?
                .into_owned();
            // Reject absolute paths or `..` traversal components.
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(CoreError::validation(
                    "home_store_unsafe_archive_path",
                    format!("Refusing unsafe tar entry path '{}'", rel.display()),
                ));
            }
            let target = dest_dir.join(&rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?;
            }
            entry
                .unpack(&target)
                .map_err(|e| CoreError::unavailable("home_store_restore", e.to_string()))?;
        }
        Ok(Some(cp))
    }

    pub fn delete_bot(&self, bot_id: &str) -> Result<(), CoreError> {
        self.revisions
            .lock()
            .expect("home store revisions")
            .remove(bot_id);
        self.backend.delete_archive(&Self::archive_key(bot_id))?;
        self.backend.delete_archive(&Self::manifest_key(bot_id))?;
        Ok(())
    }
}

fn append_filtered_dir<W: Write>(
    root: &Path,
    dir: &Path,
    tar: &mut Builder<W>,
    file_count: &mut u64,
) -> Result<(), CoreError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| CoreError::unavailable("home_store_walk", e.to_string()))?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        let rel = path
            .strip_prefix(root)
            .map_err(|e| CoreError::unavailable("home_store_walk", e.to_string()))?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if is_excluded_workspace_path(&rel_str) {
            continue;
        }
        if path.is_dir() {
            append_filtered_dir(root, &path, tar, file_count)?;
        } else if path.is_file() {
            tar.append_path_with_name(&path, rel)
                .map_err(|e| CoreError::unavailable("home_store_tar", e.to_string()))?;
            *file_count += 1;
        }
    }
    Ok(())
}
