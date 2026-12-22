//! Zero-IO virtual computer network policy, browser network settings, and display validation
//! (`Spec 007` `FP-052`, `FP-053`, `FP-054`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Maximum private allowlist rules allowed per computer policy (`FP-053`).
pub const MAX_NETWORK_POLICY_RULES: usize = 128;

/// Display dimension bounds (`FP-052`).
pub const DISPLAY_MIN_WIDTH: u32 = 640;
pub const DISPLAY_MAX_WIDTH: u32 = 7680;
pub const DISPLAY_MIN_HEIGHT: u32 = 480;
pub const DISPLAY_MAX_HEIGHT: u32 = 4320;
pub const DISPLAY_DEFAULT_WIDTH: u32 = 1280;
pub const DISPLAY_DEFAULT_HEIGHT: u32 = 800;

/// Virtual computer private-network firewall mode (`lan` vs `allowlist`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComputerNetworkPolicyMode {
    #[default]
    Lan,
    Allowlist,
}

impl ComputerNetworkPolicyMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Allowlist => "allowlist",
        }
    }
}

/// Normalized private-network TCP allowlist rule (CIDR + closed port range).
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ComputerNetworkPolicyRule {
    pub cidr: String,
    pub port_start: u16,
    pub port_end: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Persisted policy snapshot for a single computer (or `"global"` default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerNetworkPolicy {
    pub mode: ComputerNetworkPolicyMode,
    #[serde(default)]
    pub rules: Vec<ComputerNetworkPolicyRule>,
    #[serde(default = "default_revision")]
    pub revision: i64,
}

fn default_revision() -> i64 {
    1
}

impl Default for ComputerNetworkPolicy {
    fn default() -> Self {
        Self {
            mode: ComputerNetworkPolicyMode::Lan,
            rules: Vec::new(),
            revision: 1,
        }
    }
}

/// Multi-computer wrapper stored in `system_settings[namespace="computer_network_policy"]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerNetworkPolicySetting {
    #[serde(default)]
    pub global: ComputerNetworkPolicy,
    #[serde(default)]
    pub by_computer: BTreeMap<String, ComputerNetworkPolicy>,
}

/// Extracted private literal IP model endpoint automatically exempted in nftables & policy routing.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct PrivateModelEndpoint {
    pub ip: IpAddr,
    pub port: u16,
}

/// Display resolution configuration stored in `system_settings[namespace="computer_display"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerDisplayConfig {
    pub width: u32,
    pub height: u32,
}

impl Default for ComputerDisplayConfig {
    fn default() -> Self {
        Self {
            width: DISPLAY_DEFAULT_WIDTH,
            height: DISPLAY_DEFAULT_HEIGHT,
        }
    }
}

impl ComputerDisplayConfig {
    pub fn validate(&self) -> Result<(), CoreError> {
        if !(DISPLAY_MIN_WIDTH..=DISPLAY_MAX_WIDTH).contains(&self.width) {
            return Err(CoreError::validation(
                "invalid_display_width",
                format!(
                    "Display width {} out of supported range {}..={}",
                    self.width, DISPLAY_MIN_WIDTH, DISPLAY_MAX_WIDTH
                ),
            ));
        }
        if !(DISPLAY_MIN_HEIGHT..=DISPLAY_MAX_HEIGHT).contains(&self.height) {
            return Err(CoreError::validation(
                "invalid_display_height",
                format!(
                    "Display height {} out of supported range {}..={}",
                    self.height, DISPLAY_MIN_HEIGHT, DISPLAY_MAX_HEIGHT
                ),
            ));
        }
        Ok(())
    }
}

/// Persisted `system_settings[namespace="computer_display"]` envelope.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerDisplaySetting {
    #[serde(default)]
    pub default: ComputerDisplayConfig,
    #[serde(default)]
    pub by_computer: BTreeMap<String, ComputerDisplayConfig>,
}

/// Persisted `system_settings[namespace="browser_network"]` envelope.
///
/// Storage JSON uses canonical `source_order` with `#[serde(alias = "sourceOrder")]`
/// so both storage and HTTP/WS wire payloads stay aligned with Spec 007 & Spec 013.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BrowserNetworkSettings {
    #[serde(default, alias = "deploymentId")]
    pub deployment_id: Option<String>,
    #[serde(default = "default_browser_network_mode")]
    pub mode: String,
    #[serde(default, alias = "sourceOrder")]
    pub source_order: Vec<String>,
    #[serde(default = "default_revision")]
    pub revision: i64,
    #[serde(default, alias = "byComputer")]
    pub by_computer: BTreeMap<String, Vec<String>>,
}

fn default_browser_network_mode() -> String {
    "auto".to_owned()
}

impl Default for BrowserNetworkSettings {
    fn default() -> Self {
        Self {
            deployment_id: None,
            mode: default_browser_network_mode(),
            source_order: vec!["server".to_owned()],
            revision: 1,
            by_computer: BTreeMap::new(),
        }
    }
}

/// Returns `true` if `ip` belongs to a private, loopback, link-local, CGNAT, or IPv6 ULA range.
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_ipv4(v4),
        IpAddr::V6(v6) => is_private_ipv6(v6),
    }
}

fn is_private_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        // CGNAT 100.64.0.0/10 (RFC 6598 / Tailscale)
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
}

fn is_private_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let seg0 = v6.segments()[0];
    v6.is_loopback()
        || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
        || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
}

/// Parse and canonically normalize a single private IPv4/IPv6 host or CIDR string.
pub fn normalize_private_cidr(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "invalid_cidr",
            "CIDR or host IP must not be empty",
        ));
    }

    let (ip_str, prefix_opt) = match trimmed.split_once('/') {
        Some((ip, pfx)) => (ip.trim(), Some(pfx.trim())),
        None => (trimmed, None),
    };

    let ip: IpAddr = ip_str.parse().map_err(|_| {
        CoreError::validation(
            "invalid_cidr",
            format!("Invalid IP address in rule '{trimmed}'"),
        )
    })?;

    match ip {
        IpAddr::V4(v4) => {
            let prefix: u8 = match prefix_opt {
                Some(p) => p.parse().map_err(|_| {
                    CoreError::validation("invalid_cidr", format!("Invalid IPv4 prefix '{p}'"))
                })?,
                None => 32,
            };
            if prefix > 32 {
                return Err(CoreError::validation(
                    "invalid_cidr",
                    format!("IPv4 prefix /{prefix} exceeds 32"),
                ));
            }
            let mask: u32 = if prefix == 0 {
                0
            } else {
                !0u32 << (32 - prefix)
            };
            let net = u32::from(v4) & mask;
            let broadcast = net | !mask;
            let net_ip = Ipv4Addr::from(net);
            let bcast_ip = Ipv4Addr::from(broadcast);
            if !is_private_ipv4(net_ip) || !is_private_ipv4(bcast_ip) {
                return Err(CoreError::validation(
                    "non_private_cidr",
                    format!("CIDR '{trimmed}' must fall strictly inside private IPv4 ranges"),
                ));
            }
            Ok(format!("{net_ip}/{prefix}"))
        }
        IpAddr::V6(v6) => {
            let prefix: u8 = match prefix_opt {
                Some(p) => p.parse().map_err(|_| {
                    CoreError::validation("invalid_cidr", format!("Invalid IPv6 prefix '{p}'"))
                })?,
                None => 128,
            };
            if prefix > 128 {
                return Err(CoreError::validation(
                    "invalid_cidr",
                    format!("IPv6 prefix /{prefix} exceeds 128"),
                ));
            }
            let mask: u128 = if prefix == 0 {
                0
            } else {
                !0u128 << (128 - prefix)
            };
            let net = u128::from(v6) & mask;
            let end = net | !mask;
            let net_ip = Ipv6Addr::from(net);
            let end_ip = Ipv6Addr::from(end);
            if !is_private_ipv6(net_ip) || !is_private_ipv6(end_ip) {
                return Err(CoreError::validation(
                    "non_private_cidr",
                    format!("CIDR '{trimmed}' must fall strictly inside private IPv6 ranges"),
                ));
            }
            Ok(format!("{net_ip}/{prefix}"))
        }
    }
}

/// Validate, normalize, deduplicate, and canonically sort a slice of private-network rules
/// (enforcing the 128-rule cap).
pub fn normalize_network_policy_rules(
    rules: &[ComputerNetworkPolicyRule],
) -> Result<Vec<ComputerNetworkPolicyRule>, CoreError> {
    let mut dedup: BTreeMap<(String, u16, u16), Option<String>> = BTreeMap::new();
    for r in rules {
        if r.port_start == 0 || r.port_end == 0 || r.port_start > r.port_end {
            return Err(CoreError::validation(
                "invalid_port_range",
                format!(
                    "Invalid TCP port range {}..={}; expected 1..=65535 with start <= end",
                    r.port_start, r.port_end
                ),
            ));
        }
        let cidr = normalize_private_cidr(&r.cidr)?;
        let desc = r
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        dedup
            .entry((cidr, r.port_start, r.port_end))
            .or_insert(desc);
    }

    if dedup.len() > MAX_NETWORK_POLICY_RULES {
        return Err(CoreError::validation(
            "network_policy_rules_limit_exceeded",
            format!(
                "Allowlist contains {} rules; maximum allowed is {}",
                dedup.len(),
                MAX_NETWORK_POLICY_RULES
            ),
        ));
    }

    Ok(dedup
        .into_iter()
        .map(
            |((cidr, port_start, port_end), description)| ComputerNetworkPolicyRule {
                cidr,
                port_start,
                port_end,
                description,
            },
        )
        .collect())
}

/// Merge a top-level Bot's proposed allowlist additions into the current policy snapshot.
///
/// Mode switching (`lan` <-> `allowlist`) is strictly forbidden for Bot proposals.
pub fn merge_bot_policy_proposal(
    current: &ComputerNetworkPolicy,
    requested_mode: ComputerNetworkPolicyMode,
    additional_rules: &[ComputerNetworkPolicyRule],
) -> Result<Vec<ComputerNetworkPolicyRule>, CoreError> {
    if requested_mode != current.mode {
        return Err(CoreError::forbidden(
            "network_policy_mode_switch_forbidden",
            "Bots cannot switch computer network policy mode; owners must change mode in settings",
        ));
    }
    let mut combined = current.rules.clone();
    combined.extend_from_slice(additional_rules);
    normalize_network_policy_rules(&combined)
}

/// Extract valid private literal IP endpoints (never DNS hostnames or public IPs) from
/// model provider `baseUrl` strings so local inference endpoints work automatically under `allowlist`.
pub fn extract_private_model_endpoints(base_urls: &[String]) -> Vec<PrivateModelEndpoint> {
    let mut set = BTreeSet::new();
    for raw in base_urls {
        let trimmed = raw.trim();
        let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
            ("http", r)
        } else if let Some(r) = trimmed.strip_prefix("https://") {
            ("https", r)
        } else {
            continue;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        if host_port.is_empty() {
            continue;
        }

        let default_port: u16 = if scheme == "https" { 443 } else { 80 };
        let parsed = if let Some(after_bracket) = host_port.strip_prefix('[') {
            let Some((v6_str, tail)) = after_bracket.split_once(']') else {
                continue;
            };
            let port = if let Some(p_str) = tail.strip_prefix(':') {
                match p_str.parse::<u16>() {
                    Ok(p) if p > 0 => p,
                    _ => continue,
                }
            } else if tail.is_empty() {
                default_port
            } else {
                continue;
            };
            v6_str
                .parse::<Ipv6Addr>()
                .ok()
                .map(|ip| (IpAddr::V6(ip), port))
        } else {
            let (host, port) = match host_port.rsplit_once(':') {
                Some((h, p_str)) => match p_str.parse::<u16>() {
                    Ok(p) if p > 0 => (h, p),
                    _ => continue,
                },
                None => (host_port, default_port),
            };
            host.parse::<Ipv4Addr>()
                .ok()
                .map(|ip| (IpAddr::V4(ip), port))
        };

        if let Some((ip, port)) = parsed
            && is_private_ip(ip)
        {
            set.insert(PrivateModelEndpoint { ip, port });
        }
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_deduplicates_private_cidrs_and_rejects_public_ips() {
        let rules = vec![
            ComputerNetworkPolicyRule {
                cidr: "192.168.1.42/24".to_owned(),
                port_start: 8080,
                port_end: 8080,
                description: Some("LAN app".to_owned()),
            },
            ComputerNetworkPolicyRule {
                cidr: "192.168.1.99/24".to_owned(),
                port_start: 8080,
                port_end: 8080,
                description: None,
            },
            ComputerNetworkPolicyRule {
                cidr: "10.0.0.5".to_owned(),
                port_start: 3000,
                port_end: 3010,
                description: None,
            },
            ComputerNetworkPolicyRule {
                cidr: "fd12:3456::1".to_owned(),
                port_start: 443,
                port_end: 443,
                description: None,
            },
        ];
        let norm = normalize_network_policy_rules(&rules).unwrap();
        assert_eq!(norm.len(), 3);
        assert_eq!(norm[0].cidr, "10.0.0.5/32");
        assert_eq!(norm[1].cidr, "192.168.1.0/24");
        assert_eq!(norm[2].cidr, "fd12:3456::1/128");

        let public = vec![ComputerNetworkPolicyRule {
            cidr: "8.8.8.8/32".to_owned(),
            port_start: 443,
            port_end: 443,
            description: None,
        }];
        assert_eq!(
            normalize_network_policy_rules(&public).unwrap_err().code(),
            "non_private_cidr"
        );

        let too_many: Vec<_> = (1..=129)
            .map(|i| ComputerNetworkPolicyRule {
                cidr: format!("10.0.0.{i}/32"),
                port_start: 80,
                port_end: 80,
                description: None,
            })
            .collect();
        assert_eq!(
            normalize_network_policy_rules(&too_many)
                .unwrap_err()
                .code(),
            "network_policy_rules_limit_exceeded"
        );
    }

    #[test]
    fn extracts_only_private_literal_ip_model_endpoints() {
        let urls = vec![
            "http://192.168.1.10:11434/v1".to_owned(),
            "https://api.openai.com/v1".to_owned(),
            "http://8.8.4.4:8080/v1".to_owned(),
            "http://[fd00::1]:8000/v1".to_owned(),
            "http://127.0.0.1:1234/v1".to_owned(),
        ];
        let eps = extract_private_model_endpoints(&urls);
        assert_eq!(eps.len(), 3);
        assert!(
            eps.iter()
                .any(|e| e.ip.to_string() == "192.168.1.10" && e.port == 11434)
        );
        assert!(
            eps.iter()
                .any(|e| e.ip.to_string() == "127.0.0.1" && e.port == 1234)
        );
        assert!(
            eps.iter()
                .any(|e| e.ip.to_string() == "fd00::1" && e.port == 8000)
        );
    }

    #[test]
    fn validates_display_and_browser_network_source_order_alias() {
        assert!(ComputerDisplayConfig::default().validate().is_ok());
        assert!(
            ComputerDisplayConfig {
                width: 320,
                height: 800
            }
            .validate()
            .is_err()
        );

        let parsed: BrowserNetworkSettings = serde_json::from_value(serde_json::json!({
            "mode": "auto",
            "sourceOrder": ["machine-1", "server"],
            "revision": 3
        }))
        .unwrap();
        assert_eq!(parsed.source_order, vec!["machine-1", "server"]);
    }
}
