use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{DesktopError, DesktopResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveCandidate {
    pub path: String,
    pub label: String,
    pub filesystem: String,
    pub recommended: bool,
}

/// Persisted Windows installation location pointer aligned strictly with
/// `crates/botseat-cli/src/config/paths.rs` (`%LOCALAPPDATA%\BotSeat\installation-location.json`),
/// using `{ "directory": "<X>:\\BotSeat" }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallationLocationPointer {
    #[serde(alias = "installDir")]
    pub directory: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
}

fn default_schema_version() -> u32 {
    1
}

/// Resolves the canonical platform default BotSeat installation directory matching Spec 003 CLI:
/// - Windows: `%LOCALAPPDATA%\BotSeat`
/// - POSIX: `$XDG_CONFIG_HOME/botseat` or `~/.botseat`
pub fn canonical_cli_default_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let trimmed = local.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("BotSeat");
            }
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("botseat");
        }
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".botseat");
        }
    }
    std::env::temp_dir().join("botseat")
}

/// Canonical pointer path read directly by `botseat` CLI on Windows (`%LOCALAPPDATA%\BotSeat\installation-location.json`).
pub fn canonical_pointer_path() -> PathBuf {
    canonical_cli_default_dir().join("installation-location.json")
}

/// Validates Windows custom directory whitelist matching `crates/botseat-cli/src/config/paths.rs`:
/// either the default dir or `<X>:\BotSeat`.
pub fn is_allowed_windows_install_dir(candidate: &str, default_dir: &Path) -> bool {
    let trimmed = candidate.trim().trim_end_matches(['\\', '/']);
    let default_norm = default_dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    if trimmed.to_ascii_lowercase() == default_norm {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.len() == 10
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
        && trimmed[3..].eq_ignore_ascii_case("BotSeat")
}

pub fn read_installation_location(pointer_path: &Path) -> Option<InstallationLocationPointer> {
    fs::read_to_string(pointer_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<InstallationLocationPointer>(&raw).ok())
        .filter(|p| !p.directory.trim().is_empty())
}

pub fn write_installation_location(pointer_path: &Path, install_dir: &str) -> DesktopResult<()> {
    let trimmed = install_dir.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(DesktopError::invalid_input(
            "Invalid installation directory",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        let default_dir = canonical_cli_default_dir();
        if !is_allowed_windows_install_dir(trimmed, &default_dir) {
            return Err(DesktopError::invalid_input(
                "Windows installation directory must be %LOCALAPPDATA%\\BotSeat or <Drive>:\\BotSeat",
            ));
        }
    }
    if let Some(parent) = pointer_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create pointer dir: {e}")))?;
    }
    let payload = InstallationLocationPointer {
        directory: trimmed.to_string(),
        schema_version: 1,
    };
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize pointer: {e}")))?;
    let tmp = pointer_path.with_extension("json.next");
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| DesktopError::storage(format!("Failed to open pointer tmp: {e}")))?;
        f.write_all(&bytes)
            .map_err(|e| DesktopError::storage(format!("Failed to write pointer tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync pointer tmp: {e}")))?;
    }
    fs::rename(&tmp, pointer_path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit pointer file: {e}")))?;
    Ok(())
}

/// Enumerates eligible local storage locations:
/// - Windows: queries real fixed drives via Win32 `GetDriveTypeW` (`DRIVE_FIXED`) +
///   `GetVolumeInformationW` and includes ONLY NTFS / ReFS fixed volumes;
/// - macOS / Linux: returns the canonical CLI default directory (`~/.botseat` / `$XDG_CONFIG_HOME/botseat`).
pub fn list_storage_drives(default_dir: &Path) -> Vec<DriveCandidate> {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
        use windows::core::PCWSTR;

        const DRIVE_FIXED: u32 = 3;
        let mut drives = Vec::new();
        for letter in b'C'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let root_w: Vec<u16> = OsStr::new(&root)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
            if drive_type != DRIVE_FIXED {
                continue;
            }
            let mut fs_buf = [0u16; 64];
            let ok = unsafe {
                GetVolumeInformationW(
                    PCWSTR(root_w.as_ptr()),
                    None,
                    None,
                    None,
                    None,
                    Some(&mut fs_buf),
                )
            };
            if ok.is_err() {
                continue;
            }
            let end = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
            let fs_name = String::from_utf16_lossy(&fs_buf[..end]);
            if !fs_name.eq_ignore_ascii_case("NTFS") && !fs_name.eq_ignore_ascii_case("ReFS") {
                continue;
            }
            drives.push(DriveCandidate {
                path: format!("{}:\\BotSeat", letter as char),
                label: format!("{}:", letter as char),
                filesystem: fs_name,
                recommended: letter == b'C',
            });
        }
        if !drives.is_empty() {
            return drives;
        }
    }

    #[cfg(target_os = "macos")]
    let fs_label = "APFS";
    #[cfg(not(target_os = "macos"))]
    let fs_label = "POSIX";

    vec![DriveCandidate {
        path: default_dir.to_string_lossy().into_owned(),
        label: "Default".to_string(),
        filesystem: fs_label.to_string(),
        recommended: true,
    }]
}
