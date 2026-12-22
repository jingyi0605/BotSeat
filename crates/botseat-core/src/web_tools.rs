//! Pure validation, SSRF IP checks, schedule rules, and inline truncation for Web Search & Fetch (`FP-063`).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const WEB_SEARCH_PROVIDERS: &[&str] = &[
    "exa",
    "brave",
    "parallel",
    "firecrawl",
    "bing-serpapi",
    "perplexity",
    "deepseek",
];

pub const WEB_FETCH_PROVIDERS: &[&str] = &["builtin", "exa", "parallel", "firecrawl", "deepseek"];

pub const MAX_SEARCH_QUERY_CHARS: usize = 16_000;
pub const MAX_BRAVE_QUERY_CHARS: usize = 600;
pub const MAX_BRAVE_QUERY_WORDS: usize = 75;
pub const MAX_FIRECRAWL_QUERY_CHARS: usize = 500;
pub const MAX_WEB_URL_CHARS: usize = 8_000;
pub const MAX_SEARCH_RESULTS: usize = 10;
pub const MAX_SEARCH_TITLE_CHARS: usize = 500;
pub const MAX_SEARCH_DESC_CHARS: usize = 2_000;
pub const MAX_FETCH_INLINE_CHARS: usize = 100_000;
pub const MAX_FETCH_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_SEARCH_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_FETCH_REDIRECTS: usize = 8;
pub const MAX_HTML_DOM_ELEMENTS: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebToolKind {
    Search,
    Fetch,
}

impl WebToolKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Fetch => "fetch",
        }
    }

    pub const fn valid_providers(&self) -> &'static [&'static str] {
        match self {
            Self::Search => WEB_SEARCH_PROVIDERS,
            Self::Fetch => WEB_FETCH_PROVIDERS,
        }
    }

    pub fn provider_requires_key(&self, provider: &str) -> bool {
        !(*self == Self::Fetch && provider == "builtin")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebScheduleStrategy {
    Failover,
    RoundRobin,
}

impl WebScheduleStrategy {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Failover => "failover",
            Self::RoundRobin => "round_robin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebToolSchedule {
    pub strategy: WebScheduleStrategy,
    pub providers: Vec<String>,
    #[serde(default)]
    pub cursor: i64,
}

impl WebToolSchedule {
    pub fn default_search() -> Self {
        Self {
            strategy: WebScheduleStrategy::Failover,
            providers: Vec::new(),
            cursor: 0,
        }
    }

    pub fn default_fetch() -> Self {
        Self {
            strategy: WebScheduleStrategy::Failover,
            providers: vec!["builtin".to_owned()],
            cursor: 0,
        }
    }
}

/// Validate a web provider schedule against `tool`, optional legacy `selected`,
/// key availability predicate, and deleted keys set.
pub fn validate_web_schedule<F>(
    tool: WebToolKind,
    schedule: &WebToolSchedule,
    legacy_selected: Option<Option<&str>>,
    has_key: F,
    deleting_keys: &HashSet<String>,
) -> Result<(), CoreError>
where
    F: Fn(&str) -> bool,
{
    let allowed = tool.valid_providers();
    let mut seen = HashSet::new();
    for p in &schedule.providers {
        if !allowed.contains(&p.as_str()) {
            return Err(CoreError::validation(
                "invalid_web_provider_settings",
                format!("Unknown {} provider '{}'", tool.as_str(), p),
            ));
        }
        if !seen.insert(p.as_str()) {
            return Err(CoreError::validation(
                "invalid_web_provider_settings",
                format!("Duplicate {} provider '{}' in schedule", tool.as_str(), p),
            ));
        }
        if deleting_keys.contains(p.as_str()) {
            return Err(CoreError::validation(
                "invalid_web_provider_settings",
                format!(
                    "Cannot delete API key for active {} provider '{}'",
                    tool.as_str(),
                    p
                ),
            ));
        }
        if tool.provider_requires_key(p) && !has_key(p) {
            return Err(CoreError::validation(
                "invalid_web_provider_settings",
                format!(
                    "Enabled {} provider '{}' requires an API key",
                    tool.as_str(),
                    p
                ),
            ));
        }
    }

    if let Some(sel) = legacy_selected {
        let first = schedule.providers.first().map(String::as_str);
        if sel != first {
            return Err(CoreError::validation(
                "invalid_web_provider_settings",
                "Legacy 'selected' field must match schedule.providers[0]",
            ));
        }
    }
    Ok(())
}

/// Validate a search query against global and provider-specific limits.
pub fn validate_search_query(query: &str, provider: Option<&str>) -> Result<String, CoreError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "invalid_search_query",
            "Search query must not be empty",
        ));
    }
    let char_len = trimmed.chars().count();
    if char_len > MAX_SEARCH_QUERY_CHARS {
        return Err(CoreError::validation(
            "invalid_search_query",
            format!("Search query exceeds {MAX_SEARCH_QUERY_CHARS} characters"),
        ));
    }
    match provider {
        Some("brave") => {
            let words = trimmed.split_whitespace().count();
            if char_len > MAX_BRAVE_QUERY_CHARS || words > MAX_BRAVE_QUERY_WORDS {
                return Err(CoreError::validation(
                    "invalid_search_query",
                    format!(
                        "Brave search query must be <= {MAX_BRAVE_QUERY_CHARS} chars and <= {MAX_BRAVE_QUERY_WORDS} words"
                    ),
                ));
            }
        }
        Some("firecrawl") => {
            if char_len > MAX_FIRECRAWL_QUERY_CHARS {
                return Err(CoreError::validation(
                    "invalid_search_query",
                    format!("Firecrawl search query must be <= {MAX_FIRECRAWL_QUERY_CHARS} chars"),
                ));
            }
        }
        _ => {}
    }
    Ok(trimmed.to_owned())
}

/// Validate that a URL is HTTP(S), `<= 8,000` chars, and has no embedded credentials.
pub fn validate_http_url_no_creds(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_WEB_URL_CHARS {
        return Err(CoreError::validation(
            "invalid_url",
            format!("URL must be non-empty and <= {MAX_WEB_URL_CHARS} characters"),
        ));
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return Err(CoreError::validation(
            "invalid_url",
            "Only http:// and https:// URLs are allowed",
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(CoreError::validation(
            "invalid_url",
            "URL must have a valid host and must not embed credentials",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate that an OAuth notice URL is a credential-free `https:` URL.
pub fn is_safe_https_notice_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return false;
    };
    if rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

/// Strict SSRF guard: returns `true` ONLY for globally routable public unicast IP addresses.
pub fn is_public_unicast_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_unicast_v4(v4),
        IpAddr::V6(v6) => is_public_unicast_v6(v6),
    }
}

fn is_public_unicast_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    // 0.0.0.0/8 (unspecified / "this network")
    if a == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC1918)
    if a == 10 {
        return false;
    }
    // 100.64.0.0/10 (CGNAT RFC6598)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if a == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local / cloud metadata)
    if a == 169 && b == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC1918)
    if a == 172 && (16..=31).contains(&b) {
        return false;
    }
    // 192.0.0.0/24, 192.0.2.0/24 (TEST-NET-1), 192.168.0.0/16 (RFC1918)
    if (a == 192 && b == 0 && (c == 0 || c == 2)) || (a == 192 && b == 168) {
        return false;
    }
    // 198.18.0.0/15 (benchmarking), 198.51.100.0/24 (TEST-NET-2)
    if (a == 198 && (b == 18 || b == 19)) || (a == 198 && b == 51 && c == 100) {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    // 224.0.0.0/4 (multicast) & 240.0.0.0/4 (reserved/broadcast)
    if a >= 224 {
        return false;
    }
    true
}

fn is_public_unicast_v6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_unicast_v4(v4);
    }
    if let Some(v4) = ip.to_ipv4() {
        return is_public_unicast_v4(v4);
    }
    let segs = ip.segments();
    // Unique local fc00::/7
    if (segs[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    // Link-local fe80::/10 & deprecated site-local fec0::/10
    if (segs[0] & 0xffc0) == 0xfe80 || (segs[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    // Documentation 2001:db8::/32
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return false;
    }
    // NAT64 well-known prefix 64:ff9b::/96 -> check embedded IPv4
    if segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0
    {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_public_unicast_v4(v4);
    }
    true
}

/// Truncate fetched content to `MAX_FETCH_INLINE_CHARS` (100,000 chars) appending `...[N lines truncated]`.
pub fn truncate_web_content(content: &str, max_chars: usize) -> String {
    let char_count = content.chars().count();
    if char_count <= max_chars {
        return content.to_owned();
    }
    let split_byte = content
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(content.len());
    let kept = &content[..split_byte];
    let dropped = &content[split_byte..];
    let dropped_lines = dropped.lines().count().max(1);
    format!("{kept}\n...[{dropped_lines} lines truncated]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_all_non_public_ips() {
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::10.0.0.1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_public_unicast_ip(ip), "expected SSRF block for {bad}");
        }
        for good in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let ip: IpAddr = good.parse().unwrap();
            assert!(is_public_unicast_ip(ip), "expected public IP {good}");
        }
    }

    #[test]
    fn validates_schedules_queries_and_truncation() {
        let sched = WebToolSchedule {
            strategy: WebScheduleStrategy::RoundRobin,
            providers: vec!["exa".to_owned(), "brave".to_owned()],
            cursor: 0,
        };
        let empty_del = HashSet::new();
        assert!(
            validate_web_schedule(
                WebToolKind::Search,
                &sched,
                Some(Some("exa")),
                |_| true,
                &empty_del
            )
            .is_ok()
        );
        // Mismatched legacy selected fails
        assert!(
            validate_web_schedule(
                WebToolKind::Search,
                &sched,
                Some(Some("brave")),
                |_| true,
                &empty_del
            )
            .is_err()
        );
        // Deleting active key fails
        let mut del = HashSet::new();
        del.insert("exa".to_owned());
        assert!(validate_web_schedule(WebToolKind::Search, &sched, None, |_| true, &del).is_err());

        let long_brave = "word ".repeat(76);
        assert!(validate_search_query(&long_brave, Some("brave")).is_err());

        let text = "line1\nline2\nline3\nline4";
        let cut = truncate_web_content(text, 10);
        assert!(cut.contains("lines truncated]"));
    }
}
