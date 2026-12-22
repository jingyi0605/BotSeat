use serde::{Deserialize, Serialize};

pub const MANDATORY_NO_PROXY: &[&str] = &[
    "127.0.0.1",
    "localhost",
    "::1",
    "worker",
    "computer",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "host.docker.internal",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DetectedSystemProxy {
    pub enabled: bool,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub no_proxy: String,
    pub source: String,
}

/// Remaps loopback proxy hosts (`127.0.0.1`, `localhost`, `::1`) to `host.docker.internal`
/// so containers inside Docker / Lima / WSL2 can reach host proxy tools (Clash, Surge, etc.).
pub fn remap_loopback_proxy_host(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed == "127.0.0.1"
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "::1"
        || trimmed == "[::1]"
    {
        "host.docker.internal".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Merges mandatory internal bypass entries ahead of user-supplied `NO_PROXY`, deduplicating cleanly.
pub fn merge_mandatory_no_proxy(user_no_proxy: &str) -> String {
    let mut items: Vec<String> = MANDATORY_NO_PROXY.iter().map(|s| s.to_string()).collect();
    for part in user_no_proxy
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !items
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(part))
        {
            items.push(part.to_string());
        }
    }
    items.join(",")
}

/// Parses macOS `scutil --proxy` stdout into a structured `DetectedSystemProxy`.
pub fn parse_macos_scutil_proxy(output: &str) -> DetectedSystemProxy {
    let mut http_enable = false;
    let mut http_host = String::new();
    let mut http_port: u16 = 0;

    let mut https_enable = false;
    let mut https_host = String::new();
    let mut https_port: u16 = 0;

    let mut socks_enable = false;
    let mut socks_host = String::new();
    let mut socks_port: u16 = 0;

    let mut exceptions: Vec<String> = Vec::new();
    let mut in_exceptions = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.starts_with("ExceptionsList") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = line.split_once(':') {
                let cleaned = val.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    exceptions.push(cleaned.to_string());
                }
            }
            continue;
        }

        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = val.to_string(),
            "HTTPPort" => http_port = val.parse().unwrap_or(0),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = val.to_string(),
            "HTTPSPort" => https_port = val.parse().unwrap_or(0),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" => socks_host = val.to_string(),
            "SOCKSPort" => socks_port = val.parse().unwrap_or(0),
            _ => {}
        }
    }

    let no_proxy = merge_mandatory_no_proxy(&exceptions.join(","));
    if https_enable && !https_host.is_empty() && https_port > 0 {
        DetectedSystemProxy {
            enabled: true,
            protocol: "http".to_string(),
            host: https_host,
            port: https_port,
            no_proxy,
            source: "macos-scutil".to_string(),
        }
    } else if http_enable && !http_host.is_empty() && http_port > 0 {
        DetectedSystemProxy {
            enabled: true,
            protocol: "http".to_string(),
            host: http_host,
            port: http_port,
            no_proxy,
            source: "macos-scutil".to_string(),
        }
    } else if socks_enable && !socks_host.is_empty() && socks_port > 0 {
        DetectedSystemProxy {
            enabled: true,
            protocol: "socks5".to_string(),
            host: socks_host,
            port: socks_port,
            no_proxy,
            source: "macos-scutil".to_string(),
        }
    } else {
        DetectedSystemProxy {
            enabled: false,
            protocol: "http".to_string(),
            host: String::new(),
            port: 0,
            no_proxy,
            source: "macos-scutil".to_string(),
        }
    }
}

/// Parses Windows `Internet Settings` registry values (`ProxyEnable`, `ProxyServer`, `ProxyOverride`).
pub fn parse_windows_registry_proxy(
    proxy_enable: bool,
    proxy_server: &str,
    proxy_override: &str,
) -> DetectedSystemProxy {
    let no_proxy = merge_mandatory_no_proxy(&proxy_override.replace("<local>", "localhost"));
    if !proxy_enable || proxy_server.trim().is_empty() {
        return DetectedSystemProxy {
            enabled: false,
            protocol: "http".to_string(),
            host: String::new(),
            port: 0,
            no_proxy,
            source: "windows-registry".to_string(),
        };
    }

    let mut protocol = "http".to_string();
    let mut host_port = proxy_server.trim();

    if host_port.contains('=') {
        // Format: `http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891`
        for entry in host_port.split(';') {
            if let Some((proto, addr)) = entry.split_once('=') {
                let p = proto.trim().to_ascii_lowercase();
                if p == "https" || p == "http" {
                    protocol = "http".to_string();
                    host_port = addr.trim();
                    break;
                } else if p == "socks" || p == "socks5" {
                    protocol = "socks5".to_string();
                    host_port = addr.trim();
                }
            }
        }
    }

    let cleaned = host_port
        .strip_prefix("http://")
        .or_else(|| host_port.strip_prefix("https://"))
        .or_else(|| host_port.strip_prefix("socks5://"))
        .unwrap_or(host_port);

    if let Some((h, p)) = cleaned.rsplit_once(':') {
        if let Ok(port) = p.trim().parse::<u16>() {
            return DetectedSystemProxy {
                enabled: true,
                protocol,
                host: h.trim().to_string(),
                port,
                no_proxy,
                source: "windows-registry".to_string(),
            };
        }
    }

    DetectedSystemProxy {
        enabled: false,
        protocol: "http".to_string(),
        host: String::new(),
        port: 0,
        no_proxy,
        source: "windows-registry".to_string(),
    }
}

/// Detects the current OS system proxy configuration live.
pub fn detect_system_proxy() -> DetectedSystemProxy {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil").arg("--proxy").output() {
            if out.status.success() {
                return parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            ])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut enable = false;
                let mut server = String::new();
                let mut override_list = String::new();
                for line in text.lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 3 {
                        match parts[0] {
                            "ProxyEnable" => enable = parts[2] == "0x1" || parts[2] == "1",
                            "ProxyServer" => server = parts[2..].join(" "),
                            "ProxyOverride" => override_list = parts[2..].join(" "),
                            _ => {}
                        }
                    }
                }
                return parse_windows_registry_proxy(enable, &server, &override_list);
            }
        }
    }

    DetectedSystemProxy {
        enabled: false,
        protocol: "http".to_string(),
        host: String::new(),
        port: 0,
        no_proxy: merge_mandatory_no_proxy(""),
        source: "env".to_string(),
    }
}
