//! Strict path canonicalization and directory-scope boundary enforcement (`FP-047`, NFR 2.3).
//!
//! Blocks path traversal (`..`), null bytes, and symlink escapes outside `workspaceRoot`
//! or an explicit `X-BotSeat-Directory-Scope`.

use std::fs;
use std::path::{Component, Path, PathBuf};

use botseat_core::CoreError;

/// Validate a safe single-segment identifier (`botId`, `runId`, `formId`, `sessionId`).
pub fn validate_safe_segment(raw: &str, field: &str) -> Result<(), CoreError> {
    if raw.is_empty() || raw.len() > 128 {
        return Err(CoreError::validation(
            "invalid_request",
            format!("{field} must be 1..=128 characters"),
        ));
    }
    if raw == "." || raw == ".." || raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
        return Err(CoreError::validation(
            "invalid_request",
            format!("{field} contains forbidden path characters"),
        ));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return Err(CoreError::validation(
            "invalid_request",
            format!("{field} contains unsupported characters"),
        ));
    }
    Ok(())
}

/// Resolve and confine `candidate` strictly inside `root` (and optional relative `directory_scope`).
///
/// Works both for existing paths and not-yet-created target paths by canonicalizing the deepest
/// existing ancestor and verifying no symlink or `..` escapes `effective_root`.
pub fn resolve_confined_path(
    workspace_root: &Path,
    directory_scope: Option<&str>,
    candidate: &str,
) -> Result<PathBuf, CoreError> {
    if candidate.contains('\0') {
        return Err(CoreError::validation(
            "path_traversal_denied",
            "Path must not contain null bytes",
        ));
    }

    fs::create_dir_all(workspace_root).map_err(|e| {
        CoreError::unavailable(
            "workspace_unavailable",
            format!("Failed to ensure workspace root: {e}"),
        )
    })?;
    let canonical_root = fs::canonicalize(workspace_root).map_err(|e| {
        CoreError::unavailable(
            "workspace_unavailable",
            format!("Failed to canonicalize workspace root: {e}"),
        )
    })?;

    let effective_root = if let Some(scope) = directory_scope.filter(|s| !s.trim().is_empty()) {
        let scoped = resolve_within_root(&canonical_root, scope)?;
        if scoped.exists() {
            let real_scoped = fs::canonicalize(&scoped).map_err(|e| {
                CoreError::validation(
                    "path_traversal_denied",
                    format!("Failed to resolve directory scope: {e}"),
                )
            })?;
            if !real_scoped.starts_with(&canonical_root) {
                return Err(CoreError::validation(
                    "path_traversal_denied",
                    "directoryScope escapes workspaceRoot via symlink",
                ));
            }
            real_scoped
        } else {
            scoped
        }
    } else {
        canonical_root
    };

    resolve_within_root(&effective_root, candidate)
}

fn resolve_within_root(root: &Path, candidate: &str) -> Result<PathBuf, CoreError> {
    let trimmed = candidate.trim();
    let cand_path = Path::new(trimmed);

    // Build a normalized lexical path first to reject explicit `..` traversal.
    let combined = if cand_path.is_absolute() {
        cand_path.to_path_buf()
    } else {
        root.join(cand_path)
    };

    let mut normalized = PathBuf::new();
    for comp in combined.components() {
        match comp {
            Component::Prefix(p) => normalized.push(p.as_os_str()),
            Component::RootDir => normalized.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => normalized.push(seg),
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(CoreError::validation(
                        "path_traversal_denied",
                        "Path attempts to traverse above root",
                    ));
                }
            }
        }
    }

    // Check symlink resolution on the deepest existing ancestor.
    let mut existing = normalized.as_path();
    let mut suffix_parts: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix_parts.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }

    let mut resolved = fs::canonicalize(existing).map_err(|e| {
        CoreError::validation(
            "path_traversal_denied",
            format!("Unable to resolve path boundary: {e}"),
        )
    })?;
    for part in suffix_parts.into_iter().rev() {
        resolved.push(part);
    }

    // Also canonicalize root if it already exists on disk (macOS `/var` -> `/private/var`).
    let boundary = if root.exists() {
        fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
    } else {
        root.to_path_buf()
    };

    if !resolved.starts_with(&boundary) {
        return Err(CoreError::validation(
            "path_traversal_denied",
            format!(
                "Path '{}' escapes allowed boundary '{}'",
                candidate,
                boundary.display()
            ),
        ));
    }

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_traversal_and_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let outside = tmp.path().join("secret");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let ok = resolve_confined_path(&ws, None, "bot-1/sub/file.txt").unwrap();
        assert!(ok.ends_with("bot-1/sub/file.txt"));

        assert!(resolve_confined_path(&ws, None, "../secret/a.txt").is_err());
        assert!(resolve_confined_path(&ws, Some("scoped"), "../escape.txt").is_err());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, ws.join("escape_link")).unwrap();
            assert!(resolve_confined_path(&ws, None, "escape_link/pwn.txt").is_err());
        }
    }
}
