//! Worker-side OAuth token upkeep for plugin connections.
//!
//! Bot tool calls, routines and event polls reach remote MCP providers (for example Notion)
//! straight from the worker. Like the server, the worker must keep short-lived OAuth grants
//! alive: refresh an access token shortly before it expires, and when the provider still answers
//! HTTP 401, refresh once and retry before asking the user to sign in again. Refreshes share the
//! server's code path and run under the connection row lock, so rotated refresh tokens are never
//! reused across processes.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use botseat_core::enums::PluginConnectionStatus;
use botseat_core::models::{NewEvent, PluginConnection};
use botseat_db::Spec010PluginRepo;
use botseat_db::repos::LockedConnectionWrite;
use botseat_plugins::oauth_refresh::{
    OAuthRefreshError, OAuthRefreshMode, extract_access_token, is_refreshable_oauth_connection,
    refresh_oauth_secrets, usable_access_token,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use tracing::{info, warn};
use uuid::Uuid;

/// After a temporary token-endpoint failure, background refreshes before use pause this long so
/// the 5-second plugin pass does not hammer an unavailable provider.
const REFRESH_BEFORE_USE_RETRY_AFTER: Duration = Duration::from_secs(60);

static REFRESH_BEFORE_USE_BACKOFF: LazyLock<Mutex<HashMap<Uuid, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Result of trying to recover from a provider rejecting an OAuth access token.
#[derive(Debug)]
pub(crate) enum OAuthRejectionRecovery {
    /// A new access token is stored (by this call or a concurrent one); retry with these secrets.
    Refreshed(Value),
    /// The token endpoint was unreachable or failed transiently; the grant is kept.
    Temporary(String),
    /// The refresh token is missing or was rejected; the user must sign in again. A connection
    /// that was still `ready` has already been moved to `needs_auth`.
    ReauthorizationRequired(String),
    /// The connection does not use a refreshable OAuth grant.
    NotApplicable,
}

/// Decrypt a connection's secrets, first refreshing its OAuth access token when it expires
/// within the skew window. A failed refresh falls back to the stored secrets: a temporary
/// failure may clear up, and a rejected grant has already moved the connection to `needs_auth`.
pub(crate) async fn load_connection_secrets(
    pool: &PgPool,
    auth_secret: &[u8],
    conn: &PluginConnection,
) -> Value {
    let secrets = Spec010PluginRepo::new(pool.clone())
        .decrypt_connection_secrets(conn, auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if !is_refreshable_oauth_connection(&conn.config)
        || usable_access_token(&secrets, Utc::now()).is_some()
        || refresh_before_use_backing_off(conn.id)
    {
        return secrets;
    }
    match refresh_locked(pool, auth_secret, conn, OAuthRefreshMode::IfExpiring).await {
        Ok(Some(fresh)) => fresh,
        Ok(None) => secrets,
        Err(err) => {
            if matches!(err, OAuthRefreshError::Temporary(_)) {
                REFRESH_BEFORE_USE_BACKOFF
                    .lock()
                    .expect("refresh backoff")
                    .insert(conn.id, Instant::now());
            }
            warn!(
                connection_id = %conn.id,
                plugin_key = %conn.plugin_key,
                error = %err.message(),
                "OAuth access token refresh before use failed"
            );
            secrets
        }
    }
}

fn refresh_before_use_backing_off(conn_id: Uuid) -> bool {
    let mut backoff = REFRESH_BEFORE_USE_BACKOFF.lock().expect("refresh backoff");
    match backoff.get(&conn_id) {
        Some(failed_at) if failed_at.elapsed() < REFRESH_BEFORE_USE_RETRY_AFTER => true,
        Some(_) => {
            backoff.remove(&conn_id);
            false
        }
        None => false,
    }
}

/// The provider rejected the access token in `used_secrets` (HTTP 401). Refresh it once unless a
/// concurrent caller already replaced it.
pub(crate) async fn recover_rejected_oauth_token(
    pool: &PgPool,
    auth_secret: &[u8],
    conn: &PluginConnection,
    used_secrets: &Value,
) -> OAuthRejectionRecovery {
    if !is_refreshable_oauth_connection(&conn.config) {
        return OAuthRejectionRecovery::NotApplicable;
    }
    let mode = OAuthRefreshMode::Rejected {
        rejected_token: extract_access_token(used_secrets),
    };
    match refresh_locked(pool, auth_secret, conn, mode).await {
        Ok(Some(fresh)) => {
            info!(
                connection_id = %conn.id,
                plugin_key = %conn.plugin_key,
                "Refreshed OAuth access token rejected by the provider"
            );
            OAuthRejectionRecovery::Refreshed(fresh)
        }
        Ok(None) => OAuthRejectionRecovery::NotApplicable,
        Err(OAuthRefreshError::Temporary(msg)) => {
            warn!(
                connection_id = %conn.id,
                plugin_key = %conn.plugin_key,
                error = %msg,
                "OAuth access token refresh after rejection failed temporarily; keeping the grant"
            );
            OAuthRejectionRecovery::Temporary(msg)
        }
        Err(OAuthRefreshError::ReauthorizationRequired(msg)) => {
            OAuthRejectionRecovery::ReauthorizationRequired(msg)
        }
    }
}

/// Run the shared refresh under the connection row lock. Returns the current secrets (refreshed
/// or already fresh), or `None` when the connection no longer exists.
///
/// The refresh runs in its own task: once the provider has rotated the refresh token, the new
/// one must be committed even if the caller is cancelled (long-poll shutdown, dropped request).
///
/// When the provider rejects the grant, a connection that is still `ready` moves to
/// `needs_auth` and `plugin.connection.disconnected` is recorded inside the same lock: background
/// passes run every few seconds and must stop presenting a dead refresh token, and a concurrent
/// re-authorization is never overwritten.
async fn refresh_locked(
    pool: &PgPool,
    auth_secret: &[u8],
    conn: &PluginConnection,
    mode: OAuthRefreshMode,
) -> Result<Option<Value>, OAuthRefreshError> {
    let repo = Spec010PluginRepo::new(pool.clone());
    let auth_secret = auth_secret.to_vec();
    let conn_id = conn.id;
    let task = tokio::spawn(async move {
        repo.with_connection_locked(conn_id, &auth_secret, |current, secrets| async move {
            match refresh_oauth_secrets(&current.config, &secrets, &mode).await {
                Ok(outcome) => {
                    let fresh = outcome
                        .updated_secrets
                        .clone()
                        .unwrap_or_else(|| secrets.clone());
                    let write = LockedConnectionWrite {
                        secrets: outcome.updated_secrets,
                        ..Default::default()
                    };
                    (write, Ok(fresh))
                }
                Err(OAuthRefreshError::ReauthorizationRequired(reason)) => {
                    let degrade = current.status == PluginConnectionStatus::Ready;
                    let write = if degrade {
                        grant_rejected_write(&current, &reason)
                    } else {
                        LockedConnectionWrite::default()
                    };
                    let err = OAuthRefreshError::ReauthorizationRequired(reason);
                    (write, Err((err, degrade)))
                }
                Err(err) => (LockedConnectionWrite::default(), Err((err, false))),
            }
        })
        .await
    });
    let locked = task
        .await
        .map_err(|e| OAuthRefreshError::Temporary(format!("OAuth token refresh task failed: {e}")))?
        .map_err(|e| OAuthRefreshError::Temporary(e.to_string()))?;

    match locked {
        None => Ok(None),
        Some(Ok(fresh)) => Ok(Some(fresh)),
        Some(Err((err, degraded))) => {
            if degraded {
                warn!(
                    connection_id = %conn.id,
                    plugin_key = %conn.plugin_key,
                    next_status = %PluginConnectionStatus::NeedsAuth.as_str(),
                    reason = %err.message(),
                    "Plugin connection degraded from ready after its OAuth grant was rejected"
                );
            }
            Err(err)
        }
    }
}

/// Move a `ready` connection whose grant was rejected to `needs_auth` and record the same
/// disconnect event as other runtime degradations.
fn grant_rejected_write(conn: &PluginConnection, reason: &str) -> LockedConnectionWrite {
    let truncated: String = reason.chars().take(400).collect();
    LockedConnectionWrite {
        secrets: None,
        status: Some((PluginConnectionStatus::NeedsAuth, Some(truncated.clone()))),
        event: Some(NewEvent {
            topic: botseat_core::event_topics::PLUGIN_CONNECTION_DISCONNECTED.to_owned(),
            entity_id: Some(conn.id.to_string()),
            payload: json!({
                "connectionId": conn.id,
                "pluginKey": conn.plugin_key,
                "status": PluginConnectionStatus::NeedsAuth.as_str(),
                "reason": truncated,
            }),
        }),
    }
}
