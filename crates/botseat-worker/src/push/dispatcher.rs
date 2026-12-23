//! Outbox-backed push notification dispatcher (`FOR UPDATE SKIP LOCKED`) with desktop online
//! suppression, `final_only` holding/release, invalid-token auto-disable, and exponential retry.

use std::sync::Arc;

use botseat_core::enums::PushPlatform;
use botseat_db::DbError;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::push::apns::{ApnsClient, ApnsEnvironment, ApnsNotification};
use crate::push::fcm::{FcmClient, FcmNotification};
use crate::push::{
    MAX_PUSH_DELIVERY_ATTEMPTS, NotificationRouting, PushError, PushOutboxPayload,
    retry_backoff_secs, suppress_mobile_notification,
};

/// Summary of one `PushNotificationDispatcher::drain` pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DrainReport {
    pub claimed: usize,
    pub delivered: usize,
    pub suppressed: usize,
    pub held: usize,
    pub failed_retryable: usize,
    pub disabled_devices: usize,
}

#[derive(Debug)]
struct ClaimedOutboxRow {
    id: Uuid,
    payload: Value,
    attempts: i32,
}

#[derive(Debug)]
struct ActiveDeviceRow {
    id: Uuid,
    platform: PushPlatform,
    token: String,
    apns_environment: Option<String>,
    apns_topic: Option<String>,
}

/// Dispatches `outbox_deliveries` rows with `topic = 'push.notification'` through APNs/FCM.
#[derive(Clone)]
pub struct PushNotificationDispatcher {
    pool: PgPool,
    apns: Option<Arc<ApnsClient>>,
    fcm: Option<Arc<FcmClient>>,
}

impl PushNotificationDispatcher {
    pub fn new(pool: PgPool, apns: Option<Arc<ApnsClient>>, fcm: Option<Arc<FcmClient>>) -> Self {
        Self { pool, apns, fcm }
    }

    /// Claim up to 100 eligible `push.notification` outbox rows (`FOR UPDATE SKIP LOCKED`)
    /// and deliver them strictly outside the database transaction.
    pub async fn drain(&self) -> Result<DrainReport, DbError> {
        let claimed = self.claim_batch(100).await?;
        let mut report = DrainReport {
            claimed: claimed.len(),
            ..DrainReport::default()
        };

        for row in claimed {
            let parsed: PushOutboxPayload = match serde_json::from_value(row.payload.clone()) {
                Ok(p) => p,
                Err(e) => {
                    warn!(delivery_id = %row.id, error = %e, "Malformed push outbox payload; retiring");
                    self.mark_delivered(row.id).await?;
                    continue;
                }
            };

            let now = Utc::now();
            let routing = compute_notification_routing(&self.pool, &parsed.user_id, now).await?;

            // Hold non-final progress messages when user chose `final_only`.
            if parsed.kind == "message"
                && !parsed.is_final
                && routing.bot_message_level == "final_only"
            {
                self.mark_held_not_final(row.id).await?;
                report.held += 1;
                continue;
            }

            let devices = self
                .load_eligible_devices(
                    &parsed.user_id,
                    parsed.device_id,
                    parsed.installation_id.as_deref(),
                )
                .await?;
            if devices.is_empty() {
                self.mark_delivered(row.id).await?;
                continue;
            }

            let badge = compute_unread_badge_count(&self.pool).await?;
            let is_badge_sync = parsed.kind == "badge-sync";
            let plain_body = prepare_push_body(parsed.body.as_deref());

            let mut any_transient_error: Option<String> = None;
            let mut any_sent = false;
            let mut any_suppressed = false;

            for device in devices {
                if !is_badge_sync && suppress_mobile_notification(&routing, device.platform, now) {
                    debug!(
                        delivery_id = %row.id,
                        device_id = %device.id,
                        "Suppressing mobile push because desktop is foreground-active"
                    );
                    any_suppressed = true;
                    continue;
                }

                let send_res = match device.platform {
                    PushPlatform::Ios => match &self.apns {
                        Some(apns) => {
                            apns.send(&ApnsNotification {
                                device_token: device.token.clone(),
                                environment: ApnsEnvironment::parse(
                                    device.apns_environment.as_deref(),
                                ),
                                topic: device.apns_topic.clone(),
                                title: parsed.title.clone(),
                                body: plain_body.clone(),
                                badge,
                                silent_badge_sync: is_badge_sync,
                                extra: parsed.data.clone(),
                            })
                            .await
                        }
                        None => Err(PushError::NotConfigured("APNs not configured".to_owned())),
                    },
                    PushPlatform::Android => match &self.fcm {
                        Some(fcm) => {
                            fcm.send(&FcmNotification {
                                device_token: device.token.clone(),
                                title: parsed.title.clone(),
                                body: plain_body.clone(),
                                badge,
                                silent_badge_sync: is_badge_sync,
                                data: parsed.data.clone(),
                            })
                            .await
                        }
                        None => Err(PushError::NotConfigured("FCM not configured".to_owned())),
                    },
                };

                match send_res {
                    Ok(()) => {
                        any_sent = true;
                    }
                    Err(PushError::InvalidToken { reason }) => {
                        warn!(
                            device_id = %device.id,
                            reason = %reason,
                            "Disabling permanently invalid push device token"
                        );
                        self.disable_device(device.id).await?;
                        report.disabled_devices += 1;
                    }
                    Err(PushError::NotConfigured(msg)) => {
                        debug!(device_id = %device.id, "{msg}");
                    }
                    Err(e) => {
                        any_transient_error = Some(e.to_string());
                    }
                }
            }

            if let Some(err_msg) = any_transient_error {
                let backoff = retry_backoff_secs(row.attempts);
                self.mark_failed_retry(row.id, &err_msg, backoff).await?;
                report.failed_retryable += 1;
            } else {
                self.mark_delivered(row.id).await?;
                if any_sent {
                    report.delivered += 1;
                } else if any_suppressed {
                    report.suppressed += 1;
                }
            }
        }

        Ok(report)
    }

    /// Reset any `outbox_deliveries` rows stuck in `status = 'delivering'` past their
    /// delivery lease (`available_at <= now()` or `created_at < now() - stale_secs` when lease
    /// was not bumped) back to `pending` (or `failed` if `attempts >= MAX_PUSH_DELIVERY_ATTEMPTS`).
    pub async fn recover_stale_delivering(&self, stale_secs: i64) -> Result<u64, DbError> {
        let secs = stale_secs.max(1) as f64;
        let res = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = CASE
                    WHEN attempts < $1 THEN 'pending'
                    ELSE 'failed'
                END,
                available_at = now(),
                last_error = COALESCE(last_error, 'recovered stale delivering outbox row after crash')
            WHERE topic = 'push.notification'
              AND status = 'delivering'
              AND (
                  available_at <= now()
                  OR created_at < now() - make_interval(secs => $2)
              )
            "#,
        )
        .bind(MAX_PUSH_DELIVERY_ATTEMPTS)
        .bind(secs)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Release `final_only` held push notifications for a settled run or channel so the next
    /// `drain()` pass delivers them immediately.
    pub async fn release_held_for_run(&self, run_id: Uuid) -> Result<u64, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET payload = jsonb_set(payload - 'held', '{isFinal}', 'true'::jsonb),
                status = 'pending',
                available_at = now()
            WHERE topic = 'push.notification'
              AND status = 'pending'
              AND payload->>'held' = 'not_final'
              AND payload->>'runId' = $1
            "#,
        )
        .bind(run_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    async fn claim_batch(&self, limit: i64) -> Result<Vec<ClaimedOutboxRow>, DbError> {
        let mut tx = self.pool.begin().await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM outbox_deliveries
            WHERE topic = 'push.notification'
              AND status IN ('pending', 'failed')
              AND attempts < $1
              AND available_at <= now()
            ORDER BY available_at ASC, created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(MAX_PUSH_DELIVERY_ATTEMPTS)
        .bind(limit.clamp(1, 100))
        .fetch_all(&mut *tx)
        .await?;

        if ids.is_empty() {
            tx.commit().await?;
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'delivering',
                attempts = attempts + 1,
                available_at = now() + interval '60 seconds'
            WHERE id = ANY($1)
            RETURNING id, payload, attempts
            "#,
        )
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;

        tx.commit().await?;

        rows.iter()
            .map(|r| -> Result<ClaimedOutboxRow, DbError> {
                Ok(ClaimedOutboxRow {
                    id: r.try_get("id")?,
                    payload: r.try_get("payload")?,
                    attempts: r.try_get("attempts")?,
                })
            })
            .collect()
    }

    async fn load_eligible_devices(
        &self,
        user_id: &str,
        device_id: Option<Uuid>,
        installation_id: Option<&str>,
    ) -> Result<Vec<ActiveDeviceRow>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT pd.id, pd.platform, pd.token, pd.apns_environment, pd.apns_topic
            FROM push_devices pd
            LEFT JOIN sessions s ON s.id = pd.auth_session_id
            WHERE pd.user_id = $1
              AND pd.active = true
              AND ($2::uuid IS NULL OR pd.id = $2)
              AND ($3::text IS NULL OR pd.installation_id = $3)
              AND (
                  pd.auth_required = false
                  OR pd.auth_session_id IS NULL
                  OR (s.id IS NOT NULL AND s.revoked_at IS NULL AND s.expires_at > now())
              )
            ORDER BY pd.updated_at DESC
            "#,
        )
        .bind(user_id)
        .bind(device_id)
        .bind(installation_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<ActiveDeviceRow, DbError> {
                let platform: PushPlatform = r.try_get::<String, _>("platform")?.parse()?;
                Ok(ActiveDeviceRow {
                    id: r.try_get("id")?,
                    platform,
                    token: r.try_get("token")?,
                    apns_environment: r.try_get("apns_environment")?,
                    apns_topic: r.try_get("apns_topic")?,
                })
            })
            .collect()
    }

    async fn disable_device(&self, device_id: Uuid) -> Result<(), DbError> {
        sqlx::query("UPDATE push_devices SET active = false, updated_at = now() WHERE id = $1")
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn mark_delivered(&self, id: Uuid) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE outbox_deliveries SET status = 'delivered', delivered_at = now(), last_error = NULL WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_held_not_final(&self, id: Uuid) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'pending',
                attempts = GREATEST(0, attempts - 1),
                payload = jsonb_set(payload, '{held}', '"not_final"'::jsonb),
                available_at = now() + interval '15 seconds'
            WHERE id = $1
            "#,
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_failed_retry(
        &self,
        id: Uuid,
        error: &str,
        backoff_secs: i64,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'failed',
                last_error = $2,
                available_at = now() + make_interval(secs => $3)
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(error)
        .bind(backoff_secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Compute `NotificationRouting` from `system_settings` (`notification_preferences`) and
/// active per-client leases in `notification_presences`.
pub async fn compute_notification_routing(
    pool: &PgPool,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<NotificationRouting, DbError> {
    let mut routing = NotificationRouting::default_at(now);

    if let Some(val) = sqlx::query_scalar::<_, Value>(
        "SELECT value FROM system_settings WHERE namespace = 'notification_preferences'",
    )
    .fetch_optional(pool)
    .await?
    {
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
    .fetch_all(pool)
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

/// Compute total unread notification badge count across unmuted, non-archived channels.
pub async fn compute_unread_badge_count(pool: &PgPool) -> Result<i64, DbError> {
    let count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint
        FROM channel_notifications cn
        INNER JOIN channels c ON c.id = cn.channel_id
        LEFT JOIN channel_read_states crs ON crs.channel_id = cn.channel_id
        WHERE cn.revoked = false
          AND c.archived_at IS NULL
          AND c.notifications_muted = false
          AND cn.sequence > GREATEST(
              COALESCE(crs.last_read_notification_sequence, 0),
              c.muted_through_notification_seq
          )
        "#,
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}

fn prepare_push_body(body: Option<&str>) -> Option<String> {
    body.map(botseat_core::chat::render_plain_fallback)
}

#[cfg(test)]
mod tests {
    use super::prepare_push_body;

    #[test]
    fn push_body_degrades_rich_blocks_before_delivery() {
        let raw = "周报：\n```chart\n{\"type\":\"hbar\",\"title\":\"内存\",\"unit\":\"GB\",\"data\":[{\"label\":\"Mac Studio\",\"value\":192}]}\n```\n```html-preview\n<div>card</div>\n```";
        let out = prepare_push_body(Some(raw)).expect("push body");
        assert!(out.contains("Mac Studio：192 GB"), "got: {out}");
        assert!(out.contains("[HTML 内容，请在 BotSeat 中查看]"));
        assert!(!out.contains("```chart"));
        assert!(!out.contains("```html-preview"));
        assert_eq!(prepare_push_body(None), None);
    }
}
