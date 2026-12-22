//! Content-addressed incremental snapshot sync (`box-store-sync`), suspend-before-wipe
//! write-back guard, copy-in restore, and unreferenced blob GC (`FP-055`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::lifecycle::atomic_write_json;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxStoreManifest {
    pub revision: u64,
    pub updated_at: Option<DateTime<Utc>>,
    /// Relative path -> SHA-256 content digest stored under `blobs/<sha256>`.
    #[serde(default)]
    pub entries: BTreeMap<String, String>,
}

pub struct BoxStoreSync {
    store_root: PathBuf,
    suspended: AtomicBool,
    sync_lock: Mutex<()>,
    dirty_prefixes: Mutex<BTreeSet<String>>,
}

impl BoxStoreSync {
    pub fn new(store_root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(store_root.join("blobs"))
            .map_err(|e| format!("Failed to create box-store blobs dir: {e}"))?;
        // Clean up any leftover `.tmp` files from an unclean crash on boot.
        if let Ok(entries) = fs::read_dir(&store_root) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().contains(".tmp.") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        Ok(Self {
            store_root,
            suspended: AtomicBool::new(false),
            sync_lock: Mutex::new(()),
            dirty_prefixes: Mutex::new(BTreeSet::new()),
        })
    }

    pub fn store_root(&self) -> &Path {
        &self.store_root
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.store_root.join("manifest.json")
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.store_root.join("blobs")
    }

    pub fn mark_dirty_prefix(&self, prefix: impl Into<String>) {
        self.dirty_prefixes
            .lock()
            .expect("dirty prefixes mutex")
            .insert(prefix.into());
    }

    pub fn drain_dirty_prefixes(&self) -> Vec<String> {
        let mut guard = self.dirty_prefixes.lock().expect("dirty prefixes mutex");
        let list: Vec<String> = guard.iter().cloned().collect();
        guard.clear();
        list
    }

    /// Suspend background snapshots and wait for any in-flight sync to finish before `wipe_all` (`§5.3`).
    pub fn suspend_and_drain(&self) {
        self.suspended.store(true, Ordering::SeqCst);
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
    }

    pub fn resume(&self) {
        self.suspended.store(false, Ordering::SeqCst);
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended.load(Ordering::SeqCst)
    }

    pub fn load_manifest(&self) -> Result<BoxStoreManifest, String> {
        let p = self.manifest_path();
        if !p.is_file() {
            return Ok(BoxStoreManifest::default());
        }
        let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    }

    /// Snapshot all files under `source_dir` into the content-addressed blob pool and update `manifest.json`.
    pub fn snapshot_from_dir(
        &self,
        prefix: &str,
        source_dir: &Path,
    ) -> Result<Option<BoxStoreManifest>, String> {
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
        if self.suspended.load(Ordering::SeqCst) {
            return Ok(None);
        }

        let mut manifest = self.load_manifest()?;
        // Remove previous entries under this prefix before re-indexing.
        let prefix_slash = format!("{}/", prefix.trim_end_matches('/'));
        manifest
            .entries
            .retain(|k, _| !k.starts_with(&prefix_slash) && k != prefix);

        if source_dir.is_dir() {
            self.walk_and_store(source_dir, source_dir, prefix, &mut manifest)?;
        }

        manifest.revision += 1;
        manifest.updated_at = Some(Utc::now());
        atomic_write_json(&self.manifest_path(), &manifest)?;
        Ok(Some(manifest))
    }

    /// Restore files under `prefix` back into `dest_dir` (`BOTSEAT_BOX_COPY_IN=1`).
    pub fn copy_in_prefix(&self, prefix: &str, dest_dir: &Path) -> Result<usize, String> {
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
        let manifest = self.load_manifest()?;
        let prefix_slash = format!("{}/", prefix.trim_end_matches('/'));
        let mut restored = 0usize;

        for (rel, sha) in &manifest.entries {
            let Some(sub_rel) = rel.strip_prefix(&prefix_slash) else {
                continue;
            };
            let blob = self.blobs_dir().join(sha);
            if !blob.is_file() {
                continue;
            }
            let target = dest_dir.join(sub_rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(&blob, &target).map_err(|e| e.to_string())?;
            restored += 1;
        }
        Ok(restored)
    }

    /// Delete all manifest entries for a specific agent prefix (`DELETE /v1/box-store/agents/:botId`).
    pub fn delete_agent_prefix(&self, bot_id: &str) -> Result<usize, String> {
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
        let mut manifest = self.load_manifest()?;
        let pfx = format!("agents/{bot_id}/");
        let before = manifest.entries.len();
        manifest.entries.retain(|k, _| !k.starts_with(&pfx));
        let removed = before - manifest.entries.len();
        manifest.revision += 1;
        manifest.updated_at = Some(Utc::now());
        atomic_write_json(&self.manifest_path(), &manifest)?;
        Ok(removed)
    }

    /// Garbage-collect unreferenced blobs not present in `manifest.json`.
    pub fn gc_unreferenced_blobs(&self) -> Result<usize, String> {
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
        let manifest = self.load_manifest()?;
        let referenced: BTreeSet<&str> = manifest.entries.values().map(String::as_str).collect();
        let mut removed = 0usize;
        if let Ok(entries) = fs::read_dir(self.blobs_dir()) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !referenced.contains(name.as_str()) && fs::remove_file(e.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// Clear all blobs and manifests (called during `wipe_all` while suspended).
    pub fn wipe_all(&self) -> Result<(), String> {
        let _guard = self.sync_lock.lock().expect("box-store sync lock poisoned");
        for path in [
            self.manifest_path(),
            self.store_root.join(".snapshot-signatures.json"),
        ] {
            if path.exists() {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        if self.blobs_dir().exists() {
            fs::remove_dir_all(self.blobs_dir()).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(self.blobs_dir()).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn walk_and_store(
        &self,
        base: &Path,
        dir: &Path,
        prefix: &str,
        manifest: &mut BoxStoreManifest,
    ) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                self.walk_and_store(base, &path, prefix, manifest)?;
            } else if path.is_file() {
                let bytes = fs::read(&path).map_err(|e| e.to_string())?;
                let sha = hex::encode(Sha256::digest(&bytes));
                let blob_path = self.blobs_dir().join(&sha);
                if !blob_path.exists() {
                    fs::write(&blob_path, &bytes).map_err(|e| e.to_string())?;
                }
                let rel = path
                    .strip_prefix(base)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                manifest
                    .entries
                    .insert(format!("{}/{rel}", prefix.trim_end_matches('/')), sha);
            }
        }
        Ok(())
    }
}
