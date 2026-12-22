//! Constant-time verification of `BOTSEAT_CONTROL_TOKEN` for `/api/internal/*` routes.

use axum::http::HeaderMap;
use subtle::ConstantTimeEq;

use crate::error::{ApiError, ApiResult};

/// Extract `Authorization: Bearer <token>` and verify it in constant time against `expected`.
/// Fails closed (`401 unauthorized`) whenever `expected` is `None` or empty.
pub fn verify_control_token(headers: &HeaderMap, expected: Option<&str>) -> ApiResult<()> {
    let Some(expected_tok) = expected.filter(|s| !s.is_empty()) else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Internal control token is not configured",
        ));
    };

    let raw = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    let candidate = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .unwrap_or_default();

    if candidate.len() != expected_tok.len() {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Missing or invalid internal control token",
        ));
    }

    let eq: bool = candidate.as_bytes().ct_eq(expected_tok.as_bytes()).into();
    if !eq {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Missing or invalid internal control token",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn verifies_control_token_in_constant_time_and_fails_closed_when_unset() {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer secret-token-123"),
        );
        assert!(verify_control_token(&headers, Some("secret-token-123")).is_ok());
        assert!(verify_control_token(&headers, Some("secret-token-124")).is_err());
        assert!(verify_control_token(&headers, Some("short")).is_err());
        assert!(verify_control_token(&headers, None).is_err());
        assert!(verify_control_token(&headers, Some("")).is_err());
        assert!(verify_control_token(&HeaderMap::new(), Some("secret-token-123")).is_err());
    }
}
