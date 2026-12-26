//! Spec 011 enterprise plugin center repository (`60 plugin_installations`, `62 plugin_connections`,
//! `63 plugin_invocations`, `FP-082`).

use botseat_core::enums::{ApprovalKind, PluginConnectionStatus, PluginInstallationStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, PluginInstallation};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct Spec011PluginRepo {
    pool: PgPool,
}

impl Spec011PluginRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn upsert_installation(
        &self,
        plugin_key: &str,
        version: &str,
        manifest: &Value,
        install_path: &str,
        sha256: &str,
    ) -> Result<PluginInstallation, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO plugin_installations (
                id, plugin_key, version, source_id, status, manifest, install_path, sha256,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, NULL, 'installed', $4, $5, $6, now(), now())
            ON CONFLICT (plugin_key) DO UPDATE SET
                version = EXCLUDED.version,
                status = 'installed',
                manifest = EXCLUDED.manifest,
                install_path = EXCLUDED.install_path,
                sha256 = EXCLUDED.sha256,
                updated_at = now()
            RETURNING id, plugin_key, version, source_id, status, manifest, install_path, sha256,
                      created_at, updated_at
            "#,
        )
        .bind(new_uuid_v7())
        .bind(plugin_key)
        .bind(version)
        .bind(manifest)
        .bind(install_path)
        .bind(sha256)
        .fetch_one(&self.pool)
        .await?;
        row_to_installation(&row)
    }

    pub async fn list_installations(&self) -> Result<Vec<PluginInstallation>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, version, source_id, status, manifest, install_path, sha256,
                   created_at, updated_at
            FROM plugin_installations
            ORDER BY created_at DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_installation).collect()
    }

    pub async fn get_installation(
        &self,
        plugin_key: &str,
    ) -> Result<Option<PluginInstallation>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, plugin_key, version, source_id, status, manifest, install_path, sha256,
                   created_at, updated_at
            FROM plugin_installations
            WHERE plugin_key = $1
            "#,
        )
        .bind(plugin_key)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_installation).transpose()
    }

    /// Uninstall a plugin (always permitted in enterprise mode: `canUninstall = true`).
    pub async fn uninstall_plugin(&self, plugin_key: &str) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM plugin_connections WHERE plugin_key = $1")
            .bind(plugin_key)
            .execute(&mut *tx)
            .await?;
        let res = sqlx::query("DELETE FROM plugin_installations WHERE plugin_key = $1")
            .bind(plugin_key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn upsert_connection(
        &self,
        plugin_key: &str,
        account_label: &str,
        config: &Value,
        secrets_enc: Option<&[u8]>,
    ) -> Result<PluginConnection, DbError> {
        let existing_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM plugin_connections WHERE plugin_key = $1 AND account_label = $2 LIMIT 1",
        )
        .bind(plugin_key)
        .bind(account_label)
        .fetch_optional(&self.pool)
        .await?;

        let row = if let Some(id) = existing_id {
            sqlx::query(
                r#"
                UPDATE plugin_connections
                SET status = 'ready',
                    config = $2,
                    secrets_enc = COALESCE($3, secrets_enc),
                    last_error = NULL,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, plugin_key, account_label, status, config, secrets_enc,
                          device_link_state, poll_lease_owner, poll_lease_expires_at,
                          last_error, created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(config)
            .bind(secrets_enc)
            .fetch_one(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                INSERT INTO plugin_connections (
                    id, plugin_key, account_label, status, config, secrets_enc,
                    created_at, updated_at
                )
                VALUES ($1, $2, $3, 'ready', $4, $5, now(), now())
                RETURNING id, plugin_key, account_label, status, config, secrets_enc,
                          device_link_state, poll_lease_owner, poll_lease_expires_at,
                          last_error, created_at, updated_at
                "#,
            )
            .bind(new_uuid_v7())
            .bind(plugin_key)
            .bind(account_label)
            .bind(config)
            .bind(secrets_enc)
            .fetch_one(&self.pool)
            .await?
        };
        row_to_connection(&row)
    }

    pub async fn list_connections(
        &self,
        plugin_key: Option<&str>,
    ) -> Result<Vec<PluginConnection>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, account_label, status, config, secrets_enc,
                   device_link_state, poll_lease_owner, poll_lease_expires_at,
                   last_error, created_at, updated_at
            FROM plugin_connections
            WHERE ($1::text IS NULL OR plugin_key = $1)
            ORDER BY created_at DESC
            "#,
        )
        .bind(plugin_key)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_connection).collect()
    }

    pub async fn delete_connection(&self, connection_id: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM plugin_connections WHERE id = $1")
            .bind(connection_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Stop and revoke active connections for revoked plugins while preserving encrypted
    /// historical credentials (`secrets_enc` untouched), atomically revoking pending/unconsumed
    /// credential approvals and synchronizing their DM approval cards (`cardState = "rejected"`).
    /// Returns the revoked connection IDs so callers can purge in-memory `SecureFillLease`s.
    pub async fn revoke_connections_for_plugins_returning_ids(
        &self,
        plugin_keys: &[String],
        reason: &str,
    ) -> Result<Vec<Uuid>, DbError> {
        if plugin_keys.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            WITH revoked_conns AS (
                UPDATE plugin_connections
                SET status = 'revoked',
                    poll_lease_owner = NULL,
                    poll_lease_expires_at = NULL,
                    last_error = $2,
                    updated_at = now()
                WHERE plugin_key = ANY($1)
                  AND status != 'revoked'
                RETURNING id
            ),
            revoked_approvals AS (
                UPDATE approval_requests
                SET status = 'denied',
                    read_lease_digest = NULL,
                    decision_payload = jsonb_build_object('revokedReason', $2::text),
                    decided_at = now(),
                    updated_at = now()
                WHERE kind = $3
                  AND request_payload->>'connectionId' IN (SELECT id::text FROM revoked_conns)
                  AND (
                      status IN ('pending', 'approval_pending', 'verification_pending')
                      OR (status = 'approved' AND consumed_at IS NULL)
                  )
                RETURNING message_id
            ),
            updated_cards AS (
                UPDATE channel_messages
                SET metadata = jsonb_set(COALESCE(metadata, '{}'::jsonb), '{cardState}', '"rejected"'::jsonb, true),
                    updated_at = now()
                WHERE id IN (SELECT message_id FROM revoked_approvals WHERE message_id IS NOT NULL)
            )
            SELECT id FROM revoked_conns
            "#,
        )
        .bind(plugin_keys)
        .bind(reason)
        .bind(ApprovalKind::BitwardenRead.as_str())
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }

    /// Stop and revoke active connections for revoked plugins while preserving encrypted
    /// historical credentials (`secrets_enc` untouched) so user can uninstall/disconnect cleanly.
    pub async fn revoke_connections_for_plugins(
        &self,
        plugin_keys: &[String],
        reason: &str,
    ) -> Result<u64, DbError> {
        let ids = self
            .revoke_connections_for_plugins_returning_ids(plugin_keys, reason)
            .await?;
        Ok(ids.len() as u64)
    }

    /// Revoke all connections whose `plugin_key` is NOT in the allowed set, atomically revoking
    /// their pending/unconsumed credential approvals and synchronizing their DM approval cards.
    /// Returns the revoked connection IDs so callers can purge in-memory `SecureFillLease`s.
    pub async fn revoke_connections_not_in_allowlist_returning_ids(
        &self,
        allowed_keys: &[String],
        reason: &str,
    ) -> Result<Vec<Uuid>, DbError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            WITH revoked_conns AS (
                UPDATE plugin_connections
                SET status = 'revoked',
                    poll_lease_owner = NULL,
                    poll_lease_expires_at = NULL,
                    last_error = $2,
                    updated_at = now()
                WHERE NOT (plugin_key = ANY($1))
                  AND status NOT IN ('revoked', 'disconnected')
                RETURNING id
            ),
            revoked_approvals AS (
                UPDATE approval_requests
                SET status = 'denied',
                    read_lease_digest = NULL,
                    decision_payload = jsonb_build_object('revokedReason', $2::text),
                    decided_at = now(),
                    updated_at = now()
                WHERE kind = $3
                  AND request_payload->>'connectionId' IN (SELECT id::text FROM revoked_conns)
                  AND (
                      status IN ('pending', 'approval_pending', 'verification_pending')
                      OR (status = 'approved' AND consumed_at IS NULL)
                  )
                RETURNING message_id
            ),
            updated_cards AS (
                UPDATE channel_messages
                SET metadata = jsonb_set(COALESCE(metadata, '{}'::jsonb), '{cardState}', '"rejected"'::jsonb, true),
                    updated_at = now()
                WHERE id IN (SELECT message_id FROM revoked_approvals WHERE message_id IS NOT NULL)
            )
            SELECT id FROM revoked_conns
            "#,
        )
        .bind(allowed_keys)
        .bind(reason)
        .bind(ApprovalKind::BitwardenRead.as_str())
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }

    /// Revoke all connections whose `plugin_key` is NOT in the allowed set.
    pub async fn revoke_connections_not_in_allowlist(
        &self,
        allowed_keys: &[String],
        reason: &str,
    ) -> Result<u64, DbError> {
        let ids = self
            .revoke_connections_not_in_allowlist_returning_ids(allowed_keys, reason)
            .await?;
        Ok(ids.len() as u64)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_invocation(
        &self,
        call_id: &str,
        connection_id: Option<Uuid>,
        bot_id: Option<Uuid>,
        run_id: Option<Uuid>,
        tool_name: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_invocations (
                id, call_id, connection_id, bot_id, run_id, tool_name, status, error, created_at, completed_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), CASE WHEN $7 IN ('completed', 'failed') THEN now() ELSE NULL END)
            ON CONFLICT (call_id) DO UPDATE SET
                status = EXCLUDED.status,
                error = EXCLUDED.error,
                completed_at = EXCLUDED.completed_at
            "#,
        )
        .bind(new_uuid_v7())
        .bind(call_id)
        .bind(connection_id)
        .bind(bot_id)
        .bind(run_id)
        .bind(tool_name)
        .bind(status)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn row_to_installation(r: &sqlx::postgres::PgRow) -> Result<PluginInstallation, DbError> {
    let status: PluginInstallationStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(PluginInstallation {
        id: r.try_get("id")?,
        plugin_key: r.try_get("plugin_key")?,
        version: r.try_get("version")?,
        source_id: r.try_get("source_id")?,
        status,
        manifest: r.try_get("manifest")?,
        install_path: r.try_get("install_path")?,
        sha256: r.try_get("sha256")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_connection(r: &sqlx::postgres::PgRow) -> Result<PluginConnection, DbError> {
    let status: PluginConnectionStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(PluginConnection {
        id: r.try_get("id")?,
        plugin_key: r.try_get("plugin_key")?,
        account_label: r.try_get("account_label")?,
        status,
        config: r.try_get("config")?,
        secrets_enc: r.try_get("secrets_enc")?,
        device_link_state: r.try_get("device_link_state")?,
        poll_lease_owner: r.try_get("poll_lease_owner")?,
        poll_lease_expires_at: r.try_get("poll_lease_expires_at")?,
        last_error: r.try_get("last_error")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
