//! Save a generated file (e.g. an exported plugin package, Spec 012.1 requirement 7) into the
//! user's Downloads folder and reveal it. Browsers download Blobs natively; the desktop
//! WebView does not, so exports go through this command.

use std::path::{Path, PathBuf};

use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::error::{DesktopError, DesktopResult};
use crate::open_asset::sanitize_and_validate_asset_filename;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedDownload {
    pub path: String,
}

/// Returns `dir/name`, or `dir/stem (n).ext` for the first free `n` when the name is taken.
pub fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

#[tauri::command]
pub fn save_to_downloads(
    app: AppHandle,
    file_name: String,
    bytes_base64: String,
    reveal: Option<bool>,
) -> DesktopResult<SavedDownload> {
    let safe = sanitize_and_validate_asset_filename(&file_name)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes_base64.as_bytes())
        .map_err(|e| DesktopError::invalid_input(format!("Invalid file content: {e}")))?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| DesktopError::storage(format!("Downloads folder unavailable: {e}")))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| DesktopError::storage(format!("Cannot create Downloads folder: {e}")))?;
    let target = unique_target(&dir, &safe);
    std::fs::write(&target, &bytes)
        .map_err(|e| DesktopError::storage(format!("Cannot save file: {e}")))?;
    if reveal.unwrap_or(true) {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&target)
            .spawn();
        #[cfg(target_os = "windows")]
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", target.display()))
            .spawn();
    }
    Ok(SavedDownload {
        path: target.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_target_appends_counter() {
        let dir = tempfile::tempdir().unwrap();
        let a = unique_target(dir.path(), "pkg.zip");
        assert_eq!(a, dir.path().join("pkg.zip"));
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(
            unique_target(dir.path(), "pkg.zip"),
            dir.path().join("pkg (1).zip")
        );
        std::fs::write(dir.path().join("pkg (1).zip"), b"x").unwrap();
        assert_eq!(
            unique_target(dir.path(), "pkg.zip"),
            dir.path().join("pkg (2).zip")
        );
    }
}
