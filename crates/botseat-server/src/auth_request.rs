//! Effective request origin resolution & anti-spoofing proxy verification (`Spec 012` Task 6.1, `FP-089`).
//!
//! Strictly follows Spec 012 §3.3.7:
//! - Always strips/ignores any client-forged internal header `x-botseat-server-origin`.
//! - Trusts `X-Forwarded-Proto` + `X-Forwarded-Host` ONLY when:
//!   1. `x-botseat-proxy` matches `BOTSEAT_PROXY_SECRET` in constant time (`subtle::ConstantTimeEq`), OR
//!   2. `BOTSEAT_ACCESS_MODE` is `proxy` or `tailscale` AND the direct peer IP is private/loopback.
//! - Direct connections ignore `X-Forwarded-*` headers completely and compute origin from `Host`.
//! - Cross-site `Origin` headers on login return `403 Forbidden` (`invalid_origin`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use axum::http::{HeaderMap, header};
use subtle::ConstantTimeEq;
use url::Url;

use crate::config::{AccessMode, ServerConfig};
use crate::error::{ApiError, ApiResult};

pub const INTERNAL_SERVER_ORIGIN_HEADER: &str = "x-botseat-server-origin";
pub const CADDY_PROXY_SECRET_HEADER: &str = "x-botseat-proxy";
/// Minimum required length for `BOTSEAT_PROXY_SECRET` (`Spec 012 §3.2.7`).
pub const MIN_PROXY_SECRET_LEN: usize = 32;

/// Unconditionally removes any client-forged internal `x-botseat-server-origin` header.
pub fn strip_forged_internal_headers(headers: &mut HeaderMap) {
    headers.remove(INTERNAL_SERVER_ORIGIN_HEADER);
}

/// Returns `true` when `ip` belongs to a loopback, RFC1918 private, link-local,
/// CGNAT (`100.64.0.0/10`, including Tailscale `100.x`), or IPv6 ULA/loopback range.
pub fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_loopback_v4(v4),
        IpAddr::V6(v6) => is_private_or_loopback_v6(v6),
    }
}

fn is_private_or_loopback_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
}

fn is_private_or_loopback_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_private_or_loopback_v4(mapped);
    }
    let segs = ip.segments();
    ip.is_loopback() || (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfe80
}

/// Verifies `x-botseat-proxy` against `BOTSEAT_PROXY_SECRET` (len >= 32) in constant time.
pub fn verify_caddy_proxy_header(headers: &HeaderMap, expected_secret: Option<&str>) -> bool {
    let Some(secret) = expected_secret
        .map(str::trim)
        .filter(|s| s.len() >= MIN_PROXY_SECRET_LEN)
    else {
        return false;
    };
    let Some(incoming) = headers
        .get(CADDY_PROXY_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    else {
        return false;
    };
    if incoming.len() != secret.len() {
        return false;
    }
    bool::from(incoming.as_bytes().ct_eq(secret.as_bytes()))
}

/// Determines whether `X-Forwarded-Proto` / `X-Forwarded-Host` from this request may be trusted.
/// Fails closed (`false`) when `peer_ip` is unavailable unless verified via `x-botseat-proxy`.
pub fn should_trust_forwarded_headers(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    config: &ServerConfig,
) -> bool {
    if verify_caddy_proxy_header(headers, config.proxy_secret.as_deref()) {
        return true;
    }
    if matches!(
        config.access_mode,
        AccessMode::Proxy | AccessMode::Tailscale
    ) {
        return match peer_ip {
            Some(ip) => is_private_or_loopback_ip(ip),
            None => false,
        };
    }
    false
}

fn first_header_token<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn canonicalize_origin(scheme: &str, host: &str) -> Option<String> {
    let lower_scheme = scheme.trim().to_ascii_lowercase();
    if lower_scheme != "http" && lower_scheme != "https" {
        return None;
    }
    let candidate = format!("{lower_scheme}://{}", host.trim());
    let parsed = Url::parse(&candidate).ok()?;
    let h = parsed.host_str()?.to_ascii_lowercase();
    let default_port = if lower_scheme == "https" { 443 } else { 80 };
    match parsed.port() {
        Some(p) if p != default_port => Some(format!("{lower_scheme}://{h}:{p}")),
        _ => Some(format!("{lower_scheme}://{h}")),
    }
}

fn public_url_is_https(config: &ServerConfig) -> bool {
    config
        .public_url
        .as_deref()
        .and_then(|raw| Url::parse(raw.trim()).ok())
        .is_some_and(|u| u.scheme().eq_ignore_ascii_case("https"))
}

/// Computes the canonical `effectiveOrigin` for an incoming HTTP request (`Spec 012 §3.3.7`).
/// Never reads client-forged `x-botseat-server-origin`.
pub fn resolve_request_origin(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    config: &ServerConfig,
) -> Option<String> {
    let trusted_proxy = should_trust_forwarded_headers(headers, peer_ip, config);

    let scheme = if trusted_proxy {
        first_header_token(headers, "x-forwarded-proto")
            .filter(|p| p.eq_ignore_ascii_case("http") || p.eq_ignore_ascii_case("https"))
            .unwrap_or(if config.cookie_secure || public_url_is_https(config) {
                "https"
            } else {
                "http"
            })
    } else if config.cookie_secure {
        "https"
    } else {
        "http"
    };

    let host = if trusted_proxy {
        first_header_token(headers, "x-forwarded-host").or_else(|| {
            headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
        })
    } else {
        headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    }?;

    canonicalize_origin(scheme, host)
}

/// Returns `true` when `origin` belongs to a native desktop/mobile WebView runtime:
/// `tauri://*`, `capacitor://*`, `http://tauri.localhost`, or `https://tauri.localhost`.
pub fn is_native_app_origin(origin: &str) -> bool {
    let Ok(parsed) = Url::parse(origin.trim()) else {
        return false;
    };
    if matches!(parsed.scheme(), "tauri" | "capacitor") {
        return true;
    }
    matches!(parsed.scheme(), "http" | "https")
        && parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("tauri.localhost"))
        && parsed.port().is_none()
}

/// Returns `true` when `origin` is permitted for credentialed cross-origin API requests:
/// native desktop/mobile WebView origins, configured `BOTSEAT_TRUSTED_ORIGINS`, or the
/// canonical origin of `BOTSEAT_PUBLIC_URL`.
pub fn is_allowed_cors_origin(origin: &str, config: &ServerConfig) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return false;
    }
    if is_native_app_origin(trimmed) {
        return true;
    }
    if config
        .trusted_origins
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
    {
        return true;
    }
    if let Some(pub_url) = config.public_url.as_deref()
        && let Ok(parsed_pub) = Url::parse(pub_url.trim())
        && let Some(pub_host) = parsed_pub.host_str()
    {
        let pub_host_port = match parsed_pub.port() {
            Some(p) => format!("{pub_host}:{p}"),
            None => pub_host.to_owned(),
        };
        if let Some(pub_origin) = canonicalize_origin(parsed_pub.scheme(), &pub_host_port)
            && let Ok(parsed_origin) = Url::parse(trimmed)
            && let Some(origin_host) = parsed_origin.host_str()
        {
            let origin_host_port = match parsed_origin.port() {
                Some(p) => format!("{origin_host}:{p}"),
                None => origin_host.to_owned(),
            };
            if let Some(norm) = canonicalize_origin(parsed_origin.scheme(), &origin_host_port)
                && pub_origin.eq_ignore_ascii_case(&norm)
            {
                return true;
            }
        }
    }
    false
}

/// Validates browser `Origin` header on `POST /api/auth/login` against `effectiveOrigin`,
/// configured `BOTSEAT_TRUSTED_ORIGINS`, `BOTSEAT_PUBLIC_URL`, and native desktop schemes.
/// Cross-site requests are rejected with `403 Forbidden` (`invalid_origin`).
pub fn validate_effective_origin(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    config: &ServerConfig,
) -> ApiResult<()> {
    let Some(origin_raw) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let origin = origin_raw.trim();
    if origin.is_empty() || origin == "null" {
        return Err(ApiError::forbidden(
            "invalid_origin",
            "Untrusted or null Origin header",
        ));
    }

    if config
        .trusted_origins
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(origin))
    {
        return Ok(());
    }

    if is_native_app_origin(origin) {
        return Ok(());
    }

    let parsed = Url::parse(origin)
        .map_err(|_| ApiError::forbidden("invalid_origin", "Malformed Origin header"))?;

    let Some(origin_host) = parsed.host_str() else {
        return Err(ApiError::forbidden("invalid_origin", "Origin missing host"));
    };
    let origin_host_with_port = match parsed.port() {
        Some(p) => format!("{origin_host}:{p}"),
        None => origin_host.to_owned(),
    };
    let Some(normalized_origin) = canonicalize_origin(parsed.scheme(), &origin_host_with_port)
    else {
        return Err(ApiError::forbidden(
            "invalid_origin",
            "Unsupported Origin scheme",
        ));
    };

    // Compare against resolved effectiveOrigin (direct / verified Caddy / private-peer proxy or Tailscale)
    if let Some(effective) = resolve_request_origin(headers, peer_ip, config) {
        if effective.eq_ignore_ascii_case(&normalized_origin) {
            return Ok(());
        }
        // When behind a trusted reverse proxy that omitted `X-Forwarded-Proto` (e.g. default nginx/Caddy
        // TLS termination without forwarding proto), allow matching host+port with the Origin's scheme.
        if should_trust_forwarded_headers(headers, peer_ip, config)
            && first_header_token(headers, "x-forwarded-proto").is_none()
            && let Some(alt_effective) = canonicalize_origin(
                parsed.scheme(),
                first_header_token(headers, "x-forwarded-host")
                    .or_else(|| {
                        headers
                            .get(header::HOST)
                            .and_then(|v| v.to_str().ok())
                            .map(str::trim)
                    })
                    .unwrap_or_default(),
            )
            && alt_effective.eq_ignore_ascii_case(&normalized_origin)
        {
            return Ok(());
        }
    }

    // Also allow exact match against configured `BOTSEAT_PUBLIC_URL` origin if set
    if let Some(pub_url) = config.public_url.as_deref()
        && let Ok(parsed_pub) = Url::parse(pub_url.trim())
        && let Some(pub_host) = parsed_pub.host_str()
    {
        let pub_host_port = match parsed_pub.port() {
            Some(p) => format!("{pub_host}:{p}"),
            None => pub_host.to_owned(),
        };
        if let Some(pub_origin) = canonicalize_origin(parsed_pub.scheme(), &pub_host_port)
            && pub_origin.eq_ignore_ascii_case(&normalized_origin)
        {
            return Ok(());
        }
    }

    Err(ApiError::forbidden(
        "invalid_origin",
        "Request Origin does not match effective server Origin or trusted origins",
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::str::FromStr;

    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn direct_mode_ignores_forged_forwarded_headers_and_internal_origin_header() {
        let cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("evil.attacker.example"),
        );
        headers.insert(
            INTERNAL_SERVER_ORIGIN_HEADER,
            HeaderValue::from_static("https://evil.attacker.example"),
        );
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.attacker.example"),
        );

        strip_forged_internal_headers(&mut headers);
        assert!(headers.get(INTERNAL_SERVER_ORIGIN_HEADER).is_none());

        let effective =
            resolve_request_origin(&headers, Some(IpAddr::from_str("127.0.0.1").unwrap()), &cfg);
        assert_eq!(effective.as_deref(), Some("http://127.0.0.1:8787"));
        assert!(
            validate_effective_origin(&headers, Some(IpAddr::from_str("127.0.0.1").unwrap()), &cfg)
                .is_err()
        );
    }

    #[test]
    fn caddy_proxy_secret_and_private_peer_tailscale_trust_forwarded_origin() {
        // 1. Caddy constant-time proxy secret (>= 32 chars) in Direct mode
        const VALID_SECRET: &str = "caddy-shared-secret-2026-minimum-32-chars-ok";
        let mut caddy_cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        caddy_cfg.proxy_secret = Some(VALID_SECRET.to_owned());

        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        h.insert(
            CADDY_PROXY_SECRET_HEADER,
            HeaderValue::from_static(VALID_SECRET),
        );
        h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        h.insert(
            "x-forwarded-host",
            HeaderValue::from_static("bot.corp.example:443"),
        );
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://bot.corp.example"),
        );
        assert_eq!(
            resolve_request_origin(
                &h,
                Some(IpAddr::from_str("203.0.113.5").unwrap()),
                &caddy_cfg
            )
            .as_deref(),
            Some("https://bot.corp.example")
        );
        assert!(
            validate_effective_origin(
                &h,
                Some(IpAddr::from_str("203.0.113.5").unwrap()),
                &caddy_cfg
            )
            .is_ok()
        );

        // 1b. Proxy secret shorter than 32 chars is ignored (Spec 012 §3.2.7)
        let mut short_cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        short_cfg.proxy_secret = Some("too-short-secret".to_owned());
        let mut short_h = h.clone();
        short_h.insert(
            CADDY_PROXY_SECRET_HEADER,
            HeaderValue::from_static("too-short-secret"),
        );
        assert!(!should_trust_forwarded_headers(
            &short_h,
            Some(IpAddr::from_str("203.0.113.5").unwrap()),
            &short_cfg
        ));

        // 2. Proxy/Tailscale/HTTPS mode trusts forwarded headers ONLY from private/loopback peer
        assert_eq!(AccessMode::parse(Some("https")), AccessMode::Proxy);
        let mut ts_cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        ts_cfg.access_mode = AccessMode::Tailscale;
        let mut ts_h = HeaderMap::new();
        ts_h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        ts_h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        ts_h.insert(
            "x-forwarded-host",
            HeaderValue::from_static("mac.tailnet.ts.net"),
        );
        ts_h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://mac.tailnet.ts.net"),
        );

        // Private Tailscale/CGNAT peer 100.64.1.2 -> allowed
        assert!(
            validate_effective_origin(
                &ts_h,
                Some(IpAddr::from_str("100.64.1.2").unwrap()),
                &ts_cfg
            )
            .is_ok()
        );
        // Missing peer_ip -> fail-closed (never trust forwarded headers without peer proof)
        assert!(validate_effective_origin(&ts_h, None, &ts_cfg).is_err());
        // Public peer 8.8.8.8 spoofing X-Forwarded-Host -> rejected!
        assert!(
            validate_effective_origin(&ts_h, Some(IpAddr::from_str("8.8.8.8").unwrap()), &ts_cfg)
                .is_err()
        );

        // 3. Trusted proxy (`BOTSEAT_ACCESS_MODE=https`) omitting X-Forwarded-Proto still accepts matching HTTPS Origin
        let mut https_cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        https_cfg.access_mode = AccessMode::parse(Some("https"));
        let mut no_xfp = HeaderMap::new();
        no_xfp.insert(header::HOST, HeaderValue::from_static("bot.corp.example"));
        no_xfp.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://bot.corp.example"),
        );
        assert!(
            validate_effective_origin(
                &no_xfp,
                Some(IpAddr::from_str("172.18.0.2").unwrap()),
                &https_cfg
            )
            .is_ok()
        );
    }

    #[test]
    fn windows_and_macos_tauri_origins_allowed_for_login_and_cors() {
        let cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        for origin in [
            "http://tauri.localhost",
            "https://tauri.localhost",
            "tauri://localhost",
            "capacitor://localhost",
        ] {
            assert!(is_native_app_origin(origin), "expected native: {origin}");
            assert!(
                is_allowed_cors_origin(origin, &cfg),
                "expected cors allowed: {origin}"
            );
            let mut h = HeaderMap::new();
            h.insert(header::HOST, HeaderValue::from_static("10.255.0.83:8985"));
            h.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
            assert!(
                validate_effective_origin(&h, Some(IpAddr::from_str("10.255.0.85").unwrap()), &cfg)
                    .is_ok(),
                "expected login origin allowed: {origin}"
            );
        }

        for rejected in [
            "http://tauri.localhost:9999",
            "https://evil-tauri.localhost",
            "http://evil.example",
            "null",
        ] {
            assert!(!is_native_app_origin(rejected));
            assert!(!is_allowed_cors_origin(rejected, &cfg));
        }
    }
}
