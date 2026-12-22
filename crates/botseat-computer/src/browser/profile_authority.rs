//! Graceful-shutdown portable Chromium profile publisher and hydrator (`BrowserProfileAuthority`, `FP-050`).
//!
//! Only publishes portable profile entries (Bookmarks, History, Preferences, Login Data, Extensions)
//! AFTER Chromium exits cleanly, using atomic directory rename, and strictly skips isolated bots.

use std::fs;
use std::path::{Path, PathBuf};

use crate::browser::broker::BrowserProfileMode;

/// Portable Chromium profile entries safe to persist across restarts.
pub const PORTABLE_PROFILE_ENTRIES: &[&str] = &[
    "Default/Bookmarks",
    "Default/History",
    "Default/Preferences",
    "Default/Secure Preferences",
    "Default/Login Data",
    "Default/Web Data",
    "Default/Extensions",
    "Default/Local Extension Settings",
    "Local State",
];

pub struct BrowserProfileAuthority {
    authority_dir: PathBuf,
}

impl BrowserProfileAuthority {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            authority_dir: state_dir.join("browser-profile-authority"),
        }
    }

    pub fn authority_dir(&self) -> &Path {
        &self.authority_dir
    }

    /// Atomically publish `PORTABLE_PROFILE_ENTRIES` from a gracefully exited shared Chromium slot.
    pub fn publish_from_slot(
        &self,
        slot_profile_dir: &Path,
        mode: BrowserProfileMode,
    ) -> Result<usize, String> {
        if mode == BrowserProfileMode::Isolated {
            return Err(
                "Refusing to publish isolated browser profile into shared authority".into(),
            );
        }
        let parent = self
            .authority_dir
            .parent()
            .ok_or_else(|| "Invalid authority_dir".to_owned())?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;

        let staging = parent.join(format!(
            ".browser-profile-authority.staging.{}",
            uuid::Uuid::now_v7()
        ));
        fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

        let mut copied = 0usize;
        for rel in PORTABLE_PROFILE_ENTRIES {
            let src = slot_profile_dir.join(rel);
            if !src.exists() {
                continue;
            }
            let dst = staging.join(rel);
            copy_entry_recursive(&src, &dst)?;
            copied += 1;
        }

        let backup = parent.join(format!(
            ".browser-profile-authority.old.{}",
            uuid::Uuid::now_v7()
        ));
        if self.authority_dir.exists() {
            fs::rename(&self.authority_dir, &backup).map_err(|e| e.to_string())?;
        }
        if let Err(e) = fs::rename(&staging, &self.authority_dir) {
            if backup.exists() {
                let _ = fs::rename(&backup, &self.authority_dir);
            }
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("Failed to atomically publish browser profile: {e}"));
        }
        if backup.exists() {
            let _ = fs::remove_dir_all(&backup);
        }
        Ok(copied)
    }

    /// Hydrate a freshly created shared bot slot from the published authority before Chromium launches.
    pub fn hydrate_slot(
        &self,
        slot_profile_dir: &Path,
        mode: BrowserProfileMode,
    ) -> Result<usize, String> {
        if mode == BrowserProfileMode::Isolated {
            return Err(
                "Refusing to hydrate isolated browser profile from shared authority".into(),
            );
        }
        if !self.authority_dir.is_dir() {
            return Ok(0);
        }
        fs::create_dir_all(slot_profile_dir).map_err(|e| e.to_string())?;
        let mut hydrated = 0usize;
        for rel in PORTABLE_PROFILE_ENTRIES {
            let src = self.authority_dir.join(rel);
            if !src.exists() {
                continue;
            }
            let dst = slot_profile_dir.join(rel);
            copy_entry_recursive(&src, &dst)?;
            hydrated += 1;
        }
        Ok(hydrated)
    }

    pub fn clear(&self) -> Result<(), String> {
        if self.authority_dir.exists() {
            fs::remove_dir_all(&self.authority_dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn copy_entry_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_entry_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}
