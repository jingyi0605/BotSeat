use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DesktopError, DesktopResult};

pub const MAX_BOTDOCK_DROP_FILES: usize = 10;
pub const MAX_BOTDOCK_DROP_TOTAL_BYTES: u64 = 200 * 1024 * 1024;
pub const DRAG_LEAVE_DEBOUNCE_MS: u64 = 80;
pub const DRAG_POLL_INTERVAL_MS: u64 = 8;
pub const DRAG_POLL_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DroppedFileSummary {
    pub id: String,
    pub file_name: String,
    pub mime_type: String,
    pub byte_size: u64,
    pub bytes: Vec<u8>,
}

/// Sniffs real image MIME types exclusively from file magic bytes — never trusts forged extensions!
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Infers MIME for non-image files while refusing to label non-image magic bytes as an image.
pub fn resolve_safe_mime(file_name: &str, bytes: &[u8]) -> String {
    if let Some(img) = sniff_image_mime(bytes) {
        return img.to_string();
    }
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "pdf" if bytes.starts_with(b"%PDF-") => "application/pdf".to_string(),
        "csv" => "text/csv".to_string(),
        "tsv" => "text/tab-separated-values".to_string(),
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
        "docx" => {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string()
        }
        "txt" | "md" | "log" | "json" | "ts" | "tsx" | "js" | "rs" | "py" => {
            "text/plain".to_string()
        }
        "mp4" => "video/mp4".to_string(),
        "webm" => "video/webm".to_string(),
        // Forged image extension (e.g. `.png` without PNG magic bytes) is downgraded safely
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "application/octet-stream".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

/// Validates a plain file name has no path separators, null bytes, or `..` traversal.
pub fn validate_safe_file_name(name: &str) -> DesktopResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.len() > 255
    {
        return Err(DesktopError::invalid_input(format!(
            "Unsafe dropped file name: {name}"
        )));
    }
    Ok(trimmed.to_string())
}

/// Creates a `0700`-permission isolated temp directory for macOS `NSFilePromiseReceiver` fulfillment.
pub fn prepare_file_promise_dir(base_temp: &Path) -> DesktopResult<PathBuf> {
    let dir = base_temp.join(format!("botseat-promise-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create promise dir: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| DesktopError::storage(format!("Failed to chmod promise dir 0700: {e}")))?;
    }
    Ok(dir)
}

/// Opens a dropped file safely with `O_NOFOLLOW` on Unix to prevent symlink traversal,
/// verifies it is a regular file within the 200 MiB ceiling, and reads its bytes.
pub fn read_file_nofollow(path: &Path, remaining_budget: u64) -> DesktopResult<Vec<u8>> {
    let symlink_meta = fs::symlink_metadata(path)
        .map_err(|e| DesktopError::invalid_input(format!("Cannot stat dropped file: {e}")))?;
    if symlink_meta.file_type().is_symlink() {
        return Err(DesktopError::invalid_input(
            "Symlinks are rejected for dropped files (O_NOFOLLOW policy)",
        ));
    }
    if !symlink_meta.is_file() {
        return Err(DesktopError::invalid_input(
            "Only regular files can be dropped onto BotDock",
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }

    let file = opts
        .open(path)
        .map_err(|e| DesktopError::invalid_input(format!("Failed to open dropped file: {e}")))?;
    let meta = file
        .metadata()
        .map_err(|e| DesktopError::invalid_input(format!("Failed to inspect dropped file: {e}")))?;
    if !meta.is_file() {
        return Err(DesktopError::invalid_input(
            "Dropped path is not a regular file",
        ));
    }
    let size = meta.len();
    if size > MAX_BOTDOCK_DROP_TOTAL_BYTES || size > remaining_budget {
        return Err(DesktopError::invalid_input(
            "Dropped attachment batch exceeds 200 MiB limit",
        ));
    }

    let mut buf = Vec::with_capacity(size as usize);
    file.take(remaining_budget + 1)
        .read_to_end(&mut buf)
        .map_err(|e| DesktopError::storage(format!("Failed to read dropped file: {e}")))?;
    if (buf.len() as u64) > remaining_budget {
        return Err(DesktopError::invalid_input(
            "Dropped attachment batch exceeds 200 MiB limit",
        ));
    }
    Ok(buf)
}

/// Ingests up to 10 dropped files (`<= 200 MiB` total) with `O_NOFOLLOW`, filename sanitization,
/// and magic-byte image MIME sniffing.
pub fn ingest_dropped_paths(paths: &[PathBuf]) -> DesktopResult<Vec<DroppedFileSummary>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    if paths.len() > MAX_BOTDOCK_DROP_FILES {
        return Err(DesktopError::invalid_input(format!(
            "BotDock accepts at most {MAX_BOTDOCK_DROP_FILES} dropped files at once"
        )));
    }

    let mut remaining = MAX_BOTDOCK_DROP_TOTAL_BYTES;
    let mut results = Vec::with_capacity(paths.len());

    for path in paths {
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| DesktopError::invalid_input("Dropped file has non-UTF-8 name"))?;
        let file_name = validate_safe_file_name(raw_name)?;
        let bytes = read_file_nofollow(path, remaining)?;
        let byte_size = bytes.len() as u64;
        remaining = remaining.saturating_sub(byte_size);
        let mime_type = resolve_safe_mime(&file_name, &bytes);
        results.push(DroppedFileSummary {
            id: Uuid::new_v4().to_string(),
            file_name,
            mime_type,
            byte_size,
            bytes,
        });
    }

    Ok(results)
}
