//! Centralized secret redaction utility ensuring zero plaintext leakage in logs, errors, and exports.

use std::sync::LazyLock;

use regex::Regex;

static BEARER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(Bearer|Basic)\s+[A-Za-z0-9\-._~+/=]{6,}").unwrap());
static QUERY_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([?&](?:code|token|access_token|refresh_token|api_key|apikey|key|secret|password|sig|sign|signature)=)[^&\s#]+").unwrap()
});
static KEY_VALUE_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)("(?:password|secret|token|api_key|apikey|access_token|refresh_token|client_secret|master_password|authorization|code|cookie)"\s*:\s*")[^"]+""#).unwrap()
});
static SLACK_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:xapp|xoxe\.xox[a-z]|xox[a-z])(?:-|(?i)%2d)[A-Za-z0-9\-_%/.+=]{6,}")
        .unwrap()
});
static SLACK_D_COOKIE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\bd(?:=|%3d))[^\s;&'\x22]+").unwrap());

/// Fixed mask string required by Spec 010 for exported custom MCP secrets.
pub const MASKED_SECRET_VALUE: &str = "********";

/// Redact known secrets as well as bearer tokens, sensitive query parameters, and JSON secret values.
pub fn redact_text(input: &str, known_secrets: &[&str]) -> String {
    let mut out = input.to_owned();
    for secret in known_secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 4 {
            out = out.replace(trimmed, "[REDACTED]");
        }
    }
    out = BEARER_RE.replace_all(&out, "$1 [REDACTED]").into_owned();
    out = QUERY_SECRET_RE
        .replace_all(&out, "${1}[REDACTED]")
        .into_owned();
    out = KEY_VALUE_SECRET_RE
        .replace_all(&out, "${1}[REDACTED]\"")
        .into_owned();
    out = SLACK_TOKEN_RE.replace_all(&out, "[REDACTED]").into_owned();
    out = SLACK_D_COOKIE_RE
        .replace_all(&out, "${1}[REDACTED]")
        .into_owned();
    out
}

/// Returns true if a field or query key name indicates a secret credential that must be marked `secret: true`.
pub fn looks_like_secret_key(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const PATTERNS: &[&str] = &[
        "secret",
        "password",
        "passwd",
        "token",
        "api_key",
        "apikey",
        "private_key",
        "privatekey",
        "access_key",
        "accesskey",
        "auth_key",
        "webhook_url",
        "master_password",
        "client_secret",
        "authorization",
        "cookie",
        "credential",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_known_secrets_oauth_codes_and_bearers() {
        let raw = "Callback failed: https://app.example/cb?code=abc123456&state=xyz Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret";
        let redacted = redact_text(raw, &["my-super-secret-value"]);
        assert!(!redacted.contains("abc123456"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(redacted.contains("[REDACTED]"));

        let direct = redact_text(
            "leaked my-super-secret-value here",
            &["my-super-secret-value"],
        );
        assert!(!direct.contains("my-super-secret-value"));
        assert!(direct.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_slack_session_tokens_and_d_cookies() {
        let samples = [
            ("xoxc-1234567890-abcdef123456", "1234567890"),
            ("xoxd-9876543210%2Fsecret", "9876543210"),
            ("xoxd%2D1122334455%2Bencoded%3D", "1122334455"),
            ("xoxp-5555666677-user-token", "5555666677"),
            ("xoxb-4444333322-bot-token", "4444333322"),
            ("xapp-1-A0123456-77778888-secret", "77778888"),
            ("xoxe.xoxp-1-Mi0yLTExMjIzMy1yb3RhdGVk", "Mi0yLTExMjIzMy"),
            ("Cookie: d%3Dxoxd%2D9988776655%2Fabc; path=/", "9988776655"),
            ("Cookie: d=xoxd-7766554433%2Fxyz; path=/", "7766554433"),
        ];
        for (raw, needle) in samples {
            let redacted = redact_text(raw, &[]);
            assert!(
                !redacted.contains(needle),
                "Expected '{needle}' to be redacted in '{raw}', got '{redacted}'"
            );
            assert!(
                redacted.contains("[REDACTED]"),
                "Expected [REDACTED] in '{redacted}'"
            );
        }
    }

    #[test]
    fn detects_secret_key_names() {
        assert!(looks_like_secret_key("AMAP_API_KEY"));
        assert!(looks_like_secret_key("BW_MASTER_PASSWORD"));
        assert!(looks_like_secret_key("FEISHU_WEBHOOK_URL"));
        assert!(!looks_like_secret_key("EMAIL_ADDRESS"));
        assert!(!looks_like_secret_key("WEBDAV_ROOT_PATH"));
    }
}
