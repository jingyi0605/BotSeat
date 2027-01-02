//! Domain 1 repository: users, sessions, system_settings, inference_providers, notification_presences.

use botseat_core::enums::{PasswordAlgo, SessionSource, SettingsNamespace};
use botseat_core::models::{InferenceProvider, NotificationPresence, Session, SystemSetting, User};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::crypto::verify_and_maybe_upgrade_password;
use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct IdentityRepo {
    pool: PgPool,
}

impl IdentityRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn upsert_user(&self, user: &User) -> Result<User, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO users (
                id, username, display_name, email, account_source,
                password_hash, password_algo, is_shadow, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (id) DO UPDATE SET
                username = EXCLUDED.username,
                display_name = EXCLUDED.display_name,
                email = EXCLUDED.email,
                account_source = EXCLUDED.account_source,
                password_hash = COALESCE(EXCLUDED.password_hash, users.password_hash),
                password_algo = EXCLUDED.password_algo,
                is_shadow = EXCLUDED.is_shadow,
                updated_at = EXCLUDED.updated_at
            RETURNING id, username, display_name, email, account_source,
                      password_hash, password_algo, is_shadow, created_at, updated_at
            "#,
        )
        .bind(&user.id)
        .bind(&user.username)
        .bind(&user.display_name)
        .bind(&user.email)
        .bind(&user.account_source)
        .bind(&user.password_hash)
        .bind(user.password_algo.as_str())
        .bind(user.is_shadow)
        .bind(user.created_at)
        .bind(user.updated_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(e, "username_conflict", "Username already exists")
        })?;

        row_to_user(&row)
    }

    pub async fn get_user(&self, id: &str) -> Result<Option<User>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, username, display_name, email, account_source,
                   password_hash, password_algo, is_shadow, created_at, updated_at
            FROM users WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_user).transpose()
    }

    pub async fn get_user_by_username(&self, username: &str) -> Result<Option<User>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, username, display_name, email, account_source,
                   password_hash, password_algo, is_shadow, created_at, updated_at
            FROM users WHERE lower(username) = lower($1)
            "#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_user).transpose()
    }

    pub async fn get_local_owner(&self) -> Result<Option<User>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, username, display_name, email, account_source,
                   password_hash, password_algo, is_shadow, created_at, updated_at
            FROM users
            WHERE is_shadow = false AND account_source = 'local'
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_user).transpose()
    }

    pub async fn get_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<Session>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, user_id, token_hash, source, refreshed_at, expires_at, revoked_at, created_at
            FROM sessions
            WHERE token_hash = $1
            "#,
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<Session, DbError> {
            Ok(Session {
                id: r.try_get("id")?,
                user_id: r.try_get("user_id")?,
                token_hash: r.try_get("token_hash")?,
                source: r.try_get::<String, _>("source")?.parse()?,
                refreshed_at: r.try_get("refreshed_at")?,
                expires_at: r.try_get("expires_at")?,
                revoked_at: r.try_get("revoked_at")?,
                created_at: r.try_get("created_at")?,
            })
        })
        .transpose()
    }

    pub async fn refresh_session_sliding(
        &self,
        session_id: &str,
        new_expires_at: DateTime<Utc>,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE sessions SET refreshed_at = now(), expires_at = $2 WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(session_id)
        .bind(new_expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn revoke_session(&self, session_id: &str) -> Result<bool, DbError> {
        let res = sqlx::query(
            "UPDATE sessions SET revoked_at = COALESCE(revoked_at, now()) WHERE id = $1",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Verify user password; if stored as legacy `scrypt`, transparently rehash to `argon2id` in PostgreSQL.
    pub async fn verify_and_upgrade_password(
        &self,
        user_id: &str,
        candidate_password: &str,
    ) -> Result<bool, DbError> {
        let Some(user) = self.get_user(user_id).await? else {
            return Ok(false);
        };
        let Some(stored_hash) = user.password_hash.as_deref() else {
            return Ok(false);
        };
        let res =
            verify_and_maybe_upgrade_password(candidate_password, stored_hash, user.password_algo)?;
        if res.valid
            && let Some(new_hash) = res.upgraded_argon2id_hash
        {
            sqlx::query(
                "UPDATE users SET password_hash = $2, password_algo = 'argon2id', updated_at = now() WHERE id = $1",
            )
            .bind(user_id)
            .bind(new_hash)
            .execute(&self.pool)
            .await?;
        }
        Ok(res.valid)
    }

    pub async fn upsert_session(&self, session: &Session) -> Result<Session, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO sessions (id, user_id, token_hash, source, refreshed_at, expires_at, revoked_at, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (id) DO UPDATE SET
                refreshed_at = EXCLUDED.refreshed_at,
                expires_at = EXCLUDED.expires_at,
                revoked_at = EXCLUDED.revoked_at
            RETURNING id, user_id, token_hash, source, refreshed_at, expires_at, revoked_at, created_at
            "#,
        )
        .bind(&session.id)
        .bind(&session.user_id)
        .bind(&session.token_hash)
        .bind(session.source.as_str())
        .bind(session.refreshed_at)
        .bind(session.expires_at)
        .bind(session.revoked_at)
        .bind(session.created_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::from_sqlx_unique(e, "session_token_conflict", "Session token already exists"))?;

        Ok(Session {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            token_hash: row.try_get("token_hash")?,
            source: row.try_get::<String, _>("source")?.parse()?,
            refreshed_at: row.try_get("refreshed_at")?,
            expires_at: row.try_get("expires_at")?,
            revoked_at: row.try_get("revoked_at")?,
            created_at: row.try_get("created_at")?,
        })
    }

    pub async fn upsert_setting(
        &self,
        namespace: SettingsNamespace,
        value: &Value,
    ) -> Result<SystemSetting, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO system_settings (namespace, value, version, updated_at)
            VALUES ($1, $2, 1, now())
            ON CONFLICT (namespace) DO UPDATE SET
                value = EXCLUDED.value,
                version = system_settings.version + 1,
                updated_at = now()
            RETURNING namespace, value, version, updated_at
            "#,
        )
        .bind(namespace.as_str())
        .bind(value)
        .fetch_one(&self.pool)
        .await?;

        Ok(SystemSetting {
            namespace: row.try_get::<String, _>("namespace")?.parse()?,
            value: row.try_get("value")?,
            version: row.try_get("version")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    pub async fn get_setting(
        &self,
        namespace: SettingsNamespace,
    ) -> Result<Option<SystemSetting>, DbError> {
        let row = sqlx::query(
            "SELECT namespace, value, version, updated_at FROM system_settings WHERE namespace = $1",
        )
        .bind(namespace.as_str())
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<SystemSetting, DbError> {
            Ok(SystemSetting {
                namespace: r.try_get::<String, _>("namespace")?.parse()?,
                value: r.try_get("value")?,
                version: r.try_get("version")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    /// Load server-wide `StoragePolicySettings` from `system_settings(namespace = 'storage_policy')`,
    /// falling back to safe defaults if no row exists yet.
    pub async fn load_storage_policy(
        &self,
    ) -> Result<
        (
            botseat_core::storage_policy::StoragePolicySettings,
            Option<DateTime<Utc>>,
        ),
        DbError,
    > {
        match self.get_setting(SettingsNamespace::StoragePolicy).await? {
            Some(row) => {
                let parsed: botseat_core::storage_policy::StoragePolicySettings =
                    serde_json::from_value(row.value).unwrap_or_default();
                let normalized = parsed.normalized().unwrap_or_default();
                Ok((normalized, Some(row.updated_at)))
            }
            None => Ok((
                botseat_core::storage_policy::StoragePolicySettings::default(),
                None,
            )),
        }
    }

    /// Validate and persist `StoragePolicySettings` into `system_settings(namespace = 'storage_policy')`.
    pub async fn save_storage_policy(
        &self,
        settings: &botseat_core::storage_policy::StoragePolicySettings,
    ) -> Result<
        (
            botseat_core::storage_policy::StoragePolicySettings,
            DateTime<Utc>,
        ),
        DbError,
    > {
        let normalized = settings.normalized().map_err(DbError::Core)?;
        let value = serde_json::to_value(&normalized)?;
        let saved = self
            .upsert_setting(SettingsNamespace::StoragePolicy, &value)
            .await?;
        Ok((normalized, saved.updated_at))
    }

    /// Optimistic-lock CAS update on `system_settings` (`expected_version == 0` inserts initial row).
    /// Returns `Ok(None)` when a concurrent update caused a version mismatch (caller returns 409).
    pub async fn cas_update_setting(
        &self,
        namespace: SettingsNamespace,
        expected_version: i64,
        value: &Value,
    ) -> Result<Option<SystemSetting>, DbError> {
        if expected_version <= 0 {
            let row = sqlx::query(
                r#"
                INSERT INTO system_settings (namespace, value, version, updated_at)
                VALUES ($1, $2, 1, now())
                ON CONFLICT (namespace) DO NOTHING
                RETURNING namespace, value, version, updated_at
                "#,
            )
            .bind(namespace.as_str())
            .bind(value)
            .fetch_optional(&self.pool)
            .await?;

            return row
                .map(|r| -> Result<SystemSetting, DbError> {
                    Ok(SystemSetting {
                        namespace: r.try_get::<String, _>("namespace")?.parse()?,
                        value: r.try_get("value")?,
                        version: r.try_get("version")?,
                        updated_at: r.try_get("updated_at")?,
                    })
                })
                .transpose();
        }

        let row = sqlx::query(
            r#"
            UPDATE system_settings
            SET value = $2,
                version = version + 1,
                updated_at = now()
            WHERE namespace = $1 AND version = $3
            RETURNING namespace, value, version, updated_at
            "#,
        )
        .bind(namespace.as_str())
        .bind(value)
        .bind(expected_version)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<SystemSetting, DbError> {
            Ok(SystemSetting {
                namespace: r.try_get::<String, _>("namespace")?.parse()?,
                value: r.try_get("value")?,
                version: r.try_get("version")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    pub async fn upsert_inference_provider(
        &self,
        p: &InferenceProvider,
    ) -> Result<InferenceProvider, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO inference_providers (
                id, display_name, api_format, base_url, auth_kind,
                credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            ON CONFLICT (id) DO UPDATE SET
                display_name = EXCLUDED.display_name,
                api_format = EXCLUDED.api_format,
                base_url = EXCLUDED.base_url,
                auth_kind = EXCLUDED.auth_kind,
                credentials_enc = EXCLUDED.credentials_enc,
                models_json = EXCLUDED.models_json,
                is_custom = EXCLUDED.is_custom,
                enabled = EXCLUDED.enabled,
                updated_at = EXCLUDED.updated_at
            RETURNING id, display_name, api_format, base_url, auth_kind,
                      credentials_enc, models_json, is_custom, enabled, created_at, updated_at
            "#,
        )
        .bind(&p.id)
        .bind(&p.display_name)
        .bind(&p.api_format)
        .bind(&p.base_url)
        .bind(&p.auth_kind)
        .bind(&p.credentials_enc)
        .bind(&p.models_json)
        .bind(p.is_custom)
        .bind(p.enabled)
        .bind(p.created_at)
        .bind(p.updated_at)
        .fetch_one(&self.pool)
        .await?;

        Ok(InferenceProvider {
            id: row.try_get("id")?,
            display_name: row.try_get("display_name")?,
            api_format: row.try_get("api_format")?,
            base_url: row.try_get("base_url")?,
            auth_kind: row.try_get("auth_kind")?,
            credentials_enc: row.try_get("credentials_enc")?,
            models_json: row.try_get("models_json")?,
            is_custom: row.try_get("is_custom")?,
            enabled: row.try_get("enabled")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    pub async fn upsert_presence(
        &self,
        p: &NotificationPresence,
    ) -> Result<NotificationPresence, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO notification_presences (
                client_id, user_id, platform, channel_id, client_seq, active, expires_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (client_id) DO UPDATE SET
                channel_id = EXCLUDED.channel_id,
                client_seq = EXCLUDED.client_seq,
                active = EXCLUDED.active,
                expires_at = EXCLUDED.expires_at,
                updated_at = EXCLUDED.updated_at
            RETURNING client_id, user_id, platform, channel_id, client_seq, active, expires_at, updated_at
            "#,
        )
        .bind(&p.client_id)
        .bind(&p.user_id)
        .bind(&p.platform)
        .bind(p.channel_id)
        .bind(p.client_seq)
        .bind(p.active)
        .bind(p.expires_at)
        .bind(p.updated_at)
        .fetch_one(&self.pool)
        .await?;

        Ok(NotificationPresence {
            client_id: row.try_get("client_id")?,
            user_id: row.try_get("user_id")?,
            platform: row.try_get("platform")?,
            channel_id: row.try_get::<Option<Uuid>, _>("channel_id")?,
            client_seq: row.try_get("client_seq")?,
            active: row.try_get("active")?,
            expires_at: row.try_get::<DateTime<Utc>, _>("expires_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    /// Row-level ordered presence upsert without global advisory locks.
    /// Rejects out-of-order updates (`client_seq <= existing`) and user/platform mismatches.
    pub async fn upsert_presence_ordered(
        &self,
        p: &NotificationPresence,
    ) -> Result<Option<NotificationPresence>, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO notification_presences (
                client_id, user_id, platform, channel_id, client_seq, active, expires_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, now())
            ON CONFLICT (client_id) DO UPDATE SET
                channel_id = EXCLUDED.channel_id,
                client_seq = EXCLUDED.client_seq,
                active = EXCLUDED.active,
                expires_at = EXCLUDED.expires_at,
                updated_at = now()
            WHERE notification_presences.client_seq < EXCLUDED.client_seq
              AND notification_presences.user_id = EXCLUDED.user_id
              AND notification_presences.platform = EXCLUDED.platform
            RETURNING client_id, user_id, platform, channel_id, client_seq, active, expires_at, updated_at
            "#,
        )
        .bind(&p.client_id)
        .bind(&p.user_id)
        .bind(&p.platform)
        .bind(p.channel_id)
        .bind(p.client_seq)
        .bind(p.active)
        .bind(p.expires_at)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<NotificationPresence, DbError> {
            Ok(NotificationPresence {
                client_id: r.try_get("client_id")?,
                user_id: r.try_get("user_id")?,
                platform: r.try_get("platform")?,
                channel_id: r.try_get::<Option<Uuid>, _>("channel_id")?,
                client_seq: r.try_get("client_seq")?,
                active: r.try_get("active")?,
                expires_at: r.try_get::<DateTime<Utc>, _>("expires_at")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }
}

fn row_to_user(row: &sqlx::postgres::PgRow) -> Result<User, DbError> {
    let algo_str: String = row.try_get("password_algo")?;
    let password_algo = algo_str
        .parse::<PasswordAlgo>()
        .unwrap_or(PasswordAlgo::Argon2id);
    Ok(User {
        id: row.try_get("id")?,
        username: row.try_get("username")?,
        display_name: row.try_get("display_name")?,
        email: row.try_get("email")?,
        account_source: row.try_get("account_source")?,
        password_hash: row.try_get("password_hash")?,
        password_algo,
        is_shadow: row.try_get("is_shadow")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[allow(dead_code)]
fn _assert_session_source_used(_: SessionSource) {}
