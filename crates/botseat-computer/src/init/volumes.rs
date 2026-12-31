//! Container persistent volume layout, permission hygiene, safe symlink maintenance,
//! and sudoers generation for `botseat-box-init` (`FP-046`).

use std::fs;
use std::path::{Path, PathBuf};

/// Layout paths for `botseat-box-init` volume initialization (overridable in unit tests).
#[derive(Debug, Clone)]
pub struct VolumeLayout {
    pub home_dir: PathBuf,
    pub sand_data_dir: PathBuf,
    pub agent_data_link: PathBuf,
    pub workspace_dir: PathBuf,
    pub installs_var_dir: PathBuf,
    pub credentials_dir: PathBuf,
    pub sudoers_file: Option<PathBuf>,
    pub agent_uid: u32,
    pub agent_gid: u32,
}

impl VolumeLayout {
    pub fn default_container(agent_uid: u32, agent_gid: u32) -> Self {
        Self {
            home_dir: PathBuf::from("/home/box"),
            sand_data_dir: PathBuf::from("/home/box/sand-data"),
            agent_data_link: PathBuf::from("/home/box/agent-data"),
            workspace_dir: PathBuf::from("/workspace"),
            installs_var_dir: PathBuf::from("/usr/local/var/lib/botseat"),
            credentials_dir: PathBuf::from("/home/box/.botseat/credentials"),
            sudoers_file: Some(PathBuf::from("/etc/sudoers.d/botseat-runner")),
            agent_uid,
            agent_gid,
        }
    }
}

/// Initialize all persistent directories, permissions, safe `/home/box/agent-data` symlink,
/// and `/etc/sudoers.d/botseat-runner` (`0440`).
///
/// Refuses `agent_uid == 0` and refuses to overwrite a non-empty directory or regular file
/// at `agent_data_link`.
pub fn initialize_volumes(layout: &VolumeLayout) -> Result<(), String> {
    if layout.agent_uid == 0 {
        return Err("BOTSEAT_AGENT_UID must be non-zero (refusing UID 0)".to_owned());
    }

    ensure_dir(&layout.home_dir, 0o700)?;
    ensure_dir(&layout.sand_data_dir, 0o700)?;
    ensure_dir(&layout.home_dir.join("Downloads"), 0o755)?;
    ensure_dir(&layout.home_dir.join("Documents"), 0o755)?;
    ensure_dir(&layout.workspace_dir, 0o755)?;
    ensure_dir(&layout.workspace_dir.join("slides"), 0o755)?;
    ensure_dir(&layout.installs_var_dir, 0o755)?;
    ensure_dir(&layout.installs_var_dir.join("apt"), 0o755)?;
    ensure_dir(&layout.installs_var_dir.join("apt/archives/partial"), 0o755)?;
    ensure_dir(&layout.installs_var_dir.join("apt/lists/partial"), 0o755)?;
    ensure_dir(&layout.installs_var_dir.join("apt/local"), 0o755)?;
    ensure_dir(
        &layout.installs_var_dir.join("apt/replay-lists/partial"),
        0o755,
    )?;
    ensure_dir(&layout.installs_var_dir.join("apt/sources"), 0o755)?;
    ensure_dir(&layout.installs_var_dir.join("apt/override-sources"), 0o755)?;
    ensure_dir(&layout.credentials_dir, 0o700)?;

    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        for dir in [
            layout.home_dir.as_path(),
            layout.sand_data_dir.as_path(),
            layout.home_dir.join("Downloads").as_path(),
            layout.home_dir.join("Documents").as_path(),
            layout.workspace_dir.as_path(),
            layout.workspace_dir.join("slides").as_path(),
        ] {
            if let Ok(cpath) = std::ffi::CString::new(dir.to_string_lossy().as_bytes()) {
                unsafe {
                    libc::chown(cpath.as_ptr(), layout.agent_uid, layout.agent_gid);
                }
            }
        }
    }

    // Restrict any existing credential files inside credentials_dir to 0600.
    #[cfg(unix)]
    if let Ok(entries) = fs::read_dir(&layout.credentials_dir) {
        use std::os::unix::fs::PermissionsExt;
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o600));
            }
        }
    }

    ensure_safe_symlink(&layout.agent_data_link, &layout.sand_data_dir)?;

    if let Some(sudoers) = &layout.sudoers_file {
        if let Some(parent) = sudoers.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
        }
        let rule = format!("#{} ALL=(ALL:ALL) NOPASSWD: ALL\n", layout.agent_uid);
        fs::write(sudoers, rule)
            .map_err(|e| format!("Failed to write sudoers '{}': {e}", sudoers.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(sudoers, fs::Permissions::from_mode(0o440))
                .map_err(|e| format!("Failed to chmod 0440 '{}': {e}", sudoers.display()))?;
        }
    }

    Ok(())
}

fn ensure_dir(path: &Path, mode: u32) -> Result<(), String> {
    fs::create_dir_all(path)
        .map_err(|e| format!("Failed to create directory '{}': {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("Failed to chmod {:o} '{}': {e}", mode, path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn ensure_safe_symlink(link_path: &Path, target: &Path) -> Result<(), String> {
    match fs::symlink_metadata(link_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                if fs::read_link(link_path).ok().as_deref() == Some(target) {
                    return Ok(());
                }
                fs::remove_file(link_path).map_err(|e| {
                    format!("Failed to replace symlink '{}': {e}", link_path.display())
                })?;
            } else if meta.is_dir() {
                let mut entries = fs::read_dir(link_path)
                    .map_err(|e| format!("Failed to inspect '{}': {e}", link_path.display()))?;
                if entries.next().is_some() {
                    return Err(format!(
                        "Refusing to overwrite non-empty directory '{}' with symlink",
                        link_path.display()
                    ));
                }
                fs::remove_dir(link_path).map_err(|e| {
                    format!(
                        "Failed to remove empty directory '{}': {e}",
                        link_path.display()
                    )
                })?;
            } else {
                return Err(format!(
                    "Refusing to overwrite regular file '{}' with symlink",
                    link_path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!("Failed to stat '{}': {e}", link_path.display()));
        }
    }

    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link_path).map_err(|e| {
        format!(
            "Failed to create symlink '{}' -> '{}': {e}",
            link_path.display(),
            target.display()
        )
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializes_volume_permissions_and_protects_non_empty_agent_data() {
        let tmp = tempfile::tempdir().unwrap();
        let mut layout = VolumeLayout {
            home_dir: tmp.path().join("home/box"),
            sand_data_dir: tmp.path().join("home/box/sand-data"),
            agent_data_link: tmp.path().join("home/box/agent-data"),
            workspace_dir: tmp.path().join("workspace"),
            installs_var_dir: tmp.path().join("var/lib/botseat"),
            credentials_dir: tmp.path().join("home/box/.botseat/credentials"),
            sudoers_file: Some(tmp.path().join("etc/sudoers.d/botseat-runner")),
            agent_uid: 1000,
            agent_gid: 1000,
        };

        initialize_volumes(&layout).unwrap();
        assert!(layout.workspace_dir.join("slides").is_dir());
        assert!(
            layout
                .agent_data_link
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // UID 0 must be rejected
        layout.agent_uid = 0;
        assert!(initialize_volumes(&layout).is_err());

        // Non-empty directory at agent_data_link must never be overwritten
        let tmp2 = tempfile::tempdir().unwrap();
        let non_empty = tmp2.path().join("home/box/agent-data");
        fs::create_dir_all(&non_empty).unwrap();
        fs::write(non_empty.join("keep.txt"), "important").unwrap();
        let layout2 = VolumeLayout {
            home_dir: tmp2.path().join("home/box"),
            sand_data_dir: tmp2.path().join("home/box/sand-data"),
            agent_data_link: non_empty,
            workspace_dir: tmp2.path().join("workspace"),
            installs_var_dir: tmp2.path().join("var/lib/botseat"),
            credentials_dir: tmp2.path().join("home/box/.botseat/credentials"),
            sudoers_file: None,
            agent_uid: 1000,
            agent_gid: 1000,
        };
        assert!(initialize_volumes(&layout2).is_err());
    }
}
