//! Outbox-backed push notification dispatcher (`FOR UPDATE SKIP LOCKED`) with desktop online
//! suppression, `final_only` holding/release, invalid-token auto-disable, and exponential retry.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::{PushDeliveryResult, PushPlatform, PushProvider, PushRouteMode};
use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_core::push::{
    EnvelopeRef, OFFICIAL_APNS_TOPIC, PUSH_ENVELOPE_VERSION, PUSH_NONCE_LEN, PUSH_RELAY_URL_ENV,
    PushEnvelopePlain, PushRouteSettings, RelayPushProvider, RelayPushRequest, RelayPushResult,
    apns_envelope_payload, fcm_envelope_data, seal,
};
use botseat_db::{DbError, EventLogRepo, decrypt_secret, encrypt_secret};
use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::push::apns::{ApnsClient, ApnsEnvironment, ApnsNotification};
use crate::push::fcm::{FcmClient, FcmNotification};
use crate::push::relay::{RelayClient, RelayError};
use crate::push::unifiedpush::UnifiedPushClient;
use crate::push::{
    MAX_PUSH_DELIVERY_ATTEMPTS, NotificationRouting, PushError, PushOutboxPayload,
    retry_backoff_secs, suppress_mobile_notification,
};

/// Callback fired after the dispatcher commits a `notification.deliver` event.
pub type PushWakeup = Arc<dyn Fn() + Send + Sync>;

/// Summary of one `PushNotificationDispatcher::drain` pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DrainReport {
    pub claimed: usize,
    pub delivered: usize,
    pub suppressed: usize,
    pub held: usize,
    pub failed_retryable: usize,
    pub disabled_devices: usize,
    pub skipped: usize,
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
    installation_id: String,
    platform: PushPlatform,
    provider: PushProvider,
    token: String,
    apns_environment: Option<String>,
    apns_topic: Option<String>,
    notification_scope: Option<String>,
    payload_key_enc: Option<Vec<u8>>,
    payload_key_version: Option<i32>,
}

/// Per-device delivery outcome.
#[derive(Debug)]
enum DeviceOutcome {
    Sent,
    Skipped,
    InvalidToken(String),
    Transient {
        error: String,
        retry_after: Option<u64>,
    },
    Rejected(String),
    TermsOutdated,
}

/// Decrypted per-device payload key.
struct PayloadKey {
    key: Vec<u8>,
    version: u32,
    scope: String,
}

/// Dispatches `outbox_deliveries` rows with `topic = 'push.notification'` through the configured
/// push route: APNs/FCM directly or via the BotSeat relay, UnifiedPush endpoints, or the
/// `local_stream` notification event feed (Spec 014.1).
#[derive(Clone)]
pub struct PushNotificationDispatcher {
    pool: PgPool,
    apns: Option<Arc<ApnsClient>>,
    fcm: Option<Arc<FcmClient>>,
    auth_secret: Option<Arc<Vec<u8>>>,
    relay: RelayClient,
    unifiedpush: UnifiedPushClient,
    relay_url_override: Option<String>,
    relay_token_cache: Arc<Mutex<Option<(String, String)>>>,
    wakeup: Option<PushWakeup>,
    enterprise_policy: Option<Arc<botseat_core::enterprise::EnterpriseRuntimePolicy>>,
    is_enterprise: bool,
}

impl PushNotificationDispatcher {
    pub fn new(pool: PgPool, apns: Option<Arc<ApnsClient>>, fcm: Option<Arc<FcmClient>>) -> Self {
        Self {
            pool,
            apns,
            fcm,
            auth_secret: None,
            relay: RelayClient::new(),
            unifiedpush: UnifiedPushClient::new(),
            relay_url_override: std::env::var(PUSH_RELAY_URL_ENV)
                .ok()
                .filter(|s| !s.trim().is_empty()),
            relay_token_cache: Arc::new(Mutex::new(None)),
            wakeup: None,
            enterprise_policy: None,
            is_enterprise: false,
        }
    }

    pub fn with_enterprise_policy(
        mut self,
        policy: Arc<botseat_core::enterprise::EnterpriseRuntimePolicy>,
        is_enterprise: bool,
    ) -> Self {
        self.enterprise_policy = Some(policy);
        self.is_enterprise = is_enterprise;
        self
    }

    /// Provide `BOTSEAT_AUTH_SECRET` so payload keys and relay credentials can be decrypted.
    pub fn with_auth_secret(mut self, auth_secret: Vec<u8>) -> Self {
        if !auth_secret.is_empty() {
            self.auth_secret = Some(Arc::new(auth_secret));
        }
        self
    }

    /// Override the relay URL (tests / custom relays) regardless of the environment.
    pub fn with_relay_url_override(mut self, url: Option<String>) -> Self {
        self.relay_url_override = url;
        self
    }

    /// Wake SSE / long-poll subscribers after committing `notification.deliver` events.
    pub fn with_wakeup(mut self, wakeup: Option<PushWakeup>) -> Self {
        self.wakeup = wakeup;
        self
    }

    /// Load the effective push route. Servers that never stored a route but configured their
    /// own APNs/FCM credentials keep the historic direct behaviour.
    pub async fn load_route(&self) -> Result<PushRouteSettings, DbError> {
        let stored: Option<Value> =
            sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'push_route'")
                .fetch_optional(&self.pool)
                .await?;
        Ok(match stored {
            Some(value) => PushRouteSettings::from_value(Some(&value)),
            None if self.apns.is_some() || self.fcm.is_some() => PushRouteSettings {
                mode: PushRouteMode::Direct,
                ..PushRouteSettings::default()
            },
            None => PushRouteSettings::default(),
        })
    }

    /// Claim up to 100 eligible `push.notification` outbox rows (`FOR UPDATE SKIP LOCKED`)
    /// and deliver them strictly outside the database transaction.
    pub async fn drain(&self) -> Result<DrainReport, DbError> {
        let claimed = self.claim_batch(100).await?;
        let mut report = DrainReport {
            claimed: claimed.len(),
            ..DrainReport::default()
        };
        if claimed.is_empty() {
            return Ok(report);
        }
        let mut route = self.load_route().await?;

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
            let is_test = parsed.kind == "test";
            let is_badge_sync = parsed.kind == "badge-sync";

            // Hold non-final progress messages when user chose `final_only`; once the run has
            // settled only its last agent message is delivered.
            if parsed.kind == "message"
                && !parsed.is_final
                && routing.bot_message_level == "final_only"
            {
                match self.final_only_decision(&parsed).await? {
                    FinalOnly::Hold => {
                        self.mark_held_not_final(row.id).await?;
                        report.held += 1;
                        continue;
                    }
                    FinalOnly::Drop => {
                        self.mark_delivered(row.id).await?;
                        report.skipped += 1;
                        continue;
                    }
                    FinalOnly::Deliver => {}
                }
            }

            if parsed.kind == "message" && self.channel_muted(parsed.channel_id).await? {
                self.mark_delivered(row.id).await?;
                report.skipped += 1;
                continue;
            }

            let devices = self
                .load_eligible_devices(
                    &parsed.user_id,
                    parsed.device_id,
                    parsed.installation_id.as_deref(),
                )
                .await?;
            let devices: Vec<_> = match parsed.retry_device_ids.as_deref() {
                Some(pending) => devices
                    .into_iter()
                    .filter(|d| pending.contains(&d.id))
                    .collect(),
                None => devices,
            };
            if devices.is_empty() {
                self.mark_delivered(row.id).await?;
                continue;
            }

            let badge = compute_unread_badge_count(&self.pool).await?;
            let plain_body = prepare_push_body(parsed.body.as_deref());

            let mut transient: Option<(String, Option<u64>)> = None;
            let mut retry_device_ids: Vec<Uuid> = Vec::new();
            let mut any_sent = false;
            let mut any_suppressed = false;
            let mut terms_outdated = false;

            for device in devices {
                if !is_badge_sync
                    && !is_test
                    && suppress_mobile_notification(&routing, device.platform, now)
                {
                    debug!(
                        delivery_id = %row.id,
                        device_id = %device.id,
                        "Suppressing mobile push because desktop is foreground-active"
                    );
                    any_suppressed = true;
                    continue;
                }

                let outcome = if route.allows_provider(device.provider) {
                    self.deliver_to_device(
                        &route,
                        &device,
                        &parsed,
                        badge,
                        plain_body.as_deref(),
                        now,
                    )
                    .await?
                } else {
                    DeviceOutcome::Skipped
                };

                let result = match outcome {
                    DeviceOutcome::Sent => {
                        any_sent = true;
                        PushDeliveryResult::Delivered
                    }
                    DeviceOutcome::Skipped => PushDeliveryResult::Skipped,
                    DeviceOutcome::InvalidToken(reason) => {
                        warn!(
                            device_id = %device.id,
                            reason = %reason,
                            "Disabling permanently invalid push device token"
                        );
                        self.disable_device(device.id).await?;
                        report.disabled_devices += 1;
                        PushDeliveryResult::InvalidToken
                    }
                    DeviceOutcome::Transient { error, retry_after } => {
                        let merged = transient.as_ref().and_then(|(_, r)| *r).max(retry_after);
                        transient = Some((error, merged));
                        retry_device_ids.push(device.id);
                        PushDeliveryResult::Retry
                    }
                    DeviceOutcome::Rejected(reason) => {
                        warn!(device_id = %device.id, reason = %reason, "Push delivery rejected");
                        PushDeliveryResult::Rejected
                    }
                    DeviceOutcome::TermsOutdated => {
                        terms_outdated = true;
                        PushDeliveryResult::Skipped
                    }
                };
                self.record_device_result(device.id, result).await?;
            }

            if terms_outdated && !route.terms_outdated {
                warn!("Push relay requires re-accepting updated terms; pausing relay delivery");
                self.mark_route_terms_outdated(&route).await?;
                route.terms_outdated = true;
            }

            if let Some((err_msg, retry_after)) = transient {
                let backoff = retry_backoff_secs(row.attempts)
                    .max(retry_after.map(|s| s.min(3600) as i64).unwrap_or(0));
                self.mark_failed_retry(row.id, &err_msg, backoff, &retry_device_ids)
                    .await?;
                report.failed_retryable += 1;
            } else {
                self.mark_delivered(row.id).await?;
                if any_sent {
                    report.delivered += 1;
                } else if any_suppressed {
                    report.suppressed += 1;
                } else {
                    report.skipped += 1;
                }
            }
        }

        Ok(report)
    }

    async fn deliver_to_device(
        &self,
        route: &PushRouteSettings,
        device: &ActiveDeviceRow,
        parsed: &PushOutboxPayload,
        badge: i64,
        plain_body: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<DeviceOutcome, DbError> {
        let is_badge_sync = parsed.kind == "badge-sync";
        // Spec 017: enforce `push.*` provider/route_mode policies and `notifications.allow_message_preview` masking.
        let (provider_name, client_hint) = match device.provider {
            PushProvider::Apns => ("apns", Some("mobile")),
            PushProvider::Fcm => ("fcm", Some("mobile")),
            PushProvider::UnifiedPush => ("unifiedpush", Some("mobile")),
            PushProvider::LocalStream => ("local_stream", Some("desktop")),
        };
        let route_mode_name = match route.mode {
            PushRouteMode::LocalOnly => "local_only",
            PushRouteMode::Direct => "direct",
            PushRouteMode::Relay => "relay",
        };
        if let Some(ref ep) = self.enterprise_policy
            && ep
                .check_push_notify(
                    self.is_enterprise,
                    botseat_core::enterprise::PushNotifyOp::DevicePush {
                        provider: provider_name,
                        route_mode: route_mode_name,
                    },
                )
                .is_err()
        {
            return Ok(DeviceOutcome::Skipped);
        }
        let effective_plain_body = if let Some(ref ep) = self.enterprise_policy
            && !ep.allow_notification_preview(self.is_enterprise, client_hint)
        {
            None
        } else {
            plain_body
        };
        let key = self.payload_key(device);
        let plain = build_envelope_plain(parsed, effective_plain_body, now);

        match device.provider {
            PushProvider::LocalStream => {
                if is_badge_sync {
                    return Ok(DeviceOutcome::Skipped);
                }
                self.append_local_stream_event(parsed, device, &plain)
                    .await?;
                Ok(DeviceOutcome::Sent)
            }
            PushProvider::UnifiedPush => {
                if is_badge_sync {
                    return Ok(DeviceOutcome::Skipped);
                }
                let Some(key) = key else {
                    return Ok(DeviceOutcome::Skipped);
                };
                let Some(enc) = seal_envelope(&key, &plain) else {
                    return Ok(DeviceOutcome::Rejected("envelope_seal_failed".into()));
                };
                let body = serde_json::to_vec(&json!({
                    "v": PUSH_ENVELOPE_VERSION,
                    "sc": key.scope,
                    "kv": key.version,
                    "enc": enc,
                }))
                .unwrap_or_default();
                Ok(from_push_result(
                    self.unifiedpush.send(&device.token, body).await,
                ))
            }
            PushProvider::Apns | PushProvider::Fcm => match route.mode {
                PushRouteMode::LocalOnly => Ok(DeviceOutcome::Skipped),
                PushRouteMode::Direct => Ok(self
                    .deliver_direct(
                        device,
                        parsed,
                        badge,
                        effective_plain_body,
                        key.as_ref(),
                        &plain,
                    )
                    .await),
                PushRouteMode::Relay => {
                    self.deliver_via_relay(
                        route,
                        device,
                        badge,
                        is_badge_sync,
                        key.as_ref(),
                        &plain,
                    )
                    .await
                }
            },
        }
    }

    async fn deliver_direct(
        &self,
        device: &ActiveDeviceRow,
        parsed: &PushOutboxPayload,
        badge: i64,
        plain_body: Option<&str>,
        key: Option<&PayloadKey>,
        plain: &PushEnvelopePlain,
    ) -> DeviceOutcome {
        let is_badge_sync = parsed.kind == "badge-sync";
        let enc = if is_badge_sync {
            None
        } else {
            key.and_then(|k| seal_envelope(k, plain).map(|enc| (k, enc)))
        };
        let res = match device.provider {
            PushProvider::Apns => match &self.apns {
                Some(apns) => {
                    apns.send(&ApnsNotification {
                        device_token: device.token.clone(),
                        environment: ApnsEnvironment::parse(device.apns_environment.as_deref()),
                        topic: device.apns_topic.clone(),
                        title: parsed.title.clone(),
                        body: plain_body.map(str::to_owned),
                        badge,
                        silent_badge_sync: is_badge_sync,
                        extra: parsed.data.clone(),
                        encrypted_payload: enc.as_ref().map(|(k, enc)| {
                            apns_envelope_payload(
                                &EnvelopeRef {
                                    scope: &k.scope,
                                    key_version: k.version,
                                    enc,
                                },
                                Some(badge.max(0)),
                                plain.channel_id.as_deref(),
                            )
                        }),
                    })
                    .await
                }
                None => Err(PushError::NotConfigured("APNs not configured".to_owned())),
            },
            _ => match &self.fcm {
                Some(fcm) => {
                    fcm.send(&FcmNotification {
                        device_token: device.token.clone(),
                        title: parsed.title.clone(),
                        body: plain_body.map(str::to_owned),
                        badge,
                        silent_badge_sync: is_badge_sync,
                        data: parsed.data.clone(),
                        encrypted_data: enc.as_ref().map(|(k, enc)| {
                            let mut data = fcm_envelope_data(&EnvelopeRef {
                                scope: &k.scope,
                                key_version: k.version,
                                enc,
                            });
                            data.insert("badge".into(), badge.max(0).to_string());
                            data
                        }),
                    })
                    .await
                }
                None => Err(PushError::NotConfigured("FCM not configured".to_owned())),
            },
        };
        from_push_result(res)
    }

    async fn deliver_via_relay(
        &self,
        route: &PushRouteSettings,
        device: &ActiveDeviceRow,
        badge: i64,
        is_badge_sync: bool,
        key: Option<&PayloadKey>,
        plain: &PushEnvelopePlain,
    ) -> Result<DeviceOutcome, DbError> {
        // The relay only ever carries ciphertext: devices without a payload key are skipped.
        let enc = match (is_badge_sync, key) {
            (true, _) => None,
            (false, Some(k)) => match seal_envelope(k, plain) {
                Some(enc) => Some((k, enc)),
                None => return Ok(DeviceOutcome::Rejected("envelope_seal_failed".into())),
            },
            (false, None) => return Ok(DeviceOutcome::Skipped),
        };
        let request =
            build_relay_request(device, badge, enc.as_ref().map(|(k, e)| (*k, e.as_str())));

        let url = route.effective_relay_url(self.relay_url_override.as_deref());
        for attempt in 0..2 {
            let token = match self.relay_instance_token(route, &url).await? {
                Ok(token) => token,
                Err(outcome) => return Ok(outcome),
            };
            match self.relay.push(&url, &token, &request).await {
                Ok(resp) => {
                    return Ok(match resp.result {
                        RelayPushResult::Delivered => DeviceOutcome::Sent,
                        RelayPushResult::InvalidToken => {
                            DeviceOutcome::InvalidToken(resp.reason.unwrap_or_default())
                        }
                        RelayPushResult::Retry => DeviceOutcome::Transient {
                            error: format!(
                                "relay retry: {}",
                                resp.reason.as_deref().unwrap_or("unspecified")
                            ),
                            retry_after: resp.retry_after_seconds,
                        },
                        RelayPushResult::Rejected if resp.is_terms_outdated() => {
                            DeviceOutcome::TermsOutdated
                        }
                        RelayPushResult::Rejected => {
                            DeviceOutcome::Rejected(resp.reason.unwrap_or_default())
                        }
                    });
                }
                Err(RelayError::InvalidInstance) if attempt == 0 => {
                    warn!("Push relay rejected instance credential; re-registering");
                    self.clear_relay_credential(&url).await?;
                }
                Err(RelayError::InvalidInstance) => {
                    return Ok(DeviceOutcome::Rejected("invalid_instance".into()));
                }
                Err(RelayError::Unavailable(err)) => {
                    return Ok(DeviceOutcome::Transient {
                        error: format!("relay unavailable: {err}"),
                        retry_after: None,
                    });
                }
                Err(RelayError::Refused(code)) => return Ok(DeviceOutcome::Rejected(code)),
            }
        }
        Ok(DeviceOutcome::Rejected("invalid_instance".into()))
    }

    /// Return the relay instance token, registering the instance when needed.
    async fn relay_instance_token(
        &self,
        route: &PushRouteSettings,
        url: &str,
    ) -> Result<Result<String, DeviceOutcome>, DbError> {
        if let Ok(guard) = self.relay_token_cache.lock()
            && let Some((cached_url, token)) = guard.as_ref()
            && cached_url == url
        {
            return Ok(Ok(token.clone()));
        }
        let Some(secret) = self.auth_secret.clone() else {
            return Ok(Err(DeviceOutcome::Skipped));
        };

        // Re-read the stored credential (another worker or the server may have registered).
        let stored = self.load_route().await?;
        if stored.effective_relay_url(self.relay_url_override.as_deref()) == url
            && let Some(enc) = stored.instance_token_enc.as_deref()
            && let Ok(raw) = STANDARD.decode(enc)
            && let Ok(plain) = decrypt_secret(&secret, &raw)
            && let Ok(token) = String::from_utf8(plain)
        {
            self.cache_token(url, &token);
            return Ok(Ok(token));
        }

        let accepted = match route.terms_accepted_version {
            Some(v) => v,
            None if route.uses_official_relay() => return Ok(Err(DeviceOutcome::Skipped)),
            None => 1,
        };
        match self.relay.register(url, accepted).await {
            Ok(reg) => {
                let enc = encrypt_secret(&secret, reg.instance_token.as_bytes())?;
                self.merge_route_fields(
                    route,
                    json!({
                        "instanceId": reg.instance_id,
                        "instanceTokenEnc": STANDARD.encode(enc),
                    }),
                )
                .await?;
                self.cache_token(url, &reg.instance_token);
                Ok(Ok(reg.instance_token))
            }
            Err(RelayError::Unavailable(err)) => Ok(Err(DeviceOutcome::Transient {
                error: format!("relay registration unavailable: {err}"),
                retry_after: None,
            })),
            Err(RelayError::Refused(code)) if code == "terms_not_accepted" => {
                Ok(Err(DeviceOutcome::TermsOutdated))
            }
            Err(RelayError::Refused(code)) => Ok(Err(DeviceOutcome::Rejected(code))),
            Err(RelayError::InvalidInstance) => {
                Ok(Err(DeviceOutcome::Rejected("invalid_instance".into())))
            }
        }
    }

    fn cache_token(&self, url: &str, token: &str) {
        if let Ok(mut guard) = self.relay_token_cache.lock() {
            *guard = Some((url.to_owned(), token.to_owned()));
        }
    }

    async fn clear_relay_credential(&self, url: &str) -> Result<(), DbError> {
        if let Ok(mut guard) = self.relay_token_cache.lock() {
            *guard = None;
        }
        let _ = url;
        sqlx::query(
            r#"
            UPDATE system_settings
            SET value = value - 'instanceId' - 'instanceTokenEnc',
                version = version + 1,
                updated_at = now()
            WHERE namespace = 'push_route'
            "#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Merge relay-owned fields into the stored route, unless the relay URL changed meanwhile.
    async fn merge_route_fields(
        &self,
        route: &PushRouteSettings,
        patch: Value,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE system_settings
            SET value = value || $1::jsonb,
                version = version + 1,
                updated_at = now()
            WHERE namespace = 'push_route'
              AND COALESCE(value->>'relayUrl', '') = $2
            "#,
        )
        .bind(patch)
        .bind(route.relay_url.clone().unwrap_or_default())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn mark_route_terms_outdated(&self, route: &PushRouteSettings) -> Result<(), DbError> {
        if let Ok(mut guard) = self.relay_token_cache.lock() {
            *guard = None;
        }
        self.merge_route_fields(route, json!({ "termsOutdated": true }))
            .await
    }

    async fn append_local_stream_event(
        &self,
        parsed: &PushOutboxPayload,
        device: &ActiveDeviceRow,
        plain: &PushEnvelopePlain,
    ) -> Result<(), DbError> {
        EventLogRepo::new(self.pool.clone())
            .append(&NewEvent {
                topic: event_topics::NOTIFICATION_DELIVER.to_owned(),
                entity_id: Some(parsed.user_id.clone()),
                payload: json!({
                    "installationId": device.installation_id,
                    "notification": plain,
                }),
            })
            .await?;
        if let Some(wakeup) = &self.wakeup {
            wakeup();
        }
        Ok(())
    }

    fn payload_key(&self, device: &ActiveDeviceRow) -> Option<PayloadKey> {
        let secret = self.auth_secret.as_ref()?;
        let enc = device.payload_key_enc.as_deref()?;
        let key = decrypt_secret(secret, enc).ok()?;
        Some(PayloadKey {
            key,
            version: u32::try_from(device.payload_key_version?).ok()?,
            scope: device.notification_scope.clone()?,
        })
    }

    async fn final_only_decision(&self, parsed: &PushOutboxPayload) -> Result<FinalOnly, DbError> {
        let Some(run_id) = parsed.run_id else {
            return Ok(FinalOnly::Deliver);
        };
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?;
        match status.as_deref() {
            // Unknown runs stay held until `release_held_for_run` marks the row final.
            Some("queued" | "running") | None => Ok(FinalOnly::Hold),
            Some(_) => {
                let last: Option<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT id FROM channel_messages
                    WHERE source_run_id = $1 AND sender_kind = 'agent'
                    ORDER BY sequence DESC
                    LIMIT 1
                    "#,
                )
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await?;
                let this = parsed
                    .data
                    .get("messageId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                Ok(if this.is_some() && this == last {
                    FinalOnly::Deliver
                } else {
                    FinalOnly::Drop
                })
            }
        }
    }

    async fn channel_muted(&self, channel_id: Option<Uuid>) -> Result<bool, DbError> {
        let Some(channel_id) = channel_id else {
            return Ok(false);
        };
        let muted: Option<bool> =
            sqlx::query_scalar("SELECT notifications_muted FROM channels WHERE id = $1")
                .bind(channel_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(muted.unwrap_or(false))
    }

    async fn record_device_result(
        &self,
        device_id: Uuid,
        result: PushDeliveryResult,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE push_devices SET last_delivery_result = $2, last_delivery_at = now() WHERE id = $1",
        )
        .bind(device_id)
        .bind(result.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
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
            SELECT pd.id, pd.installation_id, pd.platform, pd.provider, pd.token,
                   pd.apns_environment, pd.apns_topic, pd.notification_scope,
                   pd.payload_key_enc, pd.payload_key_version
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
                let provider: PushProvider = r.try_get::<String, _>("provider")?.parse()?;
                Ok(ActiveDeviceRow {
                    id: r.try_get("id")?,
                    installation_id: r.try_get("installation_id")?,
                    platform,
                    provider,
                    token: r.try_get("token")?,
                    apns_environment: r.try_get("apns_environment")?,
                    apns_topic: r.try_get("apns_topic")?,
                    notification_scope: r.try_get("notification_scope")?,
                    payload_key_enc: r.try_get("payload_key_enc")?,
                    payload_key_version: r.try_get("payload_key_version")?,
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
        retry_device_ids: &[Uuid],
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'failed',
                last_error = $2,
                available_at = now() + make_interval(secs => $3),
                payload = payload || jsonb_build_object('retryDeviceIds', $4::jsonb)
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(error)
        .bind(backoff_secs as f64)
        .bind(serde_json::json!(retry_device_ids))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

enum FinalOnly {
    Hold,
    Drop,
    Deliver,
}

fn from_push_result(res: Result<(), PushError>) -> DeviceOutcome {
    match res {
        Ok(()) => DeviceOutcome::Sent,
        Err(PushError::InvalidToken { reason }) => DeviceOutcome::InvalidToken(reason),
        Err(PushError::NotConfigured(msg)) => {
            debug!("{msg}");
            DeviceOutcome::Skipped
        }
        Err(PushError::Rejected(msg)) => DeviceOutcome::Rejected(msg),
        Err(e) => DeviceOutcome::Transient {
            error: e.to_string(),
            retry_after: None,
        },
    }
}

fn seal_envelope(key: &PayloadKey, plain: &PushEnvelopePlain) -> Option<String> {
    let mut nonce = [0u8; PUSH_NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).ok()?;
    seal(&key.key, key.version, &key.scope, &nonce, plain).ok()
}

fn data_str(data: &Value, key: &str) -> Option<String> {
    match data.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Build the end-to-end encrypted envelope plaintext for one outbox row.
fn build_envelope_plain(
    parsed: &PushOutboxPayload,
    plain_body: Option<&str>,
    now: DateTime<Utc>,
) -> PushEnvelopePlain {
    let kind = match parsed.kind.as_str() {
        "decision" | "outcome" | "test" => parsed.kind.clone(),
        _ => "message".to_owned(),
    };
    PushEnvelopePlain {
        v: PUSH_ENVELOPE_VERSION,
        kind,
        title: parsed
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "BotSeat".to_owned()),
        body: plain_body.unwrap_or_default().to_owned(),
        channel_id: parsed
            .channel_id
            .map(|c| c.to_string())
            .or_else(|| data_str(&parsed.data, "channelId")),
        message_id: data_str(&parsed.data, "messageId"),
        thread_id: data_str(&parsed.data, "threadId"),
        outcome_id: data_str(&parsed.data, "outcomeId"),
        decision_id: data_str(&parsed.data, "decisionId"),
        sent_at: now.to_rfc3339(),
    }
}

/// Build the relay request for an encrypted alert or a silent badge sync.
fn build_relay_request(
    device: &ActiveDeviceRow,
    badge: i64,
    enc: Option<(&PayloadKey, &str)>,
) -> RelayPushRequest {
    let badge = badge.max(0);
    match device.provider {
        PushProvider::Apns => {
            let (push_type, priority, payload) = match enc {
                Some((k, enc)) => (
                    "alert",
                    "high",
                    apns_envelope_payload(
                        &EnvelopeRef {
                            scope: &k.scope,
                            key_version: k.version,
                            enc,
                        },
                        Some(badge),
                        None,
                    ),
                ),
                None => (
                    "background",
                    "normal",
                    json!({ "aps": { "badge": badge, "content-available": 1 } }),
                ),
            };
            RelayPushRequest {
                provider: RelayPushProvider::Apns,
                token: device.token.clone(),
                apns_environment: Some(
                    device
                        .apns_environment
                        .clone()
                        .unwrap_or_else(|| "production".to_owned()),
                ),
                apns_topic: Some(
                    device
                        .apns_topic
                        .clone()
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or_else(|| OFFICIAL_APNS_TOPIC.to_owned()),
                ),
                apns_push_type: Some(push_type.to_owned()),
                priority: priority.to_owned(),
                collapse_id: None,
                ttl_seconds: 86_400,
                apns_payload: Some(payload),
                fcm_data: None,
            }
        }
        _ => {
            let (priority, data) = match enc {
                Some((k, enc)) => {
                    let mut data = fcm_envelope_data(&EnvelopeRef {
                        scope: &k.scope,
                        key_version: k.version,
                        enc,
                    });
                    data.insert("badge".into(), badge.to_string());
                    ("high", data)
                }
                None => (
                    "normal",
                    [
                        ("badge".to_owned(), badge.to_string()),
                        ("silent".to_owned(), "true".to_owned()),
                    ]
                    .into_iter()
                    .collect(),
                ),
            };
            RelayPushRequest {
                provider: RelayPushProvider::Fcm,
                token: device.token.clone(),
                apns_environment: None,
                apns_topic: None,
                apns_push_type: None,
                priority: priority.to_owned(),
                collapse_id: None,
                ttl_seconds: 86_400,
                apns_payload: None,
                fcm_data: Some(data),
            }
        }
    }
}

/// Compute `NotificationRouting` from per-account preferences and
/// active per-client leases in `notification_presences`.
pub async fn compute_notification_routing(
    pool: &PgPool,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<NotificationRouting, DbError> {
    let mut routing = NotificationRouting::default_at(now);

    if let Some(val) =
        sqlx::query_scalar::<_, Value>("SELECT value FROM account_preferences WHERE user_id = $1")
            .bind(user_id)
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
