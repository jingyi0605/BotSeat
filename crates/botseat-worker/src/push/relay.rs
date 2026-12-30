//! HTTP client for the BotSeat push relay (`services/push-relay`, protocol v1).

use std::time::Duration;

use botseat_core::push::{
    RelayPushRequest, RelayPushResponse, RelayRegisterRequest, RelayRegisterResponse,
};
use reqwest::StatusCode;

/// Relay call failures.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RelayError {
    /// `401 invalid_instance` — credential must be discarded and re-registered.
    #[error("relay rejected instance credential")]
    InvalidInstance,
    /// `403 instance_banned` / `412 terms_not_accepted` / other permanent 4xx.
    #[error("relay refused request: {0}")]
    Refused(String),
    /// Network error, timeout, 429 or 5xx.
    #[error("relay unavailable: {0}")]
    Unavailable(String),
}

/// Thin reqwest wrapper for `POST /v1/instances` and `POST /v1/push`.
#[derive(Clone)]
pub struct RelayClient {
    http: reqwest::Client,
}

impl Default for RelayClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RelayClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self { http }
    }

    pub async fn register(
        &self,
        base_url: &str,
        accepted_terms_version: u32,
    ) -> Result<RelayRegisterResponse, RelayError> {
        let resp = self
            .http
            .post(format!("{}/v1/instances", base_url.trim_end_matches('/')))
            .json(&RelayRegisterRequest {
                accepted_terms_version,
                client: "botseat-server".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            })
            .send()
            .await
            .map_err(|e| RelayError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            return resp
                .json()
                .await
                .map_err(|e| RelayError::Unavailable(format!("invalid relay response: {e}")));
        }
        Err(classify_error(
            status,
            resp.text().await.unwrap_or_default(),
        ))
    }

    pub async fn push(
        &self,
        base_url: &str,
        instance_token: &str,
        req: &RelayPushRequest,
    ) -> Result<RelayPushResponse, RelayError> {
        let resp = self
            .http
            .post(format!("{}/v1/push", base_url.trim_end_matches('/')))
            .bearer_auth(instance_token)
            .json(req)
            .send()
            .await
            .map_err(|e| RelayError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            return resp
                .json()
                .await
                .map_err(|e| RelayError::Unavailable(format!("invalid relay response: {e}")));
        }
        Err(classify_error(
            status,
            resp.text().await.unwrap_or_default(),
        ))
    }
}

fn classify_error(status: StatusCode, body: String) -> RelayError {
    let code = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
        .unwrap_or_else(|| format!("http_{}", status.as_u16()));
    if status == StatusCode::UNAUTHORIZED {
        RelayError::InvalidInstance
    } else if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        RelayError::Unavailable(code)
    } else {
        RelayError::Refused(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_relay_errors() {
        assert_eq!(
            classify_error(StatusCode::UNAUTHORIZED, String::new()),
            RelayError::InvalidInstance
        );
        assert_eq!(
            classify_error(
                StatusCode::PRECONDITION_FAILED,
                r#"{"error":"terms_not_accepted"}"#.into()
            ),
            RelayError::Refused("terms_not_accepted".into())
        );
        assert!(matches!(
            classify_error(StatusCode::BAD_GATEWAY, String::new()),
            RelayError::Unavailable(_)
        ));
        assert!(matches!(
            classify_error(StatusCode::TOO_MANY_REQUESTS, String::new()),
            RelayError::Unavailable(_)
        ));
    }
}
