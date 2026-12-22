//! Standard CLI error taxonomy, exit codes (0/1/2/3/130), and structured error payloads.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Standard process exit codes defined by Spec 003 / docs/cli-contract.md §4.
pub const EXIT_OK: i32 = 0;
pub const EXIT_GENERAL_ERROR: i32 = 1;
pub const EXIT_USER_OR_PRECONDITION: i32 = 2;
pub const EXIT_RETRYABLE_RUNTIME: i32 = 3;
pub const EXIT_CANCELLED: i32 = 130;

/// Canonical machine-readable CLI and deploy error codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeployErrorCode {
    #[serde(rename = "ASSET_VERIFICATION_FAILED")]
    AssetVerificationFailed,
    #[serde(rename = "UNKNOWN")]
    Unknown,
    #[serde(rename = "INVALID_INPUT")]
    InvalidInput,
    #[serde(rename = "enterprise_model_managed_by_hub")]
    EnterpriseModelManagedByHub,
    #[serde(rename = "PORT_IN_USE")]
    PortInUse,
    #[serde(rename = "DISK_SPACE_LOW")]
    DiskSpaceLow,
    #[serde(rename = "MEMORY_LOW")]
    MemoryLow,
    #[serde(rename = "ENGINE_UNAVAILABLE")]
    EngineUnavailable,
    #[serde(rename = "ENGINE_INCOMPATIBLE")]
    EngineIncompatible,
    #[serde(rename = "VIRTUALIZATION_DISABLED")]
    VirtualizationDisabled,
    #[serde(rename = "WSL_NOT_ENABLED")]
    WslNotEnabled,
    #[serde(rename = "REBOOT_REQUIRED")]
    RebootRequired,
    #[serde(rename = "ELEVATION_DENIED")]
    ElevationDenied,
    #[serde(rename = "WINDOWS_UNSUPPORTED")]
    WindowsUnsupported,
    #[serde(rename = "MACOS_UNSUPPORTED")]
    MacosUnsupported,
    #[serde(rename = "ENGINE_START_FAILED")]
    EngineStartFailed,
    #[serde(rename = "ASSET_DOWNLOAD_FAILED")]
    AssetDownloadFailed,
    #[serde(rename = "IMAGE_PULL_FAILED")]
    ImagePullFailed,
    #[serde(rename = "STACK_START_FAILED")]
    StackStartFailed,
    #[serde(rename = "HEALTH_TIMEOUT")]
    HealthTimeout,
    #[serde(rename = "OWNER_CREATE_FAILED")]
    OwnerCreateFailed,
    #[serde(rename = "BUSY")]
    Busy,
    #[serde(rename = "CLI_VERSION_MISMATCH")]
    CliVersionMismatch,
    #[serde(rename = "CANCELLED")]
    Cancelled,
    #[serde(rename = "STATUS_NOT_READY")]
    StatusNotReady,
    #[serde(rename = "DOCTOR_FAILED")]
    DoctorFailed,
    #[serde(rename = "TAILSCALE_ERROR")]
    TailscaleError,
    #[serde(rename = "ENTERPRISE_DB_INCOMPLETE")]
    EnterpriseDbIncomplete,
    #[serde(rename = "LEGACY_VOLUME_DETECTED")]
    LegacyVolumeDetected,
    #[serde(rename = "ENGINE_RECOVERY_PENDING")]
    EngineRecoveryPending,
    #[serde(rename = "ROLLBACK_FAILED")]
    RollbackFailed,
}

impl DeployErrorCode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::AssetVerificationFailed => "ASSET_VERIFICATION_FAILED",
            Self::Unknown => "UNKNOWN",
            Self::InvalidInput => "INVALID_INPUT",
            Self::EnterpriseModelManagedByHub => "enterprise_model_managed_by_hub",
            Self::PortInUse => "PORT_IN_USE",
            Self::DiskSpaceLow => "DISK_SPACE_LOW",
            Self::MemoryLow => "MEMORY_LOW",
            Self::EngineUnavailable => "ENGINE_UNAVAILABLE",
            Self::EngineIncompatible => "ENGINE_INCOMPATIBLE",
            Self::VirtualizationDisabled => "VIRTUALIZATION_DISABLED",
            Self::WslNotEnabled => "WSL_NOT_ENABLED",
            Self::RebootRequired => "REBOOT_REQUIRED",
            Self::ElevationDenied => "ELEVATION_DENIED",
            Self::WindowsUnsupported => "WINDOWS_UNSUPPORTED",
            Self::MacosUnsupported => "MACOS_UNSUPPORTED",
            Self::EngineStartFailed => "ENGINE_START_FAILED",
            Self::AssetDownloadFailed => "ASSET_DOWNLOAD_FAILED",
            Self::ImagePullFailed => "IMAGE_PULL_FAILED",
            Self::StackStartFailed => "STACK_START_FAILED",
            Self::HealthTimeout => "HEALTH_TIMEOUT",
            Self::OwnerCreateFailed => "OWNER_CREATE_FAILED",
            Self::Busy => "BUSY",
            Self::CliVersionMismatch => "CLI_VERSION_MISMATCH",
            Self::Cancelled => "CANCELLED",
            Self::StatusNotReady => "STATUS_NOT_READY",
            Self::DoctorFailed => "DOCTOR_FAILED",
            Self::TailscaleError => "TAILSCALE_ERROR",
            Self::EnterpriseDbIncomplete => "ENTERPRISE_DB_INCOMPLETE",
            Self::LegacyVolumeDetected => "LEGACY_VOLUME_DETECTED",
            Self::EngineRecoveryPending => "ENGINE_RECOVERY_PENDING",
            Self::RollbackFailed => "ROLLBACK_FAILED",
        }
    }

    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::AssetVerificationFailed | Self::Unknown | Self::RollbackFailed => {
                EXIT_GENERAL_ERROR
            }
            Self::InvalidInput
            | Self::EnterpriseModelManagedByHub
            | Self::PortInUse
            | Self::DiskSpaceLow
            | Self::MemoryLow
            | Self::EngineUnavailable
            | Self::EngineIncompatible
            | Self::VirtualizationDisabled
            | Self::WslNotEnabled
            | Self::RebootRequired
            | Self::ElevationDenied
            | Self::WindowsUnsupported
            | Self::MacosUnsupported
            | Self::StatusNotReady
            | Self::DoctorFailed
            | Self::TailscaleError
            | Self::EnterpriseDbIncomplete
            | Self::LegacyVolumeDetected
            | Self::EngineRecoveryPending => EXIT_USER_OR_PRECONDITION,
            Self::EngineStartFailed
            | Self::AssetDownloadFailed
            | Self::ImagePullFailed
            | Self::StackStartFailed
            | Self::HealthTimeout
            | Self::OwnerCreateFailed
            | Self::Busy
            | Self::CliVersionMismatch => EXIT_RETRYABLE_RUNTIME,
            Self::Cancelled => EXIT_CANCELLED,
        }
    }

    pub const fn retryable(&self) -> bool {
        match self {
            Self::AssetVerificationFailed
            | Self::EnterpriseModelManagedByHub
            | Self::EngineUnavailable
            | Self::EngineIncompatible
            | Self::VirtualizationDisabled
            | Self::WslNotEnabled
            | Self::RebootRequired
            | Self::ElevationDenied
            | Self::WindowsUnsupported
            | Self::MacosUnsupported
            | Self::EnterpriseDbIncomplete
            | Self::LegacyVolumeDetected
            | Self::EngineRecoveryPending
            | Self::RollbackFailed => false,
            Self::Unknown
            | Self::InvalidInput
            | Self::PortInUse
            | Self::DiskSpaceLow
            | Self::MemoryLow
            | Self::EngineStartFailed
            | Self::AssetDownloadFailed
            | Self::ImagePullFailed
            | Self::StackStartFailed
            | Self::HealthTimeout
            | Self::OwnerCreateFailed
            | Self::Busy
            | Self::CliVersionMismatch
            | Self::Cancelled
            | Self::StatusNotReady
            | Self::DoctorFailed
            | Self::TailscaleError => true,
        }
    }
}

/// Action hint surfaced to desktop hosts and users in structured deploy errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRequired {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ActionRequired {
    pub fn new(kind: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: kind.into(),
            detail,
        }
    }
}

/// Primary error type returned throughout `botseat-cli` (kept compact <= 80 bytes).
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct CliError {
    pub code: DeployErrorCode,
    pub message: String,
    pub retryable: bool,
    pub field: Option<Box<str>>,
    pub stage: Option<Box<str>>,
    pub action: Option<Box<ActionRequired>>,
}

impl CliError {
    pub fn new(code: DeployErrorCode, message: impl Into<String>) -> Self {
        let retryable = code.retryable();
        Self {
            code,
            message: message.into(),
            retryable,
            field: None,
            stage: None,
            action: None,
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(DeployErrorCode::InvalidInput, message)
    }

    pub fn enterprise_model_managed() -> Self {
        Self::new(
            DeployErrorCode::EnterpriseModelManagedByHub,
            "enterprise_model_managed_by_hub: Model and provider configuration is managed by BotSeat Hub in enterprise spaces. Run `botseat model usage` to inspect your personal read-only token usage.",
        )
    }

    pub fn unknown(message: impl Into<String>) -> Self {
        Self::new(DeployErrorCode::Unknown, message)
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(DeployErrorCode::Busy, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(DeployErrorCode::Cancelled, message)
    }

    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into().into_boxed_str());
        self
    }

    pub fn with_stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = Some(stage.into().into_boxed_str());
        self
    }

    pub fn with_action(mut self, kind: impl Into<String>, detail: Option<String>) -> Self {
        self.action = Some(Box::new(ActionRequired::new(kind, detail)));
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn exit_code(&self) -> i32 {
        self.code.exit_code()
    }
}

impl From<std::io::Error> for CliError {
    fn from(err: std::io::Error) -> Self {
        Self::unknown(err.to_string())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::invalid_input(format!("Invalid JSON payload: {err}"))
    }
}

pub type CliResult<T> = Result<T, CliError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_and_retryable_contract_matches_spec() {
        assert_eq!(DeployErrorCode::AssetVerificationFailed.exit_code(), 1);
        assert!(!DeployErrorCode::AssetVerificationFailed.retryable());
        assert_eq!(DeployErrorCode::Unknown.exit_code(), 1);
        assert_eq!(DeployErrorCode::InvalidInput.exit_code(), 2);
        assert_eq!(DeployErrorCode::EnterpriseModelManagedByHub.exit_code(), 2);
        assert_eq!(
            DeployErrorCode::EnterpriseModelManagedByHub.as_str(),
            "enterprise_model_managed_by_hub"
        );
        assert!(!DeployErrorCode::EnterpriseModelManagedByHub.retryable());
        assert_eq!(DeployErrorCode::PortInUse.exit_code(), 2);
        assert_eq!(DeployErrorCode::EngineUnavailable.exit_code(), 2);
        assert_eq!(DeployErrorCode::Busy.exit_code(), 3);
        assert!(DeployErrorCode::Busy.retryable());
        assert_eq!(DeployErrorCode::CliVersionMismatch.exit_code(), 3);
        assert_eq!(DeployErrorCode::HealthTimeout.exit_code(), 3);
        assert_eq!(DeployErrorCode::Cancelled.exit_code(), 130);
    }
}
