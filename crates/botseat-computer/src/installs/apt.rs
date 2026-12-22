//! APT/dpkg manual package tracking, baseline filtering, and 1 GiB LRU archive cache eviction (`FP-059`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::lifecycle::atomic_write_json;

/// 1 GiB cache eviction limit for downloaded apt `.deb` archives (`local/` is excluded).
pub const APT_CACHE_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AptPackageEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deb: Option<String>,
    #[serde(default)]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AptPackagesManifest {
    #[serde(default)]
    pub packages: BTreeMap<String, AptPackageEntry>,
    #[serde(default)]
    pub forgotten: Vec<String>,
}

pub fn load_packages_manifest(path: &Path) -> Result<AptPackagesManifest, String> {
    if !path.is_file() {
        return Ok(AptPackagesManifest::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("Failed to parse '{}': {e}", path.display()))
}

pub fn save_packages_manifest(path: &Path, manifest: &AptPackagesManifest) -> Result<(), String> {
    atomic_write_json(path, manifest)
}

/// Parse `/var/lib/apt/extended_states` and return the set of auto-installed package names.
pub fn parse_extended_states(raw: &str) -> BTreeSet<String> {
    let mut auto_installed = BTreeSet::new();
    let mut current_pkg: Option<String> = None;
    let mut is_auto = false;

    for line in raw.lines().chain(std::iter::once("")) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(pkg) = current_pkg.take()
                && is_auto
            {
                auto_installed.insert(pkg);
            }
            is_auto = false;
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Package:") {
            current_pkg = Some(val.trim().to_owned());
        } else if let Some(val) = trimmed.strip_prefix("Auto-Installed:") {
            is_auto = val.trim() == "1";
        }
    }
    auto_installed
}

/// Filter installed packages to keep only manually installed packages beyond the image baseline.
pub fn filter_manual_beyond_baseline(
    installed: &[String],
    auto_installed: &BTreeSet<String>,
    baseline: &BTreeSet<String>,
    forgotten: &[String],
) -> Vec<String> {
    let forgotten_set: BTreeSet<&str> = forgotten.iter().map(String::as_str).collect();
    installed
        .iter()
        .filter(|pkg| {
            !auto_installed.contains(pkg.as_str())
                && !baseline.contains(pkg.as_str())
                && !forgotten_set.contains(pkg.as_str())
        })
        .cloned()
        .collect()
}

pub fn record_manual_packages(manifest: &mut AptPackagesManifest, manual_packages: &[String]) {
    for pkg in manual_packages {
        manifest.forgotten.retain(|f| f != pkg);
        manifest.packages.entry(pkg.clone()).or_default();
    }
}

pub fn forget_package(manifest: &mut AptPackagesManifest, pkg_name: &str) -> bool {
    let existed = manifest.packages.remove(pkg_name).is_some();
    if !manifest.forgotten.iter().any(|f| f == pkg_name) {
        manifest.forgotten.push(pkg_name.to_owned());
        manifest.forgotten.sort();
    }
    existed
}

/// Evict oldest cached `.deb` files in `archives_dir` until total size <= `max_bytes`.
///
/// Local manually installed `.deb` files live in sibling `local/` and are never evicted.
pub fn evict_apt_archives_lru(archives_dir: &Path, max_bytes: u64) -> Result<Vec<PathBuf>, String> {
    if !archives_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;

    for entry in fs::read_dir(archives_dir)
        .map_err(|e| format!("Failed to read '{}': {e}", archives_dir.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("deb") {
            continue;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((path, len, mtime));
    }

    if total <= max_bytes {
        return Ok(Vec::new());
    }

    // Oldest mtime first.
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut evicted = Vec::new();
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            evicted.push(path);
        }
    }
    Ok(evicted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_extended_states_filters_baseline_and_evicts_lru_archives() {
        let ext = "\
Package: libfoo
Architecture: amd64
Auto-Installed: 1

Package: ripgrep
Architecture: amd64
Auto-Installed: 0
";
        let auto = parse_extended_states(ext);
        assert!(auto.contains("libfoo"));
        assert!(!auto.contains("ripgrep"));

        let baseline: BTreeSet<String> = ["bash".to_owned(), "curl".to_owned()].into();
        let installed = vec![
            "bash".to_owned(),
            "libfoo".to_owned(),
            "ripgrep".to_owned(),
            "jq".to_owned(),
        ];
        let manual =
            filter_manual_beyond_baseline(&installed, &auto, &baseline, &["jq".to_owned()]);
        assert_eq!(manual, vec!["ripgrep"]);

        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.deb");
        let b = tmp.path().join("b.deb");
        let c = tmp.path().join("c.deb");
        fs::write(&a, vec![0u8; 60]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::write(&b, vec![0u8; 60]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::write(&c, vec![0u8; 60]).unwrap();

        let evicted = evict_apt_archives_lru(tmp.path(), 120).unwrap();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0], a);
        assert!(!a.exists());
        assert!(b.exists() && c.exists());
    }
}
