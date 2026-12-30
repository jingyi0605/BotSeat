//! HTTP handlers for mobile push devices, `notification-presence` (`POST` & `PUT`),
//! notification preferences, notification state snapshot, channel read/mute, and internal APNs config.

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::SettingsNamespace;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{NewEvent, NotificationPresence};
use botseat_db::{EventLogRepo, IdentityRepo, encrypt_secret};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::notifications::presence::{
    compute_notification_routing, compute_notification_routing_in_tx,
    notification_presence_lifetime_ms,
};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterPushDeviceRequest {
    pub installation_id: String,
    pub platform: String,
    pub push_token: String,
    pub provider: String,
    pub apns_environment: Option<String>,
    pub apns_topic: Option<String>,
    pub notification_scope: String,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    /// Spec 014.1: base64 32-byte end-to-end payload key generated on the device.
    #[serde(default)]
    pub payload_key: Option<String>,
    #[serde(default)]
    pub payload_key_version: Option<i32>,
    #[serde(default)]
    pub webpush_p256dh: Option<String>,
    #[serde(default)]
    pub webpush_auth: Option<String>,
}

/// `POST /api/v0/notification-devices` -> `201`.
pub async fn register_notification_device(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RegisterPushDeviceRequest>,
) -> ApiResult<Response> {
    let install_len = req.installation_id.trim().len();
    if !(8..=200).contains(&install_len) {
        return Err(ApiError::bad_request(
            "invalid_push_registration",
            "installationId must be between 8 and 200 characters",
        ));
    }
    let scope = req.notification_scope.trim();
    if scope.len() != 64 || !scope.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request(
            "invalid_push_registration",
            "notificationScope must be a 64-character hex string",
        ));
    }

    let raw_token = req.push_token.trim();
    if req.provider != "local_stream" && !(20..=4096).contains(&raw_token.len()) {
        return Err(ApiError::bad_request(
            "invalid_push_registration",
            "pushToken length out of bounds",
        ));
    }

    let normalized_token = match (req.platform.as_str(), req.provider.as_str()) {
        ("ios", "apns") => {
            if !(64..=200).contains(&raw_token.len())
                || !raw_token.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(ApiError::bad_request(
                    "invalid_push_registration",
                    "APNs pushToken must be 64..=200 hexadecimal characters",
                ));
            }
            let env = req.apns_environment.as_deref().unwrap_or_default();
            if !matches!(env, "development" | "production") {
                return Err(ApiError::bad_request(
                    "invalid_push_registration",
                    "APNs registration requires apnsEnvironment ('development' or 'production')",
                ));
            }
            if req
                .apns_topic
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty()
            {
                return Err(ApiError::bad_request(
                    "invalid_push_registration",
                    "APNs registration requires apnsTopic",
                ));
            }
            raw_token.to_ascii_lowercase()
        }
        ("android", "fcm") => {
            // Preserve exact case for FCM registration tokens!
            raw_token.to_owned()
        }
        ("android", "unifiedpush") => {
            if !raw_token.starts_with("https://") {
                return Err(ApiError::bad_request(
                    "invalid_push_registration",
                    "UnifiedPush pushToken must be an https:// endpoint",
                ));
            }
            raw_token.to_owned()
        }
        ("android", "local_stream") => format!("local:{}", req.installation_id.trim()),
        _ => {
            return Err(ApiError::bad_request(
                "invalid_push_registration",
                "Invalid platform/provider combination (expected ios+apns, android+fcm, android+unifiedpush or android+local_stream)",
            ));
        }
    };

    let payload_key_enc = match req.payload_key.as_deref().map(str::trim) {
        Some(b64) if !b64.is_empty() => {
            let key = STANDARD
                .decode(b64)
                .ok()
                .filter(|k| k.len() == botseat_core::push::PUSH_PAYLOAD_KEY_LEN)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_push_registration",
                        "payloadKey must be base64 encoding of 32 bytes",
                    )
                })?;
            if req.payload_key_version.is_none_or(|v| v < 1) {
                return Err(ApiError::bad_request(
                    "invalid_push_registration",
                    "payloadKeyVersion must be >= 1 when payloadKey is provided",
                ));
            }
            Some(encrypt_secret(&state.config.auth_secret, &key)?)
        }
        _ => None,
    };
    let payload_key_version = payload_key_enc.as_ref().and(req.payload_key_version);

    let auth_required = state.config.effective_auth_mode() == botseat_core::AuthMode::Required;
    let mut tx = state.pool.begin().await?;

    // Check if an existing installation conflicts with current auth mode
    let existing_mode: Option<bool> = sqlx::query_scalar(
        "SELECT auth_required FROM push_devices WHERE installation_id = $1 AND active = true LIMIT 1",
    )
    .bind(req.installation_id.trim())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(prev_auth_required) = existing_mode
        && prev_auth_required != auth_required
    {
        return Err(ApiError::conflict(
            "auth_mode_changed",
            "Server authentication mode changed; re-register device after signing in",
        ));
    }

    // Rebinding the same token clears any previous device row holding that token
    sqlx::query("DELETE FROM push_devices WHERE token = $1")
        .bind(&normalized_token)
        .execute(&mut *tx)
        .await?;

    // Also deactivate any stale row for the same installation_id
    sqlx::query("DELETE FROM push_devices WHERE installation_id = $1 AND user_id = $2")
        .bind(req.installation_id.trim())
        .bind(&auth.user_id)
        .execute(&mut *tx)
        .await?;

    let id = new_uuid_v7();
    let row = sqlx::query(
        r#"
        INSERT INTO push_devices (
            id, user_id, installation_id, platform, token, auth_required, auth_session_id,
            apns_environment, apns_topic, active, last_seen_at, created_at, updated_at,
            provider, notification_scope, payload_key_enc, payload_key_version,
            webpush_p256dh, webpush_auth
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true, now(), now(), now(),
                $10, $11, $12, $13, $14, $15)
        RETURNING installation_id, platform, provider, active, last_seen_at
        "#,
    )
    .bind(id)
    .bind(&auth.user_id)
    .bind(req.installation_id.trim())
    .bind(&req.platform)
    .bind(&normalized_token)
    .bind(auth_required)
    .bind(&auth.session_id)
    .bind(&req.apns_environment)
    .bind(&req.apns_topic)
    .bind(&req.provider)
    .bind(scope.to_ascii_lowercase())
    .bind(&payload_key_enc)
    .bind(payload_key_version)
    .bind(
        req.webpush_p256dh
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .bind(
        req.webpush_auth
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let installation_id: String = row.try_get("installation_id")?;
    let route =
        crate::notifications::push_route::route_status_for(&state, &auth, &installation_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "installationId": installation_id,
            "platform": row.try_get::<String, _>("platform")?,
            "provider": row.try_get::<String, _>("provider")?,
            "enabled": row.try_get::<bool, _>("active")?,
            "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("last_seen_at")?,
            "payloadKeyRegistered": payload_key_version.is_some(),
            "route": route,
        })),
    )
        .into_response())
}

/// `DELETE /api/v0/notification-devices/:installationId` -> `{ ok: true }` or `404 push_device_not_found`.
pub async fn delete_notification_device(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(installation_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let res = sqlx::query(
        r#"
        UPDATE push_devices
        SET active = false, updated_at = now()
        WHERE installation_id = $1 AND user_id = $2 AND active = true
        "#,
    )
    .bind(installation_id.trim())
    .bind(&auth.user_id)
    .execute(&state.pool)
    .await?;

    if res.rows_affected() == 0 {
        return Err(ApiError::not_found(
            "push_device_not_found",
            "Active push device with given installationId not found",
        ));
    }

    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationPresenceRequest {
    pub client_id: String,
    pub sequence: i64,
    pub platform: String,
    pub active: bool,
    pub idle_seconds: Option<f64>,
    pub channel_id: Option<Uuid>,
}

/// `POST /api/v0/notification-presence` (and `PUT` alias) — lock-free per-client row-level
/// ordered upsert (`WHERE notification_presences.client_seq < EXCLUDED.client_seq`).
pub async fn upsert_notification_presence(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<NotificationPresenceRequest>,
) -> ApiResult<Json<Value>> {
    let client_id = req.client_id.trim();
    if client_id.is_empty() || client_id.len() > 200 {
        return Err(ApiError::bad_request(
            "invalid_request",
            "clientId must be non-empty and at most 200 characters",
        ));
    }
    if !matches!(
        req.platform.as_str(),
        "macos" | "windows" | "ios" | "android"
    ) {
        return Err(ApiError::bad_request(
            "invalid_request",
            "platform must be one of macos, windows, ios, android",
        ));
    }

    let now = Utc::now();
    let ttl_ms = notification_presence_lifetime_ms(&req.platform, req.active, req.idle_seconds);
    let expires_at = if ttl_ms > 0 {
        now + Duration::milliseconds(ttl_ms)
    } else {
        DateTime::from_timestamp(0, 0).unwrap_or(now)
    };

    let presence = NotificationPresence {
        client_id: client_id.to_owned(),
        user_id: auth.user_id.clone(),
        platform: req.platform,
        channel_id: req.channel_id,
        client_seq: req.sequence,
        active: req.active && ttl_ms > 0,
        expires_at,
        updated_at: now,
    };

    let repo = IdentityRepo::new(state.pool.clone());
    let _ = repo.upsert_presence_ordered(&presence).await?;

    let routing = compute_notification_routing(&state.pool, &auth.user_id, Utc::now()).await?;
    Ok(Json(serde_json::to_value(&routing).unwrap_or_default()))
}

/// `GET /api/v0/notification-preferences` (`Cache-Control: no-store`).
pub async fn get_notification_preferences(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    let routing = compute_notification_routing(&state.pool, &auth.user_id, Utc::now()).await?;
    let mut resp = (StatusCode::OK, Json(routing)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchNotificationPreferencesRequest {
    pub desktop_enabled: Option<bool>,
    pub only_when_unfocused: Option<bool>,
    pub smart_enabled: Option<bool>,
    pub bot_message_level: Option<String>,
}

/// `PATCH /api/v0/notification-preferences`.
pub async fn patch_notification_preferences(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PatchNotificationPreferencesRequest>,
) -> ApiResult<Response> {
    if let Some(level) = req.bot_message_level.as_deref()
        && !matches!(level, "every_message" | "final_only")
    {
        return Err(ApiError::bad_request(
            "invalid_request",
            "botMessageLevel must be 'every_message' or 'final_only'",
        ));
    }

    let mut tx = state.pool.begin().await?;
    let mut map = serde_json::Map::new();
    if let Some(enabled) = req.desktop_enabled {
        map.insert("desktopEnabled".into(), Value::Bool(enabled));
    }
    if let Some(unfocused) = req.only_when_unfocused {
        map.insert("onlyWhenUnfocused".into(), Value::Bool(unfocused));
    }
    if let Some(smart) = req.smart_enabled {
        map.insert("smartEnabled".to_owned(), Value::Bool(smart));
    }
    if let Some(level) = req.bot_message_level {
        map.insert("botMessageLevel".to_owned(), Value::String(level));
    }
    let updated_val = Value::Object(map);

    crate::settings::preferences::patch_in_tx(&mut tx, &auth.user_id, &updated_val).await?;

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::NOTIFICATION_PRESENCE_CHANGED.to_owned(),
            entity_id: Some(auth.user_id.clone()),
            payload: updated_val,
        },
    )
    .await?;

    tx.commit().await?;
    state.wakeup.notify();

    let routing = compute_notification_routing(&state.pool, &auth.user_id, Utc::now()).await?;
    let mut resp = (StatusCode::OK, Json(routing)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationStateQuery {
    #[serde(default)]
    pub unread_only: bool,
    pub capabilities: Option<String>,
}

/// `GET /api/v0/notification-state` (`REPEATABLE READ READ ONLY` snapshot).
pub async fn get_notification_state(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Query(query): Query<NotificationStateQuery>,
) -> ApiResult<Json<Value>> {
    let supports_parallel_tasks =
        crate::spec023::client_supports_parallel_tasks(&headers, query.capabilities.as_deref());
    let mut tx: Transaction<'_, Postgres> = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let cursor: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM events")
        .fetch_one(&mut *tx)
        .await?;

    // Counts and both read boundaries must describe the same snapshot, even
    // when the notification feed below has been truncated to its latest page.
    let rows = sqlx::query(
        r#"
        SELECT cn.channel_id, c.kind, COUNT(*) AS badge_count,
               COUNT(*) FILTER (WHERE cn.kind = 'message') AS message_count,
               MAX(cn.message_sequence) FILTER (WHERE cn.kind = 'message') AS message_seq,
               MAX(cn.sequence) FILTER (WHERE cn.kind = 'message') AS notification_seq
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
        GROUP BY cn.channel_id, c.kind
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut badge_count = 0_i64;
    let mut unread_by_channel = serde_json::Map::new();
    for row in rows {
        let kind = row.try_get::<&str, _>("kind")?;
        if !supports_parallel_tasks && kind == "bot_side_chat" {
            continue;
        }
        badge_count += row.try_get::<i64, _>("badge_count")?;
        let Some(sequence) = row.try_get::<Option<i64>, _>("message_seq")? else {
            continue;
        };
        if kind == "agent_dm" {
            continue;
        }
        unread_by_channel.insert(
            row.try_get::<Uuid, _>("channel_id")?.to_string(),
            json!({
                "count": row.try_get::<i64, _>("message_count")?,
                "throughSequence": sequence.to_string(),
                "throughNotificationSequence": row.try_get::<i64, _>("notification_seq")?.to_string(),
            }),
        );
    }
    if query.unread_only {
        tx.commit().await?;
        return Ok(Json(json!({
            "cursor": cursor.to_string(),
            "unreadByChannel": unread_by_channel,
        })));
    }

    let routing = compute_notification_routing_in_tx(&mut tx, &auth.user_id, Utc::now()).await?;

    let muted_channel_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM channels WHERE archived_at IS NULL AND notifications_muted = true AND ($1::bool OR kind <> 'bot_side_chat')",
    )
    .bind(supports_parallel_tasks)
    .fetch_all(&mut *tx)
    .await?;

    let read_rows = sqlx::query(
        r#"
        SELECT rs.channel_id, rs.last_read_sequence, rs.last_read_notification_sequence
        FROM channel_read_states rs
        INNER JOIN channels c ON c.id = rs.channel_id
        WHERE ($1::bool OR c.kind <> 'bot_side_chat')
        ORDER BY rs.channel_id ASC
        "#,
    )
    .bind(supports_parallel_tasks)
    .fetch_all(&mut *tx)
    .await?;

    let read_states: Vec<Value> = read_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "channelId": r.try_get::<Uuid, _>("channel_id")?,
                "lastReadSequence": r.try_get::<i64, _>("last_read_sequence")?.to_string(),
                "lastReadNotificationSequence": r.try_get::<i64, _>("last_read_notification_sequence")?.to_string(),
            }))
        })
        .collect::<Result<_, _>>()?;

    let notif_rows = sqlx::query(
        r#"
        SELECT cn.sequence, cn.key, cn.channel_id, cn.bot_id, cn.kind, cn.message_sequence, cn.payload, cn.created_at
        FROM channel_notifications cn
        INNER JOIN channels c ON c.id = cn.channel_id
        WHERE cn.revoked = false
          AND ($1::bool OR c.kind <> 'bot_side_chat')
        ORDER BY cn.sequence DESC
        LIMIT 100
        "#,
    )
    .bind(supports_parallel_tasks)
    .fetch_all(&mut *tx)
    .await?;

    let outcome_notifications: Vec<Value> = notif_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "sequence": r.try_get::<i64, _>("sequence")?.to_string(),
                "key": r.try_get::<String, _>("key")?,
                "channelId": r.try_get::<Uuid, _>("channel_id")?,
                "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
                "kind": r.try_get::<String, _>("kind")?,
                "messageSequence": r.try_get::<Option<i64>, _>("message_sequence")?.map(|s| s.to_string()),
                "payload": r.try_get::<Value, _>("payload")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    tx.commit().await?;

    Ok(Json(json!({
        "outcomeNotifications": outcome_notifications,
        "mutedChannelIds": muted_channel_ids,
        "notificationRouting": routing,
        "cursor": cursor.to_string(),
        "badgeCount": badge_count,
        "unreadByChannel": unread_by_channel,
        "readStates": read_states,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelReadRequest {
    pub through_sequence: Option<String>,
    pub through_notification_sequence: Option<String>,
}

/// `POST /api/v0/channels/:id/read` — monotonically advances read watermarks, emits `channel.read`,
/// and enqueues silent `badge-sync` push notifications.
pub async fn post_channel_read(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<ChannelReadRequest>,
) -> ApiResult<Json<Value>> {
    let parse_seq = |raw: Option<&str>| -> ApiResult<Option<i64>> {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ApiError::bad_request(
                "invalid_cursor",
                "Read sequence must be a non-negative decimal integer",
            ));
        }
        s.parse::<i64>()
            .map(Some)
            .map_err(|_| ApiError::bad_request("invalid_cursor", "Sequence out of range"))
    };

    let through_seq = parse_seq(req.through_sequence.as_deref())?;
    let through_notif_seq = parse_seq(req.through_notification_sequence.as_deref())?;

    let mut tx = state.pool.begin().await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1)")
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Err(ApiError::not_found(
            "channel_not_found",
            "Channel not found",
        ));
    }

    let max_msg_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence), 0) FROM channel_messages WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_one(&mut *tx)
    .await?;
    let max_notif_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence), 0) FROM channel_notifications WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_one(&mut *tx)
    .await?;

    let target_seq = through_seq.unwrap_or(max_msg_seq);
    let target_notif_seq = through_notif_seq.unwrap_or(max_notif_seq);

    let row = sqlx::query(
        r#"
        INSERT INTO channel_read_states (
            channel_id, last_read_sequence, last_read_notification_sequence, created_at, updated_at
        )
        VALUES ($1, $2, $3, now(), now())
        ON CONFLICT (channel_id) DO UPDATE SET
            last_read_sequence = GREATEST(channel_read_states.last_read_sequence, EXCLUDED.last_read_sequence),
            last_read_notification_sequence = GREATEST(channel_read_states.last_read_notification_sequence, EXCLUDED.last_read_notification_sequence),
            updated_at = now()
        RETURNING last_read_sequence, last_read_notification_sequence
        "#,
    )
    .bind(channel_id)
    .bind(target_seq)
    .bind(target_notif_seq)
    .fetch_one(&mut *tx)
    .await?;

    let last_read_seq: i64 = row.try_get("last_read_sequence")?;
    let last_read_notif_seq: i64 = row.try_get("last_read_notification_sequence")?;

    let unread_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint
        FROM channel_notifications
        WHERE channel_id = $1
          AND revoked = false
          AND sequence > $2
        "#,
    )
    .bind(channel_id)
    .bind(last_read_notif_seq)
    .fetch_one(&mut *tx)
    .await?;

    enqueue_badge_sync_in_tx(&mut tx, &auth.user_id, Some(channel_id), None).await?;

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::CHANNEL_READ.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "lastReadSequence": last_read_seq.to_string(),
                "lastReadNotificationSequence": last_read_notif_seq.to_string(),
                "unreadCount": unread_count,
            }),
        },
    )
    .await?;

    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(json!({
        "channelId": channel_id,
        "lastReadSequence": last_read_seq.to_string(),
        "lastReadNotificationSequence": last_read_notif_seq.to_string(),
        "unreadCount": unread_count,
    })))
}

#[derive(Debug, Deserialize)]
pub struct ChannelMuteRequest {
    pub muted: bool,
}

/// `PATCH /api/v0/channels/:id/notification-mute`.
pub async fn patch_channel_notification_mute(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
    Json(req): Json<ChannelMuteRequest>,
) -> ApiResult<Json<Value>> {
    let mut tx = state.pool.begin().await?;
    let max_notif: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence), 0) FROM channel_notifications WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_one(&mut *tx)
    .await?;

    let updated = sqlx::query(
        r#"
        UPDATE channels
        SET notifications_muted = $2,
            muted_through_notification_seq = CASE WHEN $2 THEN GREATEST(muted_through_notification_seq, $3) ELSE muted_through_notification_seq END,
            updated_at = now()
        WHERE id = $1
        RETURNING id, notifications_muted
        "#,
    )
    .bind(channel_id)
    .bind(req.muted)
    .bind(max_notif)
    .fetch_optional(&mut *tx)
    .await?;

    if updated.is_none() {
        return Err(ApiError::not_found(
            "channel_not_found",
            "Channel not found",
        ));
    }

    enqueue_badge_sync_in_tx(
        &mut tx,
        &auth.user_id,
        Some(channel_id),
        if req.muted { Some(channel_id) } else { None },
    )
    .await?;

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::CHANNEL_NOTIFICATION_MUTE_UPDATED.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "muted": req.muted,
            }),
        },
    )
    .await?;

    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(json!({
        "channelId": channel_id,
        "muted": req.muted,
    })))
}

async fn enqueue_badge_sync_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    channel_id: Option<Uuid>,
    muted_channel_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let has_active_devices: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM push_devices WHERE user_id = $1 AND active = true)",
    )
    .bind(user_id)
    .fetch_one(&mut **tx)
    .await?;

    if !has_active_devices {
        return Ok(());
    }

    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, entity_id, payload, status, attempts, available_at, created_at)
        VALUES ($1, 'push', 'push.notification', $2, $3, 'pending', 0, now(), now())
        "#,
    )
    .bind(new_uuid_v7())
    .bind(channel_id.map(|c| c.to_string()))
    .bind(json!({
        "userId": user_id,
        "kind": "badge-sync",
        "channelId": channel_id,
        "mutedChannelId": muted_channel_id,
        "isFinal": true,
        "data": {
            "kind": "badge-sync",
            "mutedChannelId": muted_channel_id,
        }
    }))
    .execute(&mut **tx)
    .await?;

    Ok(())
}

// ----------------------------------------------------------------------------
// Internal APNs server settings (`/api/internal/server-settings/notifications`)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutApnsSettingsRequest {
    pub key_id: String,
    pub team_id: String,
    pub topic: String,
    pub private_key: String,
}

/// `GET /api/internal/server-settings/notifications` — returns sanitized status (never private key).
pub async fn get_internal_notification_settings(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let setting = repo.get_setting(SettingsNamespace::Apns).await?;
    let body = match setting {
        Some(s) => json!({
            "configured": true,
            "keyId": s.value.get("keyId"),
            "teamId": s.value.get("teamId"),
            "topic": s.value.get("topic"),
            "updatedAt": s.updated_at,
        }),
        None => json!({
            "configured": false,
            "keyId": null,
            "teamId": null,
            "topic": null,
        }),
    };
    Ok(Json(body))
}

/// `PUT /api/internal/server-settings/notifications` — encrypts APNs private key with AES-256-GCM.
pub async fn put_internal_notification_settings(
    State(state): State<AppState>,
    Json(req): Json<PutApnsSettingsRequest>,
) -> ApiResult<Json<Value>> {
    if req.key_id.trim().is_empty()
        || req.team_id.trim().is_empty()
        || req.topic.trim().is_empty()
        || req.private_key.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "invalid_request",
            "keyId, teamId, topic, and privateKey are required",
        ));
    }

    let enc = encrypt_secret(&state.config.auth_secret, req.private_key.as_bytes())?;
    let val = json!({
        "keyId": req.key_id.trim(),
        "teamId": req.team_id.trim(),
        "topic": req.topic.trim(),
        "privateKeyEnc": STANDARD.encode(&enc),
    });

    let repo = IdentityRepo::new(state.pool.clone());
    let stored = repo.upsert_setting(SettingsNamespace::Apns, &val).await?;
    Ok(Json(json!({
        "configured": true,
        "keyId": req.key_id.trim(),
        "teamId": req.team_id.trim(),
        "topic": req.topic.trim(),
        "updatedAt": stored.updated_at,
    })))
}

/// `DELETE /api/internal/server-settings/notifications`.
pub async fn delete_internal_notification_settings(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    sqlx::query("DELETE FROM system_settings WHERE namespace = 'apns'")
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true, "configured": false })))
}

#[cfg(test)]
mod notification_preferences_contract_tests {
    use super::*;

    #[test]
    fn mobile_patch_notification_preferences_contract_deserializes() {
        let req1: PatchNotificationPreferencesRequest =
            serde_json::from_str(r#"{"smartEnabled":true}"#)
                .expect("mobile smartEnabled JSON must deserialize");
        assert_eq!(req1.smart_enabled, Some(true));
        assert_eq!(req1.bot_message_level, None);

        let req2: PatchNotificationPreferencesRequest =
            serde_json::from_str(r#"{"smartEnabled":true,"botMessageLevel":"final_only"}"#)
                .expect("mobile smartEnabled + botMessageLevel JSON must deserialize");
        assert_eq!(req2.smart_enabled, Some(true));
        assert_eq!(req2.bot_message_level.as_deref(), Some("final_only"));

        let req3: PatchNotificationPreferencesRequest =
            serde_json::from_str(r#"{"botMessageLevel":"every_message"}"#)
                .expect("mobile every_message JSON must deserialize");
        assert_eq!(req3.bot_message_level.as_deref(), Some("every_message"));
    }
}
