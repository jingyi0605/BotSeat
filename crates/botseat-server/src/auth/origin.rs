//! Origin verification, trusted proxy client IP extraction, and sliding-window login rate limiter
//! (3 attempts per 10 seconds per client IP).

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

use crate::auth_request::should_trust_forwarded_headers;
use crate::config::ServerConfig;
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
    let proxy_trusted = should_trust_forwarded_headers(headers, peer_ip, config);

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

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::path::PathBuf;

    use axum::http::{HeaderValue, header};

    use super::*;
    use crate::auth_request::validate_effective_origin;

    #[test]
    fn enforces_origin_and_rate_limit() {
        let cfg = ServerConfig::for_tests(PathBuf::from("/tmp"));
        let local_peer = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        ok_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8787"),
        );
        assert!(validate_effective_origin(&ok_headers, local_peer, &cfg).is_ok());

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8787"));
        bad_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.attacker.example"),
        );
        assert!(validate_effective_origin(&bad_headers, local_peer, &cfg).is_err());

        let limiter = LoginRateLimiter::new();
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_ok());
        assert!(limiter.check_and_record("10.0.0.1").is_err());
        assert!(limiter.check_and_record("10.0.0.2").is_ok());
    }
}
