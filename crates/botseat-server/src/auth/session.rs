//! Session token issuance, Cookie/Bearer extraction, 7-day sliding refresh (24h window),
//! and sign-out cascade revocation (VNC/screen, location, push_devices, notification_presences, host_machines).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, HeaderValue, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::enums::SessionSource;
use botseat_core::ids::{new_id_string, sha256_hex};
use botseat_core::models::Session;
use botseat_db::IdentityRepo;
use chrono::{Duration, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::error::{ApiError, ApiResult};
use crate::screen_vnc::ScreenVncProxy;

pub const SESSION_COOKIE_NAME: &str = "botseat_session";
pub const SESSION_LIFETIME_DAYS: i64 = 7;
pub const SESSION_SLIDING_REFRESH_HOURS: i64 = 24;

/// Tracks live realtime connections (VNC / screen / SSE streams) bound to a session ID so
/// sign-out immediately cancels and closes them.
#[derive(Default)]
pub struct LiveSessionRegistry {
    next_id: AtomicU64,
    tokens: Mutex<HashMap<String, Vec<(u64, CancellationToken)>>>,
}

/// RAII guard removing a registered realtime stream token when the stream closes naturally.
pub struct LiveSessionStreamGuard {
    registry: Arc<LiveSessionRegistry>,
    session_id: String,
    entry_id: u64,
}

impl Drop for LiveSessionStreamGuard {
    fn drop(&mut self) {
        self.registry.unregister(&self.session_id, self.entry_id);
    }
}

impl LiveSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a realtime stream cancellation token to `session_id`.
    pub fn register(&self, session_id: &str, cancel: CancellationToken) -> u64 {
        let entry_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(session_id.to_owned())
            .or_default()
            .push((entry_id, cancel));
        entry_id
    }

    /// Bind a realtime stream token and return an RAII guard that auto-unregisters on drop.
    pub fn register_scoped(
        self: &Arc<Self>,
        session_id: &str,
        cancel: CancellationToken,
    ) -> LiveSessionStreamGuard {
        let entry_id = self.register(session_id, cancel);
        LiveSessionStreamGuard {
            registry: Arc::clone(self),
            session_id: session_id.to_owned(),
            entry_id,
        }
    }

    /// Remove a single stream registration once the stream terminates normally.
    pub fn unregister(&self, session_id: &str, entry_id: u64) {
        let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = guard.get_mut(session_id) {
            list.retain(|(id, _)| *id != entry_id);
            if list.is_empty() {
                guard.remove(session_id);
            }
        }
    }

    /// Cancel and remove all realtime streams bound to `session_id`.
    pub fn revoke_session_streams(&self, session_id: &str) -> usize {
        let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let Some(list) = guard.remove(session_id) else {
            return 0;
        };
        let count = list.len();
        for (_, tok) in list {
            tok.cancel();
        }
        count
    }

    /// Cancel all realtime streams across all sessions (e.g. credential change).
    pub fn revoke_all(&self) {
        let mut guard = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        for (_, list) in guard.drain() {
            for (_, tok) in list {
                tok.cancel();
            }
        }
    }
}

/// Generate a cryptographically random 32-byte base64url session token.
pub fn generate_session_token() -> String {
    let rng = SystemRandom::new();
    let mut buf = [0u8; 32];
    let _ = rng.fill(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Extracted raw session token + whether it came from an explicit `Authorization: Bearer` header.
#[derive(Debug, Clone)]
pub struct ExtractedToken {
    pub raw: String,
    pub explicit_bearer: bool,
}

/// Extract session token from `Authorization: Bearer ...` (preferred) or `Cookie: botseat_session=...`.
pub fn extract_session_token(headers: &HeaderMap) -> Option<ExtractedToken> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(ExtractedToken {
            raw: token.to_owned(),
            explicit_bearer: true,
        });
    }

    if let Some(cookie_header) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            if let Some((name, val)) = trimmed.split_once('=')
                && name.trim() == SESSION_COOKIE_NAME
                && !val.trim().is_empty()
            {
                return Some(ExtractedToken {
                    raw: val.trim().to_owned(),
                    explicit_bearer: false,
                });
            }
        }
    }

    None
}

/// Issue a new 7-day local session in `sessions` and return `(Session, raw_token)`.
pub async fn issue_local_session(pool: &PgPool, user_id: &str) -> ApiResult<(Session, String)> {
    let raw_token = generate_session_token();
    let token_hash = sha256_hex(raw_token.as_bytes());
    let now = Utc::now();
    let session = Session {
        id: new_id_string(),
        user_id: user_id.to_owned(),
        token_hash,
        source: SessionSource::Local,
        refreshed_at: Some(now),
        expires_at: now + Duration::days(SESSION_LIFETIME_DAYS),
        revoked_at: None,
        created_at: now,
    };
    let repo = IdentityRepo::new(pool.clone());
    let stored = repo.upsert_session(&session).await?;
    Ok((stored, raw_token))
}

/// Verify a session token hash against `sessions`, applying 7-day sliding refresh when >= 24h elapsed.
pub async fn verify_and_slide_session(
    pool: &PgPool,
    raw_token: &str,
) -> ApiResult<Option<Session>> {
    let token_hash = sha256_hex(raw_token.as_bytes());
    let repo = IdentityRepo::new(pool.clone());
    let Some(mut session) = repo.get_session_by_token_hash(&token_hash).await? else {
        return Ok(None);
    };
    let now = Utc::now();
    if session.revoked_at.is_some() || session.expires_at <= now {
        return Ok(None);
    }

    let last_refresh = session.refreshed_at.unwrap_or(session.created_at);
    if now - last_refresh >= Duration::hours(SESSION_SLIDING_REFRESH_HOURS) {
        let new_exp = now + Duration::days(SESSION_LIFETIME_DAYS);
        repo.refresh_session_sliding(&session.id, new_exp).await?;
        session.refreshed_at = Some(now);
        session.expires_at = new_exp;
    }

    Ok(Some(session))
}

/// Cascade revocation executed on `POST /api/auth/sign-out`:
/// 1. Revoke the `sessions` row
/// 2. Close live VNC / screen streams bound to the session
/// 3. Clear user's stored location and rotate `sharingRevision`
/// 4. Disable `push_devices` linked to `auth_session_id`
/// 5. Expire `notification_presences` rows for the user
/// 6. Unlink `host_machines` bound to `auth_session_id` and revoke their relay credentials
///    (the machine stays enabled so the owner's next sign-in can re-enroll it)
pub async fn revoke_session_cascade(
    pool: &PgPool,
    live_registry: &LiveSessionRegistry,
    vnc_proxy: &ScreenVncProxy,
    session_id: &str,
    user_id: &str,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;

    // 1. Revoke session
    sqlx::query("UPDATE sessions SET revoked_at = COALESCE(revoked_at, now()) WHERE id = $1")
        .bind(session_id)
        .execute(&mut *tx)
        .await?;

    // 2. Disable push devices tied to this session
    sqlx::query(
        "UPDATE push_devices SET active = false, updated_at = now() WHERE auth_session_id = $1",
    )
    .bind(session_id)
    .execute(&mut *tx)
    .await?;

    // 3. Expire notification_presences rows for this user
    sqlx::query(
        "UPDATE notification_presences SET active = false, expires_at = to_timestamp(0), updated_at = now() WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    // 4. Revoke relay credentials of host_machines bound to this session. Sign-out is not a
    //    manual disable: keep `enabled` so the next sign-in re-enrolls the same machine.
    sqlx::query(
        "UPDATE host_machines SET credential_hash = 'revoked:' || id::text, auth_session_id = NULL, updated_at = now() WHERE auth_session_id = $1",
    )
    .bind(session_id)
    .execute(&mut *tx)
    .await?;

    // 5. Clear user's location and rotate sharingRevision in system_settings ('user_location')
    let existing_loc: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT value FROM system_settings WHERE namespace = 'user_location' FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let mut root = existing_loc
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let new_rev = botseat_core::new_uuid_v7().to_string();
    root.insert(
        user_id.to_owned(),
        serde_json::json!({
            "sharing": { "enabled": false, "revision": new_rev },
            "location": null
        }),
    );
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES ('user_location', $1, 1, now())
        ON CONFLICT (namespace) DO UPDATE SET
            value = EXCLUDED.value,
            version = system_settings.version + 1,
            updated_at = now()
        "#,
    )
    .bind(serde_json::Value::Object(root))
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    // 6. Terminate live VNC / screen frame streams
    live_registry.revoke_session_streams(session_id);
    vnc_proxy.revoke_session(session_id);

    Ok(())
}

/// Format HttpOnly `Set-Cookie` header value for the session cookie.
pub fn build_session_cookie(raw_token: &str, secure: bool) -> ApiResult<HeaderValue> {
    let max_age = SESSION_LIFETIME_DAYS * 86_400;
    let secure_attr = if secure { "; Secure" } else { "" };
    let val = format!(
        "{SESSION_COOKIE_NAME}={raw_token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure_attr}"
    );
    HeaderValue::from_str(&val)
        .map_err(|_| ApiError::bad_request("invalid_cookie", "Failed to build session cookie"))
}

/// Format expired `Set-Cookie` header to clear the browser session cookie.
pub fn build_clear_session_cookie(secure: bool) -> HeaderValue {
    let secure_attr = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure_attr}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("botseat_session=; Path=/; Max-Age=0"))
}
