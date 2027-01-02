//! Zero-IO server storage auto-cleanup policy (`system_settings(namespace = 'storage_policy')`)
//! and unified OS sandbox runtime-vs-artifact directory classification (`Spec 022.1`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::CoreError;
use crate::library::BOT_DELETE_TRASH_RETENTION_DAYS;

/// Maximum allowed retention window in days (10 years).
pub const MAX_STORAGE_RETENTION_DAYS: u32 = 3650;

/// Default retention window (days) for manually trashed library entries.
pub const DEFAULT_TRASH_RETENTION_DAYS: u32 = 30;

/// Default retention window (days) for archived files from deleted bots.
pub const DEFAULT_ARCHIVED_BOT_FILES_RETENTION_DAYS: u32 = BOT_DELETE_TRASH_RETENTION_DAYS as u32;

/// Default retention window (days) for historical server events and execution logs.
pub const DEFAULT_LOG_RETENTION_DAYS: u32 = 30;

fn default_trash_retention_days() -> Option<u32> {
    Some(DEFAULT_TRASH_RETENTION_DAYS)
}

fn default_archived_bot_files_retention_days() -> Option<u32> {
    Some(DEFAULT_ARCHIVED_BOT_FILES_RETENTION_DAYS)
}

fn default_log_retention_days() -> Option<u32> {
    Some(DEFAULT_LOG_RETENTION_DAYS)
}

fn default_true() -> bool {
    true
}

/// Persisted space-saving and automatic cleanup policy stored in
/// `system_settings(namespace = 'storage_policy')`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoragePolicySettings {
    /// Days to retain manually trashed library entries before permanent purge (`None` = never).
    #[serde(default = "default_trash_retention_days")]
    pub trash_retention_days: Option<u32>,
    /// Days to retain archived files from deleted bots before permanent purge (`None` = never).
    #[serde(default = "default_archived_bot_files_retention_days")]
    pub archived_bot_files_retention_days: Option<u32>,
    /// Days to retain historical server events, finished jobs, plugin logs, and routine runs (`None` = never).
    #[serde(default = "default_log_retention_days")]
    pub log_retention_days: Option<u32>,
    /// Whether to periodically clean unreferenced orphan assets and stale `.tmp` upload staging files.
    #[serde(default = "default_true")]
    pub auto_clean_orphan_assets: bool,
    /// Days to retain unpinned chat attachments and external plugin media (`None` = disabled).
    #[serde(default)]
    pub chat_attachment_retention_days: Option<u32>,
    /// Days to retain OS sandbox workspace generated artifacts (`None` = disabled).
    #[serde(default)]
    pub sandbox_artifact_retention_days: Option<u32>,
}

impl Default for StoragePolicySettings {
    fn default() -> Self {
        Self {
            trash_retention_days: default_trash_retention_days(),
            archived_bot_files_retention_days: default_archived_bot_files_retention_days(),
            log_retention_days: default_log_retention_days(),
            auto_clean_orphan_assets: true,
            chat_attachment_retention_days: None,
            sandbox_artifact_retention_days: None,
        }
    }
}

fn normalize_optional_days(field: &str, raw: Option<u32>) -> Result<Option<u32>, CoreError> {
    match raw {
        None | Some(0) => Ok(None),
        Some(days) if days <= MAX_STORAGE_RETENTION_DAYS => Ok(Some(days)),
        Some(days) => Err(CoreError::validation(
            "invalid_storage_policy",
            format!(
                "Field '{field}' must be between 1 and {MAX_STORAGE_RETENTION_DAYS} days (got {days})"
            ),
        )),
    }
}

impl StoragePolicySettings {
    /// Validate and canonicalize retention fields (`Some(0)` -> `None`, upper bound `3650`).
    pub fn normalized(&self) -> Result<Self, CoreError> {
        Ok(Self {
            trash_retention_days: normalize_optional_days(
                "trashRetentionDays",
                self.trash_retention_days,
            )?,
            archived_bot_files_retention_days: normalize_optional_days(
                "archivedBotFilesRetentionDays",
                self.archived_bot_files_retention_days,
            )?,
            log_retention_days: normalize_optional_days(
                "logRetentionDays",
                self.log_retention_days,
            )?,
            auto_clean_orphan_assets: self.auto_clean_orphan_assets,
            chat_attachment_retention_days: normalize_optional_days(
                "chatAttachmentRetentionDays",
                self.chat_attachment_retention_days,
            )?,
            sandbox_artifact_retention_days: normalize_optional_days(
                "sandboxArtifactRetentionDays",
                self.sandbox_artifact_retention_days,
            )?,
        })
    }
}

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
    fn storage_policy_defaults_and_normalization() {
        let def = StoragePolicySettings::default();
        assert_eq!(def.trash_retention_days, Some(30));
        assert_eq!(def.archived_bot_files_retention_days, Some(7));
        assert_eq!(def.log_retention_days, Some(30));
        assert!(def.auto_clean_orphan_assets);
        assert_eq!(def.chat_attachment_retention_days, None);
        assert_eq!(def.sandbox_artifact_retention_days, None);

        let zero_as_disabled = StoragePolicySettings {
            trash_retention_days: Some(0),
            archived_bot_files_retention_days: Some(14),
            log_retention_days: Some(0),
            auto_clean_orphan_assets: false,
            chat_attachment_retention_days: Some(90),
            sandbox_artifact_retention_days: Some(7),
        }
        .normalized()
        .unwrap();
        assert_eq!(zero_as_disabled.trash_retention_days, None);
        assert_eq!(zero_as_disabled.archived_bot_files_retention_days, Some(14));
        assert_eq!(zero_as_disabled.log_retention_days, None);
        assert_eq!(zero_as_disabled.chat_attachment_retention_days, Some(90));
        assert_eq!(zero_as_disabled.sandbox_artifact_retention_days, Some(7));

        let too_large = StoragePolicySettings {
            trash_retention_days: Some(MAX_STORAGE_RETENTION_DAYS + 1),
            ..StoragePolicySettings::default()
        };
        assert!(too_large.normalized().is_err());
    }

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
