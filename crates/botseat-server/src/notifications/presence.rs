//! Per-client lock-free `notification_presences` lease calculation and `NotificationRouting`
//! aggregation (`MAC_NOTIFICATION_IDLE_SECONDS = 300s`, `TTL = 60s`).

use botseat_db::DbError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};

/// Desktop idle threshold in seconds beyond which desktop is no longer considered active.
pub const MAC_NOTIFICATION_IDLE_SECONDS: f64 = 300.0;
/// Maximum presence lease duration in milliseconds (60 seconds).
pub const PRESENCE_MAX_TTL_MS: i64 = 60_000;

/// Aggregated notification routing snapshot returned to clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRouting {
    pub desktop_enabled: bool,
    pub only_when_unfocused: bool,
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
            desktop_enabled: true,
            only_when_unfocused: true,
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

/// Compute lease lifetime in milliseconds according to Spec 004 §2.3.4:
/// - `active = false` -> `0`
/// - `ios` / `android` -> `60_000`
/// - `macos` / `windows` -> `clamp(0, 60_000, (300 - idle_seconds) * 1000)`
pub fn notification_presence_lifetime_ms(
    platform: &str,
    active: bool,
    idle_seconds: Option<f64>,
) -> i64 {
    if !active {
        return 0;
    }
    match platform {
        "ios" | "android" => PRESENCE_MAX_TTL_MS,
        "macos" | "windows" => {
            let idle = idle_seconds.unwrap_or(0.0).max(0.0);
            let remaining_ms = ((MAC_NOTIFICATION_IDLE_SECONDS - idle) * 1000.0).round() as i64;
            remaining_ms.clamp(0, PRESENCE_MAX_TTL_MS)
        }
        _ => 0,
    }
}

/// Compute `NotificationRouting` on a `PgPool`.
pub async fn compute_notification_routing(
    pool: &PgPool,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<NotificationRouting, DbError> {
    let mut tx = pool.begin().await?;
    let routing = compute_notification_routing_in_tx(&mut tx, user_id, now).await?;
    tx.commit().await?;
    Ok(routing)
}

/// Compute `NotificationRouting` inside an existing transaction (used by `client-bootstrap`
/// and `notification-state` REPEATABLE READ snapshots).
pub async fn compute_notification_routing_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<NotificationRouting, DbError> {
    let mut routing = NotificationRouting::default_at(now);

    if let Some(val) =
        sqlx::query_scalar::<_, Value>("SELECT value FROM account_preferences WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&mut **tx)
            .await?
    {
        routing.desktop_enabled = val["desktopEnabled"].as_bool().unwrap_or(true);
        routing.only_when_unfocused = val["onlyWhenUnfocused"].as_bool().unwrap_or(true);
        if let Some(smart) = val.get("smartEnabled").and_then(Value::as_bool) {
            routing.smart_enabled = smart;
        }
        if let Some(level) = val.get("botMessageLevel").and_then(Value::as_str)
            && matches!(level, "every_message" | "final_only")
        {
            routing.bot_message_level = level.to_owned();
        }
    }

    let rows = sqlx::query(
        r#"
        SELECT platform, MAX(expires_at) AS max_expires
        FROM notification_presences
        WHERE user_id = $1
          AND active = true
          AND expires_at > $2
        GROUP BY platform
        "#,
    )
    .bind(user_id)
    .bind(now)
    .fetch_all(&mut **tx)
    .await?;

    for row in rows {
        let platform: String = row.try_get("platform")?;
        let max_expires: Option<DateTime<Utc>> = row.try_get("max_expires")?;
        match platform.as_str() {
            "ios" => routing.ios_active_until = max_expires,
            "android" => routing.android_active_until = max_expires,
            "macos" => routing.mac_active_until = max_expires,
            "windows" => routing.windows_active_until = max_expires,
            _ => {}
        }
    }

    Ok(routing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_desktop_and_mobile_presence_lifetimes() {
        assert_eq!(notification_presence_lifetime_ms("ios", true, None), 60_000);
        assert_eq!(notification_presence_lifetime_ms("ios", false, None), 0);
        assert_eq!(
            notification_presence_lifetime_ms("macos", true, Some(0.0)),
            60_000
        );
        assert_eq!(
            notification_presence_lifetime_ms("macos", true, Some(270.0)),
            30_000
        );
        assert_eq!(
            notification_presence_lifetime_ms("windows", true, Some(300.0)),
            0
        );
        assert_eq!(
            notification_presence_lifetime_ms("windows", true, Some(450.0)),
            0
        );
    }
}
