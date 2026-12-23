//! Pure zero-IO storage plugin domain models, safe path normalization,
//! structured cross-volume scope matching, and default-deny bot access evaluator (`Spec 017`).

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::CoreError;

/// Default root identifier used by single-root storage providers (e.g. WebDAV without multiple shares).
pub const DEFAULT_STORAGE_ROOT_ID: &str = "root";

/// Standardized Bot-facing storage tool names synthesized for authorized storage connections.
pub const STORAGE_TOOL_LIST: &str = "storage_list";
pub const STORAGE_TOOL_SEARCH: &str = "storage_search";
pub const STORAGE_TOOL_READ: &str = "storage_read";
pub const STORAGE_TOOL_WRITE: &str = "storage_write";
pub const STORAGE_TOOL_MKDIR: &str = "storage_mkdir";
pub const STORAGE_TOOL_MOVE: &str = "storage_move";
pub const STORAGE_TOOL_DELETE: &str = "storage_delete";

pub const ALL_STORAGE_BOT_TOOL_NAMES: &[&str] = &[
    STORAGE_TOOL_LIST,
    STORAGE_TOOL_SEARCH,
    STORAGE_TOOL_READ,
    STORAGE_TOOL_WRITE,
    STORAGE_TOOL_MKDIR,
    STORAGE_TOOL_MOVE,
    STORAGE_TOOL_DELETE,
];

/// Map legacy `webdav_*` tool names to standardized `storage_*` tool names so every call path
/// enforces identical default-deny permissions.
pub fn map_legacy_webdav_tool_name(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "webdav_list" => Some(STORAGE_TOOL_LIST),
        "webdav_read" => Some(STORAGE_TOOL_READ),
        "webdav_upload" => Some(STORAGE_TOOL_WRITE),
        "webdav_mkdir" => Some(STORAGE_TOOL_MKDIR),
        "webdav_move" => Some(STORAGE_TOOL_MOVE),
        "webdav_delete" => Some(STORAGE_TOOL_DELETE),
        _ => None,
    }
}

/// Normalize a Bot tool name if it is a standardized `storage_*` tool or legacy `webdav_*` alias.
pub fn canonical_storage_tool_name(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        STORAGE_TOOL_LIST => Some(STORAGE_TOOL_LIST),
        STORAGE_TOOL_SEARCH => Some(STORAGE_TOOL_SEARCH),
        STORAGE_TOOL_READ => Some(STORAGE_TOOL_READ),
        STORAGE_TOOL_WRITE => Some(STORAGE_TOOL_WRITE),
        STORAGE_TOOL_MKDIR => Some(STORAGE_TOOL_MKDIR),
        STORAGE_TOOL_MOVE => Some(STORAGE_TOOL_MOVE),
        STORAGE_TOOL_DELETE => Some(STORAGE_TOOL_DELETE),
        other => map_legacy_webdav_tool_name(other),
    }
}

/// Returns true if the tool name is a standardized storage tool or legacy WebDAV storage alias.
pub fn is_storage_tool_name(tool_name: &str) -> bool {
    canonical_storage_tool_name(tool_name).is_some()
}

/// Storage provider protocol/service family declared in `ConnectorStorageDef`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageProviderKind {
    Webdav,
    Onedrive,
    GoogleDrive,
    BaiduNetdisk,
    AliyunDrive,
    Dropbox,
    Box,
    Alist,
    Nextcloud,
    Synology,
    Fnos,
    Smb,
    Nfs,
    S3,
    Photos,
    Custom,
}

/// Feature capabilities advertised by a storage connector.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageCapabilities {
    #[serde(default)]
    pub multi_root: bool,
    #[serde(default)]
    pub search: bool,
    #[serde(default)]
    pub thumbnails: bool,
    #[serde(default)]
    pub cursor_pagination: bool,
    #[serde(default)]
    pub export_formats: bool,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub supports_move: bool,
    #[serde(default)]
    pub supports_delete: bool,
    #[serde(default)]
    pub scoped_directory_grant: bool,
}

/// Export format descriptor for cloud-native documents (e.g. Google Docs -> PDF/DOCX).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageExportFormat {
    pub mime_type: String,
    pub label: String,
    pub extension: String,
}

/// Top-level drive, shared volume, or export root exposed by a storage connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageRoot {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
}

/// Distinguishes folders from selectable files in standardized listings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageEntryKind {
    Folder,
    File,
}

/// Unified folder/file node returned by any built-in or third-party MCP storage provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    pub name: String,
    pub kind: StorageEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default)]
    pub has_thumbnail: bool,
    #[serde(default = "default_true")]
    pub selectable: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_formats: Vec<StorageExportFormat>,
}

fn default_true() -> bool {
    true
}

/// Breadcrumb entry for directory navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageBreadcrumb {
    pub id: String,
    pub name: String,
}

/// Paginated directory listing response shared across host API, server routes, and Bot tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageListResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    pub parent_id: String,
    #[serde(default)]
    pub breadcrumbs: Vec<StorageBreadcrumb>,
    #[serde(default)]
    pub entries: Vec<StorageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub has_more: bool,
}

/// Paginated search response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageSearchResult {
    #[serde(default)]
    pub entries: Vec<StorageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub has_more: bool,
}

/// Authoritative root and ancestor chain resolved for an ID-addressed storage entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageAncestors {
    pub root_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub ancestor_folder_ids: Vec<String>,
}

/// Structured directory scope binding a specific `rootId` to its allowed folder/path.
/// Prevents cross-volume privilege bleed (S4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageScope {
    pub root_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl StorageScope {
    /// Validate and canonicalize a scope object before persistence or evaluation.
    pub fn normalized(&self) -> Result<Self, CoreError> {
        let root_id = self.root_id.trim();
        if root_id.is_empty() {
            return Err(CoreError::validation(
                "storage_scope_invalid",
                "StorageScope.rootId must not be empty",
            ));
        }
        let folder_id = self
            .folder_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let path = match self
            .path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(normalize_storage_relative_path(raw)?),
            None => None,
        };
        let label = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(Self {
            root_id: root_id.to_owned(),
            folder_id,
            path,
            label,
        })
    }
}

/// Atomic storage permissions assignable per `(connection_id, bot_id)`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum StoragePermission {
    List,
    Read,
    Write,
    Delete,
}

impl StoragePermission {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Read => "read",
            Self::Write => "write",
            Self::Delete => "delete",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "list" => Ok(Self::List),
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            "delete" => Ok(Self::Delete),
            other => Err(CoreError::validation(
                "invalid_storage_permission",
                format!("Unsupported storage permission '{other}'"),
            )),
        }
    }
}

/// Deduplicate and canonicalize atomic permissions: granting `read` automatically implies `list`.
pub fn normalize_storage_permissions(perms: &[StoragePermission]) -> Vec<StoragePermission> {
    let mut set = BTreeSet::new();
    for &p in perms {
        set.insert(p);
        if p == StoragePermission::Read {
            set.insert(StoragePermission::List);
        }
    }
    set.into_iter().collect()
}

/// Persisted per-(connection, bot) storage grant row (`plugin_storage_bot_grants`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageBotGrant {
    pub connection_id: Uuid,
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub permissions: Vec<StoragePermission>,
    #[serde(default)]
    pub allowed_scopes: Vec<StorageScope>,
    #[serde(default = "default_true")]
    pub require_write_approval: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl StorageBotGrant {
    pub fn has(&self, perm: StoragePermission) -> bool {
        if perm == StoragePermission::List {
            self.permissions.contains(&StoragePermission::List)
                || self.permissions.contains(&StoragePermission::Read)
        } else {
            self.permissions.contains(&perm)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.permissions.is_empty()
    }
}

/// Operation evaluated by `evaluate_storage_bot_access`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageOperation {
    List,
    Search,
    Read,
    Write { overwrite: bool },
    Mkdir,
    Move,
    Delete,
}

impl StorageOperation {
    pub fn is_mutating(&self) -> bool {
        matches!(
            self,
            Self::Write { .. } | Self::Mkdir | Self::Move | Self::Delete
        )
    }

    pub fn as_audit_str(&self) -> &'static str {
        match self {
            Self::List => "storage_list",
            Self::Search => "storage_search",
            Self::Read => "storage_read",
            Self::Write { overwrite: true } => "storage_write_overwrite",
            Self::Write { overwrite: false } => "storage_write",
            Self::Mkdir => "storage_mkdir",
            Self::Move => "storage_move",
            Self::Delete => "storage_delete",
        }
    }
}

/// Resolved target descriptor passed into `evaluate_storage_bot_access`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageTargetRef {
    pub root_id: Option<String>,
    pub item_id: Option<String>,
    pub path: Option<String>,
    pub ancestor_folder_ids: Vec<String>,
    pub read_only_root: bool,
}

/// Input context for pure default-deny bot storage access evaluation.
#[derive(Debug, Clone)]
pub struct StorageAccessRequest<'a> {
    pub connection_owner_user_id: Option<&'a str>,
    pub bot_owner_user_id: &'a str,
    pub operation: StorageOperation,
    pub target: &'a StorageTargetRef,
    pub secondary_target: Option<&'a StorageTargetRef>,
    pub is_research_readonly: bool,
    pub scoped_directory_grant_supported: bool,
}

/// Machine-readable denial reason codes placed under `error.details.reasonCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageDenyReason {
    MissingBotContext,
    BotNotGranted,
    OwnershipMismatch,
    ReadonlyContextForbidden,
    PermissionDenied,
    ScopeNotAllowed,
    ReadOnlyRoot,
    PathInvalid,
}

impl StorageDenyReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MissingBotContext => "missing_bot_context",
            Self::BotNotGranted => "bot_not_granted",
            Self::OwnershipMismatch => "ownership_mismatch",
            Self::ReadonlyContextForbidden => "readonly_context_forbidden",
            Self::PermissionDenied => "permission_denied",
            Self::ScopeNotAllowed => "scope_not_allowed",
            Self::ReadOnlyRoot => "read_only_root",
            Self::PathInvalid => "storage_path_invalid",
        }
    }
}

/// Decision returned by `evaluate_storage_bot_access`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageAccessDecision {
    Allow,
    RequireApproval,
    Deny {
        reason_code: StorageDenyReason,
        message: String,
    },
}

/// Normalize a storage path for path-addressed NAS/WebDAV/SMB/NFS backends.
///
/// Unlike `safe_package_path` (which blocks `.env`, `node_modules`, `credentials.json`, and `:`),
/// this function allows normal user filenames while strictly blocking path traversal (`..`),
/// backslashes, NUL bytes, and ASCII/Unicode control characters.
///
/// Always returns a canonical leading-slash path: `"/"` for root or `"/a/b/c"` (no trailing slash).
pub fn normalize_storage_relative_path(raw: &str) -> Result<String, CoreError> {
    if raw.contains('\0') || raw.chars().any(|c| c.is_control()) {
        return Err(CoreError::validation(
            "storage_path_invalid",
            "Control characters or NUL bytes are forbidden in storage paths",
        ));
    }
    if raw.contains('\\') {
        return Err(CoreError::validation(
            "storage_path_invalid",
            format!("Backslashes are forbidden in storage path '{raw}'"),
        ));
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "." {
        return Ok("/".to_owned());
    }

    let mut segments: Vec<&str> = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(CoreError::validation(
                "storage_path_invalid",
                format!("Path traversal segment '..' is forbidden in storage path '{raw}'"),
            ));
        }
        segments.push(seg);
    }

    if segments.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(format!("/{}", segments.join("/")))
    }
}

/// Check whether `target_path` equals `scope_prefix` or is a strict descendant on a `/` segment boundary.
/// Prevents `/doc` from falsely matching `/docs`.
pub fn storage_path_within_prefix(
    target_path: &str,
    scope_prefix: &str,
) -> Result<bool, CoreError> {
    let target = normalize_storage_relative_path(target_path)?;
    let prefix = normalize_storage_relative_path(scope_prefix)?;
    if prefix == "/" {
        return Ok(true);
    }
    if target == prefix {
        return Ok(true);
    }
    Ok(target.starts_with(&format!("{prefix}/")))
}

fn target_matches_scope(
    target: &StorageTargetRef,
    scope: &StorageScope,
) -> Result<bool, CoreError> {
    let norm_scope = scope.normalized()?;
    let target_root = target
        .root_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_STORAGE_ROOT_ID);

    if target_root != norm_scope.root_id {
        return Ok(false);
    }

    // Whole-root grant when neither folder_id nor non-root path is constrained
    let has_folder_id = norm_scope.folder_id.is_some();
    let has_sub_path = norm_scope.path.as_deref().is_some_and(|p| p != "/");
    if !has_folder_id && !has_sub_path {
        return Ok(true);
    }

    // Check folder_id match when scope binds an opaque folder handle (cloud drives)
    if let Some(ref req_folder_id) = norm_scope.folder_id {
        let direct_match = target
            .item_id
            .as_deref()
            .is_some_and(|id| id == req_folder_id);
        let ancestor_match = target
            .ancestor_folder_ids
            .iter()
            .any(|anc| anc == req_folder_id);
        if direct_match || ancestor_match {
            return Ok(true);
        }
        // If scope ONLY had folder_id, or target provided authoritative ancestors that did not match, fail closed.
        if !has_sub_path || !target.ancestor_folder_ids.is_empty() {
            return Ok(false);
        }
    }

    // Check normalized path prefix match for path-addressed storage
    if let Some(ref scope_path) = norm_scope.path {
        let Some(ref raw_target_path) = target.path else {
            return Ok(false);
        };
        return storage_path_within_prefix(raw_target_path, scope_path);
    }

    Ok(false)
}

fn target_matches_any_scope(
    target: &StorageTargetRef,
    scopes: &[StorageScope],
) -> Result<bool, CoreError> {
    for scope in scopes {
        if target_matches_scope(target, scope)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Pure default-deny evaluator for all Bot storage tool invocations (Worker, personal HTTP, enterprise HTTP).
pub fn evaluate_storage_bot_access(
    grant: Option<&StorageBotGrant>,
    req: &StorageAccessRequest<'_>,
) -> StorageAccessDecision {
    let Some(grant) = grant else {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::BotNotGranted,
            message: "Bot is not authorized to access this storage connection (default deny)"
                .to_owned(),
        };
    };

    if grant.is_empty() {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::BotNotGranted,
            message: "Bot has no active storage permissions on this connection".to_owned(),
        };
    }

    // Ownership triad check: connection owner == grant owner == bot current owner
    let conn_owner = req
        .connection_owner_user_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if conn_owner != Some(grant.owner_user_id.as_str())
        || grant.owner_user_id.trim().is_empty()
        || grant.owner_user_id != req.bot_owner_user_id
    {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::OwnershipMismatch,
            message: "Storage connection, grant, and bot ownership do not match".to_owned(),
        };
    }

    // Research read-only subagent downgrade
    if req.is_research_readonly && req.operation.is_mutating() {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::ReadonlyContextForbidden,
            message: "Mutating storage operations are forbidden in research_readonly context"
                .to_owned(),
        };
    }

    // Read-only root guard for mutating operations
    if req.operation.is_mutating()
        && (req.target.read_only_root || req.secondary_target.is_some_and(|t| t.read_only_root))
    {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::ReadOnlyRoot,
            message: "Target storage root is read-only".to_owned(),
        };
    }

    // Atomic permission check
    let perm_ok = match req.operation {
        StorageOperation::List | StorageOperation::Search => grant.has(StoragePermission::List),
        StorageOperation::Read => grant.has(StoragePermission::Read),
        StorageOperation::Write { overwrite: false } | StorageOperation::Mkdir => {
            grant.has(StoragePermission::Write)
        }
        StorageOperation::Write { overwrite: true } => {
            grant.has(StoragePermission::Write) && grant.has(StoragePermission::Delete)
        }
        StorageOperation::Move | StorageOperation::Delete => grant.has(StoragePermission::Delete),
    };
    if !perm_ok {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::PermissionDenied,
            message: format!(
                "Bot lacks required permission for '{}'",
                req.operation.as_audit_str()
            ),
        };
    }

    // Validate path syntax if provided on target(s) even when scopes are unconstrained
    if let Some(ref p) = req.target.path
        && normalize_storage_relative_path(p).is_err()
    {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::PathInvalid,
            message: format!("Invalid target storage path '{p}'"),
        };
    }
    if let Some(sec) = req.secondary_target
        && let Some(ref p) = sec.path
        && normalize_storage_relative_path(p).is_err()
    {
        return StorageAccessDecision::Deny {
            reason_code: StorageDenyReason::PathInvalid,
            message: format!("Invalid destination storage path '{p}'"),
        };
    }

    // Structured cross-volume directory scope enforcement (only when allowed_scopes is non-empty)
    if !grant.allowed_scopes.is_empty() {
        if !req.scoped_directory_grant_supported {
            return StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ScopeNotAllowed,
                message: "Storage provider cannot verify directory scope boundaries".to_owned(),
            };
        }

        if req.operation == StorageOperation::Search
            && req.target.item_id.is_none()
            && req.target.path.is_none()
        {
            if let Some(ref rid) = req.target.root_id {
                let norm_rid = rid.trim();
                if !norm_rid.is_empty()
                    && !grant
                        .allowed_scopes
                        .iter()
                        .any(|s| s.root_id.trim() == norm_rid)
                {
                    return StorageAccessDecision::Deny {
                        reason_code: StorageDenyReason::ScopeNotAllowed,
                        message: "Search root is outside the bot's allowed storage scopes"
                            .to_owned(),
                    };
                }
            }
        } else {
            match target_matches_any_scope(req.target, &grant.allowed_scopes) {
                Ok(true) => {}
                Ok(false) => {
                    return StorageAccessDecision::Deny {
                        reason_code: StorageDenyReason::ScopeNotAllowed,
                        message: "Target is outside the bot's allowed storage scopes".to_owned(),
                    };
                }
                Err(_) => {
                    return StorageAccessDecision::Deny {
                        reason_code: StorageDenyReason::PathInvalid,
                        message: "Target path failed scope normalization".to_owned(),
                    };
                }
            }
        }

        if let Some(sec) = req.secondary_target {
            match target_matches_any_scope(sec, &grant.allowed_scopes) {
                Ok(true) => {}
                Ok(false) => {
                    return StorageAccessDecision::Deny {
                        reason_code: StorageDenyReason::ScopeNotAllowed,
                        message: "Destination is outside the bot's allowed storage scopes"
                            .to_owned(),
                    };
                }
                Err(_) => {
                    return StorageAccessDecision::Deny {
                        reason_code: StorageDenyReason::PathInvalid,
                        message: "Destination path failed scope normalization".to_owned(),
                    };
                }
            }
        }
    }

    if req.operation.is_mutating() && grant.require_write_approval {
        StorageAccessDecision::RequireApproval
    } else {
        StorageAccessDecision::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_grant(
        perms: Vec<StoragePermission>,
        scopes: Vec<StorageScope>,
        require_write_approval: bool,
    ) -> StorageBotGrant {
        let now = Utc::now();
        StorageBotGrant {
            connection_id: Uuid::new_v4(),
            bot_id: Uuid::new_v4(),
            owner_user_id: "user-1".to_owned(),
            permissions: normalize_storage_permissions(&perms),
            allowed_scopes: scopes,
            require_write_approval,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn normalize_storage_path_allows_normal_nas_filenames_and_blocks_traversal() {
        assert_eq!(normalize_storage_relative_path("").unwrap(), "/");
        assert_eq!(normalize_storage_relative_path("/").unwrap(), "/");
        assert_eq!(
            normalize_storage_relative_path("projects/.env").unwrap(),
            "/projects/.env"
        );
        assert_eq!(
            normalize_storage_relative_path("/app/node_modules/credentials.json").unwrap(),
            "/app/node_modules/credentials.json"
        );
        assert_eq!(
            normalize_storage_relative_path("/中文目录/会议:2026-12-23.pdf").unwrap(),
            "/中文目录/会议:2026-12-23.pdf"
        );
        assert_eq!(
            normalize_storage_relative_path("//a/./b//c/").unwrap(),
            "/a/b/c"
        );

        assert!(normalize_storage_relative_path("../secret").is_err());
        assert!(normalize_storage_relative_path("/a/../b").is_err());
        assert!(normalize_storage_relative_path("a\\b").is_err());
        assert!(normalize_storage_relative_path("/a/\0b").is_err());
        assert!(normalize_storage_relative_path("/a/\nb").is_err());
    }

    #[test]
    fn path_prefix_respects_segment_boundaries() {
        assert!(storage_path_within_prefix("/doc", "/doc").unwrap());
        assert!(storage_path_within_prefix("/doc/report.pdf", "/doc").unwrap());
        assert!(!storage_path_within_prefix("/docs/report.pdf", "/doc").unwrap());
        assert!(storage_path_within_prefix("/anything", "/").unwrap());
    }

    #[test]
    fn default_deny_when_grant_missing_or_empty() {
        let target = StorageTargetRef {
            root_id: Some("root".to_owned()),
            path: Some("/file.txt".to_owned()),
            ..Default::default()
        };
        let req = StorageAccessRequest {
            connection_owner_user_id: Some("user-1"),
            bot_owner_user_id: "user-1",
            operation: StorageOperation::List,
            target: &target,
            secondary_target: None,
            is_research_readonly: false,
            scoped_directory_grant_supported: true,
        };
        assert_eq!(
            evaluate_storage_bot_access(None, &req),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::BotNotGranted,
                message: "Bot is not authorized to access this storage connection (default deny)"
                    .to_owned(),
            }
        );

        let empty = sample_grant(vec![], vec![], true);
        assert!(matches!(
            evaluate_storage_bot_access(Some(&empty), &req),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::BotNotGranted,
                ..
            }
        ));
    }

    #[test]
    fn cross_volume_scopes_do_not_bleed() {
        let grant = sample_grant(
            vec![StoragePermission::Read],
            vec![
                StorageScope {
                    root_id: "vol-a".to_owned(),
                    folder_id: None,
                    path: Some("/项目".to_owned()),
                    label: None,
                },
                StorageScope {
                    root_id: "vol-b".to_owned(),
                    folder_id: None,
                    path: Some("/公开".to_owned()),
                    label: None,
                },
            ],
            true,
        );

        let ok_a = StorageTargetRef {
            root_id: Some("vol-a".to_owned()),
            path: Some("/项目/方案.pdf".to_owned()),
            ..Default::default()
        };
        let bleed_a = StorageTargetRef {
            root_id: Some("vol-a".to_owned()),
            path: Some("/公开/秘密.pdf".to_owned()),
            ..Default::default()
        };
        let prefix_trick = StorageTargetRef {
            root_id: Some("vol-a".to_owned()),
            path: Some("/项目2/方案.pdf".to_owned()),
            ..Default::default()
        };

        let make_req = |t| StorageAccessRequest {
            connection_owner_user_id: Some("user-1"),
            bot_owner_user_id: "user-1",
            operation: StorageOperation::Read,
            target: t,
            secondary_target: None,
            is_research_readonly: false,
            scoped_directory_grant_supported: true,
        };

        assert_eq!(
            evaluate_storage_bot_access(Some(&grant), &make_req(&ok_a)),
            StorageAccessDecision::Allow
        );
        assert!(matches!(
            evaluate_storage_bot_access(Some(&grant), &make_req(&bleed_a)),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ScopeNotAllowed,
                ..
            }
        ));
        assert!(matches!(
            evaluate_storage_bot_access(Some(&grant), &make_req(&prefix_trick)),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ScopeNotAllowed,
                ..
            }
        ));
    }

    #[test]
    fn id_addressed_ancestor_matching_and_fail_closed() {
        let grant = sample_grant(
            vec![StoragePermission::Read],
            vec![StorageScope {
                root_id: "my-drive".to_owned(),
                folder_id: Some("folder-123".to_owned()),
                path: None,
                label: Some("Reports".to_owned()),
            }],
            true,
        );
        let inside = StorageTargetRef {
            root_id: Some("my-drive".to_owned()),
            item_id: Some("file-999".to_owned()),
            ancestor_folder_ids: vec!["root".to_owned(), "folder-123".to_owned()],
            ..Default::default()
        };
        let unknown_ancestors = StorageTargetRef {
            root_id: Some("my-drive".to_owned()),
            item_id: Some("file-999".to_owned()),
            ancestor_folder_ids: vec![],
            ..Default::default()
        };
        let req_in = StorageAccessRequest {
            connection_owner_user_id: Some("user-1"),
            bot_owner_user_id: "user-1",
            operation: StorageOperation::Read,
            target: &inside,
            secondary_target: None,
            is_research_readonly: false,
            scoped_directory_grant_supported: true,
        };
        assert_eq!(
            evaluate_storage_bot_access(Some(&grant), &req_in),
            StorageAccessDecision::Allow
        );

        let req_unknown = StorageAccessRequest {
            target: &unknown_ancestors,
            ..req_in
        };
        assert!(matches!(
            evaluate_storage_bot_access(Some(&grant), &req_unknown),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ScopeNotAllowed,
                ..
            }
        ));
    }

    #[test]
    fn write_overwrite_approval_and_readonly_and_ownership_checks() {
        let write_only = sample_grant(vec![StoragePermission::Write], vec![], true);
        let write_no_approval = sample_grant(
            vec![StoragePermission::Write, StoragePermission::Delete],
            vec![],
            false,
        );
        let target = StorageTargetRef {
            root_id: Some("root".to_owned()),
            path: Some("/notes.md".to_owned()),
            ..Default::default()
        };

        // Write without overwrite requires approval when flag is true
        let req_write = StorageAccessRequest {
            connection_owner_user_id: Some("user-1"),
            bot_owner_user_id: "user-1",
            operation: StorageOperation::Write { overwrite: false },
            target: &target,
            secondary_target: None,
            is_research_readonly: false,
            scoped_directory_grant_supported: true,
        };
        assert_eq!(
            evaluate_storage_bot_access(Some(&write_only), &req_write),
            StorageAccessDecision::RequireApproval
        );

        // Overwrite requires Delete too
        let req_overwrite = StorageAccessRequest {
            operation: StorageOperation::Write { overwrite: true },
            ..req_write.clone()
        };
        assert!(matches!(
            evaluate_storage_bot_access(Some(&write_only), &req_overwrite),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::PermissionDenied,
                ..
            }
        ));
        assert_eq!(
            evaluate_storage_bot_access(Some(&write_no_approval), &req_overwrite),
            StorageAccessDecision::Allow
        );

        // Research readonly blocks mutating operations even if granted
        let req_ro = StorageAccessRequest {
            is_research_readonly: true,
            ..req_overwrite.clone()
        };
        assert!(matches!(
            evaluate_storage_bot_access(Some(&write_no_approval), &req_ro),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ReadonlyContextForbidden,
                ..
            }
        ));

        // Ownership mismatch (e.g., enterprise handover) is denied
        let req_handover = StorageAccessRequest {
            bot_owner_user_id: "user-2",
            ..req_write
        };
        assert!(matches!(
            evaluate_storage_bot_access(Some(&write_no_approval), &req_handover),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::OwnershipMismatch,
                ..
            }
        ));
    }

    #[test]
    fn move_checks_both_source_and_destination_scopes() {
        let grant = sample_grant(
            vec![StoragePermission::Delete],
            vec![StorageScope {
                root_id: "root".to_owned(),
                folder_id: None,
                path: Some("/allowed".to_owned()),
                label: None,
            }],
            false,
        );
        let src = StorageTargetRef {
            root_id: Some("root".to_owned()),
            path: Some("/allowed/a.txt".to_owned()),
            ..Default::default()
        };
        let dst_bad = StorageTargetRef {
            root_id: Some("root".to_owned()),
            path: Some("/forbidden/a.txt".to_owned()),
            ..Default::default()
        };
        let req = StorageAccessRequest {
            connection_owner_user_id: Some("user-1"),
            bot_owner_user_id: "user-1",
            operation: StorageOperation::Move,
            target: &src,
            secondary_target: Some(&dst_bad),
            is_research_readonly: false,
            scoped_directory_grant_supported: true,
        };
        assert!(matches!(
            evaluate_storage_bot_access(Some(&grant), &req),
            StorageAccessDecision::Deny {
                reason_code: StorageDenyReason::ScopeNotAllowed,
                ..
            }
        ));
    }
}
