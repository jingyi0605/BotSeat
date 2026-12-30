//! URL protocol boundary and SSRF protection guards shared across connectors, MCP, and OpenAPI 3.x.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use botseat_core::CoreError;
use url::{Host, Url};

use crate::manifest::validate_url_no_embedded_secrets;

/// Returns true if an IPv4 address is loopback, RFC1918 private, link-local (incl. cloud metadata),
/// CGNAT/Tailscale (`100.64.0.0/10`), or unspecified.
pub fn is_private_or_lan_ipv4(ip: Ipv4Addr) -> bool {
    let oct = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        // Tailscale / CGNAT 100.64.0.0/10
        || (oct[0] == 100 && (oct[1] & 0b1100_0000) == 64)
}

/// Returns true if an IPv6 address is loopback, unique-local (`fc00::/7`), link-local (`fe80::/10`),
/// unspecified, or an IPv4-mapped private address.
pub fn is_private_or_lan_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_or_lan_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || (seg0 & 0xfe00) == 0xfc00
        || (seg0 & 0xffc0) == 0xfe80
}

pub fn is_private_or_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_lan_ipv4(v4),
        IpAddr::V6(v6) => is_private_or_lan_ipv6(v6),
    }
}

/// Returns true if a URL host is considered local/LAN (`localhost`, `.local`, private IP, Tailscale IP).
pub fn is_lan_or_local_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => {
            let lower = d.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local")
        }
        Some(Host::Ipv4(v4)) => is_private_or_lan_ipv4(v4),
        Some(Host::Ipv6(v6)) => is_private_or_lan_ipv6(v6),
        None => false,
    }
}

/// Parse a user-supplied URL for a personal self-hosted service (SiYuan, Home Assistant,
/// CodexHost). Only the scheme is checked (`http`/`https`, a host, no embedded credentials): users
/// legitimately reach these over LAN hostnames such as `http://homeassistant:8123`, matching the
/// original connectors, so no LAN-only/HTTPS rule applies.
pub fn parse_service_url(raw: &str) -> Result<Url, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|_| {
        CoreError::validation(
            "invalid_service_url",
            format!("'{}' is not a valid http(s) URL.", raw.trim()),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(CoreError::validation(
            "invalid_service_url",
            "The service URL must use http:// or https:// and include a host.",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CoreError::validation(
            "invalid_service_url",
            "The service URL must not contain embedded credentials.",
        ));
    }
    Ok(parsed)
}

/// Validate a self-hosted connector URL (`Requirement 8.3`):
/// - Rejects embedded credentials or sensitive query params.
/// - Public hosts MUST use `https`.
/// - LAN/local hosts (`localhost`, RFC1918, Tailscale `100.64.0.0/10`, `.local`) may use `http`
///   only when `allow_lan_http == true`.
pub fn validate_self_hosted_endpoint(raw: &str, allow_lan_http: bool) -> Result<Url, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation("invalid_endpoint_url", format!("Invalid endpoint URL: {e}"))
    })?;
    validate_url_no_embedded_secrets(&parsed)?;

    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if allow_lan_http && is_lan_or_local_host(&parsed) => Ok(parsed),
        "http" => Err(CoreError::validation(
            "https_required",
            "Public self-hosted endpoints must use HTTPS; plaintext HTTP is only allowed for LAN/localhost hosts",
        )),
        other => Err(CoreError::validation(
            "invalid_endpoint_url",
            format!("Unsupported URL scheme '{other}'; expected https or allowed LAN http"),
        )),
    }
}

/// Strict Bitwarden / Vaultwarden `BW_SERVER_URL` validation (`Requirement 5.1`):
/// MUST be a pure HTTPS origin (`https://host[:port]`) with NO path (except empty/`/`),
/// NO query, NO fragment, and NO embedded credentials.
pub fn validate_bitwarden_server_origin(raw: &str) -> Result<Url, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation(
            "invalid_bitwarden_server_url",
            format!("Invalid BW_SERVER_URL: {e}"),
        )
    })?;
    if parsed.scheme() != "https" {
        return Err(CoreError::validation(
            "invalid_bitwarden_server_url",
            "BW_SERVER_URL must use https://",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CoreError::validation(
            "invalid_bitwarden_server_url",
            "BW_SERVER_URL must not embed credentials",
        ));
    }
    if parsed.path() != "/" && !parsed.path().is_empty() {
        return Err(CoreError::validation(
            "invalid_bitwarden_server_url",
            "BW_SERVER_URL must be a pure HTTPS origin without path segments",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(CoreError::validation(
            "invalid_bitwarden_server_url",
            "BW_SERVER_URL must not contain query parameters or fragments",
        ));
    }
    Ok(parsed)
}

/// Validate an outbound OpenAPI / Managed Connector URL against SSRF (`Requirement 9.2`):
/// Rejects loopback, RFC1918, link-local / cloud metadata (`169.254.169.254`), and `.local`
/// unless `allow_private_endpoint` (`MCP_ALLOW_PRIVATE_ENDPOINT`) is explicitly true.
pub fn validate_ssrf_safe_url(raw: &str, allow_private_endpoint: bool) -> Result<Url, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation("invalid_endpoint_url", format!("Invalid outbound URL: {e}"))
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(CoreError::validation(
            "invalid_endpoint_url",
            format!("Unsupported scheme '{}'", parsed.scheme()),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CoreError::validation(
            "invalid_endpoint_url",
            "Outbound URL must not embed credentials",
        ));
    }
    if !allow_private_endpoint {
        if is_lan_or_local_host(&parsed) {
            return Err(CoreError::forbidden(
                "ssrf_private_endpoint_blocked",
                "Private, loopback, link-local, or local network endpoints are blocked by SSRF policy",
            ));
        }
        if parsed.scheme() != "https" {
            return Err(CoreError::validation(
                "https_required",
                "Public OpenAPI/MCP endpoints must use HTTPS when private endpoints are disabled",
            ));
        }
    }
    Ok(parsed)
}

/// Async SSRF validation with real DNS resolution (`tokio::net::lookup_host`) (`P1-4`).
/// Rejects any domain whose resolved IP set contains loopback, RFC1918 private, link-local,
/// cloud metadata (`169.254.169.254`), or Tailscale/CGNAT addresses unless `allow_private_endpoint` is true.
/// Returns the validated `Url` and resolved `SocketAddr` list for optional IP pinning.
pub async fn validate_ssrf_safe_url_with_dns(
    raw: &str,
    allow_private_endpoint: bool,
) -> Result<(Url, Vec<SocketAddr>), CoreError> {
    let parsed = validate_ssrf_safe_url(raw, allow_private_endpoint)?;
    let host = parsed.host_str().ok_or_else(|| {
        CoreError::validation("invalid_endpoint_url", "Outbound URL is missing host")
    })?;
    let port = parsed.port_or_known_default().unwrap_or(443);

    // Literal IP hosts need no DNS lookup
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !allow_private_endpoint && is_private_or_lan_ip(ip) {
            return Err(CoreError::forbidden(
                "ssrf_private_endpoint_blocked",
                "Private, loopback, or link-local IP addresses are blocked by SSRF policy",
            ));
        }
        return Ok((parsed, vec![SocketAddr::new(ip, port)]));
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| {
            CoreError::unavailable(
                "ssrf_dns_resolution_failed",
                format!("Failed resolving outbound host '{host}': {e}"),
            )
        })?
        .collect();

    if addrs.is_empty() {
        return Err(CoreError::unavailable(
            "ssrf_dns_resolution_failed",
            format!("Outbound host '{host}' resolved to zero IP addresses"),
        ));
    }

    if !allow_private_endpoint {
        for addr in &addrs {
            if is_private_or_lan_ip(addr.ip()) {
                return Err(CoreError::forbidden(
                    "ssrf_private_endpoint_blocked",
                    format!(
                        "Outbound host '{host}' resolved to private/internal IP {}; blocked by SSRF DNS guard",
                        addr.ip()
                    ),
                ));
            }
        }
    }

    Ok((parsed, addrs))
}

/// Strictly enforce WeChat iLink domain allowlist (`https://*.weixin.qq.com`, zero redirects,
/// no embedded credentials or fragments).
pub fn validate_wechat_ilink_url(raw: &str) -> Result<Url, CoreError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation("invalid_wechat_url", format!("Invalid WeChat URL: {e}"))
    })?;
    if parsed.scheme() != "https" {
        return Err(CoreError::forbidden(
            "wechat_domain_not_allowed",
            "WeChat iLink strictly requires HTTPS",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return Err(CoreError::forbidden(
            "wechat_domain_not_allowed",
            "WeChat iLink URL must not contain credentials or fragments",
        ));
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if host != "weixin.qq.com" && !host.ends_with(".weixin.qq.com") {
        return Err(CoreError::forbidden(
            "wechat_domain_not_allowed",
            format!("WeChat iLink only allows https://*.weixin.qq.com; rejected '{host}'"),
        ));
    }
    Ok(parsed)
}

/// Strictly check whether `raw` is a plaintext `http://` loopback simulator URL (`localhost`,
/// `127.0.0.0/8`, or `[::1]`) with no embedded credentials. Rejects prefix spoofing such as
/// `http://localhost.evil.com`, `http://127.0.0.1.nip.io`, or `http://localhost@169.254.169.254`.
pub fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    match parsed.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Validate a bare WeChat iLink `redirect_host` (pure hostname, no userinfo/path/query/fragment)
/// and return its normalized `https://<host>` base URL.
pub fn validate_wechat_redirect_host(host: &str) -> Result<String, CoreError> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(CoreError::forbidden(
            "wechat_domain_not_allowed",
            "Invalid WeChat iLink redirect host",
        ));
    }
    let candidate = format!("https://{trimmed}");
    let parsed = validate_wechat_ilink_url(&candidate)?;
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_lan_http_bitwarden_origin_ssrf_and_wechat_domains() {
        assert!(validate_self_hosted_endpoint("https://nas.example.com/dav", true).is_ok());
        assert!(validate_self_hosted_endpoint("http://192.168.1.50:5005/dav", true).is_ok());
        assert!(validate_self_hosted_endpoint("http://100.88.1.2:6806", true).is_ok());
        assert!(validate_self_hosted_endpoint("http://homeassistant.local:8123", true).is_ok());
        assert!(validate_self_hosted_endpoint("http://public.example.com/dav", true).is_err());

        assert!(validate_bitwarden_server_origin("https://vault.example.com").is_ok());
        assert!(validate_bitwarden_server_origin("https://vault.example.com:8443/").is_ok());
        assert!(validate_bitwarden_server_origin("http://127.0.0.1:8080").is_err());
        assert!(validate_bitwarden_server_origin("https://vault.example.com/subpath").is_err());
        assert!(validate_bitwarden_server_origin("https://vault.example.com?x=1").is_err());

        assert!(validate_ssrf_safe_url("https://api.stripe.com/v1/charges", false).is_ok());
        assert!(validate_ssrf_safe_url("http://169.254.169.254/latest/meta-data", false).is_err());
        assert!(validate_ssrf_safe_url("http://127.0.0.1:8080/admin", false).is_err());
        assert!(validate_ssrf_safe_url("http://127.0.0.1:8080/admin", true).is_ok());

        assert!(validate_wechat_ilink_url("https://ilinkai.weixin.qq.com/ilink/bot").is_ok());
        assert!(validate_wechat_ilink_url("https://evil.weixin.qq.com.attacker.test/").is_err());
        assert!(validate_wechat_ilink_url("https://user@ilinkai.weixin.qq.com/").is_err());
        assert!(validate_wechat_ilink_url("http://ilinkai.weixin.qq.com/").is_err());

        assert!(is_loopback_http_url("http://127.0.0.1:8080"));
        assert!(is_loopback_http_url("http://localhost:9000/base"));
        assert!(is_loopback_http_url("http://[::1]:8080"));
        assert!(!is_loopback_http_url("http://localhost.attacker.com"));
        assert!(!is_loopback_http_url("http://127.0.0.1.nip.io"));
        assert!(!is_loopback_http_url("http://localhost@169.254.169.254"));
        assert!(!is_loopback_http_url("https://127.0.0.1:8080"));

        assert_eq!(
            validate_wechat_redirect_host("ilink2.weixin.qq.com").unwrap(),
            "https://ilink2.weixin.qq.com"
        );
        assert!(validate_wechat_redirect_host("evil@ilinkai.weixin.qq.com/x").is_err());
        assert!(validate_wechat_redirect_host("evil.example.com").is_err());
    }
}
