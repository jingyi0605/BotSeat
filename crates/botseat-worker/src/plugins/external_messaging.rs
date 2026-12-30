//! Provider-agnostic External Messaging Engine (`FP-074`, Requirement 6):
//! - `ExternalInboundPoller`: DB-clock 60s lease, `direct` + `isAccountOwner` gate, Exchange media
//!   validation + degraded placeholders, atomic `(connection_id, provider_message_id)` dedup/conflict,
//!   dead-letter after 20 failures or 30m, CAS cursor advancement ONLY after terminal settlement.
//! - `ExternalDeliveryService`: `69 external_outbound_deliveries` 120s lease, 60s timeout -> `uncertain`,
//!   crash recovery NEVER auto-resends `uncertain` or `sending`.
//! - `ExternalReminderService`: daily 24h reply-window renewal reminder (at most once per day per mapping)
//!   and 36h short renewal-reply suppression.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{BotStatus, ExternalOutboundStatus, JobQueueName};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{EnqueueJob, ExternalOutboundDelivery};
use botseat_db::{InboundReceiptOutcome, JobQueueRepo, Spec010PluginRepo};
use botseat_plugins::external_messaging::{
    ExternalMessageEnvelope, MAX_EXTERNAL_INBOUND_BATCH, MAX_EXTERNAL_INBOUND_RETRIES,
    MAX_EXTERNAL_INBOUND_RETRY_SECS, REMINDER_GRACE_WINDOW_HOURS,
    append_media_failure_placeholders, compute_inbound_content_hash, is_renewal_reply,
    validate_inbound_envelope, validate_reminder_time,
};
use chrono::{DateTime, Timelike, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// Result returned by an outbound external messaging connector transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalDeliveryOutcome {
    Delivered { provider_message_id: String },
    Failed { error: String },
    TimeoutOrUnparseable { reason: String },
}

#[async_trait]
pub trait OutboundTransport: Send + Sync {
    async fn deliver(
        &self,
        connection_id: Uuid,
        external_chat_id: &str,
        delivery_key: &str,
        payload: &Value,
    ) -> ExternalDeliveryOutcome;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ExternalInboundTickReport {
    pub accepted: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub rejected_permanent: usize,
    pub renewal_suppressed: usize,
    pub dead_lettered: usize,
    pub cursor_advanced_to: Option<String>,
}

#[derive(Debug, Clone)]
struct FailureTracker {
    attempts: u32,
    first_failed_at: DateTime<Utc>,
}

/// Provider-agnostic inbound poller with lease exclusivity, atomic dedup, and dead-letter protection.
pub struct ExternalInboundPoller {
    pool: PgPool,
    worker_id: String,
    failures: Mutex<BTreeMap<(Uuid, String), FailureTracker>>,
    wakeup: Option<crate::runtime::WakeupCallback>,
}

impl ExternalInboundPoller {
    pub fn new(pool: PgPool, worker_id: impl Into<String>) -> Self {
        Self {
            pool,
            worker_id: worker_id.into(),
            failures: Mutex::new(BTreeMap::new()),
            wakeup: None,
        }
    }

    pub fn with_wakeup(mut self, wakeup: Option<crate::runtime::WakeupCallback>) -> Self {
        self.wakeup = wakeup;
        self
    }

    /// Process a batch of inbound envelopes polled for `connection_id` under DB-clock 60s lease.
    pub async fn process_polled_batch(
        &self,
        connection_id: Uuid,
        envelopes: Vec<ExternalMessageEnvelope>,
        now: DateTime<Utc>,
    ) -> Result<ExternalInboundTickReport, CoreError> {
        self.process_polled_batch_with_cursor(connection_id, envelopes, None, now)
            .await
    }

    /// Process a batch of inbound envelopes under DB-clock 60s lease.
    ///
    /// When `batch_next_cursor` is `Some(cursor)` (e.g. WeChat iLink's batch-level `get_updates_buf`),
    /// cursor advancement is deferred until **every** envelope in the batch succeeds without transient
    /// failure or batch truncation, preventing premature cursor commit and message loss.
    pub async fn process_polled_batch_with_cursor(
        &self,
        connection_id: Uuid,
        envelopes: Vec<ExternalMessageEnvelope>,
        batch_next_cursor: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<ExternalInboundTickReport, CoreError> {
        let mut report = ExternalInboundTickReport::default();
        let repo = Spec010PluginRepo::new(self.pool.clone());

        let Some(binding) = repo
            .get_messaging_binding_by_connection(connection_id)
            .await
            .map_err(|e| e.to_core_error())?
        else {
            return Err(CoreError::conflict(
                "external_binding_required",
                "No external messaging binding configured for this connection",
            ));
        };
        if !binding.enabled {
            return Ok(report);
        }

        // Verify target Bot is active; pause polling & cursor advancement if unavailable
        let bot_row = sqlx::query("SELECT owner_user_id, status FROM bots WHERE id = $1")
            .bind(binding.bot_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
        let Some(bot_row) = bot_row else {
            return Err(CoreError::conflict(
                "external_target_unavailable",
                "Target bot does not exist; external polling paused without advancing cursor",
            ));
        };
        let bot_owner_user_id: String = sqlx::Row::try_get(&bot_row, "owner_user_id")
            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
        let bot_status: String = sqlx::Row::try_get(&bot_row, "status")
            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
        if bot_status != BotStatus::Active.as_str() {
            return Err(CoreError::conflict(
                "external_target_unavailable",
                "Target bot is not active; external polling paused without advancing cursor",
            ));
        }

        let leased = repo
            .acquire_messaging_poll_lease(connection_id, &self.worker_id, 60)
            .await
            .map_err(|e| e.to_core_error())?;
        if !leased {
            return Ok(report);
        }

        let defer_batch_cursor = batch_next_cursor.map(str::trim).filter(|s| !s.is_empty());
        let batch_truncated = envelopes.len() > MAX_EXTERNAL_INBOUND_BATCH;
        let mut had_transient_break = false;

        for env in envelopes.into_iter().take(MAX_EXTERNAL_INBOUND_BATCH) {
            let ack_cursor = env.ack_cursor.clone();

            // 1. Validate envelope (direct + owner_only + text/media/exchange rules)
            let clamped_at = match validate_inbound_envelope(&env, now) {
                Ok(ts) => ts,
                Err(_) => {
                    report.rejected_permanent += 1;
                    if defer_batch_cursor.is_none()
                        && repo
                            .advance_messaging_cursor(connection_id, &self.worker_id, &ack_cursor)
                            .await
                            .map_err(|e| e.to_core_error())?
                    {
                        report.cursor_advanced_to = Some(ack_cursor);
                    }
                    continue;
                }
            };

            // 2. Check 36h renewal reply suppression (refresh window without waking Bot)
            let existing_mapping = repo
                .get_channel_mapping(connection_id, &env.peer.id)
                .await
                .map_err(|e| e.to_core_error())?;
            let suppress_wake = is_renewal_reply(
                &env.text,
                !env.media.is_empty(),
                existing_mapping.and_then(|m| m.window_reminder_sent_at),
                now,
            );

            let content_hash = compute_inbound_content_hash(&env);
            let final_text = append_media_failure_placeholders(&env.text, &env.media_failures);
            let metadata = json!({
                "external": {
                    "platform": binding.platform,
                    "connectionId": connection_id,
                    "peerId": env.peer.id,
                    "providerMessageId": env.provider_message_id,
                    "mediaCount": env.media.len(),
                    "mediaFailureCount": env.media_failures.len(),
                }
            });

            match repo
                .ingest_inbound_message_atomic(
                    &binding.platform,
                    connection_id,
                    binding.bot_id,
                    &bot_owner_user_id,
                    &env.peer.id,
                    &env.provider_message_id,
                    &content_hash,
                    &final_text,
                    &metadata,
                    clamped_at,
                    suppress_wake,
                )
                .await
            {
                Ok(InboundReceiptOutcome::Accepted {
                    mapping_id,
                    channel_id,
                    channel_message_id,
                    ..
                }) => {
                    self.failures
                        .lock()
                        .expect("failures")
                        .remove(&(connection_id, env.provider_message_id.clone()));
                    if suppress_wake {
                        report.renewal_suppressed += 1;
                    } else {
                        let mut tx = self
                            .pool
                            .begin()
                            .await
                            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                        JobQueueRepo::enqueue_in_tx(
                            &mut tx,
                            &EnqueueJob {
                                queue_name: JobQueueName::BotWake,
                                dedupe_key: Some(format!(
                                    "ext-wake:{connection_id}:{}",
                                    env.provider_message_id
                                )),
                                priority: 10,
                                payload: json!({
                                    "kind": "external_inbound_wake",
                                    "botId": binding.bot_id,
                                    "channelId": channel_id,
                                    "channelMessageId": channel_message_id,
                                    "connectionId": connection_id,
                                    "mappingId": mapping_id,
                                    "peerId": env.peer.id,
                                    "providerMessageId": env.provider_message_id,
                                    "platform": binding.platform,
                                }),
                                run_at: Some(now),
                                max_attempts: 5,
                            },
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                        tx.commit()
                            .await
                            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                        if let Some(cb) = self.wakeup.as_ref() {
                            cb();
                        }
                        report.accepted += 1;
                    }
                    if defer_batch_cursor.is_none()
                        && repo
                            .advance_messaging_cursor(connection_id, &self.worker_id, &ack_cursor)
                            .await
                            .map_err(|e| e.to_core_error())?
                    {
                        report.cursor_advanced_to = Some(ack_cursor);
                    }
                }
                Ok(InboundReceiptOutcome::Duplicate { .. }) => {
                    report.duplicates += 1;
                    if defer_batch_cursor.is_none()
                        && repo
                            .advance_messaging_cursor(connection_id, &self.worker_id, &ack_cursor)
                            .await
                            .map_err(|e| e.to_core_error())?
                    {
                        report.cursor_advanced_to = Some(ack_cursor);
                    }
                }
                Ok(InboundReceiptOutcome::Conflict { .. }) => {
                    report.conflicts += 1;
                    if defer_batch_cursor.is_none()
                        && repo
                            .advance_messaging_cursor(connection_id, &self.worker_id, &ack_cursor)
                            .await
                            .map_err(|e| e.to_core_error())?
                    {
                        report.cursor_advanced_to = Some(ack_cursor);
                    }
                }
                Err(_) => {
                    // Transient failure: do NOT advance cursor unless dead-letter threshold (20 attempts or 30m) reached
                    let is_dead =
                        self.record_transient_failure(connection_id, &env.provider_message_id, now);
                    if is_dead {
                        report.dead_lettered += 1;
                        if defer_batch_cursor.is_none()
                            && repo
                                .advance_messaging_cursor(
                                    connection_id,
                                    &self.worker_id,
                                    &ack_cursor,
                                )
                                .await
                                .map_err(|e| e.to_core_error())?
                        {
                            report.cursor_advanced_to = Some(ack_cursor);
                        }
                    } else {
                        had_transient_break = true;
                        break;
                    }
                }
            }
        }

        if let Some(nc) = defer_batch_cursor
            && !had_transient_break
            && !batch_truncated
            && binding.inbound_cursor.as_deref() != Some(nc)
            && repo
                .advance_messaging_cursor(connection_id, &self.worker_id, nc)
                .await
                .map_err(|e| e.to_core_error())?
        {
            report.cursor_advanced_to = Some(nc.to_owned());
        }

        Ok(report)
    }

    /// Record a transient failure for `(connection_id, provider_message_id)` and return true
    /// once 20 attempts or 30 minutes have elapsed (`external_retry_exhausted` -> dead-letter).
    pub fn record_transient_failure(
        &self,
        connection_id: Uuid,
        provider_message_id: &str,
        now: DateTime<Utc>,
    ) -> bool {
        let mut map = self.failures.lock().expect("failures");
        let entry = map
            .entry((connection_id, provider_message_id.to_owned()))
            .or_insert(FailureTracker {
                attempts: 0,
                first_failed_at: now,
            });
        entry.attempts += 1;
        let age_secs = now
            .signed_duration_since(entry.first_failed_at)
            .num_seconds();
        if entry.attempts >= MAX_EXTERNAL_INBOUND_RETRIES
            || age_secs >= MAX_EXTERNAL_INBOUND_RETRY_SECS
        {
            map.remove(&(connection_id, provider_message_id.to_owned()));
            true
        } else {
            false
        }
    }
}

/// Exactly-once outbound delivery service (`69 external_outbound_deliveries`).
/// `sending` timeout (60s) or crash recovery ALWAYS converges to `uncertain` and NEVER resends.
pub struct ExternalDeliveryService {
    pool: PgPool,
    worker_id: String,
    call_timeout: StdDuration,
}

impl ExternalDeliveryService {
    pub fn new(pool: PgPool, worker_id: impl Into<String>) -> Self {
        Self {
            pool,
            worker_id: worker_id.into(),
            call_timeout: StdDuration::from_secs(60),
        }
    }

    pub fn with_timeout(mut self, timeout: StdDuration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Enqueue and deliver a single outbound external message idempotently by `delivery_key`.
    /// Replay of the same `delivery_key` immediately returns the recorded delivery state without resending.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_once(
        &self,
        connection_id: Uuid,
        mapping_id: Uuid,
        external_chat_id: &str,
        delivery_key: &str,
        source_message_id: Option<Uuid>,
        payload: Value,
        transport: &dyn OutboundTransport,
    ) -> Result<ExternalOutboundDelivery, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let now = Utc::now();

        let (delivery, created_new) = repo
            .create_or_get_outbound_delivery(&ExternalOutboundDelivery {
                id: new_uuid_v7(),
                connection_id,
                mapping_id,
                delivery_key: delivery_key.to_owned(),
                source_message_id,
                status: ExternalOutboundStatus::Pending,
                lease_owner: None,
                lease_expires_at: None,
                provider_message_id: None,
                payload: payload.clone(),
                attempts: 0,
                last_error: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .map_err(|e| e.to_core_error())?;

        // Idempotent replay: return recorded status immediately (NEVER resend!)
        if !created_new && delivery.status != ExternalOutboundStatus::Pending {
            return Ok(delivery);
        }

        // Atomically transition pending -> sending with 120s DB lease
        let Some(claimed) = repo
            .claim_outbound_for_sending(delivery.id, &self.worker_id, 120)
            .await
            .map_err(|e| e.to_core_error())?
        else {
            return repo
                .get_outbound_delivery_by_key(delivery_key)
                .await
                .map_err(|e| e.to_core_error())?
                .ok_or_else(|| CoreError::not_found("delivery_not_found", "Delivery missing"));
        };

        let degraded_payload = botseat_core::chat::degrade_outbound_payload(&payload);
        // Call transport with hard 60s timeout; timeout or unparseable -> `uncertain` (NEVER resent!)
        let outcome = tokio::time::timeout(
            self.call_timeout,
            transport.deliver(
                connection_id,
                external_chat_id,
                delivery_key,
                &degraded_payload,
            ),
        )
        .await;

        let finalized = match outcome {
            Ok(ExternalDeliveryOutcome::Delivered {
                provider_message_id,
            }) => repo
                .finalize_outbound_delivery(
                    claimed.id,
                    &self.worker_id,
                    ExternalOutboundStatus::Delivered,
                    Some(&provider_message_id),
                    None,
                )
                .await
                .map_err(|e| e.to_core_error())?,
            Ok(ExternalDeliveryOutcome::Failed { error }) => repo
                .finalize_outbound_delivery(
                    claimed.id,
                    &self.worker_id,
                    ExternalOutboundStatus::Failed,
                    None,
                    Some(&error),
                )
                .await
                .map_err(|e| e.to_core_error())?,
            Ok(ExternalDeliveryOutcome::TimeoutOrUnparseable { reason }) => repo
                .finalize_outbound_delivery(
                    claimed.id,
                    &self.worker_id,
                    ExternalOutboundStatus::Uncertain,
                    None,
                    Some(&reason),
                )
                .await
                .map_err(|e| e.to_core_error())?,
            Err(_) => repo
                .finalize_outbound_delivery(
                    claimed.id,
                    &self.worker_id,
                    ExternalOutboundStatus::Uncertain,
                    None,
                    Some("external_delivery_timeout_60s"),
                )
                .await
                .map_err(|e| e.to_core_error())?,
        };

        Ok(finalized.unwrap_or(claimed))
    }

    /// Crash recovery sweep: expired `pending` -> `failed`, expired `sending` -> `uncertain` (NEVER resends).
    pub async fn recover_expired(&self) -> Result<(u64, u64), CoreError> {
        Spec010PluginRepo::new(self.pool.clone())
            .recover_expired_outbound_deliveries()
            .await
            .map_err(|e| e.to_core_error())
    }
}

/// Daily 24h reply-window renewal reminder scheduler (at most once per day per active mapping).
pub struct ExternalReminderService {
    pool: PgPool,
    worker_id: String,
}

impl ExternalReminderService {
    pub fn new(pool: PgPool, worker_id: impl Into<String>) -> Self {
        Self {
            pool,
            worker_id: worker_id.into(),
        }
    }

    pub async fn run_tick(
        &self,
        now: DateTime<Utc>,
        transport: &dyn OutboundTransport,
    ) -> Result<usize, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let delivery_svc = ExternalDeliveryService::new(self.pool.clone(), self.worker_id.clone());
        let bindings = repo
            .list_enabled_messaging_bindings()
            .await
            .map_err(|e| e.to_core_error())?;

        let mut sent_count = 0usize;
        let cal_repo = botseat_db::Spec005CalendarRepo::new(self.pool.clone());

        for binding in bindings {
            if binding.reply_window_hours.is_none() {
                continue;
            }
            if binding
                .config
                .get("reminderEnabled")
                .and_then(Value::as_bool)
                == Some(false)
            {
                continue;
            }
            let Some(hh_mm) = binding
                .config
                .get("reminderTime")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let Ok((target_h, target_m)) = validate_reminder_time(hh_mm) else {
                continue;
            };

            let tz = binding
                .config
                .get("timeZone")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("UTC");
            let local_now = cal_repo
                .utc_to_local_naive(now, tz)
                .await
                .unwrap_or_else(|_| now.naive_utc());
            let today = local_now.date();
            let today_str = today.format("%Y-%m-%d").to_string();

            // At most one reminder attempt per binding per local calendar day (prevents failed or
            // uncertain deliveries from overwriting `lastReminderAt` on every worker tick).
            if binding.config.get("lastReminderOn").and_then(Value::as_str)
                == Some(today_str.as_str())
            {
                continue;
            }

            // Check if local wall-clock time is within [target_time, target_time + 6h grace]
            let now_mins = (local_now.hour() * 60 + local_now.minute()) as i64;
            let target_mins = (target_h * 60 + target_m) as i64;
            let diff_mins = now_mins - target_mins;
            if !(0..=REMINDER_GRACE_WINDOW_HOURS * 60).contains(&diff_mins) {
                continue;
            }

            let mappings = repo
                .list_channel_mappings_for_connection(binding.connection_id)
                .await
                .map_err(|e| e.to_core_error())?;

            let mut binding_outcome: Option<&'static str> = None;

            for mapping in mappings {
                // Skip if user already sent an inbound message today or reminder already sent today
                if let Some(last_in) = mapping.last_inbound_at {
                    let local_in_date = cal_repo
                        .utc_to_local_naive(last_in, tz)
                        .await
                        .unwrap_or_else(|_| last_in.naive_utc())
                        .date();
                    if local_in_date == today {
                        continue;
                    }
                }
                if let Some(last_rem) = mapping.window_reminder_sent_at {
                    let local_rem_date = cal_repo
                        .utc_to_local_naive(last_rem, tz)
                        .await
                        .unwrap_or_else(|_| last_rem.naive_utc())
                        .date();
                    if local_rem_date == today {
                        continue;
                    }
                }

                let delivery_key = format!("reminder:{}:{}:{}", binding.id, today_str, mapping.id);
                let result = delivery_svc
                    .send_once(
                        binding.connection_id,
                        mapping.id,
                        &mapping.external_chat_id,
                        &delivery_key,
                        None,
                        json!({
                            "kind": "window_reminder",
                            "text": "【续期提醒】今天还没有收到你的消息。随便回复一条（比如 1）就能保持通道畅通，机器人不会处理这条回复。",
                        }),
                        transport,
                    )
                    .await?;

                match result.status {
                    ExternalOutboundStatus::Delivered => {
                        repo.mark_mapping_window_reminder_sent(mapping.id, now)
                            .await
                            .map_err(|e| e.to_core_error())?;
                        sent_count += 1;
                        binding_outcome = Some("sent");
                    }
                    ExternalOutboundStatus::Uncertain => {
                        if binding_outcome != Some("sent") {
                            binding_outcome = Some("uncertain");
                        }
                    }
                    _ => {
                        if binding_outcome.is_none() {
                            binding_outcome = Some("failed");
                        }
                    }
                }
            }

            if let Some(outcome) = binding_outcome {
                let _ = sqlx::query(
                    r#"
                    UPDATE external_messaging_bindings
                    SET config = jsonb_set(
                            jsonb_set(
                                jsonb_set(
                                    COALESCE(config, '{}'::jsonb),
                                    '{lastReminderOn}',
                                    to_jsonb($2::text),
                                    true
                                ),
                                '{lastReminderAt}',
                                to_jsonb($3::text),
                                true
                            ),
                            '{lastReminderOutcome}',
                            to_jsonb($4::text),
                            true
                        ),
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(binding.id)
                .bind(&today_str)
                .bind(now.to_rfc3339())
                .bind(outcome)
                .execute(&self.pool)
                .await;
            }
        }

        Ok(sent_count)
    }
}
