//! `.env` file parser/serializer, 64-hex secret generation, and unified Space/DB resolver.
//!
//! Architectural invariant (Spec 003):
//! - Space mode is determined SOLELY by `BOTSEAT_SERVER_KIND` (fallback `OUTCOMEGO_SERVER_KIND`),
//!   NEVER `BOTSEAT_SPACE_MODE`, plus enterprise signals (`BOTSEAT_HUB_URL`, `BOTSEAT_ENTERPRISE_ID`,
//!   `BOTSEAT_HUB_INSTANCE_TOKEN` and their `OUTCOMEGO_*` equivalents).
//! - `BOTSEAT_DB_MODE` (`embedded` | `external`) decides database location only.
//! - Personal space defaults to `embedded` (fresh `botseat_worker_pg`) and also permits `external`.
//! - Enterprise space (or any enterprise signal) with incomplete external `DATABASE_URL` fails closed
//!   before touching any data directory or running `initdb`.

use std::collections::BTreeMap;
use std::path::Path;

use botseat_core::{ServerKind, SpaceType};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::config::atomic::write_atomic_0600;
use crate::errors::{CliError, CliResult, DeployErrorCode};

/// Required 4 secret keys in `.env` (each >= 32 chars, generated as 64 lowercase hex chars).
pub const REQUIRED_SECRET_KEYS: &[&str] = &[
    "BOTSEAT_AUTH_SECRET",
    "BOTSEAT_CONTROL_TOKEN",
    "BOTSEAT_SESSION_SECRET",
    "BOTSEAT_ENCRYPTION_SECRET",
];

/// Database placement mode (`BOTSEAT_DB_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbMode {
    Embedded,
    External,
}

impl DbMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::External => "external",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "embedded" => Some(Self::Embedded),
            "external" => Some(Self::External),
            _ => None,
        }
    }
}

/// Resolved space & database configuration produced by `SpaceEnvResolver`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSpaceDb {
    pub server_kind: ServerKind,
    pub space_type: SpaceType,
    pub db_mode: DbMode,
    pub database_url: Option<String>,
    pub enterprise_signals: Vec<String>,
}

impl ResolvedSpaceDb {
    pub fn is_enterprise(&self) -> bool {
        self.space_type == SpaceType::Enterprise
    }

    pub fn space_mode_label(&self) -> &'static str {
        match self.space_type {
            SpaceType::Personal => "Personal Space",
            SpaceType::Enterprise => "Enterprise Space",
        }
    }
}

/// Unified Space + Database resolver shared by CLI commands, Compose generation, and guards.
pub struct SpaceEnvResolver;

impl SpaceEnvResolver {
    /// Resolve space kind and database mode from merged process env + `.env` map.
    /// Fails closed whenever any enterprise signal is present without complete external DB config.
    pub fn resolve(
        process_env: &BTreeMap<String, String>,
        file_env: &BTreeMap<String, String>,
    ) -> CliResult<ResolvedSpaceDb> {
        let lookup = |primary: &str, legacy: Option<&str>| -> Option<String> {
            for map in [process_env, file_env] {
                if let Some(v) = map.get(primary)
                    && !v.trim().is_empty()
                {
                    return Some(v.trim().to_owned());
                }
                if let Some(leg) = legacy
                    && let Some(v) = map.get(leg)
                    && !v.trim().is_empty()
                {
                    return Some(v.trim().to_owned());
                }
            }
            None
        };

        // Collect all enterprise signals across BOTH process_env and file_env (fail-closed union).
        let mut enterprise_signals = Vec::new();
        let signal_keys = [
            "BOTSEAT_HUB_URL",
            "OUTCOMEGO_HUB_URL",
            "BOTSEAT_ENTERPRISE_ID",
            "OUTCOMEGO_ENTERPRISE_ID",
            "BOTSEAT_HUB_INSTANCE_TOKEN",
            "OUTCOMEGO_HUB_INSTANCE_TOKEN",
        ];
        for key in signal_keys {
            let present = process_env.get(key).is_some_and(|v| !v.trim().is_empty())
                || file_env.get(key).is_some_and(|v| !v.trim().is_empty());
            if present {
                enterprise_signals.push(key.to_owned());
            }
        }

        // Check BOTSEAT_SERVER_KIND (fallback OUTCOMEGO_SERVER_KIND) across BOTH sources.
        let mut explicit_enterprise_kind = false;
        for map in [process_env, file_env] {
            for key in ["BOTSEAT_SERVER_KIND", "OUTCOMEGO_SERVER_KIND"] {
                if let Some(raw) = map.get(key) {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match trimmed.parse::<ServerKind>() {
                        Ok(ServerKind::EnterpriseEmployeeInstance) => {
                            explicit_enterprise_kind = true;
                            enterprise_signals.push(format!("{key}=enterprise_employee_instance"));
                        }
                        Ok(ServerKind::Personal) => {}
                        Err(_) => {
                            return Err(CliError::invalid_input(format!(
                                "Invalid {key} value `{trimmed}`: expected `personal` or `enterprise_employee_instance`"
                            )));
                        }
                    }
                }
            }
        }

        let is_enterprise = explicit_enterprise_kind || !enterprise_signals.is_empty();
        let server_kind = if is_enterprise {
            ServerKind::EnterpriseEmployeeInstance
        } else {
            ServerKind::Personal
        };
        let space_type = if is_enterprise {
            SpaceType::Enterprise
        } else {
            SpaceType::Personal
        };

        let raw_db_mode = lookup("BOTSEAT_DB_MODE", Some("OUTCOMEGO_DB_MODE"));
        let database_url = lookup("DATABASE_URL", Some("BOTSEAT_DATABASE_URL"));

        let db_mode = if let Some(raw) = raw_db_mode {
            DbMode::parse(&raw).ok_or_else(|| {
                CliError::invalid_input(format!(
                    "Invalid BOTSEAT_DB_MODE `{raw}`: expected `embedded` or `external`"
                ))
            })?
        } else if is_enterprise {
            DbMode::External
        } else {
            DbMode::Embedded
        };

        // Fail-Closed check: Enterprise space MUST use external DB with a valid postgres URL.
        if is_enterprise {
            if db_mode != DbMode::External {
                return Err(CliError::new(
                    DeployErrorCode::EnterpriseDbIncomplete,
                    format!(
                        "Fail-Closed: enterprise signals detected ({}) but BOTSEAT_DB_MODE is `embedded`. Enterprise employee instances must use BOTSEAT_DB_MODE=external with an external PostgreSQL 17 DATABASE_URL; embedded PG17 is strictly forbidden.",
                        enterprise_signals.join(", ")
                    ),
                ));
            }
            validate_external_database_url(database_url.as_deref(), true)?;
        } else if db_mode == DbMode::External {
            validate_external_database_url(database_url.as_deref(), false)?;
        }

        Ok(ResolvedSpaceDb {
            server_kind,
            space_type,
            db_mode,
            database_url,
            enterprise_signals,
        })
    }

    /// Lightweight fail-closed check for whether enterprise space is active (does NOT require DB URL).
    pub fn is_enterprise_active(
        process_env: &BTreeMap<String, String>,
        file_env: &BTreeMap<String, String>,
    ) -> bool {
        for map in [process_env, file_env] {
            for key in ["BOTSEAT_SERVER_KIND", "OUTCOMEGO_SERVER_KIND"] {
                if let Some(v) = map.get(key)
                    && v.trim()
                        .eq_ignore_ascii_case("enterprise_employee_instance")
                {
                    return true;
                }
            }
            for key in [
                "BOTSEAT_HUB_URL",
                "OUTCOMEGO_HUB_URL",
                "BOTSEAT_ENTERPRISE_ID",
                "OUTCOMEGO_ENTERPRISE_ID",
                "BOTSEAT_HUB_INSTANCE_TOKEN",
                "OUTCOMEGO_HUB_INSTANCE_TOKEN",
            ] {
                if let Some(v) = map.get(key)
                    && !v.trim().is_empty()
                {
                    return true;
                }
            }
        }
        false
    }
}

fn validate_external_database_url(url_opt: Option<&str>, is_enterprise: bool) -> CliResult<()> {
    let err_code = if is_enterprise {
        DeployErrorCode::EnterpriseDbIncomplete
    } else {
        DeployErrorCode::InvalidInput
    };
    let raw = url_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CliError::new(
                err_code.clone(),
                "External database mode requires a valid PostgreSQL 17 DATABASE_URL before touching any data directory.",
            )
        })?;

    let parsed = url::Url::parse(raw).map_err(|e| {
        CliError::new(
            err_code.clone(),
            format!("Invalid external DATABASE_URL: {e}"),
        )
    })?;
    if !matches!(parsed.scheme(), "postgres" | "postgresql") {
        return Err(CliError::new(
            err_code.clone(),
            format!(
                "External DATABASE_URL must use postgres:// or postgresql:// scheme (got `{}`)",
                parsed.scheme()
            ),
        ));
    }
    if parsed.host_str().unwrap_or_default().is_empty()
        || parsed.path().trim_start_matches('/').is_empty()
    {
        return Err(CliError::new(
            err_code,
            "External DATABASE_URL is incomplete (missing host or database name).",
        ));
    }
    Ok(())
}

/// Generate a cryptographically random 64-character lowercase hex secret (32 bytes).
pub fn generate_secret_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Ensure all 4 required secrets exist and are >= 32 characters.
pub fn ensure_required_secrets(env: &mut BTreeMap<String, String>) {
    for &key in REQUIRED_SECRET_KEYS {
        let needs = env.get(key).is_none_or(|v| v.trim().len() < 32);
        if needs {
            env.insert(key.to_owned(), generate_secret_hex());
        }
    }
}

/// Build a default personal-space `.env` map for a fresh dual-container installation.
pub fn default_personal_env(
    version: &str,
    api_port: u16,
    computer_mem_bytes: u64,
    desktop_mem_bytes: u64,
    worker_concurrency: u32,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("BOTSEAT_VERSION".to_owned(), version.to_owned());
    env.insert("BOTSEAT_SERVER_KIND".to_owned(), "personal".to_owned());
    env.insert("BOTSEAT_DB_MODE".to_owned(), "embedded".to_owned());
    env.insert("BOTSEAT_ACCESS_MODE".to_owned(), "local".to_owned());
    env.insert("COMPOSE_PROFILES".to_owned(), "direct".to_owned());
    env.insert("BOTSEAT_BIND_HOST".to_owned(), "127.0.0.1".to_owned());
    env.insert(
        "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
        "127.0.0.1".to_owned(),
    );
    env.insert("BOTSEAT_API_PORT".to_owned(), api_port.to_string());
    env.insert("BOTSEAT_PORT".to_owned(), "8787".to_owned());
    env.insert("BOTSEAT_VIEWER_PORT_START".to_owned(), "6200".to_owned());
    env.insert("BOTSEAT_VIEWER_PORT_END".to_owned(), "6299".to_owned());
    let channel = if version.contains('-') {
        "beta"
    } else {
        "stable"
    };
    env.insert("BOTSEAT_UPDATE_CHANNEL".to_owned(), channel.to_owned());
    env.insert("BOTSEAT_BACKUP_RETENTION_COUNT".to_owned(), "3".to_owned());
    env.insert(
        "BOTSEAT_COMPUTER_MEMORY_LIMIT".to_owned(),
        format_bytes_docker(computer_mem_bytes),
    );
    env.insert(
        "DESKTOP_MEMORY_LIMIT".to_owned(),
        format_bytes_docker(desktop_mem_bytes),
    );
    env.insert(
        "BOTSEAT_WORKER_CONCURRENCY".to_owned(),
        worker_concurrency.to_string(),
    );
    ensure_required_secrets(&mut env);
    env
}

/// Format bytes into Docker Compose memory notation (`4096m` or `4g`).
#[allow(clippy::manual_is_multiple_of)]
pub fn format_bytes_docker(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes % GIB == 0 && bytes >= GIB {
        format!("{}g", bytes / GIB)
    } else {
        format!("{}m", (bytes / MIB).max(1))
    }
}

/// Parse memory size strings like `4g`, `4GiB`, `2048m`, `512M`, `4294967296`.
pub fn parse_memory_size(raw: &str) -> CliResult<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(CliError::invalid_input("Memory size cannot be empty"));
    }
    let (num_part, mult): (&str, u64) = if let Some(v) = s.strip_suffix("gib") {
        (v, 1024 * 1024 * 1024)
    } else if let Some(v) = s.strip_suffix("gb").or_else(|| s.strip_suffix('g')) {
        (v, 1024 * 1024 * 1024)
    } else if let Some(v) = s.strip_suffix("mib") {
        (v, 1024 * 1024)
    } else if let Some(v) = s.strip_suffix("mb").or_else(|| s.strip_suffix('m')) {
        (v, 1024 * 1024)
    } else if let Some(v) = s.strip_suffix("kib").or_else(|| s.strip_suffix('k')) {
        (v, 1024)
    } else if let Some(v) = s.strip_suffix('b') {
        (v, 1)
    } else {
        (s.as_str(), 1)
    };
    let val: f64 = num_part
        .trim()
        .parse()
        .map_err(|_| CliError::invalid_input(format!("Invalid memory size `{raw}`")))?;
    if !val.is_finite() || val <= 0.0 {
        return Err(CliError::invalid_input(format!(
            "Memory size must be positive: `{raw}`"
        )));
    }
    Ok((val * mult as f64).round() as u64)
}

/// Parse a `.env` file into an ordered map. Returns empty map if file doesn't exist.
pub fn read_env_file(path: &Path) -> CliResult<BTreeMap<String, String>> {
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let content = std::fs::read_to_string(path)?;
    Ok(parse_env_str(&content))
}

/// Parse `.env` text content.
pub fn parse_env_str(content: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cleaned = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        if let Some((k, v)) = cleaned.split_once('=') {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let val = unquote_env_value(v.trim());
            map.insert(key.to_owned(), val);
        }
    }
    map
}

/// Serialize and atomically write a `.env` file with `0600` permissions.
pub fn write_env_file(path: &Path, env: &BTreeMap<String, String>) -> CliResult<()> {
    let serialized = serialize_env(env);
    write_atomic_0600(path, serialized.as_bytes())
}

/// Serialize `.env` key-values safely.
pub fn serialize_env(env: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# Generated by BotSeat CLI — mode 0600\n");
    for (k, v) in env {
        // Strictly forbid writing deprecated BOTSEAT_SPACE_MODE
        if k == "BOTSEAT_SPACE_MODE" {
            continue;
        }
        let needs_quote = v.contains(' ')
            || v.contains('#')
            || v.contains('"')
            || v.contains('\'')
            || v.contains('\n');
        if needs_quote {
            let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
            out.push_str(&format!("{k}=\"{escaped}\"\n"));
        } else {
            out.push_str(&format!("{k}={v}\n"));
        }
    }
    out
}

fn unquote_env_value(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw[1..raw.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    }
}

/// Collect current OS environment variables into a `BTreeMap`.
pub fn current_process_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_personal_embedded_and_external_db_modes() {
        let proc_env = BTreeMap::new();
        let mut file_env = BTreeMap::new();
        file_env.insert("BOTSEAT_SERVER_KIND".to_owned(), "personal".to_owned());

        let r1 = SpaceEnvResolver::resolve(&proc_env, &file_env).unwrap();
        assert_eq!(r1.space_type, SpaceType::Personal);
        assert_eq!(r1.db_mode, DbMode::Embedded);

        // Personal space ALSO permits external PG17.
        file_env.insert("BOTSEAT_DB_MODE".to_owned(), "external".to_owned());
        file_env.insert(
            "DATABASE_URL".to_owned(),
            "postgres://u:p@db.local:5432/botseat".to_owned(),
        );
        let r2 = SpaceEnvResolver::resolve(&proc_env, &file_env).unwrap();
        assert_eq!(r2.space_type, SpaceType::Personal);
        assert_eq!(r2.db_mode, DbMode::External);
    }

    #[test]
    fn enterprise_signals_fail_closed_when_external_db_incomplete() {
        let mut proc_env = BTreeMap::new();
        let file_env = BTreeMap::new();
        proc_env.insert("BOTSEAT_HUB_URL".to_owned(), "https://hub.corp".to_owned());
        let err = SpaceEnvResolver::resolve(&proc_env, &file_env).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::EnterpriseDbIncomplete);
        assert_eq!(err.exit_code(), 2);

        // Providing valid external DATABASE_URL succeeds with DbMode::External.
        proc_env.insert(
            "DATABASE_URL".to_owned(),
            "postgresql://emp:pw@pg.corp:5432/emp_db".to_owned(),
        );
        let ok = SpaceEnvResolver::resolve(&proc_env, &file_env).unwrap();
        assert_eq!(ok.space_type, SpaceType::Enterprise);
        assert_eq!(ok.db_mode, DbMode::External);

        // Explicitly setting BOTSEAT_DB_MODE=embedded with enterprise signal still fails closed.
        proc_env.insert("BOTSEAT_DB_MODE".to_owned(), "embedded".to_owned());
        let err2 = SpaceEnvResolver::resolve(&proc_env, &file_env).unwrap_err();
        assert_eq!(err2.code, DeployErrorCode::EnterpriseDbIncomplete);
    }

    #[test]
    fn ignores_removed_botseat_space_mode_and_strips_on_serialize() {
        let mut env = BTreeMap::new();
        env.insert("BOTSEAT_SPACE_MODE".to_owned(), "enterprise".to_owned());
        let resolved = SpaceEnvResolver::resolve(&env, &BTreeMap::new()).unwrap();
        assert_eq!(resolved.space_type, SpaceType::Personal);
        let serialized = serialize_env(&env);
        assert!(!serialized.contains("BOTSEAT_SPACE_MODE"));
    }
}
