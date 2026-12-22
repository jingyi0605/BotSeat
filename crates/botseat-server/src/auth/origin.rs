//! Origin verification, trusted proxy client IP extraction, and sliding-window login rate limiter
//! (3 attempts per 10 seconds per client IP).

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, header};
use url::Url;

use crate::config::{AccessMode, ServerConfig};
use crate::error::{ApiError, ApiResult};

const LOGIN_RATE_LIMIT_MAX_ATTEMPTS: usize = 3;
const LOGIN_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(10);

/// Sliding-window in-memory rate limiter for `POST /api/auth/login`.
#[derive(Debug, Default)]
pub struct LoginRateLimiter {
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a login attempt for `client_key` and reject with `429 rate_limited` if > 3 in 10s.
    pub fn check_and_record(&self, client_key: &str) -> ApiResult<()> {
        let now = Instant::now();
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let queue = guard.entry(client_key.to_owned()).or_default();

        while let Some(&front) = queue.front() {
            if now.duration_since(front) >= LOGIN_RATE_LIMIT_WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }

        if queue.len() >= LOGIN_RATE_LIMIT_MAX_ATTEMPTS {
            return Err(ApiError::rate_limited(
                "Too many login attempts; please wait 10 seconds and retry",
            ));
        }

        queue.push_back(now);
        Ok(())
    }

    /// Clear rate-limit history for a key after successful login or in tests.
    pub fn clear(&self, client_key: &str) {
        if let Ok(mut guard) = self.buckets.lock() {
            guard.remove(client_key);
        }
    }
}

/// Extract client IP honoring `X-Forwarded-For` / `X-Real-IP` only when proxy headers are trusted.
pub fn extract_client_ip(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    config: &ServerConfig,
) -> String {
    let proxy_trusted = matches!(
        config.access_mode,
        AccessMode::Proxy | AccessMode::Tailscale
    );

    if proxy_trusted {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
            && let Some(first) = xff
                .split(',')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return first.to_owned();
        }
        if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok())
            && !real_ip.trim().is_empty()
        {
            return real_ip.trim().to_owned();
        }
    }

    peer_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "127.0.0.1".to_owned())
}

/// Validate `Origin` header on `POST /api/auth/login` against request `Host` / forwarded host
/// and configured trusted origins. Native desktop/mobile clients without an `Origin` header are allowed.
pub fn validate_login_origin(headers: &HeaderMap, config: &ServerConfig) -> ApiResult<()> {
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

    let parsed = Url::parse(origin)
        .map_err(|_| ApiError::forbidden("invalid_origin", "Malformed Origin header"))?;

    // Allow Tauri / Capacitor / localhost desktop origins
    if matches!(parsed.scheme(), "tauri" | "capacitor") {
        return Ok(());
    }

    let origin_host = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => {
            return Err(ApiError::forbidden("invalid_origin", "Origin missing host"));
        }
    };

    let proxy_trusted = matches!(
        config.access_mode,
        AccessMode::Proxy | AccessMode::Tailscale
    );

    let expected_host = if proxy_trusted {
        headers
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()))
    } else {
        headers.get(header::HOST).and_then(|v| v.to_str().ok())
    };

    if let Some(host) = expected_host
        && host.trim().eq_ignore_ascii_case(&origin_host)
    {
        return Ok(());
    }

    // Match host without default port (e.g., Origin https://example.com vs Host example.com:443)
    if let (Some(oh), Some(host)) = (parsed.host_str(), expected_host) {
        let host_only = host.split(':').next().unwrap_or(host).trim();
        if oh.eq_ignore_ascii_case(host_only) {
            let default_port = match parsed.scheme() {
                "https" => 443,
                "http" => 80,
                _ => 0,
            };
            let host_port = host.split(':').nth(1).and_then(|p| p.parse::<u16>().ok());
            if parsed.port().unwrap_or(default_port) == host_port.unwrap_or(default_port) {
                return Ok(());
            }
        }
    }

    Err(ApiError::forbidden(
        "invalid_origin",
        "Request Origin does not match server Host or trusted origins",
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn enforces_origin_and_rate_limit() {
        let cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        ok_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8787"),
        );
        assert!(validate_login_origin(&ok_headers, &cfg).is_ok());

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        bad_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.attacker.example"),
        );
        assert!(validate_login_origin(&bad_headers, &cfg).is_err());

        let limiter = LoginRateLimiter::new();
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_err());
        assert!(limiter.check_and_record("10.0.0.2").is_ok());
    }
}
