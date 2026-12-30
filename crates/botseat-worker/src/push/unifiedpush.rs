//! UnifiedPush delivery: POST the encrypted envelope straight to the device's distributor endpoint.

use std::time::Duration;

use crate::push::PushError;

/// Seconds a distributor should keep an undelivered message.
pub const UNIFIEDPUSH_TTL_SECS: u32 = 86_400;

#[derive(Clone)]
pub struct UnifiedPushClient {
    http: reqwest::Client,
}

impl Default for UnifiedPushClient {
    fn default() -> Self {
        Self::new()
    }
}

impl UnifiedPushClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self { http }
    }

    /// Deliver `body` (UTF-8 JSON) to `endpoint`.
    pub async fn send(&self, endpoint: &str, body: Vec<u8>) -> Result<(), PushError> {
        let resp = self
            .http
            .post(endpoint)
            .header("TTL", UNIFIEDPUSH_TTL_SECS.to_string())
            .header("Urgency", "high")
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| PushError::Transient(format!("UnifiedPush request failed: {e}")))?;
        classify_status(resp.status().as_u16())
    }
}

/// Map a distributor HTTP status to a delivery outcome.
pub fn classify_status(status: u16) -> Result<(), PushError> {
    match status {
        200..=299 => Ok(()),
        404 | 410 => Err(PushError::InvalidToken {
            reason: format!("unifiedpush_endpoint_gone_{status}"),
        }),
        429 | 500..=599 => Err(PushError::Transient(format!("UnifiedPush status {status}"))),
        other => Err(PushError::Rejected(format!("UnifiedPush status {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_distributor_statuses() {
        assert!(classify_status(201).is_ok());
        assert!(
            classify_status(404)
                .unwrap_err()
                .is_permanent_invalid_token()
        );
        assert!(
            classify_status(410)
                .unwrap_err()
                .is_permanent_invalid_token()
        );
        assert!(matches!(classify_status(429), Err(PushError::Transient(_))));
        assert!(matches!(classify_status(503), Err(PushError::Transient(_))));
        assert!(matches!(classify_status(400), Err(PushError::Rejected(_))));
    }
}
