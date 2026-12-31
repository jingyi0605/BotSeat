//! Cross-rebuild package tracking and replay (`apt`, `dpkg`, `pip`, `uv`, `npm -g`) (`FP-059`)
//! plus corporate intranet mirror & CA bootstrap.

pub mod apt;
pub mod languages;
pub mod mirrors;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::lifecycle::atomic_write_json;

pub use apt::{
    APT_CACHE_LIMIT_BYTES, APT_SOURCE_LOCATIONS, AptContext, AptPackageEntry, AptPackagesManifest,
    ArchiveEntry, CommandResult, CommandRunner, DEFAULT_INSTALLS_ROOT, ImageFiles, InstallsPaths,
    LiveReplayStatus, PackagePolicy, PackageSnapshot, PolicySource, PolicyVersion, ReplayFailure,
    SystemCommandRunner, archives_to_prune, before_dpkg, build_package_snapshot, capture_sources,
    classify_origin, deb_file_name, describe_entry, evict_apt_archives_lru,
    filter_manual_beyond_baseline, forget_package, forget_packages, image_package_pins,
    install_failure_reason, install_target, is_network_unreachable, keep_sources,
    load_packages_manifest, local_deb_arguments, next_recorded_list, package_tool_environment,
    parse_extended_states, parse_installed, parse_policy, parse_source_file, read_image_sources,
    read_lines_file, read_live_replay_status, read_package_snapshot, record_after_apt,
    record_manual_packages, replay_recorded_packages, restore_sources, save_packages_manifest,
    snapshot_before_apt, still_forgotten, unfetched_urls, update_packages_manifest,
    write_atomic_0644_json,
};
pub use languages::{
    ImageRuntimeVersions, LanguageRebuildOptions, LanguageRebuildOutcome, LanguageRebuildPlan,
    NodeRebuildOutcome, PythonRebuildOutcome, collect_requested_pip_packages, collect_uv_tools_on,
    compute_language_rebuild_plan, detect_current_image, read_saved_image,
    rebuild_language_packages, save_image,
};
pub use mirrors::{
    IntranetApplyReport, IntranetMirrorConfig, apply_intranet_package_config, rewrite_debian_uris,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayStatus {
    pub state: String,
    pub build_id: String,
    pub restored: Vec<String>,
    pub failed: Vec<String>,
    pub pending: Vec<String>,
    pub languages: LanguageRebuildPlan,
    pub updated_at: DateTime<Utc>,
}

/// Top-level manager for `/usr/local/var/lib/botseat/`.
pub struct PackageReplayManager {
    root: PathBuf,
}

impl PackageReplayManager {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn apt_dir(&self) -> PathBuf {
        self.root.join("apt")
    }

    pub fn packages_json_path(&self) -> PathBuf {
        self.apt_dir().join("packages.json")
    }

    pub fn image_json_path(&self) -> PathBuf {
        self.root.join("image.json")
    }

    pub fn replay_json_path(&self) -> PathBuf {
        self.root.join("replay.json")
    }

    pub fn list_tracked(&self) -> Result<AptPackagesManifest, String> {
        load_packages_manifest(&self.packages_json_path())
    }

    pub fn forget(&self, pkg_name: &str) -> Result<bool, String> {
        let mut manifest = self.list_tracked()?;
        let removed = forget_package(&mut manifest, pkg_name);
        save_packages_manifest(&self.packages_json_path(), &manifest)?;
        Ok(removed)
    }

    /// Execute a dry-run or live replay planning pass, skipping packages already marked failed
    /// under the same `build_id` and retrying them when `build_id` changes (`FP-059` §14.4).
    pub fn plan_and_record_replay(
        &self,
        current_image: &ImageRuntimeVersions,
        already_installed: &[String],
        baseline: &[String],
        mut install_fn: impl FnMut(&str, &AptPackageEntry) -> Result<(), String>,
    ) -> Result<ReplayStatus, String> {
        fs::create_dir_all(self.apt_dir().join("archives"))
            .map_err(|e| format!("Failed to create apt archives dir: {e}"))?;
        fs::create_dir_all(self.apt_dir().join("local"))
            .map_err(|e| format!("Failed to create apt local dir: {e}"))?;
        fs::create_dir_all(self.apt_dir().join("replay-lists"))
            .map_err(|e| format!("Failed to create apt replay-lists dir: {e}"))?;

        let prev_image: Option<ImageRuntimeVersions> = self
            .image_json_path()
            .is_file()
            .then(|| fs::read_to_string(self.image_json_path()).ok())
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok());
        let lang_plan = compute_language_rebuild_plan(prev_image.as_ref(), current_image);

        let mut manifest = self.list_tracked()?;
        let installed_set: std::collections::BTreeSet<&str> =
            already_installed.iter().map(String::as_str).collect();
        let baseline_set: std::collections::BTreeSet<&str> =
            baseline.iter().map(String::as_str).collect();

        let mut restored = Vec::new();
        let mut failed = Vec::new();
        let mut updated_pkgs: BTreeMap<String, AptPackageEntry> = BTreeMap::new();

        for (name, mut entry) in manifest.packages.clone() {
            if baseline_set.contains(name.as_str()) || installed_set.contains(name.as_str()) {
                entry.failed_build_id = None;
                updated_pkgs.insert(name, entry);
                continue;
            }
            if manifest.forgotten.contains(&name) {
                continue;
            }
            if entry.failed_build_id.as_deref() == Some(current_image.build.as_str()) {
                failed.push(name.clone());
                updated_pkgs.insert(name, entry);
                continue;
            }

            match install_fn(&name, &entry) {
                Ok(()) => {
                    entry.failed_build_id = None;
                    restored.push(name.clone());
                }
                Err(err) => {
                    entry.failed_build_id = Some(current_image.build.clone());
                    entry.last_error = Some(err);
                    failed.push(name.clone());
                }
            }
            updated_pkgs.insert(name, entry);
        }

        manifest.packages = updated_pkgs;
        save_packages_manifest(&self.packages_json_path(), &manifest)?;
        atomic_write_json(&self.image_json_path(), current_image)?;

        let status = ReplayStatus {
            state: "done".to_owned(),
            build_id: current_image.build.clone(),
            restored,
            failed,
            pending: Vec::new(),
            languages: lang_plan,
            updated_at: Utc::now(),
        };
        atomic_write_json(&self.replay_json_path(), &status)?;
        Ok(status)
    }
}
