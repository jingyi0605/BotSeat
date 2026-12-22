//! Enterprise Space Fail-Closed Model Guard.
//!
//! Checks BOTH current process environment AND target installation `.env`.
//! If either indicates an enterprise employee instance (via canonical `BOTSEAT_SERVER_KIND`
//! or any canonical `BOTSEAT_*` Hub/Enterprise signal), rejects all model/provider mutations
//! with error code `enterprise_model_managed_by_hub` (exit code `2`) while permitting
//! read-only `botseat model usage`.

use std::collections::BTreeMap;

use botseat_core::{SpaceContext, SpacePolicyGuard, SpacePolicyState};

use crate::config::env::{SpaceEnvResolver, read_env_file};
use crate::config::paths::InstallationPaths;
use crate::errors::{CliError, CliResult};

/// Enforce the Enterprise Model Guard across both process environment and installation `.env`.
pub fn enforce_personal_model_access(
    paths: &InstallationPaths,
    process_env: &BTreeMap<String, String>,
) -> CliResult<()> {
    let file_env = read_env_file(&paths.env_file()).unwrap_or_default();
    if SpaceEnvResolver::is_enterprise_active(process_env, &file_env) {
        let ent_id = process_env
            .get("BOTSEAT_ENTERPRISE_ID")
            .or_else(|| file_env.get("BOTSEAT_ENTERPRISE_ID"))
            .cloned()
            .unwrap_or_else(|| "enterprise".to_owned());
        let ctx = SpaceContext::enterprise(ent_id, "local-owner", SpacePolicyState::Active);
        if let Err(core_err) = SpacePolicyGuard::check_model_config_write(&ctx) {
            debug_assert_eq!(core_err.code(), "enterprise_model_managed_by_hub");
            return Err(CliError::enterprise_model_managed());
        }
        return Err(CliError::enterprise_model_managed());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::env::write_env_file;

    #[test]
    fn blocks_model_write_from_either_process_env_or_dot_env() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let mut proc_env = BTreeMap::new();

        // Personal default is allowed.
        assert!(enforce_personal_model_access(&paths, &proc_env).is_ok());

        // Process env enterprise signal blocks with exit code 2.
        proc_env.insert(
            "BOTSEAT_SERVER_KIND".to_owned(),
            "enterprise_employee_instance".to_owned(),
        );
        let err = enforce_personal_model_access(&paths, &proc_env).unwrap_err();
        assert_eq!(err.code.as_str(), "enterprise_model_managed_by_hub");
        assert_eq!(err.exit_code(), 2);

        // Clearing process env but writing enterprise signal in .env STILL blocks.
        proc_env.clear();
        let mut dot_env = BTreeMap::new();
        dot_env.insert(
            "BOTSEAT_HUB_URL".to_owned(),
            "https://hub.example".to_owned(),
        );
        write_env_file(&paths.env_file(), &dot_env).unwrap();

        let err2 = enforce_personal_model_access(&paths, &proc_env).unwrap_err();
        assert_eq!(err2.code.as_str(), "enterprise_model_managed_by_hub");
        assert_eq!(err2.exit_code(), 2);
    }
}
