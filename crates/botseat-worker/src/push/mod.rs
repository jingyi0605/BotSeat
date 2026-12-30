//! Push notification primitives, online presence suppression, and retry backoff helpers.

pub mod apns;
pub mod dispatcher;
pub mod fcm;
pub mod relay;
pub mod unifiedpush;

use base64::Engine as _;
use botseat_core::enums::PushPlatform;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use apns::{ApnsClient, ApnsConfig, ApnsEnvironment};
pub use dispatcher::{DrainReport, PushNotificationDispatcher};
pub use fcm::{FcmClient, FcmConfig};
pub use relay::{RelayClient, RelayError};
pub use unifiedpush::UnifiedPushClient;

/// Maximum APNs JSON payload size in bytes enforced by Apple Push Notification service.
pub const APNS_MAX_PAYLOAD_BYTES: usize = 4096;

/// Maximum retry attempts for transient push delivery failures.
pub const MAX_PUSH_DELIVERY_ATTEMPTS: i32 = 5;

/// Errors returned by APNs / FCM push providers.
#[derive(Debug, Error)]
pub enum PushError {
    #[error("push provider not configured: {0}")]
    NotConfigured(String),

    #[error("cryptographic signing error: {0}")]
    Crypto(String),

    #[error("permanent invalid device token ({reason})")]
    InvalidToken { reason: String },

    #[error("transient push transport error: {0}")]
    Transient(String),

    #[error("push permanently rejected: {0}")]
    Rejected(String),
}

impl PushError {
    pub fn is_permanent_invalid_token(&self) -> bool {
        matches!(self, Self::InvalidToken { .. })
    }
}

/// Outbox payload stored in `outbox_deliveries.payload` for `topic = 'push.notification'`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushOutboxPayload {
    pub device_id: Option<uuid::Uuid>,
    pub installation_id: Option<String>,
    pub user_id: String,
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub channel_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub muted_channel_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub run_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub is_final: bool,
    #[serde(default)]
    pub held: Option<String>,
    #[serde(default)]
    pub data: serde_json::Value,
    /// Devices still pending after a transient failure; retries only target these so devices
    /// that already received the notification are not notified twice.
    #[serde(default)]
    pub retry_device_ids: Option<Vec<uuid::Uuid>>,
}

/// Aggregated online presence and notification preference routing view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRouting {
    pub smart_enabled: bool,
    pub bot_message_level: String,
    pub server_time: DateTime<Utc>,
    pub ios_active_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub android_active_until: Option<DateTime<Utc>>,
    pub mac_active_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_active_until: Option<DateTime<Utc>>,
}

impl NotificationRouting {
    pub fn default_at(now: DateTime<Utc>) -> Self {
        Self {
            smart_enabled: true,
            bot_message_level: "every_message".to_owned(),
            server_time: now,
            ios_active_until: None,
            android_active_until: None,
            mac_active_until: None,
            windows_active_until: None,
        }
    }
}

/// Determine whether a mobile alert push should be suppressed because the user is actively
/// using BotSeat on desktop (`macos` / `windows`) while mobile is not foreground-active.
pub fn suppress_mobile_notification(
    routing: &NotificationRouting,
    platform: PushPlatform,
    now: DateTime<Utc>,
) -> bool {
    if !routing.smart_enabled {
        return false;
    }

    let mobile_active_until = match platform {
        PushPlatform::Ios => routing.ios_active_until,
        PushPlatform::Android => routing.android_active_until,
    };
    let mobile_is_active = mobile_active_until.is_some_and(|until| until > now);
    if mobile_is_active {
        return false;
    }

    [routing.mac_active_until, routing.windows_active_until]
        .into_iter()
        .flatten()
        .any(|until| until > now)
}

/// Exponential retry backoff: `min(5 min, 2^(attempts-1) * 5s)`.
pub fn retry_backoff_secs(attempts: i32) -> i64 {
    let shift = attempts.saturating_sub(1).clamp(0, 10) as u32;
    let secs = 5i64.saturating_mul(1i64 << shift);
    secs.min(300)
}

/// Extract raw DER bytes from a PEM block (`PRIVATE KEY`, `EC PRIVATE KEY`, `PUBLIC KEY`, etc.).
pub fn decode_pem_der(pem: &str) -> Result<Vec<u8>, PushError> {
    let mut b64 = String::with_capacity(pem.len());
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("-----") {
            continue;
        }
        b64.push_str(trimmed);
    }
    if b64.is_empty() {
        return Err(PushError::Crypto("empty PEM payload".to_owned()));
    }
    base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| PushError::Crypto(format!("invalid PEM base64: {e}")))
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn suppresses_mobile_when_desktop_active_and_mobile_inactive() {
        let now = Utc::now();
        let mut routing = NotificationRouting::default_at(now);
        routing.mac_active_until = Some(now + Duration::seconds(45));

        assert!(suppress_mobile_notification(
            &routing,
            PushPlatform::Ios,
            now
        ));
        assert!(suppress_mobile_notification(
            &routing,
            PushPlatform::Android,
            now
        ));

        // If iOS is also active, do not suppress iOS
        routing.ios_active_until = Some(now + Duration::seconds(30));
        assert!(!suppress_mobile_notification(
            &routing,
            PushPlatform::Ios,
            now
        ));
        assert!(suppress_mobile_notification(
            &routing,
            PushPlatform::Android,
            now
        ));

        // If smart_enabled is false, never suppress
        routing.smart_enabled = false;
        assert!(!suppress_mobile_notification(
            &routing,
            PushPlatform::Android,
            now
        ));
    }

    #[test]
    fn backoff_follows_capped_exponential_schedule() {
        assert_eq!(retry_backoff_secs(1), 5);
        assert_eq!(retry_backoff_secs(2), 10);
        assert_eq!(retry_backoff_secs(3), 20);
        assert_eq!(retry_backoff_secs(4), 40);
        assert_eq!(retry_backoff_secs(5), 80);
        assert_eq!(retry_backoff_secs(10), 300);
    }
}
