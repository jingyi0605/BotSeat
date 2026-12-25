//! Installation manifest (`installation.json`), deploy state (`deploy-state.json`),
//! and two-phase engine recovery log (`engine-recovery.json`).

use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::config::atomic::write_atomic_0600;
use crate::errors::{CliError, CliResult};

pub const DEFAULT_REPOSITORY: &str = "jingyi0605/BotSeat";
pub const DEFAULT_PROJECT_NAME: &str = "botseat";

/// Execution engine kind persisted in `installation.json` (immutable once installed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineKind {
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "external")]
    External,
    #[serde(rename = "managed-lima")]
    ManagedLima,
    #[serde(rename = "managed-wsl")]
    ManagedWsl,
}

impl EngineKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::External => "external",
            Self::ManagedLima => "managed-lima",
            Self::ManagedWsl => "managed-wsl",
        }
    }

    pub const fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }

    pub const fn is_managed(&self) -> bool {
        matches!(self, Self::ManagedLima | Self::ManagedWsl)
    }

    pub const fn supports_autostart(&self) -> bool {
        self.is_managed() || self.is_native()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationEngine {
    pub kind: EngineKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartSetting {
    pub enabled: bool,
}

/// Persistent installation metadata (`installation.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationManifest {
    pub schema_version: u32,
    pub repository: String,
    pub version: String,
    pub compose_url: String,
    pub installed_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uninstalled_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_username: Option<String>,
    pub engine: InstallationEngine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autostart: Option<AutostartSetting>,
}

impl InstallationManifest {
    pub fn new(
        version: impl Into<String>,
        repository: impl Into<String>,
        compose_url: impl Into<String>,
        project_name: impl Into<String>,
        engine_kind: EngineKind,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        let engine_name = match engine_kind {
            EngineKind::Native => Some("botseat-native".to_owned()),
            EngineKind::External => None,
            EngineKind::ManagedLima => Some("botseat-lima".to_owned()),
            EngineKind::ManagedWsl => Some("botseat-engine".to_owned()),
        };
        Self {
            schema_version: 1,
            repository: repository.into(),
            version: version.into(),
            compose_url: compose_url.into(),
            installed_at: now.clone(),
            updated_at: now.clone(),
            uninstalled_at: None,
            project_name: Some(project_name.into()),
            owner_username: None,
            engine: InstallationEngine {
                kind: engine_kind,
                name: engine_name,
                version: None,
                asset_version: None,
                created_at: Some(now),
            },
            autostart: Some(AutostartSetting {
                enabled: engine_kind.supports_autostart(),
            }),
        }
    }

    pub fn effective_project_name(&self) -> &str {
        self.project_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_PROJECT_NAME)
    }

    pub fn read(path: &Path) -> CliResult<Self> {
        let raw = std::fs::read_to_string(path).map_err(|_| {
            CliError::invalid_input(format!(
                "BotSeat installation manifest not found at {}",
                path.display()
            ))
        })?;
        let manifest: Self = serde_json::from_str(&raw)?;
        if manifest.schema_version != 1 {
            return Err(CliError::invalid_input(format!(
                "Unsupported installation.json schemaVersion {}",
                manifest.schema_version
            )));
        }
        Ok(manifest)
    }

    pub fn read_optional(path: &Path) -> CliResult<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        Self::read(path).map(Some)
    }

    pub fn write(&self, path: &Path) -> CliResult<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        write_atomic_0600(path, &bytes)
    }
}

/// Validate Compose project name (`^[a-z0-9][a-z0-9_-]{0,62}$`).
pub fn validate_project_name(name: &str) -> CliResult<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return Err(CliError::invalid_input(format!(
            "Invalid project name `{name}`: must be 1..63 characters"
        )));
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(CliError::invalid_input(format!(
            "Invalid project name `{name}`: must start with lowercase letter or digit"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return Err(CliError::invalid_input(format!(
            "Invalid project name `{name}`: only a-z, 0-9, `_`, `-` allowed"
        )));
    }
    Ok(())
}

/// Resumable Windows WSL2 deploy state (`deploy-state.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployState {
    pub schema_version: u32,
    pub phase: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_port: Option<u16>,
    #[serde(default)]
    pub reboot_required: bool,
}

impl DeployState {
    pub fn write(&self, path: &Path) -> CliResult<()> {
        write_atomic_0600(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn remove_if_exists(path: &Path) {
        let _ = std::fs::remove_file(path);
    }
}

/// Phase in two-phase managed engine upgrade recovery journal (`engine-recovery.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineRecoveryPhase {
    Quiescing,
    Replacing,
}

/// Two-phase recovery journal (`engine-recovery.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineRecoveryLog {
    pub schema_version: u32,
    pub phase: EngineRecoveryPhase,
    pub engine_kind: EngineKind,
    pub from_version: String,
    pub target_version: String,
    pub backup_dir: String,
    pub volumes: Vec<String>,
    pub started_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl EngineRecoveryLog {
    pub fn read_optional(path: &Path) -> CliResult<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(path)?;
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub fn write(&self, path: &Path) -> CliResult<()> {
        write_atomic_0600(path, &serde_json::to_vec_pretty(self)?)
    }
}
