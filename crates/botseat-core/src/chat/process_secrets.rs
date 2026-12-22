//! Process secret environment variable name validator (`FP-031`).

use crate::error::CoreError;

const MAX_SECRET_NAME_LEN: usize = 128;

/// Exact environment variable names that must NEVER be overwritten by user/bot process secrets.
const FORBIDDEN_EXACT_ENV_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "PWD",
    "OLDPWD",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "TZ",
    "DISPLAY",
    "XAUTHORITY",
    "DATABASE_URL",
    "TEST_DATABASE_URL",
    "PORT",
    "HOST",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PERL5OPT",
    "RUBYOPT",
    "JAVA_TOOL_OPTIONS",
    "RUSTFLAGS",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "IFS",
    "ENV",
    "BASH_ENV",
    "PROMPT_COMMAND",
];

/// Forbidden prefixes that control dynamic linking, runtime loaders, or BotSeat internal secrets.
const FORBIDDEN_ENV_PREFIXES: &[&str] = &["LD_", "DYLD_", "BOTSEAT_", "PG", "XDG_", "BASH_FUNC_"];

/// Validate a target environment variable name for `process_secrets`.
pub fn validate_process_secret_name(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SECRET_NAME_LEN {
        return Err(CoreError::validation(
            "process_secret_name_invalid",
            format!("Secret env var name must be 1..={MAX_SECRET_NAME_LEN} ASCII characters"),
        ));
    }

    let mut chars = trimmed.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_uppercase() || first == '_') {
        return Err(CoreError::validation(
            "process_secret_name_invalid",
            "Secret env var name must start with an uppercase ASCII letter or '_'",
        ));
    }
    if !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return Err(CoreError::validation(
            "process_secret_name_invalid",
            "Secret env var name may only contain uppercase ASCII letters, digits, and '_'",
        ));
    }

    if FORBIDDEN_EXACT_ENV_NAMES.contains(&trimmed)
        || FORBIDDEN_ENV_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return Err(CoreError::validation(
            "process_secret_name_invalid",
            format!(
                "Environment variable '{trimmed}' is reserved by the runtime and cannot be set"
            ),
        ));
    }

    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_safe_secret_names_and_rejects_system_vars() {
        assert_eq!(
            validate_process_secret_name("STRIPE_API_KEY").unwrap(),
            "STRIPE_API_KEY"
        );
        assert_eq!(
            validate_process_secret_name("MY_APP_TOKEN_2").unwrap(),
            "MY_APP_TOKEN_2"
        );
        for bad in [
            "",
            "lowercase_key",
            "1STARTS_DIGIT",
            "PATH",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "BOTSEAT_AUTH_SECRET",
            "DATABASE_URL",
            "NODE_OPTIONS",
            "BAD-HYPHEN",
        ] {
            assert!(
                validate_process_secret_name(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }
}
