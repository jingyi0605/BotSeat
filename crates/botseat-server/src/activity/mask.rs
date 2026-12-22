//! Server-side secret masking for the Activity Status Panel (`FP-023`).
//!
//! Two-layer defense:
//! 1. Structured allowlist DTO construction (secrets/credentials/auth-header structs are never loaded).
//! 2. `mask_secrets(text, known_secrets)` on all free-text fields:
//!    - Constant mask `********` (never leaks length, prefix, or suffix; no reveal endpoint).
//!    - Known secrets loaded ONLY when length >= 8 chars (sorted longest-first), redacting raw,
//!      `encodeURIComponent`, and Base64 representations.
//!    - Bounded truncation caps BEFORE linear-time regex passes (title 120, detail 300,
//!      command 4,000, output 8,000 chars) preventing ReDoS and oversized payloads.

use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_db::decrypt_secret;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use sqlx::{PgPool, Row};

/// Fixed-length redaction mask guaranteed not to reveal original length, prefix, or suffix.
pub const SECRET_MASK: &str = "********";
/// Minimum character length for known secrets loaded from DB to avoid false-positive redaction.
pub const MIN_KNOWN_SECRET_LEN: usize = 8;

pub const MAX_TITLE_CHARS: usize = 120;
pub const MAX_DETAIL_CHARS: usize = 300;
pub const MAX_COMMAND_CHARS: usize = 4_000;
pub const MAX_OUTPUT_CHARS: usize = 8_000;

struct CompiledPatterns {
    pem_block: Regex,
    auth_header: Regex,
    cookie_header: Regex,
    url_userinfo: Regex,
    url_sensitive_query: Regex,
    url_long_fragment: Regex,
    webhook_path: Regex,
    hooks_host: Regex,
    telegram_bot: Regex,
    serverchan: Regex,
    cli_secret_flag: Regex,
    token_prefix: Regex,
    jwt: Regex,
    sensitive_kv: Regex,
}

fn patterns() -> &'static CompiledPatterns {
    static COMPILED: OnceLock<CompiledPatterns> = OnceLock::new();
    COMPILED.get_or_init(|| CompiledPatterns {
        pem_block: Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        )
        .unwrap(),
        auth_header: Regex::new(
            r"(?i)(authorization\s*:\s*(?:bearer|basic|digest|token)?\s*|bearer\s+|basic\s+)([A-Za-z0-9._~+/=-]{6,})",
        )
        .unwrap(),
        cookie_header: Regex::new(r"(?i)((?:set-)?cookie\s*:\s*)([^\r\n;]+)").unwrap(),
        url_userinfo: Regex::new(r"(https?://[^/\s:@]+:)([^/\s@]+)(@)").unwrap(),
        url_sensitive_query: Regex::new(
            r"(?i)([?&](?:token|key|secret|password|passwd|apikey|api_key|access_token|refresh_token|auth|sig|signature|code)=)([^&#\s]+)",
        )
        .unwrap(),
        url_long_fragment: Regex::new(r"(https?://[^\s#]+#)([A-Za-z0-9._~+/=-]{24,})").unwrap(),
        webhook_path: Regex::new(
            r"(?i)(/(?:webhooks|hooks|topics|notify|bark|trigger|callback)/)([^\s?#]+)",
        )
        .unwrap(),
        hooks_host: Regex::new(r"(?i)(https?://(?:hooks|ntfy)\.[A-Za-z0-9.-]+/)([^\s?#]+)").unwrap(),
        telegram_bot: Regex::new(r"\bbot\d{6,}:[A-Za-z0-9_-]{20,}\b").unwrap(),
        serverchan: Regex::new(r"\bSCT[0-9A-Za-z]{16,}\b").unwrap(),
        cli_secret_flag: Regex::new(
            r"(?i)((?:curl\s+[^\n]*?-u\s+|sshpass\s+-p\s+|mysql\s+[^\n]*?-p\s*|redis-cli\s+[^\n]*?-a\s+|mongo(?:sh)?\s+[^\n]*?-p\s+|--(?:password|token|api-key|secret)[=\s]+))([^\s'\x22]+|'[^']*'|\x22[^\x22]*\x22)",
        )
        .unwrap(),
        token_prefix: Regex::new(
            r"\b(?:sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35})\b",
        )
        .unwrap(),
        jwt: Regex::new(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b").unwrap(),
        sensitive_kv: Regex::new(
            r"(?i)(\b(?:password|passwd|secret|api_key|apikey|access_token|refresh_token|private_key|client_secret)\b\s*[:=]\s*)([^\s,;\x22']+|\x22[^\x22]*\x22|'[^']*')",
        )
        .unwrap(),
    })
}

/// Mask all known secrets (>= 8 chars in raw, URL-encoded, and Base64 forms) and linear-time
/// secret regex patterns in `text`, replacing matches with fixed `********`.
pub fn mask_secrets(text: &str, known_secrets: &[String]) -> String {
    if text.is_empty() {
        return String::new();
    }

    let mut out = text.to_owned();

    // 1. Exact replacement for known secrets (>= 8 chars), longest-first
    let mut variants: Vec<String> = Vec::new();
    for secret in known_secrets {
        let trimmed = secret.trim();
        if trimmed.chars().count() < MIN_KNOWN_SECRET_LEN {
            continue;
        }
        variants.push(trimmed.to_owned());
        let url_enc = utf8_percent_encode(trimmed, NON_ALPHANUMERIC).to_string();
        if url_enc != trimmed && url_enc.len() >= MIN_KNOWN_SECRET_LEN {
            variants.push(url_enc);
        }
        let b64_std = STANDARD.encode(trimmed.as_bytes());
        if b64_std.len() >= MIN_KNOWN_SECRET_LEN {
            variants.push(b64_std);
        }
        let b64_url = URL_SAFE_NO_PAD.encode(trimmed.as_bytes());
        if b64_url.len() >= MIN_KNOWN_SECRET_LEN {
            variants.push(b64_url);
        }
    }
    variants.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    variants.dedup();

    for needle in &variants {
        if out.contains(needle.as_str()) {
            out = out.replace(needle.as_str(), SECRET_MASK);
        }
    }

    // 2. Linear-time regex pattern layer
    let p = patterns();
    out = p.pem_block.replace_all(&out, SECRET_MASK).into_owned();
    out = p
        .auth_header
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p
        .cookie_header
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p
        .url_userinfo
        .replace_all(&out, format!("$1{SECRET_MASK}$3"))
        .into_owned();
    out = p
        .url_sensitive_query
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p
        .url_long_fragment
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p
        .webhook_path
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p
        .hooks_host
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p.telegram_bot.replace_all(&out, SECRET_MASK).into_owned();
    out = p.serverchan.replace_all(&out, SECRET_MASK).into_owned();
    out = p
        .cli_secret_flag
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();
    out = p.token_prefix.replace_all(&out, SECRET_MASK).into_owned();
    out = p.jwt.replace_all(&out, SECRET_MASK).into_owned();
    out = p
        .sensitive_kv
        .replace_all(&out, format!("$1{SECRET_MASK}"))
        .into_owned();

    out
}

/// Mask and truncate a single-line title/detail field to `max_chars`.
pub fn mask_line(text: &str, max_chars: usize, known_secrets: &[String]) -> String {
    let bounded = truncate_chars(text, max_chars.saturating_mul(2)).0;
    let single_line = bounded.replace(['\r', '\n'], " ");
    let masked = mask_secrets(&single_line, known_secrets);
    truncate_chars(&masked, max_chars).0
}

/// Mask and truncate a bounded block (command: 4,000; output: 8,000), returning `(masked, truncated)`.
pub fn mask_bounded(text: &str, max_chars: usize, known_secrets: &[String]) -> (String, bool) {
    let (pre_bounded, pre_truncated) = truncate_chars(text, max_chars.saturating_mul(2));
    let masked = mask_secrets(&pre_bounded, known_secrets);
    let (final_str, post_truncated) = truncate_chars(&masked, max_chars);
    (final_str, pre_truncated || post_truncated)
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut iter = text.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    let truncated = iter.next().is_some();
    (collected, truncated)
}

/// Load decrypted known secret strings (length >= 8 chars) from `process_secrets` and
/// `plugin_connections.secrets_enc` for redaction before constructing Activity Panel responses.
pub async fn load_known_secrets(pool: &PgPool, auth_secret: &[u8]) -> Vec<String> {
    let mut secrets = Vec::new();

    if let Ok(rows) = sqlx::query("SELECT secret_enc FROM process_secrets")
        .fetch_all(pool)
        .await
    {
        for r in rows {
            if let Ok(enc) = r.try_get::<Vec<u8>, _>("secret_enc")
                && let Ok(plain) = decrypt_secret(auth_secret, &enc)
                && let Ok(s) = String::from_utf8(plain)
                && s.trim().chars().count() >= MIN_KNOWN_SECRET_LEN
            {
                secrets.push(s.trim().to_owned());
            }
        }
    }

    if let Ok(rows) =
        sqlx::query("SELECT secrets_enc FROM plugin_connections WHERE secrets_enc IS NOT NULL")
            .fetch_all(pool)
            .await
    {
        for r in rows {
            if let Ok(Some(enc)) = r.try_get::<Option<Vec<u8>>, _>("secrets_enc")
                && let Ok(plain) = decrypt_secret(auth_secret, &enc)
                && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&plain)
            {
                collect_json_secret_strings(&val, &mut secrets);
            }
        }
    }

    secrets
}

fn collect_json_secret_strings(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::String(s) => {
            if s.trim().chars().count() >= MIN_KNOWN_SECRET_LEN {
                out.push(s.trim().to_owned());
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_json_secret_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values() {
                collect_json_secret_strings(v, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_known_secrets_raw_url_base64_and_skips_short_strings() {
        let known = vec![
            "abc".to_owned(), // < 8 chars -> MUST NOT be redacted
            "MySuperSecretValue99!".to_owned(),
        ];
        let raw_secret = "MySuperSecretValue99!";
        let url_secret = utf8_percent_encode(raw_secret, NON_ALPHANUMERIC).to_string();
        let b64_secret = STANDARD.encode(raw_secret.as_bytes());

        let input = format!("word=abc raw={raw_secret} url={url_secret} b64={b64_secret}");
        let masked = mask_secrets(&input, &known);
        assert!(
            masked.contains("word=abc"),
            "short <8 char string must not be masked"
        );
        assert!(!masked.contains(raw_secret));
        assert!(!masked.contains(&url_secret));
        assert!(!masked.contains(&b64_secret));
        assert_eq!(masked.matches(SECRET_MASK).count(), 3);
    }

    #[test]
    fn masks_regex_matrix_with_constant_length_mask() {
        let cases = [
            "Authorization: Bearer tok_super_secret_1234567890",
            "Cookie: botseat_session=abcdef1234567890",
            "https://alice:hunter2pass@example.com/api?token=xyz987654&ok=1",
            "https://hooks.slack.com/services/T000/B000/XXXXYYYYZZZZ",
            "https://api.example.com/webhooks/secret-hook-id-999",
            "curl -u admin:supersecret https://example.com",
            "sshpass -p MyPass1234 ssh root@host",
            "sk-live-1234567890abcdef1234",
            "ghp_1234567890abcdefghijklmnop",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
            "bot123456789:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
            "SCT1234567890abcdef1234",
            "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0\n-----END PRIVATE KEY-----",
            "api_key=verysecretvalue12345",
        ];

        for sample in cases {
            let masked = mask_secrets(sample, &[]);
            assert!(
                masked.contains(SECRET_MASK),
                "expected sample to be masked: {sample} -> {masked}"
            );
            assert_ne!(masked, sample, "sample left unmasked: {sample}");
        }

        let (cmd, trunc) = mask_bounded(&"x".repeat(5_000), MAX_COMMAND_CHARS, &[]);
        assert!(trunc);
        assert_eq!(cmd.chars().count(), MAX_COMMAND_CHARS);
    }
}
