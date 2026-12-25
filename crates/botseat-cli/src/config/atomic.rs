//! Atomic `0600` file writes (`temp` + `0600` + `fsync` + `rename`), `0700` directories,
//! exclusive log file creation, and symlink-free path verification.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;

use crate::errors::{CliError, CliResult};

/// Ensure a directory exists with `0700` permissions on POSIX.
pub fn ensure_dir_0700(dir: &Path) -> CliResult<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomically write `content` to `target` using a same-directory temp file with `0600` mode,
/// `fsync`, and atomic `rename`.
pub fn write_atomic_0600(target: &Path, content: &[u8]) -> CliResult<()> {
    let parent = target.parent().ok_or_else(|| {
        CliError::invalid_input(format!(
            "Cannot determine parent directory for {}",
            target.display()
        ))
    })?;
    ensure_dir_0700(parent)?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_name = format!(".{file_name}.tmp.{}", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> CliResult<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp_path, target)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

/// Open a file for appending with `0600` mode (creating parent directory if needed).
pub fn open_append_0600(target: &Path) -> CliResult<File> {
    if let Some(parent) = target.parent() {
        ensure_dir_0700(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Create a brand-new exclusive file (`O_CREAT | O_EXCL`, `0600`) for bootstrap logs.
pub fn create_exclusive_0600(target: &Path) -> CliResult<File> {
    if let Some(parent) = target.parent() {
        ensure_dir_0700(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(target)?;
    Ok(file)
}

/// Append a single line to a `0600` file (used by `update-events.jsonl` and logs).
pub fn append_line_0600(target: &Path, line: &str) -> CliResult<()> {
    let mut file = open_append_0600(target)?;
    writeln!(file, "{line}")?;
    file.sync_data()?;
    Ok(())
}

/// Check POSIX permissions of a file, returning the Unix mode bits (e.g., `0o600`).
#[cfg(unix)]
pub fn file_mode_unix(path: &Path) -> CliResult<u32> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path)?;
    Ok(meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
pub fn file_mode_unix(_path: &Path) -> CliResult<u32> {
    Ok(0o600)
}

/// Normalize well-known macOS OS-level root aliases (`/var`, `/tmp`, `/etc` -> `/private/*`)
/// without resolving user-created symlinks.
fn normalize_os_root_aliases(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let s = path.to_string_lossy();
        for prefix in ["/var/", "/tmp/", "/etc/"] {
            if s.starts_with(prefix) {
                return PathBuf::from(format!("/private{s}"));
            }
        }
        if matches!(s.as_ref(), "/var" | "/tmp" | "/etc") {
            return PathBuf::from(format!("/private{s}"));
        }
    }
    path.to_path_buf()
}

/// Return true if every component along `path` (up to existing prefixes) is free of symlinks,
/// and for existing paths its `canonicalize()` matches the normalized lexical path.
pub fn is_symlink_free(path: &Path) -> bool {
    let normalized = normalize_os_root_aliases(path);
    let mut current = PathBuf::new();
    for comp in normalized.components() {
        match comp {
            Component::Prefix(p) => current.push(p.as_os_str()),
            Component::RootDir => current.push(comp.as_os_str()),
            Component::CurDir => continue,
            Component::ParentDir => return false,
            Component::Normal(part) => {
                current.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&current)
                    && meta.file_type().is_symlink()
                {
                    return false;
                }
            }
        }
    }
    #[cfg(unix)]
    if normalized.exists() {
        match std::fs::canonicalize(&normalized) {
            Ok(real) => real == normalized,
            Err(_) => false,
        }
    } else {
        true
    }
    #[cfg(not(unix))]
    {
        // On Windows, `std::fs::canonicalize` prepends `\\?\` and expands 8.3 short paths
        // (e.g. `RUNNER~1`), so lexical equality against `normalized` always fails even on clean
        // paths. Component-wise `symlink_metadata` above already rejects symlinks/reparse points.
        true
    }
}

/// Check symlink safety relative to an anchor directory (checks anchor and every descendant component).
pub fn is_path_safe_under(base: &Path, child: &Path) -> bool {
    if !is_symlink_free(base) {
        return false;
    }
    let rel = match child.strip_prefix(base) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                cur.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    return false;
                }
            }
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomic_0600_and_detects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret.env");
        write_atomic_0600(&file, b"BOTSEAT_AUTH_SECRET=abc\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "BOTSEAT_AUTH_SECRET=abc\n"
        );
        #[cfg(unix)]
        assert_eq!(file_mode_unix(&file).unwrap(), 0o600);

        assert!(is_path_safe_under(dir.path(), &file));

        #[cfg(unix)]
        {
            let link = dir.path().join("link.env");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(!is_path_safe_under(dir.path(), &link));
        }
    }
}
