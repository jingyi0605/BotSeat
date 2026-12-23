use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

#[cfg(target_os = "macos")]
#[path = "open_asset/mac.rs"]
mod platform;
#[cfg(windows)]
#[path = "open_asset/windows.rs"]
mod platform;

#[derive(Serialize)]
pub struct Application {
    id: String,
    name: String,
    preferred: bool,
    icon: Option<String>,
}

#[cfg(any(target_os = "macos", windows))]
fn app_id(extension: &str, key: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(format!("{extension}\0{key}")))
}

fn asset_extension(name: &str) -> DesktopResult<String> {
    let safe = sanitize_and_validate_asset_filename(name)?;
    let extension = safe
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    const TYPES: &str = "csv doc docx epub htm html json key log markdown md numbers odp ods odt pages pdf ppt pptx rtf tsv txt xls xlsx xml yaml yml avif bmp gif heic jpeg jpg png svg tif tiff webp aac flac m4a mp3 ogg opus wav avi m4v mkv mov mp4 webm";
    if !TYPES.split_whitespace().any(|kind| kind == extension) {
        return Err(DesktopError::invalid_input(
            "Unsupported external file type",
        ));
    }
    Ok(extension)
}

#[tauri::command]
pub async fn asset_applications(
    window: WebviewWindow,
    file_name: String,
) -> DesktopResult<Vec<Application>> {
    ensure_main_window(&window, "asset_applications")?;
    let extension = asset_extension(&file_name)?;
    tokio::task::spawn_blocking(move || {
        #[cfg(any(target_os = "macos", windows))]
        {
            platform::applications(&extension, None)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = extension;
            Ok(Vec::new())
        }
    })
    .await
    .map_err(|e| DesktopError::internal(e.to_string()))?
}

pub const MAX_OPEN_ASSET_BYTES: usize = 200 * 1024 * 1024;
const TEMP_ASSET_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// High-risk executable, script, bundle, and installer extensions strictly blocked by `open_asset`.
pub const BLOCKED_EXECUTABLE_EXTENSIONS: &[&str] = &[
    "app",
    "action",
    "applescript",
    "bat",
    "bash",
    "bin",
    "cmd",
    "com",
    "command",
    "cpl",
    "csh",
    "desktop",
    "dll",
    "dmg",
    "dylib",
    "exe",
    "hta",
    "inetloc",
    "inf",
    "iso",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "lnk",
    "mpkg",
    "msc",
    "msi",
    "msp",
    "mst",
    "ocx",
    "out",
    "php",
    "pif",
    "pkg",
    "pl",
    "ps1",
    "ps2",
    "psm1",
    "py",
    "pyc",
    "rb",
    "reg",
    "run",
    "scpt",
    "scr",
    "sh",
    "so",
    "terminal",
    "url",
    "vb",
    "vbe",
    "vbs",
    "webloc",
    "workflow",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "zsh",
];

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAssetRequest {
    pub file_name: String,
    pub bytes_base64: String,
    /// `"default"` | `"open_with"` | `"reveal"` | `"application"`
    pub mode: String,
    pub application_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAssetResult {
    pub path: String,
    pub mode: String,
}

/// Sanitizes an untrusted filename against path traversal, shell metacharacters
/// (`& ^ % ! ( ) ; $ \``), control characters, reserved device names, and blocks
/// all dangerous executable extensions (`FP-100`).
pub fn sanitize_and_validate_asset_filename(raw_name: &str) -> DesktopResult<String> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(DesktopError::invalid_input(
            "Asset filename is empty or invalid",
        ));
    }

    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(DesktopError::new(
            "UNSAFE_ASSET_FILENAME",
            "Asset filename must not contain path separators or traversal sequences",
        ));
    }

    let cleaned: String = trimmed
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '<' | '>'
                        | ':'
                        | '"'
                        | '|'
                        | '?'
                        | '*'
                        | '&'
                        | '^'
                        | '%'
                        | '!'
                        | '('
                        | ')'
                        | ';'
                        | '$'
                        | '`'
                )
        })
        .collect();

    let cleaned = cleaned.trim_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        return Err(DesktopError::new(
            "UNSAFE_ASSET_FILENAME",
            "Asset filename became empty after sanitization",
        ));
    }

    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_lowercase();
    if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
        return Err(DesktopError::new(
            "UNSAFE_ASSET_FILENAME",
            format!("Reserved OS filename '{cleaned}' is not permitted"),
        ));
    }

    if let Some((stem, ext)) = cleaned.rsplit_once('.') {
        let lower_ext = ext.to_ascii_lowercase();
        if BLOCKED_EXECUTABLE_EXTENSIONS.contains(&lower_ext.as_str()) {
            return Err(DesktopError::new(
                "EXECUTABLE_ASSET_BLOCKED",
                format!("Opening executable file type '.{lower_ext}' is blocked for safety"),
            ));
        }
        if ext.len() > 32 {
            return Err(DesktopError::invalid_input("Invalid file extension"));
        }
        let mut prefix = String::new();
        for c in stem.chars().take(119 - ext.chars().count()) {
            if prefix.len() + c.len_utf8() + 1 + ext.len() > 240 {
                break;
            }
            prefix.push(c);
        }
        Ok(format!("{prefix}.{ext}"))
    } else {
        Err(DesktopError::new(
            "EXECUTABLE_ASSET_BLOCKED",
            "Files without a known safe extension cannot be opened externally",
        ))
    }
}

/// Removes stale staged temp directories older than 24h to keep cache clean.
pub fn cleanup_stale_open_assets(base_cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(base_cache_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if let Ok(modified) = meta.modified() {
            if now.duration_since(modified).unwrap_or_default() > TEMP_ASSET_MAX_AGE {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(p);
                } else {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
}

/// Writes asset bytes safely into an isolated per-request subdirectory under `base_cache_dir`,
/// enforces `0600` non-executable permissions, and marks macOS quarantine xattr.
pub fn stage_asset_for_open(
    base_cache_dir: &Path,
    raw_name: &str,
    bytes: &[u8],
) -> DesktopResult<PathBuf> {
    if bytes.is_empty() {
        return Err(DesktopError::invalid_input("Asset content is empty"));
    }
    if bytes.len() > MAX_OPEN_ASSET_BYTES {
        return Err(DesktopError::invalid_input(
            "Asset exceeds 200 MiB external open limit",
        ));
    }
    let safe_name = sanitize_and_validate_asset_filename(raw_name)?;
    cleanup_stale_open_assets(base_cache_dir);

    let slot_dir = base_cache_dir.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&slot_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create open-asset dir: {e}")))?;

    let target = slot_dir.join(&safe_name);
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&target)
            .map_err(|e| DesktopError::storage(format!("Failed to write open-asset file: {e}")))?;
        f.write_all(bytes)
            .map_err(|e| DesktopError::storage(format!("Failed to write asset bytes: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync asset file: {e}")))?;
    }

    #[cfg(target_os = "macos")]
    apply_macos_quarantine(&target);

    Ok(target)
}

#[cfg(target_os = "macos")]
fn apply_macos_quarantine(path: &Path) {
    use std::ffi::CString;
    let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) else {
        return;
    };
    let attr = c"com.apple.quarantine";
    let val = b"0081;00000000;BotSeat;";
    unsafe {
        let _ = libc::setxattr(
            c_path.as_ptr(),
            attr.as_ptr(),
            val.as_ptr().cast(),
            val.len(),
            0,
            0,
        );
    }
}

pub(crate) fn invoke_os_opener(path: &Path, mode: &str) -> DesktopResult<()> {
    let path_str = path.to_string_lossy().into_owned();
    #[cfg(target_os = "macos")]
    {
        let status = match mode {
            "open_with" => return platform::choose(path),
            "reveal" => std::process::Command::new("/usr/bin/open")
                .args(["-R", &path_str])
                .status(),
            _ => std::process::Command::new("/usr/bin/open")
                .arg(&path_str)
                .status(),
        }
        .map_err(|e| DesktopError::internal(format!("Failed to launch macOS open: {e}")))?;
        if !status.success() {
            return Err(DesktopError::internal(
                "macOS open returned non-zero status",
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Strictly avoids `cmd.exe /C start` to eliminate shell metacharacter command injection!
        match mode {
            "reveal" => {
                // `explorer.exe /select,<path>` commonly exits with status 1 even on success.
                std::process::Command::new("explorer.exe")
                    .arg(format!("/select,{path_str}"))
                    .spawn()
                    .map_err(|e| {
                        DesktopError::internal(format!("Failed to launch Windows Explorer: {e}"))
                    })?;
                Ok(())
            }
            "open_with" => platform::choose(path),
            _ => windows_shell_execute(&path_str, "open"),
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if mode == "reveal" {
            path.parent().unwrap_or(path).to_string_lossy().into_owned()
        } else {
            path_str
        };
        let status = std::process::Command::new("xdg-open")
            .arg(&target)
            .status()
            .map_err(|e| DesktopError::internal(format!("Failed to launch xdg-open: {e}")))?;
        if !status.success() {
            return Err(DesktopError::internal("xdg-open returned non-zero status"));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn windows_shell_execute(path_str: &str, verb: &str) -> DesktopResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let verb_w: Vec<u16> = std::ffi::OsStr::new(verb)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let path_w: Vec<u16> = std::ffi::OsStr::new(path_str)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let rc = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc.0 as isize) <= 32 {
        return Err(DesktopError::internal(format!(
            "ShellExecuteW failed with code {}",
            rc.0 as isize
        )));
    }
    Ok(())
}

#[tauri::command]
pub async fn open_asset(
    window: WebviewWindow,
    app: AppHandle,
    request: OpenAssetRequest,
) -> DesktopResult<OpenAssetResult> {
    ensure_main_window(&window, "open_asset")?;
    let mode = request.mode.trim().to_ascii_lowercase();
    if !matches!(
        mode.as_str(),
        "default" | "open_with" | "reveal" | "application"
    ) {
        return Err(DesktopError::invalid_input("Unsupported open mode"));
    }
    let extension = asset_extension(&request.file_name)?;

    let base_dir = app
        .path()
        .app_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("botseat-cache"))
        .join("open-asset");

    let file_name = request.file_name;
    let b64 = request.bytes_base64;
    let mode_clone = mode.clone();

    let staged = tokio::task::spawn_blocking(move || -> DesktopResult<PathBuf> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| {
                DesktopError::invalid_input(format!("Invalid base64 asset payload: {e}"))
            })?;
        let path = stage_asset_for_open(&base_dir, &file_name, &bytes)?;
        if mode_clone == "application" {
            let id = request
                .application_id
                .ok_or_else(|| DesktopError::invalid_input("Missing application ID"))?;
            #[cfg(any(target_os = "macos", windows))]
            platform::applications(&extension, Some((&id, &path)))?;
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                let _ = (id, extension);
                return Err(DesktopError::invalid_input(
                    "Application selection not available",
                ));
            }
        } else {
            invoke_os_opener(&path, &mode_clone)?;
        }
        Ok(path)
    })
    .await
    .map_err(|e| DesktopError::internal(format!("open_asset worker failed: {e}")))??;

    Ok(OpenAssetResult {
        path: staged.to_string_lossy().into_owned(),
        mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn blocks_path_traversal_shell_metachars_and_executables() {
        for traversal in [
            "../secret.pdf",
            "..\\secret.pdf",
            "dir/report.pdf",
            "C:\\Windows\\report.pdf",
            "CON.pdf",
        ] {
            let err = sanitize_and_validate_asset_filename(traversal).unwrap_err();
            assert_eq!(err.code, "UNSAFE_ASSET_FILENAME");
        }

        // Shell metacharacters must be stripped completely
        let cleaned = sanitize_and_validate_asset_filename("a&calc^%!();$`b.pdf").unwrap();
        assert_eq!(cleaned, "acalcb.pdf");
        assert!(!cleaned.contains('&'));
        assert!(!cleaned.contains('^'));
        assert!(!cleaned.contains('%'));

        for exec in [
            "payload.exe",
            "PAYLOAD.EXE",
            "report.pdf.exe",
            "installer.app",
            "run.command",
            "script.sh",
            "macro.ps1",
            "dropper.bat",
            "update.dmg",
            "pkg.pkg",
            "exploit.vbs",
            "noextension",
        ] {
            let err = sanitize_and_validate_asset_filename(exec).unwrap_err();
            assert_eq!(err.code, "EXECUTABLE_ASSET_BLOCKED");
        }
    }

    #[test]
    fn stages_safe_documents_with_non_executable_permissions() {
        let long = "report".repeat(43);
        let safe = sanitize_and_validate_asset_filename(&format!("{long}.xlsx")).unwrap();
        assert!(safe.ends_with(".xlsx") && safe.len() == 120);
        assert!(sanitize_and_validate_asset_filename(&format!("{long}.xlsx.exe")).is_err());
        let dir = tempdir().unwrap();
        for safe in [
            "Q4-交付验收报告.pdf",
            "budget_2026.xlsx",
            "spec.docx",
            "diagram.png",
        ] {
            let staged = stage_asset_for_open(dir.path(), safe, b"%PDF-1.7 sample").unwrap();
            assert!(staged.is_file());
            assert_eq!(staged.file_name().unwrap().to_string_lossy(), safe);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }
        }
    }
}
