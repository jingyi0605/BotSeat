//! Unified sensitive information redactor applied to all logs, errors, and JSON output.

use std::collections::BTreeSet;

/// Redacts passwords, `.env` secrets, proxy URL credentials, Authorization headers,
/// PEM private keys, and common API tokens (`sk-`, `ghp_`, `github_pat_`, etc.).
#[derive(Debug, Clone, Default)]
pub struct SensitiveRedactor {
    exact_secrets: BTreeSet<String>,
}

impl SensitiveRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a literal secret (such as a password, `.env` secret, or API key) for scrubbing.
    pub fn register_secret(&mut self, secret: impl AsRef<str>) {
        let s = secret.as_ref().trim();
        if s.len() >= 4 {
            self.exact_secrets.insert(s.to_owned());
            if let Ok(json_encoded) = serde_json::to_string(s) {
                let inner = json_encoded
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(&json_encoded);
                if inner != s && inner.len() >= 4 {
                    self.exact_secrets.insert(inner.to_owned());
                }
            }
        }
    }

    /// Register all secret-bearing `.env` keys automatically.
    pub fn register_env_map(&mut self, map: &std::collections::BTreeMap<String, String>) {
        for (k, v) in map {
            let ku = k.to_ascii_uppercase();
            if ku.contains("SECRET")
                || ku.contains("TOKEN")
                || ku.contains("PASSWORD")
                || ku.contains("API_KEY")
                || ku.contains("PRIVATE_KEY")
                || ku == "DATABASE_URL"
                || ku.ends_with("_PROXY")
            {
                self.register_secret(v);
            }
        }
    }

    /// Scrub all registered secrets and known credential patterns from `input`.
    pub fn redact(&self, input: &str) -> String {
        let mut out = input.to_owned();

        // 1. Replace longest exact registered secrets first so substrings do not leak.
        let mut secrets: Vec<&String> = self.exact_secrets.iter().collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for secret in secrets {
            if !secret.is_empty() && out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "[REDACTED]");
            }
        }

        // 2. Redact PEM private key blocks.
        out = redact_pem_blocks(&out);

        // 3. Redact Authorization: Bearer/Basic headers.
        out = redact_authorization_headers(&out);

        // 4. Redact URL credentials: scheme://user:pass@host -> scheme://user:[REDACTED]@host
        out = redact_url_credentials(&out);

        // 5. Redact JSON password/token/secret fields.
        out = redact_json_sensitive_fields(&out);

        // 6. Redact ENV assignments like BOTSEAT_AUTH_SECRET=...
        out = redact_env_assignments(&out);

        // 7. Redact well-known API token prefixes (sk-, ghp_, github_pat_, gho_, xoxb-, xoxp-).
        out = redact_token_prefixes(&out);

        out
    }
}

fn redact_pem_blocks(input: &str) -> String {
    let mut out = input.to_owned();
    while let Some(start) = out.find("-----BEGIN ") {
        let tail = &out[start..];
        if let Some(end_marker) = tail.find("-----END ") {
            let after_end = &tail[end_marker..];
            if let Some(end_close) = after_end.find("-----")
                && let Some(final_close) = after_end[end_close + 5..].find("-----")
            {
                let total_end = start + end_marker + end_close + 5 + final_close + 5;
                out.replace_range(start..total_end, "[REDACTED_PRIVATE_KEY]");
                continue;
            }
        }
        break;
    }
    out
}

fn redact_authorization_headers(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut idx = 0;
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    while idx < input.len() {
        if let Some(rel) = lower[idx..].find("authorization:") {
            let abs = idx + rel;
            result.push_str(&input[idx..abs + "authorization:".len()]);
            let mut pos = abs + "authorization:".len();
            while pos < bytes.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
                result.push(bytes[pos] as char);
                pos += 1;
            }
            // Preserve scheme word if Bearer/Basic
            let rest_lower = &lower[pos..];
            if rest_lower.starts_with("bearer ") {
                result.push_str(&input[pos..pos + 7]);
                pos += 7;
            } else if rest_lower.starts_with("basic ") {
                result.push_str(&input[pos..pos + 6]);
                pos += 6;
            }
            result.push_str("[REDACTED]");
            while pos < bytes.len()
                && !matches!(
                    bytes[pos],
                    b'\n' | b'\r' | b'"' | b'\'' | b',' | b'}' | b' '
                )
            {
                pos += 1;
            }
            idx = pos;
        } else {
            result.push_str(&input[idx..]);
            break;
        }
    }
    result
}

fn redact_url_credentials(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut idx = 0;
    while idx < input.len() {
        if let Some(rel) = input[idx..].find("://") {
            let scheme_end = idx + rel + 3;
            result.push_str(&input[idx..scheme_end]);
            let rest = &input[scheme_end..];
            // Authority ends at whitespace, /, ?, #, ", ', ), or end
            let auth_end = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | ')' | ',' | '}')
                })
                .unwrap_or(rest.len());
            let authority = &rest[..auth_end];
            if let Some(at_pos) = authority.rfind('@') {
                let userinfo = &authority[..at_pos];
                let hostpart = &authority[at_pos + 1..];
                if let Some(colon) = userinfo.find(':') {
                    result.push_str(&userinfo[..colon]);
                    result.push_str(":[REDACTED]@");
                } else {
                    result.push_str("[REDACTED]@");
                }
                result.push_str(hostpart);
                idx = scheme_end + auth_end;
            } else {
                idx = scheme_end;
            }
        } else {
            result.push_str(&input[idx..]);
            break;
        }
    }
    result
}

fn redact_json_sensitive_fields(input: &str) -> String {
    const KEYS: &[&str] = &[
        "\"password\"",
        "\"apiKey\"",
        "\"api_key\"",
        "\"privateKey\"",
        "\"private_key\"",
        "\"controlToken\"",
        "\"authSecret\"",
        "\"secret\"",
    ];
    let mut out = input.to_owned();
    for key in KEYS {
        let mut cursor = 0;
        let mut rebuilt = String::with_capacity(out.len());
        while cursor < out.len() {
            if let Some(rel) = out[cursor..].find(key) {
                let abs = cursor + rel;
                rebuilt.push_str(&out[cursor..abs + key.len()]);
                let mut pos = abs + key.len();
                let bytes = out.as_bytes();
                while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b':' | b'\n' | b'\r')
                {
                    rebuilt.push(bytes[pos] as char);
                    pos += 1;
                }
                if pos < bytes.len() && bytes[pos] == b'"' {
                    pos += 1;
                    let mut escaped = false;
                    while pos < bytes.len() {
                        let b = bytes[pos];
                        pos += 1;
                        if escaped {
                            escaped = false;
                        } else if b == b'\\' {
                            escaped = true;
                        } else if b == b'"' {
                            break;
                        }
                    }
                    rebuilt.push_str("\"[REDACTED]\"");
                }
                cursor = pos;
            } else {
                rebuilt.push_str(&out[cursor..]);
                break;
            }
        }
        out = rebuilt;
    }
    out
}

fn redact_env_assignments(input: &str) -> String {
    const ENV_KEYS: &[&str] = &[
        "BOTSEAT_AUTH_SECRET=",
        "BOTSEAT_CONTROL_TOKEN=",
        "BOTSEAT_SESSION_SECRET=",
        "BOTSEAT_ENCRYPTION_SECRET=",
        "BOTSEAT_HUB_INSTANCE_TOKEN=",
        "OUTCOMEGO_HUB_INSTANCE_TOKEN=",
    ];
    let mut out = input.to_owned();
    for key in ENV_KEYS {
        let mut cursor = 0;
        let mut rebuilt = String::with_capacity(out.len());
        while cursor < out.len() {
            if let Some(rel) = out[cursor..].find(key) {
                let abs = cursor + rel;
                rebuilt.push_str(&out[cursor..abs + key.len()]);
                let mut pos = abs + key.len();
                let bytes = out.as_bytes();
                while pos < bytes.len()
                    && !matches!(bytes[pos], b'\n' | b'\r' | b' ' | b'\t' | b'"' | b'\'')
                {
                    pos += 1;
                }
                rebuilt.push_str("[REDACTED]");
                cursor = pos;
            } else {
                rebuilt.push_str(&out[cursor..]);
                break;
            }
        }
        out = rebuilt;
    }
    out
}

fn redact_token_prefixes(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "xoxb-",
        "xoxp-",
    ];
    let mut out = input.to_owned();
    for prefix in PREFIXES {
        let mut cursor = 0;
        let mut rebuilt = String::with_capacity(out.len());
        while cursor < out.len() {
            if let Some(rel) = out[cursor..].find(prefix) {
                let abs = cursor + rel;
                // Ensure boundary before prefix (start of string or non-alphanumeric)
                let prev_ok = abs == 0
                    || !out.as_bytes()[abs - 1].is_ascii_alphanumeric()
                        && out.as_bytes()[abs - 1] != b'_';
                if !prev_ok {
                    rebuilt.push_str(&out[cursor..abs + prefix.len()]);
                    cursor = abs + prefix.len();
                    continue;
                }
                let mut end = abs + prefix.len();
                let bytes = out.as_bytes();
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'_' | b'-' | b'.'))
                {
                    end += 1;
                }
                let token_len = end - abs;
                if token_len >= prefix.len() + 8 {
                    rebuilt.push_str(&out[cursor..abs]);
                    rebuilt.push_str("[REDACTED]");
                } else {
                    rebuilt.push_str(&out[cursor..end]);
                }
                cursor = end;
            } else {
                rebuilt.push_str(&out[cursor..]);
                break;
            }
        }
        out = rebuilt;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_all_sensitive_patterns() {
        let mut redactor = SensitiveRedactor::new();
        redactor.register_secret("Sup3rS3cret!Pass");
        let sample = concat!(
            "pwd=Sup3rS3cret!Pass ",
            "{\"password\":\"AnotherPass123\"} ",
            "Authorization: Bearer abcdef1234567890 ",
            "http://alice:proxyPass@127.0.0.1:7890 ",
            "BOTSEAT_AUTH_SECRET=0123456789abcdef0123456789abcdef ",
            "key=sk-proj-1234567890abcdef1234 ",
            "gh=ghp_1234567890abcdefghij ",
            "pat=github_pat_1234567890abcdefghij ",
            "-----BEGIN PRIVATE KEY-----\nMIGHAgEA\n-----END PRIVATE KEY-----"
        );
        let scrubbed = redactor.redact(sample);
        assert!(!scrubbed.contains("Sup3rS3cret!Pass"));
        assert!(!scrubbed.contains("AnotherPass123"));
        assert!(!scrubbed.contains("abcdef1234567890"));
        assert!(!scrubbed.contains("proxyPass"));
        assert!(!scrubbed.contains("0123456789abcdef0123456789abcdef"));
        assert!(!scrubbed.contains("sk-proj-1234567890abcdef1234"));
        assert!(!scrubbed.contains("ghp_1234567890abcdefghij"));
        assert!(!scrubbed.contains("github_pat_1234567890abcdefghij"));
        assert!(!scrubbed.contains("MIGHAgEA"));
        assert!(scrubbed.contains("[REDACTED]"));
        assert!(scrubbed.contains("[REDACTED_PRIVATE_KEY]"));
    }
}
