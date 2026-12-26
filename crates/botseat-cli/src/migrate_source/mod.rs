//! Unified OutcomeGo (legacy v1 Docker Compose) discovery & online pull source abstraction.
//!
//! Supports two first-class migration sources with identical downstream `botseat-db` processing:
//! 1. `Local` — auto-discovered local OutcomeGo Docker installations (`~/.botseat`, `~/.outcomego`,
//!    Windows `%LOCALAPPDATA%\OutcomeGo|botSeat`, custom directory, or Docker `botseat_postgres` volumes).
//! 2. `Ssh` — remote Linux/NAS/macOS host running OutcomeGo containers, accessed online via native
//!    OpenSSH (key / ssh-agent / AskPass password), loopback `-L` tunnel for PG17, and streaming tar
//!    for Docker volumes without modifying OutcomeGo or uploading remote binaries.

pub mod local;
pub mod pull;
pub mod ssh;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use tar::Archive;

use crate::errors::{CliError, CliResult};
use crate::redaction::SensitiveRedactor;

pub const MIGRATE_DISCOVER_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceTransportKind {
    Local,
    Ssh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SshAuthSpec {
    /// Use default SSH identities (`~/.ssh/id_*`, `~/.ssh/config`) and `ssh-agent`.
    Agent,
    /// Explicit private key file path with optional passphrase.
    #[serde(rename_all = "camelCase")]
    Key {
        key_path: String,
        #[serde(default)]
        passphrase: Option<String>,
    },
    /// Password authentication delivered via OpenSSH `SSH_ASKPASS` (never argv or logs).
    Password { password: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConnectionSpec {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub username: String,
    pub auth: SshAuthSpec,
    #[serde(default)]
    pub remote_dir: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

impl SshConnectionSpec {
    pub fn validate(&self) -> CliResult<()> {
        let host = self.host.trim();
        if host.is_empty()
            || host.len() > 255
            || host.starts_with('-')
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(CliError::invalid_input("Invalid SSH host address.").with_field("host"));
        }
        let user = self.username.trim();
        if user.is_empty()
            || user.len() > 128
            || user.starts_with('-')
            || user.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(CliError::invalid_input("Invalid SSH username.").with_field("username"));
        }
        if self.port == 0 {
            return Err(CliError::invalid_input("Invalid SSH port.").with_field("port"));
        }
        match &self.auth {
            SshAuthSpec::Agent => {}
            SshAuthSpec::Key { key_path, .. } => {
                if key_path.trim().is_empty() {
                    return Err(CliError::invalid_input("SSH private key path is required.")
                        .with_field("keyPath"));
                }
            }
            SshAuthSpec::Password { password } => {
                if password.is_empty() {
                    return Err(
                        CliError::invalid_input("SSH password is required.").with_field("password")
                    );
                }
            }
        }
        Ok(())
    }

    pub fn register_secrets(&self, redactor: &mut SensitiveRedactor) {
        match &self.auth {
            SshAuthSpec::Agent => {}
            SshAuthSpec::Key {
                passphrase: Some(p),
                ..
            } => redactor.register_secret(p),
            SshAuthSpec::Key {
                passphrase: None, ..
            } => {}
            SshAuthSpec::Password { password } => redactor.register_secret(password),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredOutcomeGoInstance {
    pub id: String,
    pub source_kind: SourceTransportKind,
    pub label: String,
    pub install_dir: Option<String>,
    pub compose_project: String,
    pub version: Option<String>,
    pub running: bool,
    pub running_services: Vec<String>,
    pub volumes: Vec<String>,
    pub has_postgres_volume: bool,
    pub has_env_secrets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverOutcomeGoResponse {
    pub schema_version: u32,
    pub instances: Vec<DiscoveredOutcomeGoInstance>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationSourceRequest {
    pub source_kind: SourceTransportKind,
    #[serde(default)]
    pub install_dir: Option<String>,
    #[serde(default)]
    pub compose_project: Option<String>,
    #[serde(default)]
    pub ssh: Option<SshConnectionSpec>,
    #[serde(default = "default_true")]
    pub stop_source_services: bool,
    #[serde(default = "default_true")]
    pub copy_workspace: bool,
    #[serde(default = "default_true")]
    pub copy_agent_data: bool,
}

impl MigrationSourceRequest {
    pub fn validate(&self) -> CliResult<()> {
        match self.source_kind {
            SourceTransportKind::Local => {
                if self
                    .install_dir
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                    && self
                        .compose_project
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                {
                    return Err(CliError::invalid_input(
                        "Local OutcomeGo migration requires installDir or composeProject.",
                    ));
                }
            }
            SourceTransportKind::Ssh => {
                let ssh = self.ssh.as_ref().ok_or_else(|| {
                    CliError::invalid_input("SSH migration requires `ssh` connection details.")
                })?;
                ssh.validate()?;
            }
        }
        Ok(())
    }

    pub fn register_secrets(&self, redactor: &mut SensitiveRedactor) {
        if let Some(ssh) = &self.ssh {
            ssh.register_secrets(redactor);
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPullSummary {
    pub tables_imported: usize,
    pub total_records: u64,
    pub assets_imported: usize,
    pub reencrypted_fields: usize,
    pub providers_imported: usize,
    pub workspace_files_copied: u64,
    pub agent_data_files_copied: u64,
    pub owner_username: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub reauth_notice: Vec<String>,
}

/// Safely unpack a gzip-compressed tar byte stream into `dst_dir`, rejecting absolute paths,
/// parent traversal (`..`), and symlinks pointing outside `dst_dir`. Returns number of regular files unpacked.
pub fn unpack_tar_gz_bytes_safely(bytes: &[u8], dst_dir: &Path) -> CliResult<u64> {
    if bytes.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst_dir)?;
    let dec = GzDecoder::new(bytes);
    let mut archive = Archive::new(dec);
    let mut files = 0u64;
    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let path: PathBuf = entry.path()?.into_owned();
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        {
            continue;
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            // Skip symlinks (e.g. `/home/box/agent-data -> /home/box/sand-data`) to stay portable.
            continue;
        }
        let target = dst_dir.join(&path);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if entry_type.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&target)?;
            files += 1;
        }
    }
    Ok(files)
}

/// Parse key=value pairs from an OutcomeGo `.env` file content string.
pub fn parse_env_text(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim().to_owned();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_owned();
        }
        map.insert(key.to_owned(), val);
    }
    map
}

/// Resolve OutcomeGo volume name for a suffix (`botseat_postgres`, `botseat_assets`, etc.)
/// given the discovered list of volume names and Compose project name.
pub fn resolve_volume_name(
    volumes: &[String],
    compose_project: &str,
    suffix: &str,
) -> Option<String> {
    let prefixed = format!("{compose_project}_{suffix}");
    if let Some(found) = volumes.iter().find(|v| *v == &prefixed) {
        return Some(found.clone());
    }
    if let Some(found) = volumes.iter().find(|v| *v == suffix) {
        return Some(found.clone());
    }
    volumes
        .iter()
        .find(|v| v.ends_with(&format!("_{suffix}")))
        .cloned()
}

/// POSIX single-quote shell escaping (`'` -> `'\''`).
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Copy a directory tree recursively, returning regular files copied.
pub fn copy_dir_tree(src: &Path, dst: &Path) -> CliResult<u64> {
    if !src.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst)?;
    let mut count = 0u64;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            count += copy_dir_tree(&entry.path(), &target)?;
        } else if meta.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(entry.path(), &target)?;
            count += 1;
        }
    }
    Ok(count)
}
