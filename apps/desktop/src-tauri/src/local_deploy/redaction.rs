use std::sync::OnceLock;

use aho_corasick::AhoCorasick;
use regex::Regex;
use zeroize::Zeroize;

/// Two-stage deterministic secret redactor (Spec 012 §5.2):
/// 1. `aho-corasick` multi-pattern automaton over active session secrets + URL/JSON-escaped forms,
///    zeroized on drop so passwords never linger in memory or leak into logs/progress/diagnostics.
/// 2. Regex structured secret masking for both env/header forms (`KEY=val`) AND JSON forms
///    (`"DATABASE_URL": "..."`, `"password": "..."`, `"*_KEY": "..."`, `Authorization: Bearer ...`,
///    and proxy `scheme://user:pass@host`).
pub struct SecretRedactor {
    raw_patterns: Vec<String>,
    automaton: Option<AhoCorasick>,
}

impl Drop for SecretRedactor {
    fn drop(&mut self) {
        self.automaton = None;
        for p in &mut self.raw_patterns {
            p.zeroize();
        }
        self.raw_patterns.clear();
    }
}

impl SecretRedactor {
    pub fn from_secrets<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut patterns: Vec<String> = Vec::new();
        for s in secrets {
            let trimmed = s.as_ref().trim();
            if trimmed.len() < 3 {
                continue;
            }
            push_unique(&mut patterns, trimmed.to_string());
            push_unique(&mut patterns, url_percent_encode(trimmed));
            if let Ok(json_lit) = serde_json::to_string(trimmed) {
                let inner = json_lit.trim_matches('"').to_string();
                if inner.len() >= 3 {
                    push_unique(&mut patterns, inner);
                }
            }
        }

        let automaton = if patterns.is_empty() {
            None
        } else {
            AhoCorasick::new(&patterns).ok()
        };

        Self {
            raw_patterns: patterns,
            automaton,
        }
    }

    pub fn redact(&self, input: &str) -> String {
        let stage1 = match &self.automaton {
            Some(ac) => ac.replace_all(input, &vec!["[REDACTED]"; self.raw_patterns.len()]),
            None => input.to_string(),
        };
        redact_structured_secrets(&stage1)
    }
}

fn push_unique(list: &mut Vec<String>, val: String) {
    if !val.is_empty() && !list.iter().any(|existing| existing == &val) {
        list.push(val);
    }
}

fn url_percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn redact_structured_secrets(input: &str) -> String {
    static RE_DATABASE_URL: OnceLock<Regex> = OnceLock::new();
    static RE_JSON_SECRETS: OnceLock<Regex> = OnceLock::new();
    static RE_ENV_SECRETS: OnceLock<Regex> = OnceLock::new();
    static RE_BEARER: OnceLock<Regex> = OnceLock::new();
    static RE_PROXY_CRED: OnceLock<Regex> = OnceLock::new();

    let re_db = RE_DATABASE_URL.get_or_init(|| {
        Regex::new(r#"(?i)(DATABASE_URL["']?\s*[=:]\s*["']?)([^\s'"\r\n,}]+)"#)
            .expect("valid db regex")
    });
    let re_json = RE_JSON_SECRETS.get_or_init(|| {
        Regex::new(r#"(?i)("[A-Z0-9_-]*(?:PASSWORD|TOKEN|SECRET|KEY)"\s*:\s*")([^"\r\n]+)(")"#)
            .expect("valid json secret regex")
    });
    let re_env = RE_ENV_SECRETS.get_or_init(|| {
        Regex::new(r#"(?i)\b([A-Z0-9_]*(?:PASSWORD|TOKEN|SECRET|_KEY)\s*[=:]\s*)([^\s,'"\r\n}]+)"#)
            .expect("valid env regex")
    });
    let re_bearer = RE_BEARER.get_or_init(|| {
        Regex::new(r#"(?i)(Authorization\s*:\s*Bearer\s+)([^\s'"\r\n]+)"#)
            .expect("valid bearer regex")
    });
    let re_proxy = RE_PROXY_CRED.get_or_init(|| {
        Regex::new(r#"(?i)((?:https?|socks5h?)://)([^/\s:@]+):([^/\s@]+)@"#)
            .expect("valid proxy cred regex")
    });

    let s1 = re_db.replace_all(input, "${1}[REDACTED]");
    let s2 = re_json.replace_all(&s1, "${1}[REDACTED]${3}");
    let s3 = re_env.replace_all(&s2, "${1}[REDACTED]");
    let s4 = re_bearer.replace_all(&s3, "${1}[REDACTED]");
    re_proxy
        .replace_all(&s4, "${1}${2}:[REDACTED]@")
        .into_owned()
}
