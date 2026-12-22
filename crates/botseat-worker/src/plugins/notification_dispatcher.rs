//! Outbound Plugin Notification Dispatcher (`FP-074`, Requirement 8.2):
//! - Reclaims stale `delivering` items (> 120s)
//! - Enforces strict per-subscription concurrency = 1
//! - Re-validates fact validity & suppresses duplicate notifications when same-platform
//!   `external_outbound_deliveries` already `delivered` or `uncertain` (`delivered_by_conversation`)
//! - Supports `final_only` settlement hold, 5s->300s exponential backoff up to 24h (`delivery_expired`),
//!   and immediate stop on non-retryable errors or connection disconnect.

use botseat_core::CoreError;
use botseat_core::enums::{ExternalOutboundStatus, OutboxStatus, PluginConnectionStatus};
use botseat_db::Spec010PluginRepo;
use botseat_plugins::connectors::{
    NotificationChannelKind, NotificationChannelRequest, deliver_outbound_notification,
};
use botseat_plugins::notifications::{
    BotMessageNotifyLevel, NotificationCategory, NotificationSubscriptionConfig,
    PluginNotificationDeliveryInput, compute_notification_retry_at,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NotificationDispatchTickReport {
    pub reclaimed: u64,
    pub delivered: usize,
    pub suppressed_same_platform: usize,
    pub deferred_final_only: usize,
    pub rescheduled: usize,
    pub failed_permanent: usize,
}

pub struct PluginNotificationDispatcher {
    pool: PgPool,
    auth_secret: Vec<u8>,
}

impl PluginNotificationDispatcher {
    pub fn new(pool: PgPool, auth_secret: Vec<u8>) -> Self {
        Self { pool, auth_secret }
    }

    /// Run a single non-blocking dispatch scan across all ready plugin connections with enabled subscriptions.
    pub async fn run_tick(
        &self,
        now: DateTime<Utc>,
    ) -> Result<NotificationDispatchTickReport, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let mut report = NotificationDispatchTickReport {
            reclaimed: repo
                .reclaim_stale_plugin_notifications(120)
                .await
                .map_err(|e| e.to_core_error())?,
            ..Default::default()
        };

        let connections = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;

        for conn in connections {
            let sub: NotificationSubscriptionConfig = conn
                .config
                .get("notification_subscription")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            if conn.status != PluginConnectionStatus::Ready || !sub.enabled {
                if let Err(err) = repo
                    .cancel_pending_notifications_for_connection(
                        conn.id,
                        "connection_not_ready_or_disabled",
                    )
                    .await
                {
                    tracing::warn!(
                        connection_id = %conn.id,
                        error = %err,
                        "Failed cancelling pending notifications for non-ready/disabled connection"
                    );
                }
                continue;
            }

            // Strictly claim at most 1 notification per subscription (concurrency = 1)
            let Some((delivery_id, payload, attempts, created_at)) = repo
                .claim_next_plugin_notification(conn.id)
                .await
                .map_err(|e| e.to_core_error())?
            else {
                continue;
            };

            // Pre-delivery Check 1: Same-platform conversation dedup (`delivered_by_conversation`)
            if let Some(source_msg_id) = payload
                .get("sourceMessageId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                && let Ok(Some(ext_del)) = repo
                    .get_outbound_delivery_by_source_message(source_msg_id)
                    .await
            {
                match ext_del.status {
                    ExternalOutboundStatus::Delivered | ExternalOutboundStatus::Uncertain => {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Delivered,
                            None,
                            Some("delivered_by_conversation"),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.suppressed_same_platform += 1;
                        continue;
                    }
                    ExternalOutboundStatus::Pending | ExternalOutboundStatus::Sending => {
                        // In-flight on same platform -> defer 5s and re-check
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Pending,
                            Some(now + Duration::seconds(5)),
                            None,
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.deferred_final_only += 1;
                        continue;
                    }
                    ExternalOutboundStatus::Failed => {}
                }
            }

            // Pre-delivery Check 2: `final_only` settlement hold for streaming messages
            if sub.message_level == BotMessageNotifyLevel::FinalOnly
                && payload.get("settled").and_then(Value::as_bool) == Some(false)
            {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Pending,
                    Some(now + Duration::seconds(5)),
                    None,
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.deferred_final_only += 1;
                continue;
            }

            let Some(kind) = NotificationChannelKind::from_plugin_key(&conn.plugin_key) else {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Failed,
                    None,
                    Some("unsupported_notification_channel"),
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.failed_permanent += 1;
                continue;
            };

            let secrets = repo
                .decrypt_connection_secrets(&conn, &self.auth_secret)
                .await
                .unwrap_or(Value::Null);
            let Some(endpoint) = secrets
                .get("WEBHOOK_URL")
                .or_else(|| secrets.get("FEISHU_WEBHOOK_URL"))
                .or_else(|| secrets.get("DINGTALK_WEBHOOK_URL"))
                .or_else(|| secrets.get("DISCORD_WEBHOOK_URL"))
                .or_else(|| secrets.get("WECOM_WEBHOOK_URL"))
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("GOTIFY_SERVER_URL"))
                })
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("NTFY_SERVER_URL"))
                })
                .or_else(|| {
                    conn.config
                        .get("values")
                        .and_then(|v| v.get("BARK_SERVER_URL"))
                })
                .and_then(Value::as_str)
            else {
                repo.finish_plugin_notification(
                    delivery_id,
                    OutboxStatus::Failed,
                    None,
                    Some("missing_endpoint"),
                )
                .await
                .map_err(|e| e.to_core_error())?;
                report.failed_permanent += 1;
                continue;
            };

            let category = payload
                .get("category")
                .and_then(|v| serde_json::from_value::<NotificationCategory>(v.clone()).ok())
                .unwrap_or(NotificationCategory::Action);

            let req = NotificationChannelRequest {
                kind,
                endpoint_url: endpoint.to_owned(),
                secret_token: secrets
                    .get("TOKEN")
                    .or_else(|| secrets.get("GOTIFY_APP_TOKEN"))
                    .or_else(|| secrets.get("BARK_DEVICE_KEY"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                signing_secret: secrets
                    .get("FEISHU_WEBHOOK_SECRET")
                    .or_else(|| secrets.get("DINGTALK_WEBHOOK_SECRET"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                target_id: conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("NTFY_TOPIC").or_else(|| v.get("TELEGRAM_CHAT_ID")))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                proxy_url: conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("TELEGRAM_PROXY_URL"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                input: PluginNotificationDeliveryInput {
                    delivery_id,
                    category,
                    title: payload
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("BotSeat Notification")
                        .to_owned(),
                    body: payload
                        .get("body")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    occurred_at: now,
                },
            };

            match deliver_outbound_notification(&req).await {
                Ok(out) if out.sent => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Delivered,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.delivered += 1;
                }
                Ok(out) if out.retryable => {
                    if let Some(next_at) = compute_notification_retry_at(
                        created_at,
                        now,
                        attempts.max(0) as u32,
                        out.retry_after_seconds,
                    ) {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Pending,
                            Some(next_at),
                            out.error.as_deref(),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.rescheduled += 1;
                    } else {
                        repo.finish_plugin_notification(
                            delivery_id,
                            OutboxStatus::Failed,
                            None,
                            Some("delivery_expired"),
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        report.failed_permanent += 1;
                    }
                }
                Ok(out) => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Failed,
                        None,
                        out.error.as_deref(),
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.failed_permanent += 1;
                }
                Err(err) => {
                    repo.finish_plugin_notification(
                        delivery_id,
                        OutboxStatus::Failed,
                        None,
                        Some(err.code()),
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;
                    report.failed_permanent += 1;
                }
            }
        }

        Ok(report)
    }
}
