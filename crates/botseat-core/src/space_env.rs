//! Pure, zero-IO resolver for BotSeat space mode (`personal` vs `enterprise_employee_instance`),
//! database mode (`embedded` vs `external`), auth mode (`required` vs `disabled`),
//! and BYO sandbox provider (`BOTSEAT_SANDBOX_PROVIDER`).
//!
//! Per 2026-12-22 architecture decision, only canonical `BOTSEAT_*` environment variables
//! (plus `DATABASE_URL`) are recognized; legacy `OUTCOMEGO_*` fallbacks are completely removed.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{ServerKind, SpaceType};
use crate::error::CoreError;

/// Database hosting mode for the `worker` container (`BOTSEAT_DB_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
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

/// Owner authentication mode (`BOTSEAT_AUTH_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    Required,
    Disabled,
}

impl AuthMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Disabled => "disabled",
        }
    }
}

/// BYO Sandbox provider mode (`BOTSEAT_SANDBOX_PROVIDER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxProviderKind {
    None,
    #[default]
    Docker,
    OsSandbox,
    LocalVm,
    Wuying,
    E2b,
    Daytona,
    Boat,
}

impl SandboxProviderKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Docker => "docker",
            Self::OsSandbox => "os-sandbox",
            Self::LocalVm => "local-vm",
            Self::Wuying => "wuying",
            Self::E2b => "e2b",
            Self::Daytona => "daytona",
            Self::Boat => "boat",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "docker" => Some(Self::Docker),
            "os-sandbox" | "os_sandbox" => Some(Self::OsSandbox),
            "local-vm" => Some(Self::LocalVm),
            "wuying" => Some(Self::Wuying),
            "e2b" => Some(Self::E2b),
            "daytona" => Some(Self::Daytona),
            "boat" => Some(Self::Boat),
            _ => None,
        }
    }

    /// Whether this sandbox mode requires a local `computer` Docker Compose container.
    pub const fn requires_local_computer_container(&self) -> bool {
        matches!(self, Self::Docker)
    }

    /// Whether local desktop installation should default to container-free native execution.
    pub const fn prefers_native_engine(&self) -> bool {
        !self.requires_local_computer_container()
    }

    /// Whether this sandbox mode provisions remote/cloud sandboxes on demand.
    pub const fn is_cloud_provider(&self) -> bool {
        matches!(self, Self::Wuying | Self::E2b | Self::Daytona | Self::Boat)
    }
}

impl fmt::Display for SandboxProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SandboxProviderKind {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            CoreError::validation(
                "invalid_sandbox_provider",
                format!(
                    "Unsupported BOTSEAT_SANDBOX_PROVIDER '{s}'; expected one of: none, docker, os-sandbox, local-vm, wuying, e2b, daytona, boat"
                ),
            )
        })
    }
}

/// Resolved runtime space, database, authentication, and sandbox settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSpaceEnv {
    pub server_kind: ServerKind,
    pub space_type: SpaceType,
    pub db_mode: DbMode,
    pub database_url: Option<String>,
    pub auth_mode: AuthMode,
    pub sandbox_provider: SandboxProviderKind,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
    pub hub_url: Option<String>,
    pub hub_instance_token: Option<String>,
    pub has_enterprise_signal: bool,
}

/// Pure zero-IO space, database, and sandbox environment resolver shared by `botseat-cli`,
/// `botseat-worker-init`, and `botseat-daemon`.
pub struct SpaceEnvResolver;

impl SpaceEnvResolver {
    /// Lightweight fail-closed check for whether any canonical `BOTSEAT_*` enterprise signal
    /// is present in the provided lookup closure.
    pub fn has_enterprise_signal<F>(get: F) -> bool
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |key: &str| -> Option<String> {
            get(key)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };

        let is_ent_kind = non_empty("BOTSEAT_SERVER_KIND")
            .is_some_and(|v| v.eq_ignore_ascii_case("enterprise_employee_instance"));

        is_ent_kind
            || non_empty("BOTSEAT_HUB_URL").is_some()
            || non_empty("BOTSEAT_ENTERPRISE_ID").is_some()
            || non_empty("BOTSEAT_HUB_INSTANCE_TOKEN").is_some()
    }

    /// Resolve space mode, DB mode, auth mode, and sandbox provider from an arbitrary key-value
    /// lookup closure.
    ///
    /// Fail-closed invariants:
    /// - Only canonical `BOTSEAT_*` variables (and `DATABASE_URL`) are read.
    /// - Any enterprise signal (`BOTSEAT_SERVER_KIND=enterprise_employee_instance`,
    ///   `BOTSEAT_HUB_URL`, `BOTSEAT_ENTERPRISE_ID`, `BOTSEAT_HUB_INSTANCE_TOKEN`)
    ///   locks space to `enterprise` and auth to `required`.
    /// - In enterprise mode (or whenever any enterprise signal is present), embedded PG17 is
    ///   strictly forbidden and a valid external `DATABASE_URL` (`postgres://` or `postgresql://`)
    ///   is mandatory.
    pub fn resolve<F>(get: F) -> Result<ResolvedSpaceEnv, CoreError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let lookup = |key: &str| -> Option<String> {
            get(key)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };

        let raw_server_kind = lookup("BOTSEAT_SERVER_KIND");
        let hub_url = lookup("BOTSEAT_HUB_URL");
        let enterprise_id = lookup("BOTSEAT_ENTERPRISE_ID");
        let enterprise_name = lookup("BOTSEAT_ENTERPRISE_NAME");
        let hub_instance_token = lookup("BOTSEAT_HUB_INSTANCE_TOKEN");
        let raw_db_mode = lookup("BOTSEAT_DB_MODE");
        let raw_auth_mode = lookup("BOTSEAT_AUTH_MODE");
        let raw_sandbox_provider = lookup("BOTSEAT_SANDBOX_PROVIDER");
        let database_url = lookup("DATABASE_URL");

        let parsed_server_kind = match raw_server_kind.as_deref() {
            None => None,
            Some("personal") => Some(ServerKind::Personal),
            Some("enterprise_employee_instance") => Some(ServerKind::EnterpriseEmployeeInstance),
            Some(other) => {
                return Err(CoreError::validation(
                    "invalid_server_kind",
                    format!(
                        "Unsupported BOTSEAT_SERVER_KIND '{other}'; expected 'personal' or 'enterprise_employee_instance'"
                    ),
                ));
            }
        };

        let has_enterprise_signal = parsed_server_kind
            == Some(ServerKind::EnterpriseEmployeeInstance)
            || hub_url.is_some()
            || enterprise_id.is_some()
            || hub_instance_token.is_some();

        if parsed_server_kind == Some(ServerKind::Personal) && has_enterprise_signal {
            return Err(CoreError::validation(
                "conflicting_enterprise_signal",
                "Enterprise signals cannot be combined with BOTSEAT_SERVER_KIND=personal",
            ));
        }

        let server_kind = if has_enterprise_signal {
            ServerKind::EnterpriseEmployeeInstance
        } else {
            ServerKind::Personal
        };
        let space_type = match server_kind {
            ServerKind::Personal => SpaceType::Personal,
            ServerKind::EnterpriseEmployeeInstance => SpaceType::Enterprise,
        };

        let explicit_db_mode = match raw_db_mode.as_deref() {
            None => None,
            Some("embedded") => Some(DbMode::Embedded),
            Some("external") => Some(DbMode::External),
            Some(other) => {
                return Err(CoreError::validation(
                    "invalid_db_mode",
                    format!(
                        "Unsupported BOTSEAT_DB_MODE '{other}'; expected 'embedded' or 'external'"
                    ),
                ));
            }
        };

        let db_mode = if has_enterprise_signal {
            if explicit_db_mode == Some(DbMode::Embedded) {
                return Err(CoreError::validation(
                    "enterprise_embedded_db_forbidden",
                    "Enterprise mode forbids embedded PostgreSQL; configure external DATABASE_URL",
                ));
            }
            match database_url.as_deref() {
                Some(url) if is_valid_postgres_url(url) => DbMode::External,
                _ => {
                    return Err(CoreError::validation(
                        "enterprise_external_db_required",
                        "Enterprise mode requires a valid external postgres:// DATABASE_URL; refusing to fall back to embedded initdb",
                    ));
                }
            }
        } else {
            match explicit_db_mode {
                Some(DbMode::Embedded) => DbMode::Embedded,
                Some(DbMode::External) => match database_url.as_deref() {
                    Some(url) if is_valid_postgres_url(url) => DbMode::External,
                    _ => {
                        return Err(CoreError::validation(
                            "external_db_url_required",
                            "BOTSEAT_DB_MODE=external requires a valid postgres:// DATABASE_URL",
                        ));
                    }
                },
                None => {
                    if let Some(url) = database_url.as_deref() {
                        if !is_valid_postgres_url(url) {
                            return Err(CoreError::validation(
                                "invalid_database_url",
                                "DATABASE_URL must start with postgres:// or postgresql://",
                            ));
                        }
                        DbMode::External
                    } else {
                        DbMode::Embedded
                    }
                }
            }
        };

        let auth_mode = if has_enterprise_signal {
            AuthMode::Required
        } else {
            match raw_auth_mode.as_deref() {
                None | Some("required") => AuthMode::Required,
                Some("disabled") => AuthMode::Disabled,
                Some(other) => {
                    return Err(CoreError::validation(
                        "invalid_auth_mode",
                        format!(
                            "Unsupported BOTSEAT_AUTH_MODE '{other}'; expected 'required' or 'disabled'"
                        ),
                    ));
                }
            }
        };

        let sandbox_provider = match raw_sandbox_provider.as_deref() {
            None => SandboxProviderKind::Docker,
            Some(raw) => raw.parse::<SandboxProviderKind>()?,
        };

        Ok(ResolvedSpaceEnv {
            server_kind,
            space_type,
            db_mode,
            database_url,
            auth_mode,
            sandbox_provider,
            enterprise_id,
            enterprise_name,
            hub_url,
            hub_instance_token,
            has_enterprise_signal,
        })
    }
}

fn is_valid_postgres_url(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("postgres://") {
        r
    } else if let Some(r) = lower.strip_prefix("postgresql://") {
        r
    } else {
        return false;
    };
    !rest.trim().is_empty() && rest.contains('/')
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn map_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn defaults_to_personal_embedded_required_auth_and_docker_sandbox() {
        let env = SpaceEnvResolver::resolve(map_of(&[])).unwrap();
        assert_eq!(env.server_kind, ServerKind::Personal);
        assert_eq!(env.space_type, SpaceType::Personal);
        assert_eq!(env.db_mode, DbMode::Embedded);
        assert_eq!(env.auth_mode, AuthMode::Required);
        assert_eq!(env.sandbox_provider, SandboxProviderKind::Docker);
        assert!(!env.has_enterprise_signal);
    }

    #[test]
    fn parses_all_sandbox_providers_and_rejects_invalid() {
        let cases = [
            ("none", SandboxProviderKind::None),
            ("docker", SandboxProviderKind::Docker),
            ("os-sandbox", SandboxProviderKind::OsSandbox),
            ("local-vm", SandboxProviderKind::LocalVm),
            ("wuying", SandboxProviderKind::Wuying),
            ("e2b", SandboxProviderKind::E2b),
            ("daytona", SandboxProviderKind::Daytona),
            ("boat", SandboxProviderKind::Boat),
        ];

        for (raw, expected) in cases {
            let env =
                SpaceEnvResolver::resolve(map_of(&[("BOTSEAT_SANDBOX_PROVIDER", raw)])).unwrap();
            assert_eq!(env.sandbox_provider, expected);
            assert_eq!(expected.as_str(), raw);
            assert_eq!(SandboxProviderKind::parse(raw), Some(expected));

            let serialized = serde_json::to_string(&expected).unwrap();
            assert_eq!(serialized, format!("\"{raw}\""));
            let deserialized: SandboxProviderKind = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, expected);
        }

        assert!(!SandboxProviderKind::OsSandbox.requires_local_computer_container());
        assert!(!SandboxProviderKind::OsSandbox.is_cloud_provider());
        assert!(SandboxProviderKind::OsSandbox.prefers_native_engine());
        assert!(!SandboxProviderKind::Docker.prefers_native_engine());

        let err =
            SpaceEnvResolver::resolve(map_of(&[("BOTSEAT_SANDBOX_PROVIDER", "appcontainer")]))
                .unwrap_err();
        assert_eq!(err.code(), "invalid_sandbox_provider");
    }

    #[test]
    fn legacy_outcomego_env_vars_do_not_trigger_fallback_or_enterprise_signal() {
        let legacy_only = map_of(&[
            ("OUTCOMEGO_SERVER_KIND", "enterprise_employee_instance"),
            ("OUTCOMEGO_HUB_URL", "https://hub.legacy.example"),
            ("OUTCOMEGO_ENTERPRISE_ID", "ent-legacy"),
            ("OUTCOMEGO_ENTERPRISE_NAME", "Legacy Corp"),
            ("OUTCOMEGO_HUB_INSTANCE_TOKEN", "legacy-tok"),
            ("OUTCOMEGO_DB_MODE", "external"),
            ("OUTCOMEGO_AUTH_MODE", "disabled"),
        ]);

        assert!(!SpaceEnvResolver::has_enterprise_signal(&legacy_only));

        let env = SpaceEnvResolver::resolve(&legacy_only).unwrap();
        assert_eq!(env.server_kind, ServerKind::Personal);
        assert_eq!(env.space_type, SpaceType::Personal);
        assert_eq!(env.db_mode, DbMode::Embedded);
        assert_eq!(env.auth_mode, AuthMode::Required);
        assert!(!env.has_enterprise_signal);
        assert!(env.enterprise_id.is_none());
        assert!(env.enterprise_name.is_none());
        assert!(env.hub_url.is_none());
        assert!(env.hub_instance_token.is_none());
    }

    #[test]
    fn enterprise_signal_missing_db_fails_closed() {
        for signal in [
            ("BOTSEAT_SERVER_KIND", "enterprise_employee_instance"),
            ("BOTSEAT_HUB_URL", "https://hub.example.com"),
            ("BOTSEAT_ENTERPRISE_ID", "ent-123"),
            ("BOTSEAT_HUB_INSTANCE_TOKEN", "tok-123"),
        ] {
            assert!(SpaceEnvResolver::has_enterprise_signal(map_of(&[signal])));
            let err = SpaceEnvResolver::resolve(map_of(&[signal])).unwrap_err();
            assert_eq!(err.code(), "enterprise_external_db_required");
        }
    }

    #[test]
    fn enterprise_with_external_db_forces_required_auth_and_external_mode() {
        let env = SpaceEnvResolver::resolve(map_of(&[
            ("BOTSEAT_HUB_URL", "https://hub.corp.local"),
            ("BOTSEAT_ENTERPRISE_ID", "ent-42"),
            ("BOTSEAT_AUTH_MODE", "disabled"),
            (
                "DATABASE_URL",
                "postgres://user:pw@pg.internal:5432/botseat",
            ),
        ]))
        .unwrap();
        assert_eq!(env.server_kind, ServerKind::EnterpriseEmployeeInstance);
        assert_eq!(env.space_type, SpaceType::Enterprise);
        assert_eq!(env.db_mode, DbMode::External);
        assert_eq!(env.auth_mode, AuthMode::Required);
        assert_eq!(env.enterprise_id.as_deref(), Some("ent-42"));
    }

    #[test]
    fn enterprise_with_embedded_override_fails_closed() {
        let err = SpaceEnvResolver::resolve(map_of(&[
            ("BOTSEAT_SERVER_KIND", "enterprise_employee_instance"),
            ("BOTSEAT_DB_MODE", "embedded"),
            ("DATABASE_URL", "postgres://u:p@127.0.0.1:5432/db"),
        ]))
        .unwrap_err();
        assert_eq!(err.code(), "enterprise_embedded_db_forbidden");
    }

    #[test]
    fn personal_with_external_db_uses_external_mode() {
        let env = SpaceEnvResolver::resolve(map_of(&[
            ("BOTSEAT_SERVER_KIND", "personal"),
            ("BOTSEAT_DB_MODE", "external"),
            ("DATABASE_URL", "postgresql://u:p@127.0.0.1:5432/botseat"),
            ("BOTSEAT_AUTH_MODE", "disabled"),
        ]))
        .unwrap();
        assert_eq!(env.server_kind, ServerKind::Personal);
        assert_eq!(env.db_mode, DbMode::External);
        assert_eq!(env.auth_mode, AuthMode::Disabled);
    }
}
