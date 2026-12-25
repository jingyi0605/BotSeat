//! Zero-IO contracts for host Shell execution (`host/jobs`) and 256 MiB bidirectional
//! file transfer (`ListMachines`, `CopyToBox`, `CopyFromBox`) (`FP-098`).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::os_sandbox::OsSandboxPolicy;

/// Hard single-file transfer limit: 256 MiB (`268,435,456` bytes).
pub const MAX_HOST_FILE_TRANSFER_BYTES: u64 = 256 * 1024 * 1024;
/// Bounded per-stream Shell output capture limit (`256 KiB`).
pub const DEFAULT_SHELL_OUTPUT_LIMIT_BYTES: usize = 256 * 1024;
/// Default Shell execution timeout (`120 s`).
pub const DEFAULT_SHELL_TIMEOUT_MS: u64 = 120_000;
/// Maximum `await-shell` long-poll duration (`25 s`).
pub const MAX_AWAIT_SHELL_WAIT_MS: u64 = 25_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostShellJobStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    Revoked,
}

impl HostShellJobStatus {
    pub const fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostShellJobRequest {
    pub bot_id: String,
    pub scope_type: String,
    pub scope_id: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Optional OS-native sandbox policy (`Spec 007.2`). When `None`, preserves legacy host shell
    /// behavior without any additional sandbox layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy: Option<OsSandboxPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostShellJobView {
    pub job_id: Uuid,
    pub machine_id: Uuid,
    pub status: HostShellJobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileTransferDirection {
    CopyToBox,
    CopyFromBox,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferInitRequest {
    pub direction: FileTransferDirection,
    pub host_path: String,
    pub box_path: String,
    pub byte_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
}

impl FileTransferInitRequest {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.byte_size > MAX_HOST_FILE_TRANSFER_BYTES {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                format!(
                    "File size {} exceeds maximum allowed {} bytes (256 MiB)",
                    self.byte_size, MAX_HOST_FILE_TRANSFER_BYTES
                ),
            ));
        }
        if self.host_path.trim().is_empty() || self.box_path.trim().is_empty() {
            return Err(CoreError::validation(
                "file_transfer_path_invalid",
                "hostPath and boxPath must not be empty",
            ));
        }
        if self.host_path.contains('\0') || self.box_path.contains('\0') {
            return Err(CoreError::validation(
                "file_transfer_path_invalid",
                "File transfer paths must not contain NUL bytes",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferInitResponse {
    pub transfer_id: Uuid,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferCompleteResponse {
    pub transfer_id: Uuid,
    pub byte_size: u64,
    pub sha256: String,
}

/// Public summary of a host machine returned by `ListMachines` / `/api/internal/machines/observe`.
/// Never exposes credentials, credential hashes, hardware fingerprints, or session IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostMachineObserveItem {
    pub id: Uuid,
    pub machine_id: Uuid,
    pub display_name: String,
    pub device_kind: String,
    pub enabled: bool,
    pub online: bool,
    pub screen: String,
    pub allow_host_shell: bool,
    pub allow_file_transfer: bool,
    pub allow_browser_egress: bool,
}

/// Request sent to Host Bridge `/v1/storage/list` to browse a confined local/NFS/SMB mount root
/// (`Spec 017` Task 6.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostStorageMountListRequest {
    pub mount_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default = "default_mount_limit")]
    pub limit: u32,
}

fn default_mount_limit() -> u32 {
    200
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostStorageMountReadRequest {
    pub mount_root: String,
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostStorageMountWriteRequest {
    pub mount_root: String,
    pub relative_path: String,
    pub content_base64: String,
    #[serde(default = "default_true_flag")]
    pub overwrite: bool,
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostStorageMountEntry {
    pub name: String,
    pub relative_path: String,
    pub is_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
}
