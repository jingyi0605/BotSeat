//! Zero-IO contracts, policy validation, domain allowlist / SSRF matching, and pure platform
//! profile renderers for cross-platform OS-native lightweight process sandboxing (`Spec 007.2`).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Default sensitive paths blocked from read access (relative to the host user's home directory
/// when prefixed with `~/`).
pub const DEFAULT_DENY_READ_PATHS: &[&str] = &[
    "~/.ssh",
    "~/.aws",
    "~/.gnupg",
    "~/.config/gcloud",
    "~/.kube",
    "~/.docker/config.json",
    "~/.netrc",
    "~/.npmrc",
    "~/.pypirc",
];

/// Files and directories inside the workspace or home that are always write-protected against
/// sandboxed mutation (defense against shell-init / git-hook hijacking).
pub const DEFAULT_MANDATORY_DENY_WRITE_NAMES: &[&str] = &[
    ".git/hooks",
    ".bashrc",
    ".zshrc",
    ".gitconfig",
    ".profile",
    ".bash_profile",
];

/// Environment variable prefixes strictly scrubbed from sandboxed child processes.
pub const OS_SANDBOX_SCRUBBED_ENV_PREFIXES: &[&str] = &[
    "OPENAI_",
    "ANTHROPIC_",
    "GOOGLE_",
    "GEMINI_",
    "OPENROUTER_",
    "GITHUB_",
    "GH_",
    "AWS_",
    "AZURE_",
    "BOTSEAT_AUTH_",
    "BOTSEAT_CONTROL_",
    "BOTSEAT_HUB_",
    "BOTSEAT_DB_",
];

/// Exact environment variable names strictly scrubbed from sandboxed child processes.
pub const OS_SANDBOX_SCRUBBED_ENV_EXACT: &[&str] = &[
    "DATABASE_URL",
    "BOTSEAT_CONTROL_TOKEN",
    "BOTSEAT_AUTH_SECRET",
    "BOTSEAT_HUB_INSTANCE_TOKEN",
    "BOTSEAT_AGENT_DATA_ROOT",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "PGPASSWORD",
];

/// Safe default host environment variables inherited on Unix when no custom allowlist is set.
pub const DEFAULT_UNIX_INHERIT_ENV: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TERM",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// Safe default host environment variables inherited on Windows so native toolchains
/// (`cmd.exe`, `powershell.exe`, `git`, `python`, `node`, `cargo`) continue to function.
pub const DEFAULT_WINDOWS_INHERIT_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "ComSpec",
    "SystemDrive",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "ProgramData",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

/// Outbound network restriction mode for an OS sandboxed process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OsSandboxNetworkMode {
    /// No outbound proxy or firewall restrictions (zero extra ports / tasks).
    #[default]
    Unrestricted,
    /// Only allow connections matching `allowed_domains` (minus `denied_domains` and private IPs)
    /// routed through the embedded pure-Rust HTTP/SOCKS5 proxy.
    Allowlist,
    /// Block outbound network access (kernel-enforced on macOS/Linux; cooperative blackhole proxy
    /// on non-admin Windows).
    DenyAll,
}

impl OsSandboxNetworkMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::Allowlist => "allowlist",
            Self::DenyAll => "deny_all",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "unrestricted" => Ok(Self::Unrestricted),
            "allowlist" => Ok(Self::Allowlist),
            "deny_all" | "deny-all" | "none" => Ok(Self::DenyAll),
            other => Err(CoreError::validation(
                "os_sandbox_policy_invalid",
                format!(
                    "Unsupported BOTSEAT_OS_SANDBOX_NETWORK_MODE '{other}'; expected unrestricted, allowlist, or deny_all"
                ),
            )),
        }
    }
}

/// Network egress policy for an OS sandboxed process.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OsSandboxNetworkPolicy {
    #[serde(default)]
    pub mode: OsSandboxNetworkMode,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub denied_domains: Vec<String>,
    #[serde(default)]
    pub allow_private_networks: bool,
}

/// Cross-platform OS-native process sandbox policy (`Spec 007.2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OsSandboxPolicy {
    pub workspace_dir: String,
    #[serde(default)]
    pub extra_writable_dirs: Vec<String>,
    #[serde(default = "default_deny_read_paths")]
    pub deny_read_paths: Vec<String>,
    #[serde(default = "default_mandatory_deny_write_names")]
    pub mandatory_deny_write_names: Vec<String>,
    #[serde(default)]
    pub network: OsSandboxNetworkPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    #[serde(default)]
    pub inherit_env_allowlist: Vec<String>,
}

pub fn default_deny_read_paths() -> Vec<String> {
    DEFAULT_DENY_READ_PATHS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

pub fn default_mandatory_deny_write_names() -> Vec<String> {
    DEFAULT_MANDATORY_DENY_WRITE_NAMES
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

impl OsSandboxPolicy {
    /// Construct a policy for `workspace_dir` with `Unrestricted` network and default sensitive
    /// path protections.
    pub fn for_workspace(workspace_dir: impl Into<String>) -> Self {
        Self {
            workspace_dir: workspace_dir.into(),
            extra_writable_dirs: Vec::new(),
            deny_read_paths: default_deny_read_paths(),
            mandatory_deny_write_names: default_mandatory_deny_write_names(),
            network: OsSandboxNetworkPolicy::default(),
            memory_limit_bytes: None,
            inherit_env_allowlist: Vec::new(),
        }
    }

    /// Strictly validate the policy before touching the OS or rendering platform profiles.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_path_entry("workspaceDir", &self.workspace_dir, false)?;
        for dir in &self.extra_writable_dirs {
            validate_path_entry("extraWritableDirs", dir, false)?;
        }
        for path in &self.deny_read_paths {
            validate_path_entry("denyReadPaths", path, true)?;
        }
        for name in &self.mandatory_deny_write_names {
            let trimmed = name.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                return Err(CoreError::validation(
                    "os_sandbox_policy_invalid",
                    "mandatoryDenyWriteNames entries must be non-empty and contain no NUL bytes",
                ));
            }
            if has_parent_dir_segment(trimmed)
                || trimmed.starts_with('/')
                || trimmed.starts_with('\\')
            {
                return Err(CoreError::validation(
                    "os_sandbox_policy_invalid",
                    format!(
                        "mandatoryDenyWriteNames entry '{trimmed}' must be a safe relative path"
                    ),
                ));
            }
        }
        for d in &self.network.allowed_domains {
            validate_domain_pattern("allowedDomains", d)?;
        }
        for d in &self.network.denied_domains {
            validate_domain_pattern("deniedDomains", d)?;
        }
        if let Some(limit) = self.memory_limit_bytes
            && limit < 16 * 1024 * 1024
        {
            return Err(CoreError::validation(
                "os_sandbox_policy_invalid",
                "memoryLimitBytes must be at least 16 MiB when set",
            ));
        }
        Ok(())
    }
}

fn validate_path_entry(field: &str, raw: &str, allow_tilde: bool) -> Result<(), CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} must not be empty"),
        ));
    }
    if trimmed.contains('\0') || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} contains illegal control characters"),
        ));
    }
    if has_parent_dir_segment(trimmed) {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} entry '{trimmed}' must not contain parent directory traversal ('..')"),
        ));
    }
    if !allow_tilde && trimmed.starts_with('~') {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} entry '{trimmed}' must be an absolute path"),
        ));
    }
    Ok(())
}

fn has_parent_dir_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "..")
}

fn validate_domain_pattern(field: &str, raw: &str) -> Result<(), CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} contains invalid domain pattern '{raw}'"),
        ));
    }
    if trimmed == "*" || trimmed == "*." {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!(
                "{field} must not use bare wildcard '{trimmed}'; use unrestricted mode instead"
            ),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("*.") {
        if rest.is_empty() || rest.contains('*') {
            return Err(CoreError::validation(
                "os_sandbox_policy_invalid",
                format!("{field} contains invalid wildcard domain '{raw}'"),
            ));
        }
    } else if trimmed.contains('*') {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            format!("{field} only supports leading '*.' wildcard prefixes (got '{raw}')"),
        ));
    }
    Ok(())
}

/// Decision returned by `evaluate_network_target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkTargetDecision {
    Allow,
    Deny { reason: String },
}

impl NetworkTargetDecision {
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Normalize a hostname by stripping optional brackets (IPv6), whitespace, trailing dots, and
/// lowercasing ASCII characters.
pub fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed.trim_end_matches('.').to_ascii_lowercase()
}

/// Check whether `host` matches a domain pattern (`example.com` exact or `*.example.com` for any
/// subdomain of `example.com`, NOT the apex itself).
pub fn domain_matches_pattern(host: &str, pattern: &str) -> bool {
    let h = normalize_host(host);
    let p = normalize_host(pattern);
    if h.is_empty() || p.is_empty() {
        return false;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        if suffix.is_empty() || h.len() <= suffix.len() + 1 {
            return false;
        }
        h.ends_with(suffix) && h.as_bytes()[h.len() - suffix.len() - 1] == b'.'
    } else {
        h == p
    }
}

/// Returns `true` if `ip` belongs to loopback, RFC1918/ULA private ranges, link-local,
/// CGNAT, multicast, unspecified, documentation, or IPv6 transition ranges (SSRF guard).
pub fn is_private_or_special_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_special_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_or_special_v4(mapped);
            }
            let segs = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (segs[0] == 0x0064 && segs[1] == 0xff9b) // 64:ff9b::/96 & 64:ff9b:1::/48
                || (segs[0] == 0x2001 && segs[1] < 0x0200) // 2001::/23
                || segs[0] == 0x2002 // 6to4
                || (segs[0] == 0x2001 && segs[1] == 0x0db8) // documentation
                || (segs[0] == 0x3fff && segs[1] < 0x1000) // 3fff::/20 documentation
        }
    }
}

fn is_private_or_special_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // 198.18.0.0/15 benchmark
        || o[0] >= 240
}

/// Evaluate whether `host:port` is permitted by `policy` (precedence:
/// `deny_all` -> `denied_domains` -> `private_ip_guard` -> `allowed_domains`).
pub fn evaluate_network_target(
    policy: &OsSandboxNetworkPolicy,
    host: &str,
    port: u16,
) -> NetworkTargetDecision {
    if port == 0 {
        return NetworkTargetDecision::Deny {
            reason: "port 0 is forbidden".to_owned(),
        };
    }
    match policy.mode {
        OsSandboxNetworkMode::Unrestricted => NetworkTargetDecision::Allow,
        OsSandboxNetworkMode::DenyAll => NetworkTargetDecision::Deny {
            reason: "outbound network disabled by deny_all policy".to_owned(),
        },
        OsSandboxNetworkMode::Allowlist => {
            let norm = normalize_host(host);
            if norm.is_empty() {
                return NetworkTargetDecision::Deny {
                    reason: "empty target host".to_owned(),
                };
            }
            if policy
                .denied_domains
                .iter()
                .any(|p| domain_matches_pattern(&norm, p))
            {
                return NetworkTargetDecision::Deny {
                    reason: format!("host '{norm}' matched deniedDomains"),
                };
            }
            if !policy.allow_private_networks {
                if norm == "localhost" || norm.ends_with(".localhost") {
                    return NetworkTargetDecision::Deny {
                        reason: format!("loopback host '{norm}' blocked by private network guard"),
                    };
                }
                if let Ok(ip) = norm.parse::<IpAddr>()
                    && is_private_or_special_ip(ip)
                {
                    return NetworkTargetDecision::Deny {
                        reason: format!("private/special IP '{ip}' blocked"),
                    };
                }
            }
            if policy
                .allowed_domains
                .iter()
                .any(|p| domain_matches_pattern(&norm, p))
            {
                NetworkTargetDecision::Allow
            } else {
                NetworkTargetDecision::Deny {
                    reason: format!("host '{norm}' is not in allowedDomains"),
                }
            }
        }
    }
}

/// Verify resolved IP addresses returned by DNS before dialing upstream from the local proxy.
pub fn evaluate_resolved_ips(
    policy: &OsSandboxNetworkPolicy,
    ips: &[IpAddr],
) -> NetworkTargetDecision {
    if ips.is_empty() {
        return NetworkTargetDecision::Deny {
            reason: "DNS resolution returned no addresses".to_owned(),
        };
    }
    if !policy.allow_private_networks {
        for &ip in ips {
            if is_private_or_special_ip(ip) {
                return NetworkTargetDecision::Deny {
                    reason: format!("resolved private/special IP '{ip}' blocked (SSRF guard)"),
                };
            }
        }
    }
    NetworkTargetDecision::Allow
}

/// Build a scrubbed child environment map according to the platform safe allowlist and secret
/// stripping rules (zero IO: caller supplies `host_env` snapshot).
pub fn build_scrubbed_env(
    host_env: &[(String, String)],
    custom_allowlist: &[String],
    is_windows: bool,
) -> BTreeMap<String, String> {
    let default_allow: &[&str] = if is_windows {
        DEFAULT_WINDOWS_INHERIT_ENV
    } else {
        DEFAULT_UNIX_INHERIT_ENV
    };

    let mut out = BTreeMap::new();
    for (k, v) in host_env {
        let upper = k.to_ascii_uppercase();
        if OS_SANDBOX_SCRUBBED_ENV_EXACT
            .iter()
            .any(|exact| upper == exact.to_ascii_uppercase())
        {
            continue;
        }
        if OS_SANDBOX_SCRUBBED_ENV_PREFIXES
            .iter()
            .any(|pfx| upper.starts_with(pfx))
        {
            continue;
        }
        let allowed = if custom_allowlist.is_empty() {
            default_allow.iter().any(|a| {
                if is_windows {
                    a.eq_ignore_ascii_case(k)
                } else {
                    *a == k
                }
            })
        } else {
            custom_allowlist.iter().any(|a| {
                if is_windows {
                    a.eq_ignore_ascii_case(k)
                } else {
                    a == k
                }
            })
        };
        if allowed {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Ports exposed by the local pure-Rust proxy when `OsSandboxNetworkMode::Allowlist` is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalProxyPorts {
    pub http_port: u16,
    pub socks5_port: u16,
}

/// Resolved concrete paths used to render macOS Seatbelt or Linux `bwrap` policies (zero IO).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSandboxPaths {
    pub workspace_dir: String,
    pub sandbox_tmp_dir: String,
    pub sandbox_home_dir: String,
    pub extra_writable_dirs: Vec<String>,
    pub deny_read_paths: Vec<String>,
    pub mandatory_deny_write_paths: Vec<String>,
    pub cwd: String,
}

fn escape_seatbelt_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Render a deterministic Apple Seatbelt (`.sb`) profile for `sandbox-exec -f` on macOS.
///
/// Enforces:
/// - Default deny on all filesystem writes, allowing only minimal `/dev/*` nodes plus the
///   workspace, sandbox tmp/home, and `extra_writable_dirs`.
/// - Trailing explicit deny on `mandatory_deny_write_paths` (e.g., `.git/hooks`, `.bashrc`).
/// - Explicit read deny on `deny_read_paths` (e.g., `~/.ssh`, `~/.aws`).
/// - Kernel-enforced outbound IP restriction for `DenyAll` and `Allowlist` (allowing loopback
///   connections strictly to the local pure-Rust proxy ports).
pub fn render_macos_seatbelt_profile(
    paths: &ResolvedSandboxPaths,
    network_mode: OsSandboxNetworkMode,
    proxy_ports: Option<LocalProxyPorts>,
) -> Result<String, CoreError> {
    if paths.workspace_dir.trim().is_empty() {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            "workspace_dir must not be empty",
        ));
    }

    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        ";; Deny all filesystem writes by default; grant only workspace & sandbox scratch".to_owned(),
        "(deny file-write*)".to_owned(),
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\") (literal \"/dev/stdout\") (literal \"/dev/stderr\"))".to_owned(),
    ];

    let mut writable = vec![
        paths.workspace_dir.as_str(),
        paths.sandbox_tmp_dir.as_str(),
        paths.sandbox_home_dir.as_str(),
    ];
    for extra in &paths.extra_writable_dirs {
        if !extra.trim().is_empty() {
            writable.push(extra.as_str());
        }
    }
    for w in writable {
        let esc = escape_seatbelt_string(w);
        lines.push(format!("(allow file-write* (subpath \"{esc}\"))"));
    }

    if !paths.mandatory_deny_write_paths.is_empty() {
        lines.push(";; Mandatory write protection for shell rc / git hooks".to_owned());
        for p in &paths.mandatory_deny_write_paths {
            if !p.trim().is_empty() {
                let esc = escape_seatbelt_string(p);
                lines.push(format!("(deny file-write* (subpath \"{esc}\"))"));
                lines.push(format!("(deny file-write* (literal \"{esc}\"))"));
            }
        }
    }

    if !paths.deny_read_paths.is_empty() {
        lines.push(";; Sensitive host credential paths blocked from reading".to_owned());
        for p in &paths.deny_read_paths {
            if !p.trim().is_empty() {
                let esc = escape_seatbelt_string(p);
                lines.push(format!("(deny file-read* (subpath \"{esc}\"))"));
                lines.push(format!("(deny file-read* (literal \"{esc}\"))"));
            }
        }
    }

    match network_mode {
        OsSandboxNetworkMode::Unrestricted => {}
        OsSandboxNetworkMode::DenyAll => {
            lines.push(";; Deny all outbound IP network traffic".to_owned());
            lines.push("(deny network-outbound (remote ip \"*:*\"))".to_owned());
        }
        OsSandboxNetworkMode::Allowlist => {
            let ports = proxy_ports.ok_or_else(|| {
                CoreError::validation(
                    "os_sandbox_policy_invalid",
                    "Allowlist network mode requires local proxy ports",
                )
            })?;
            lines
                .push(";; Restrict outbound IP network traffic strictly to local proxy".to_owned());
            lines.push("(deny network-outbound (remote ip \"*:*\"))".to_owned());
            lines.push(format!(
                "(allow network-outbound (remote ip \"localhost:{}\"))",
                ports.http_port
            ));
            lines.push(format!(
                "(allow network-outbound (remote ip \"localhost:{}\"))",
                ports.socks5_port
            ));
        }
    }

    Ok(lines.join("\n") + "\n")
}

/// Entry describing an existing host path to mask in Linux `bwrap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxMaskEntry {
    pub path: String,
    pub is_dir: bool,
}

/// Construct deterministic `bubblewrap` (`bwrap`) command-line arguments for Linux.
///
/// The caller provides already-checked existing paths for `deny_read_masks` and
/// `existing_mandatory_deny_writes` so this function remains 100% pure / zero-IO.
pub fn build_linux_bwrap_args(
    paths: &ResolvedSandboxPaths,
    network_mode: OsSandboxNetworkMode,
    deny_read_masks: &[LinuxMaskEntry],
    existing_mandatory_deny_writes: &[String],
    command: &[String],
) -> Result<Vec<String>, CoreError> {
    if paths.workspace_dir.trim().is_empty() || command.is_empty() {
        return Err(CoreError::validation(
            "os_sandbox_policy_invalid",
            "Linux bwrap requires non-empty workspace_dir and command",
        ));
    }

    let mut args = vec![
        "--ro-bind".to_owned(),
        "/".to_owned(),
        "/".to_owned(),
        "--dev".to_owned(),
        "/dev".to_owned(),
        "--proc".to_owned(),
        "/proc".to_owned(),
        "--tmpfs".to_owned(),
        "/tmp".to_owned(),
        "--die-with-parent".to_owned(),
        "--new-session".to_owned(),
    ];

    if network_mode == OsSandboxNetworkMode::DenyAll {
        args.push("--unshare-net".to_owned());
    }

    for writable in [
        paths.workspace_dir.as_str(),
        paths.sandbox_tmp_dir.as_str(),
        paths.sandbox_home_dir.as_str(),
    ]
    .into_iter()
    .chain(paths.extra_writable_dirs.iter().map(String::as_str))
    {
        if !writable.trim().is_empty() {
            args.push("--bind".to_owned());
            args.push(writable.to_owned());
            args.push(writable.to_owned());
        }
    }

    for mask in deny_read_masks {
        if mask.path.trim().is_empty() {
            continue;
        }
        if mask.is_dir {
            args.push("--tmpfs".to_owned());
            args.push(mask.path.clone());
        } else {
            args.push("--ro-bind".to_owned());
            args.push("/dev/null".to_owned());
            args.push(mask.path.clone());
        }
    }

    for protect in existing_mandatory_deny_writes {
        if protect.trim().is_empty() {
            continue;
        }
        args.push("--ro-bind".to_owned());
        args.push(protect.clone());
        args.push(protect.clone());
    }

    if !paths.cwd.trim().is_empty() {
        args.push("--chdir".to_owned());
        args.push(paths.cwd.clone());
    }

    args.push("--".to_owned());
    args.extend(command.iter().cloned());
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_unrestricted_with_sensitive_defaults() {
        let p = OsSandboxPolicy::for_workspace("/tmp/ws-1");
        assert_eq!(p.network.mode, OsSandboxNetworkMode::Unrestricted);
        assert!(p.deny_read_paths.iter().any(|s| s == "~/.ssh"));
        assert!(p.deny_read_paths.iter().any(|s| s == "~/.aws"));
        assert!(
            p.mandatory_deny_write_names
                .iter()
                .any(|s| s == ".git/hooks")
        );
        p.validate().unwrap();
    }

    #[test]
    fn policy_validation_rejects_traversal_nul_and_bad_wildcards() {
        let mut p = OsSandboxPolicy::for_workspace("/tmp/../escape");
        assert_eq!(
            p.validate().unwrap_err().code(),
            "os_sandbox_policy_invalid"
        );

        p = OsSandboxPolicy::for_workspace("/tmp/ok");
        p.workspace_dir.push('\0');
        assert_eq!(
            p.validate().unwrap_err().code(),
            "os_sandbox_policy_invalid"
        );

        p = OsSandboxPolicy::for_workspace("/tmp/ok");
        p.network.allowed_domains = vec!["*".to_owned()];
        assert_eq!(
            p.validate().unwrap_err().code(),
            "os_sandbox_policy_invalid"
        );

        p = OsSandboxPolicy::for_workspace("/tmp/ok");
        p.network.allowed_domains = vec!["foo.*.bar.com".to_owned()];
        assert_eq!(
            p.validate().unwrap_err().code(),
            "os_sandbox_policy_invalid"
        );
    }

    #[test]
    fn domain_matching_and_ssrf_guard_work_deterministically() {
        assert!(domain_matches_pattern("GitHub.COM.", "github.com"));
        assert!(domain_matches_pattern("registry.npmjs.org", "*.npmjs.org"));
        assert!(!domain_matches_pattern("npmjs.org", "*.npmjs.org"));
        assert!(!domain_matches_pattern("evilnpmjs.org", "*.npmjs.org"));

        let policy = OsSandboxNetworkPolicy {
            mode: OsSandboxNetworkMode::Allowlist,
            allowed_domains: vec!["github.com".to_owned(), "*.npmjs.org".to_owned()],
            denied_domains: vec!["blocked.npmjs.org".to_owned()],
            allow_private_networks: false,
        };

        assert!(evaluate_network_target(&policy, "github.com", 443).is_allowed());
        assert!(evaluate_network_target(&policy, "registry.npmjs.org", 443).is_allowed());
        assert!(!evaluate_network_target(&policy, "blocked.npmjs.org", 443).is_allowed());
        assert!(!evaluate_network_target(&policy, "example.com", 443).is_allowed());
        assert!(!evaluate_network_target(&policy, "127.0.0.1", 8080).is_allowed());
        assert!(!evaluate_network_target(&policy, "10.0.0.5", 443).is_allowed());
        assert!(!evaluate_network_target(&policy, "localhost", 8787).is_allowed());
        assert!(!evaluate_network_target(&policy, "[::1]", 80).is_allowed());

        // Resolved IP SSRF guard
        assert!(!evaluate_resolved_ips(&policy, &["192.168.1.10".parse().unwrap()]).is_allowed());
        assert!(!evaluate_resolved_ips(&policy, &["100.64.1.2".parse().unwrap()]).is_allowed());
        assert!(evaluate_resolved_ips(&policy, &["140.82.121.4".parse().unwrap()]).is_allowed());
    }

    #[test]
    fn macos_seatbelt_renderer_covers_all_network_modes() {
        let paths = ResolvedSandboxPaths {
            workspace_dir: "/tmp/bot1/workspace".to_owned(),
            sandbox_tmp_dir: "/tmp/bot1/.botseat-tmp".to_owned(),
            sandbox_home_dir: "/tmp/bot1/.botseat-home".to_owned(),
            extra_writable_dirs: vec![],
            deny_read_paths: vec!["/Users/alice/.ssh".to_owned()],
            mandatory_deny_write_paths: vec!["/tmp/bot1/workspace/.git/hooks".to_owned()],
            cwd: "/tmp/bot1/workspace".to_owned(),
        };

        let unres = render_macos_seatbelt_profile(&paths, OsSandboxNetworkMode::Unrestricted, None)
            .unwrap();
        assert!(unres.contains("(deny file-write*)"));
        assert!(unres.contains("(allow file-write* (subpath \"/tmp/bot1/workspace\"))"));
        assert!(unres.contains("(deny file-read* (subpath \"/Users/alice/.ssh\"))"));
        assert!(!unres.contains("deny network-outbound"));

        let deny =
            render_macos_seatbelt_profile(&paths, OsSandboxNetworkMode::DenyAll, None).unwrap();
        assert!(deny.contains("(deny network-outbound (remote ip \"*:*\"))"));

        let allow = render_macos_seatbelt_profile(
            &paths,
            OsSandboxNetworkMode::Allowlist,
            Some(LocalProxyPorts {
                http_port: 41001,
                socks5_port: 41002,
            }),
        )
        .unwrap();
        assert!(allow.contains("(deny network-outbound (remote ip \"*:*\"))"));
        assert!(allow.contains("(allow network-outbound (remote ip \"localhost:41001\"))"));
        assert!(allow.contains("(allow network-outbound (remote ip \"localhost:41002\"))"));
    }

    #[test]
    fn linux_bwrap_builder_covers_masks_and_unshare_net() {
        let paths = ResolvedSandboxPaths {
            workspace_dir: "/var/botseat/ws".to_owned(),
            sandbox_tmp_dir: "/var/botseat/tmp".to_owned(),
            sandbox_home_dir: "/var/botseat/home".to_owned(),
            extra_writable_dirs: vec![],
            deny_read_paths: vec![],
            mandatory_deny_write_paths: vec![],
            cwd: "/var/botseat/ws".to_owned(),
        };
        let args = build_linux_bwrap_args(
            &paths,
            OsSandboxNetworkMode::DenyAll,
            &[
                LinuxMaskEntry {
                    path: "/home/u/.ssh".to_owned(),
                    is_dir: true,
                },
                LinuxMaskEntry {
                    path: "/home/u/.netrc".to_owned(),
                    is_dir: false,
                },
            ],
            &["/var/botseat/ws/.git/hooks".to_owned()],
            &["/bin/sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()],
        )
        .unwrap();

        assert!(args.contains(&"--unshare-net".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--tmpfs", "/home/u/.ssh"]));
        assert!(
            args.windows(3)
                .any(|w| w == ["--ro-bind", "/dev/null", "/home/u/.netrc"])
        );
        assert!(args.windows(3).any(|w| {
            w == [
                "--ro-bind",
                "/var/botseat/ws/.git/hooks",
                "/var/botseat/ws/.git/hooks",
            ]
        }));
    }

    #[test]
    fn scrubbed_env_strips_secrets_and_preserves_safe_vars() {
        let host = vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned()),
            ("DATABASE_URL".to_owned(), "postgres://secret".to_owned()),
            ("BOTSEAT_AUTH_SECRET".to_owned(), "auth-secret".to_owned()),
            ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
        ];
        let cleaned = build_scrubbed_env(&host, &[], false);
        assert_eq!(
            cleaned.get("PATH").map(String::as_str),
            Some("/usr/bin:/bin")
        );
        assert_eq!(cleaned.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
        assert!(!cleaned.contains_key("OPENAI_API_KEY"));
        assert!(!cleaned.contains_key("DATABASE_URL"));
        assert!(!cleaned.contains_key("BOTSEAT_AUTH_SECRET"));
    }
}
