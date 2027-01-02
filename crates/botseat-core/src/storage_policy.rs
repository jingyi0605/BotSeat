//! Zero-IO unified OS sandbox runtime-vs-artifact directory classification (`Spec 022.1`).

use uuid::Uuid;

/// Classification of an entry under `workspace_root` (OS sandbox workspace).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsSandboxEntryKind {
    /// Sandbox component, isolated home, runtime, or installed toolchain (non-cleanable).
    Runtime,
    /// Task-generated workspace artifacts and scratch files (cleanable).
    Artifacts,
}

/// Top-level directory names under `workspace_root` that belong to sandbox runtime/components
/// rather than cleanable task artifacts.
const OS_SANDBOX_RUNTIME_TOP_DIRS: &[&str] = &[
    ".botseat-home",
    ".botseat-runtime",
    "runtime",
    "engine",
    "bin",
    "lib",
    "share",
    "tools",
    "agent-tools",
    ".aiteamos",
    ".outcomego",
    ".venv",
    "venv",
    "node_modules",
    ".pnpm-store",
    ".npm",
    ".cache",
    ".cargo",
    ".rustup",
    ".local",
    ".config",
];

/// Returns `true` if a top-level directory name under `workspace_root` represents a protected
/// OS sandbox runtime/component/toolchain directory (non-cleanable).
pub fn is_os_sandbox_runtime_top_dir_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if OS_SANDBOX_RUNTIME_TOP_DIRS.contains(&lower.as_str()) {
        return true;
    }
    (lower.ends_with("-venv") && lower.len() > "-venv".len())
        || (lower.ends_with("_venv") && lower.len() > "_venv".len())
}

/// Returns `true` if a directory name is a standard UUID (e.g. a per-bot OS sandbox folder).
pub fn is_os_sandbox_bot_id_dir_name(name: &str) -> bool {
    Uuid::parse_str(name.trim()).is_ok()
}

/// Returns `true` if a child directory name inside `<workspace_root>/<entry>/` indicates
/// that `<entry>` is a per-bot OS sandbox container directory (`workspace`, `.botseat-tmp`, `.botseat-home`).
pub fn is_os_sandbox_bot_container_marker(child_name: &str) -> bool {
    matches!(child_name, "workspace" | ".botseat-tmp" | ".botseat-home")
}

/// Classify a direct child inside a per-bot OS sandbox container directory (`<workspace_root>/<bot_id>/<child>`).
/// `workspace` and `.botseat-tmp` hold cleanable task artifacts; `.botseat-home` and any other
/// sandbox-managed runtime files/directories are preserved as non-cleanable runtime space.
pub fn classify_os_sandbox_bot_child(child_name: &str) -> OsSandboxEntryKind {
    if matches!(child_name, "workspace" | ".botseat-tmp") {
        OsSandboxEntryKind::Artifacts
    } else {
        OsSandboxEntryKind::Runtime
    }
}

/// Classify a non-bot-container top-level entry directly under `workspace_root`.
pub fn classify_os_sandbox_top_entry(name: &str, is_dir: bool) -> OsSandboxEntryKind {
    if is_dir && is_os_sandbox_runtime_top_dir_name(name) {
        OsSandboxEntryKind::Runtime
    } else {
        OsSandboxEntryKind::Artifacts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_sandbox_classification_separates_runtime_from_artifacts() {
        assert_eq!(
            classify_os_sandbox_bot_child(".botseat-home"),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_bot_child("workspace"),
            OsSandboxEntryKind::Artifacts
        );
        assert_eq!(
            classify_os_sandbox_bot_child(".botseat-tmp"),
            OsSandboxEntryKind::Artifacts
        );

        assert_eq!(
            classify_os_sandbox_top_entry("tools", true),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_top_entry("agent-tools", true),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_top_entry("musicdl-venv", true),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_top_entry(".pnpm-store", true),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_top_entry(".outcomego", true),
            OsSandboxEntryKind::Runtime
        );
        assert_eq!(
            classify_os_sandbox_top_entry("generated-images", true),
            OsSandboxEntryKind::Artifacts
        );
        assert_eq!(
            classify_os_sandbox_top_entry("core.280459", false),
            OsSandboxEntryKind::Artifacts
        );
        assert_eq!(
            classify_os_sandbox_top_entry("tools", false),
            OsSandboxEntryKind::Artifacts
        );
        assert!(is_os_sandbox_bot_id_dir_name(
            "0195f7a2-7b4d-7c89-b1e2-1234567890ab"
        ));
        assert!(!is_os_sandbox_bot_id_dir_name("generated-images"));
    }
}
