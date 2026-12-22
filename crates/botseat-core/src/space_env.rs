//! Pure, zero-IO resolver for BotSeat space mode (`personal` vs `enterprise_employee_instance`),
//! database mode (`embedded` vs `external`), and auth mode (`required` vs `disabled`),
//! supporting both `BOTSEAT_*` and legacy `OUTCOMEGO_*` environment variable prefixes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::enums::{ServerKind, SpaceType};
use crate::error::CoreError;

/// Database hosting mode for the `worker` container.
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

/// Resolved runtime space, database, and authentication settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSpaceEnv {
    pub server_kind: ServerKind,
    pub space_type: SpaceType,
    pub db_mode: DbMode,
    pub database_url: Option<String>,
    pub auth_mode: AuthMode,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
    pub hub_url: Option<String>,
    pub hub_instance_token: Option<String>,
    pub has_enterprise_signal: bool,
}

/// Pure zero-IO space and database environment resolver shared by `botseat-worker-init`
/// and `botseat-daemon`.
pub struct SpaceEnvResolver;

impl SpaceEnvResolver {
    /// Resolve space mode, DB mode, and auth mode from an arbitrary key-value lookup closure.
    ///
    /// Fail-closed invariants:
    /// - Any enterprise signal (`BOTSEAT_SERVER_KIND=enterprise_employee_instance`,
    ///   `BOTSEAT_HUB_URL`, `BOTSEAT_ENTERPRISE_ID`, `BOTSEAT_HUB_INSTANCE_TOKEN`,
    ///   or their `OUTCOMEGO_*` legacy fallbacks) locks space to `enterprise` and auth to `required`.
    /// - In enterprise mode (or whenever any enterprise signal is present), embedded PG17 is
    ///   strictly forbidden and a valid external `DATABASE_URL` (`postgres://` or `postgresql://`)
    ///   is mandatory.
    pub fn resolve<F>(get: F) -> Result<ResolvedSpaceEnv, CoreError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let lookup = |primary: &str, legacy: &str| -> Option<String> {
            get(primary)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    get(legacy)
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
        };

        let raw_server_kind = lookup("BOTSEAT_SERVER_KIND", "OUTCOMEGO_SERVER_KIND");
        let hub_url = lookup("BOTSEAT_HUB_URL", "OUTCOMEGO_HUB_URL");
        let enterprise_id = lookup("BOTSEAT_ENTERPRISE_ID", "OUTCOMEGO_ENTERPRISE_ID");
        let enterprise_name = lookup("BOTSEAT_ENTERPRISE_NAME", "OUTCOMEGO_ENTERPRISE_NAME");
        let hub_instance_token =
            lookup("BOTSEAT_HUB_INSTANCE_TOKEN", "OUTCOMEGO_HUB_INSTANCE_TOKEN");
        let raw_db_mode = lookup("BOTSEAT_DB_MODE", "OUTCOMEGO_DB_MODE");
        let raw_auth_mode = lookup("BOTSEAT_AUTH_MODE", "OUTCOMEGO_AUTH_MODE");
        let database_url = get("DATABASE_URL")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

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

        Ok(ResolvedSpaceEnv {
            server_kind,
            space_type,
            db_mode,
            database_url,
            auth_mode,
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
    fn defaults_to_personal_embedded_required_auth() {
        let env = SpaceEnvResolver::resolve(map_of(&[])).unwrap();
        assert_eq!(env.server_kind, ServerKind::Personal);
        assert_eq!(env.space_type, SpaceType::Personal);
        assert_eq!(env.db_mode, DbMode::Embedded);
        assert_eq!(env.auth_mode, AuthMode::Required);
        assert!(!env.has_enterprise_signal);
    }

    #[test]
    fn enterprise_signal_missing_db_fails_closed() {
        for signal in [
            ("BOTSEAT_SERVER_KIND", "enterprise_employee_instance"),
            ("OUTCOMEGO_SERVER_KIND", "enterprise_employee_instance"),
            ("BOTSEAT_HUB_URL", "https://hub.example.com"),
            ("OUTCOMEGO_HUB_URL", "https://hub.example.com"),
            ("BOTSEAT_ENTERPRISE_ID", "ent-123"),
            ("OUTCOMEGO_ENTERPRISE_ID", "ent-123"),
            ("BOTSEAT_HUB_INSTANCE_TOKEN", "tok-123"),
            ("OUTCOMEGO_HUB_INSTANCE_TOKEN", "tok-123"),
        ] {
            let err = SpaceEnvResolver::resolve(map_of(&[signal])).unwrap_err();
            assert_eq!(err.code(), "enterprise_external_db_required");
        }
    }

    #[test]
    fn enterprise_with_external_db_forces_required_auth_and_external_mode() {
        let env = SpaceEnvResolver::resolve(map_of(&[
            ("OUTCOMEGO_HUB_URL", "https://hub.corp.local"),
            ("OUTCOMEGO_ENTERPRISE_ID", "ent-42"),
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
