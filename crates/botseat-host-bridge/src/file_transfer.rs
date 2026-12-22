//! Streaming host file transfer client with `256 MiB` single-file hard limit,
//! `O_NOFOLLOW` symlink-escape protection, atomic `.part` staging, SHA-256 verification,
//! and immediate cancellation cleanup (`FP-098`).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use botseat_core::CoreError;
use botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES;
use futures_util::{Stream, StreamExt};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CHUNK_SIZE: usize = 64 * 1024;

/// Validate a host file path against NUL bytes, parent traversal (`..`), and optional root jail.
pub fn validate_host_transfer_path(
    raw_path: &Path,
    confined_root: Option<&Path>,
) -> Result<PathBuf, CoreError> {
    let s = raw_path.to_string_lossy();
    if s.trim().is_empty() || s.contains('\0') {
        return Err(CoreError::validation(
            "file_transfer_path_invalid",
            "Transfer path must be non-empty and contain no NUL bytes",
        ));
    }
    if raw_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(CoreError::validation(
            "file_transfer_path_invalid",
            "Transfer path must not contain '..' traversal segments",
        ));
    }

    if let Some(root) = confined_root {
        let canonical_root = fs::canonicalize(root).map_err(|e| {
            CoreError::validation(
                "file_transfer_path_invalid",
                format!("Confined root unavailable: {e}"),
            )
        })?;
        let candidate = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            canonical_root.join(raw_path)
        };
        // Check existing parent directory via canonicalize to catch symlinked parent escape
        let parent = candidate.parent().ok_or_else(|| {
            CoreError::validation("file_transfer_path_invalid", "Target path has no parent")
        })?;
        if parent.exists() {
            let canonical_parent = fs::canonicalize(parent).map_err(|e| {
                CoreError::validation(
                    "file_transfer_path_invalid",
                    format!("Parent directory invalid: {e}"),
                )
            })?;
            if !canonical_parent.starts_with(&canonical_root) {
                return Err(CoreError::validation(
                    "file_transfer_path_invalid",
                    "Target path escapes confined host root via symlink",
                ));
            }
        }
        if candidate.exists() {
            let meta = fs::symlink_metadata(&candidate)
                .map_err(|e| CoreError::validation("file_transfer_path_invalid", e.to_string()))?;
            if meta.file_type().is_symlink() {
                return Err(CoreError::validation(
                    "file_transfer_path_invalid",
                    "Refusing symlink target in file transfer",
                ));
            }
        }
        return Ok(candidate);
    }

    Ok(raw_path.to_path_buf())
}

/// Open a regular file for reading with `O_NOFOLLOW` on Unix, rejecting symlinks and files
/// exceeding `MAX_HOST_FILE_TRANSFER_BYTES` (`256 MiB`).
pub fn open_read_no_follow(path: &Path, max_bytes: u64) -> Result<(File, u64), CoreError> {
    let limit = max_bytes.min(MAX_HOST_FILE_TRANSFER_BYTES);

    // Pre-check symlink metadata for cross-platform safety
    let sym_meta = fs::symlink_metadata(path).map_err(|e| {
        CoreError::validation(
            "file_transfer_path_invalid",
            format!("Source file unreadable: {e}"),
        )
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(CoreError::validation(
            "file_transfer_path_invalid",
            "Refusing to read symlinked source file (O_NOFOLLOW)",
        ));
    }
    if !sym_meta.is_file() {
        return Err(CoreError::validation(
            "file_transfer_path_invalid",
            "Source path must be a regular file",
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }

    let file = opts.open(path).map_err(|e| {
        CoreError::validation(
            "file_transfer_path_invalid",
            format!("Failed to open source file with O_NOFOLLOW: {e}"),
        )
    })?;
    let meta = file.metadata().map_err(|e| {
        CoreError::validation("file_transfer_path_invalid", format!("stat failed: {e}"))
    })?;
    if !meta.is_file() {
        return Err(CoreError::validation(
            "file_transfer_path_invalid",
            "Opened descriptor is not a regular file",
        ));
    }
    let len = meta.len();
    if len > limit {
        return Err(CoreError::validation(
            "file_transfer_too_large",
            format!("File size {len} exceeds maximum allowed {limit} bytes"),
        ));
    }
    Ok((file, len))
}

#[derive(Debug, Clone)]
pub struct TransferDigestSummary {
    pub byte_size: u64,
    pub sha256: String,
}

/// Host-side streaming file transfer helper (`CopyToBox` / `CopyFromBox`).
#[derive(Debug, Clone)]
pub struct HostFileTransferClient {
    confined_root: Option<PathBuf>,
    max_bytes: u64,
}

impl Default for HostFileTransferClient {
    fn default() -> Self {
        Self {
            confined_root: None,
            max_bytes: MAX_HOST_FILE_TRANSFER_BYTES,
        }
    }
}

impl HostFileTransferClient {
    pub fn new(confined_root: Option<PathBuf>) -> Self {
        Self {
            confined_root,
            max_bytes: MAX_HOST_FILE_TRANSFER_BYTES,
        }
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes.min(MAX_HOST_FILE_TRANSFER_BYTES);
        self
    }

    /// Stream-read a host file (`O_NOFOLLOW`, `<= 256 MiB`) into a sink writer (e.g., staging file
    /// or HTTP body pipe) without ever buffering the entire file in memory.
    pub fn stream_copy_from_host<W: Write>(
        &self,
        host_path: &Path,
        mut sink: W,
        cancel: &CancellationToken,
    ) -> Result<TransferDigestSummary, CoreError> {
        let safe_path = validate_host_transfer_path(host_path, self.confined_root.as_deref())?;
        let (mut file, _declared_len) = open_read_no_follow(&safe_path, self.max_bytes)?;

        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut total = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::conflict(
                    "file_transfer_cancelled",
                    "File transfer was cancelled or revoked mid-stream",
                ));
            }
            let n = file.read(&mut buf).map_err(|e| {
                CoreError::unavailable("file_transfer_io", format!("Read failed: {e}"))
            })?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > self.max_bytes {
                return Err(CoreError::validation(
                    "file_transfer_too_large",
                    format!("File grew past maximum allowed {} bytes", self.max_bytes),
                ));
            }
            hasher.update(&buf[..n]);
            sink.write_all(&buf[..n]).map_err(|e| {
                CoreError::unavailable("file_transfer_io", format!("Sink write failed: {e}"))
            })?;
        }
        sink.flush().map_err(|e| {
            CoreError::unavailable("file_transfer_io", format!("Sink flush failed: {e}"))
        })?;
        Ok(TransferDigestSummary {
            byte_size: total,
            sha256: hex::encode(hasher.finalize()),
        })
    }

    /// Stream-write chunks from an async byte stream into a `.part` temp file, verifying
    /// `<= 256 MiB`, optional expected SHA-256, and cancellation/revocation before atomic rename.
    /// Guarantees `.part` is deleted on ANY error, overflow, or cancellation!
    pub async fn stream_write_to_host<S, E>(
        &self,
        host_dest: &Path,
        mut stream: S,
        expected_sha256: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<TransferDigestSummary, CoreError>
    where
        S: Stream<Item = Result<bytes::Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let safe_dest = validate_host_transfer_path(host_dest, self.confined_root.as_deref())?;
        let parent = safe_dest.parent().ok_or_else(|| {
            CoreError::validation("file_transfer_path_invalid", "Destination has no parent")
        })?;
        fs::create_dir_all(parent).map_err(|e| {
            CoreError::unavailable("file_transfer_io", format!("Create parent dir failed: {e}"))
        })?;
        // Re-verify parent after creation in case of symlinked ancestor
        let _ = validate_host_transfer_path(&safe_dest, self.confined_root.as_deref())?;

        // Refuse overwriting an existing symlink
        if safe_dest.exists()
            && fs::symlink_metadata(&safe_dest)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
        {
            return Err(CoreError::validation(
                "file_transfer_path_invalid",
                "Refusing to overwrite symlink destination",
            ));
        }

        let part_path = parent.join(format!(".botseat-xfer-{}.part", Uuid::new_v4()));
        let mut std_opts = OpenOptions::new();
        std_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            std_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let std_file = std_opts.open(&part_path).map_err(|e| {
            CoreError::unavailable("file_transfer_io", format!("Create .part failed: {e}"))
        })?;
        let mut file = tokio::fs::File::from_std(std_file);

        let mut hasher = Sha256::new();
        let mut total = 0u64;

        let write_result: Result<(), CoreError> = async {
            loop {
                let next_item = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(CoreError::conflict(
                            "file_transfer_cancelled",
                            "File transfer cancelled or revoked mid-stream",
                        ));
                    }
                    item = stream.next() => item,
                };
                let Some(chunk_res) = next_item else {
                    break;
                };
                let chunk = chunk_res.map_err(|e| {
                    CoreError::unavailable("file_transfer_io", format!("Stream read failed: {e}"))
                })?;
                total = total.saturating_add(chunk.len() as u64);
                if total > self.max_bytes {
                    return Err(CoreError::validation(
                        "file_transfer_too_large",
                        format!(
                            "Incoming file stream exceeded {} bytes (256 MiB) hard limit",
                            self.max_bytes
                        ),
                    ));
                }
                hasher.update(&chunk);
                file.write_all(&chunk).await.map_err(|e| {
                    CoreError::unavailable("file_transfer_io", format!("Write .part failed: {e}"))
                })?;
            }
            file.flush().await.map_err(|e| {
                CoreError::unavailable("file_transfer_io", format!("Flush .part failed: {e}"))
            })?;
            file.sync_all().await.map_err(|e| {
                CoreError::unavailable("file_transfer_io", format!("Sync .part failed: {e}"))
            })?;
            Ok(())
        }
        .await;

        drop(file);

        if let Err(err) = write_result {
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }

        let actual_sha256 = hex::encode(hasher.finalize());
        if let Some(exp) = expected_sha256
            && !exp.eq_ignore_ascii_case(&actual_sha256)
        {
            let _ = fs::remove_file(&part_path);
            return Err(CoreError::validation(
                "file_transfer_checksum_mismatch",
                format!("SHA-256 mismatch: expected {exp}, got {actual_sha256}"),
            ));
        }

        if let Err(e) = fs::rename(&part_path, &safe_dest) {
            let _ = fs::remove_file(&part_path);
            return Err(CoreError::unavailable(
                "file_transfer_io",
                format!("Atomic rename of .part file failed: {e}"),
            ));
        }

        Ok(TransferDigestSummary {
            byte_size: total,
            sha256: actual_sha256,
        })
    }
}
