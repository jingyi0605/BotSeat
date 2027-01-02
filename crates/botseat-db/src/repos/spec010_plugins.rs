//! Spec 010 PostgreSQL 17 repositories strictly aligned with Spec 002 83-table SSOT:
//! Domain 7 tables `59..71` (`plugin_sources`, `plugin_installations`, `plugin_drafts`,
//! `plugin_connections`, `plugin_invocations`, `plugin_work_items`, `plugin_activities`,
//! `external_messaging_bindings`, `external_channel_mappings`, `external_message_receipts`,
//! `external_outbound_deliveries`, `approval_requests`, `process_secrets`) plus reused
//! `outbox_deliveries`, `events`, and `saved_skills`.

use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, ChannelKind, ExternalOutboundStatus, MessageSenderKind,
    MessageStatus, OutboxStatus, PluginConnectionStatus, PluginInstallationStatus,
    PluginInvocationStatus,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    ApprovalRequest, ExternalChannelMapping, ExternalMessageReceipt, ExternalMessagingBinding,
    ExternalOutboundDelivery, NewEvent, PluginActivity, PluginConnection, PluginDraft,
    PluginInstallation, PluginInvocation, PluginSource, PluginWorkItem, ProcessSecret,
};
use botseat_core::storage::{
    StorageBotGrant, StoragePermission, StorageScope, normalize_storage_permissions,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;
use crate::events::EventLogRepo;

/// Result of recording an inbound external message receipt in `68 external_message_receipts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundReceiptOutcome {
    /// Newly recorded receipt with channel message and mapping.
    Accepted {
        receipt_id: Uuid,
        mapping_id: Uuid,
        channel_id: Uuid,
        channel_message_id: Uuid,
    },
    /// Same `(connection_id, provider_message_id)` and same `content_hash`.
    Duplicate {
        receipt_id: Uuid,
        channel_message_id: Option<Uuid>,
    },
    /// Same `(connection_id, provider_message_id)` but different `content_hash`.
    Conflict { existing_hash: String },
}

/// Outcome of atomically consuming one or more approved Login fields on a credential read approval.
#[derive(Debug, Clone)]
pub enum ConsumeCredentialApprovalOutcome {
    Consumed(Box<ApprovalRequest>),
    NotFound,
    FieldNotApproved(String),
    FieldAlreadyConsumed(String),
}

/// Non-secret persisted pre-authorization allowing a specific bot to read explicitly approved
/// Bitwarden / 1Password Login fields without re-prompting (`Spec 010.4.1`).
/// Supports both short-term interactive chat grants (`allow_in_chat = true`, `allow_in_routines = false`,
/// `expires_at = Some(...)`) and permanent grants including routines (`allow_in_chat = true`,
/// `allow_in_routines = true`, `expires_at = None`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineCredentialGrant {
    pub id: Uuid,
    pub owner_user_id: String,
    pub bot_id: Uuid,
    pub connection_id: Uuid,
    pub provider: String,
    pub item_id: String,
    pub vault_id: String,
    pub item_title: String,
    pub account_label: String,
    pub target_hostname: String,
    pub allowed_fields: Vec<String>,
    pub allow_in_chat: bool,
    pub allow_in_routines: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub source_approval_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_status: Option<String>,
}

/// Input parameters for upserting (or merging allowed fields into) a [`RoutineCredentialGrant`].
#[derive(Debug, Clone)]
pub struct UpsertRoutineCredentialGrantInput {
    pub owner_user_id: String,
    pub bot_id: Uuid,
    pub connection_id: Uuid,
    pub provider: String,
    pub item_id: String,
    pub vault_id: String,
    pub item_title: String,
    pub account_label: String,
    pub target_hostname: String,
    pub allowed_fields: Vec<String>,
    pub allow_in_chat: bool,
    pub allow_in_routines: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub source_approval_id: Option<Uuid>,
}

/// Changes applied to a connection row inside [`Spec010PluginRepo::with_connection_locked`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LockedConnectionWrite {
    /// Replacement secrets, encrypted before they are stored.
    pub secrets: Option<Value>,
    /// New status together with the `last_error` to store alongside it.
    pub status: Option<(PluginConnectionStatus, Option<String>)>,
    /// Event appended in the same transaction (e.g. `plugin.connection.disconnected`).
    pub event: Option<NewEvent>,
}

/// Complete Spec 010 repository facade over Domain 7 tables `59..71`.
#[derive(Debug, Clone)]
pub struct Spec010PluginRepo {
    pool: PgPool,
}

impl Spec010PluginRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    // -------------------------------------------------------------------------
    // 59. plugin_sources
    // -------------------------------------------------------------------------

    pub async fn upsert_source(&self, src: &PluginSource) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_sources (
                id, name, kind, url, enabled, last_synced_at, catalog_cache, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            ON CONFLICT (id) DO UPDATE SET
                name = EXCLUDED.name,
                kind = EXCLUDED.kind,
                url = EXCLUDED.url,
                enabled = EXCLUDED.enabled,
                last_synced_at = EXCLUDED.last_synced_at,
                catalog_cache = EXCLUDED.catalog_cache,
                updated_at = now()
            "#,
        )
        .bind(src.id)
        .bind(&src.name)
        .bind(&src.kind)
        .bind(&src.url)
        .bind(src.enabled)
        .bind(src.last_synced_at)
        .bind(&src.catalog_cache)
        .bind(src.created_at)
        .bind(src.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_sources(&self) -> Result<Vec<PluginSource>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, name, kind, url, enabled, last_synced_at, catalog_cache, created_at, updated_at
            FROM plugin_sources
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_source).collect()
    }

    pub async fn get_source(&self, id: Uuid) -> Result<Option<PluginSource>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, name, kind, url, enabled, last_synced_at, catalog_cache, created_at, updated_at
            FROM plugin_sources
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_source).transpose()
    }

    pub async fn update_source_catalog(
        &self,
        id: Uuid,
        catalog_cache: &Value,
    ) -> Result<Option<PluginSource>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_sources
            SET catalog_cache = $2,
                last_synced_at = now(),
                updated_at = now()
            WHERE id = $1
            RETURNING id, name, kind, url, enabled, last_synced_at, catalog_cache, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(catalog_cache)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_source).transpose()
    }

    pub async fn delete_source(&self, id: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM plugin_sources WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // 60. plugin_installations (installed / error ONLY; never drafts)
    // -------------------------------------------------------------------------

    pub async fn upsert_installation(&self, inst: &PluginInstallation) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_installations (
                id, plugin_key, version, source_id, status, manifest, install_path, sha256, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (plugin_key) DO UPDATE SET
                version = EXCLUDED.version,
                source_id = EXCLUDED.source_id,
                status = EXCLUDED.status,
                manifest = EXCLUDED.manifest,
                install_path = EXCLUDED.install_path,
                sha256 = EXCLUDED.sha256,
                updated_at = now()
            "#,
        )
        .bind(inst.id)
        .bind(&inst.plugin_key)
        .bind(&inst.version)
        .bind(inst.source_id)
        .bind(inst.status.as_str())
        .bind(&inst.manifest)
        .bind(&inst.install_path)
        .bind(&inst.sha256)
        .bind(inst.created_at)
        .bind(inst.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_installation(
        &self,
        plugin_key: &str,
    ) -> Result<Option<PluginInstallation>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, plugin_key, version, source_id, status, manifest, install_path, sha256, created_at, updated_at
            FROM plugin_installations
            WHERE plugin_key = $1
            "#,
        )
        .bind(plugin_key)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_installation).transpose()
    }

    pub async fn list_installations(&self) -> Result<Vec<PluginInstallation>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, version, source_id, status, manifest, install_path, sha256, created_at, updated_at
            FROM plugin_installations
            ORDER BY plugin_key ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_installation).collect()
    }

    pub async fn set_installation_package_archive(
        &self,
        plugin_key: &str,
        archive: Option<&[u8]>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE plugin_installations
            SET previous_package_archive = COALESCE(package_archive, previous_package_archive),
                package_archive = $2,
                updated_at = now()
            WHERE plugin_key = $1
            "#,
        )
        .bind(plugin_key)
        .bind(archive)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_installation_package_archive(
        &self,
        plugin_key: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        let row =
            sqlx::query("SELECT package_archive FROM plugin_installations WHERE plugin_key = $1")
                .bind(plugin_key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.and_then(|r| {
            r.try_get::<Option<Vec<u8>>, _>("package_archive")
                .ok()
                .flatten()
        }))
    }

    pub async fn restore_previous_installation_package_archive(
        &self,
        plugin_key: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        let row = sqlx::query(
            "SELECT previous_package_archive FROM plugin_installations WHERE plugin_key = $1",
        )
        .bind(plugin_key)
        .fetch_optional(&self.pool)
        .await?;
        let prev = row.and_then(|r| {
            r.try_get::<Option<Vec<u8>>, _>("previous_package_archive")
                .ok()
                .flatten()
        });
        sqlx::query(
            r#"
            UPDATE plugin_installations
            SET package_archive = previous_package_archive,
                previous_package_archive = NULL,
                updated_at = now()
            WHERE plugin_key = $1
            "#,
        )
        .bind(plugin_key)
        .execute(&self.pool)
        .await?;
        Ok(prev)
    }

    /// Uninstall a plugin and clean up its connections, credential approvals, process secrets, and synced skills atomically.
    pub async fn uninstall_plugin(&self, plugin_key: &str) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let _: i64 = sqlx::query_scalar(
            r#"
            WITH revoked AS (
                UPDATE approval_requests
                SET status = 'denied',
                    read_lease_digest = NULL,
                    decision_payload = jsonb_build_object('revokedReason', 'plugin_uninstalled'::text),
                    decided_at = now(),
                    updated_at = now()
                WHERE kind = $1
                  AND request_payload->>'connectionId' IN (
                      SELECT id::text FROM plugin_connections WHERE plugin_key = $2
                  )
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
                WHERE id IN (SELECT message_id FROM revoked WHERE message_id IS NOT NULL)
            )
            SELECT COUNT(*)::bigint FROM revoked
            "#,
        )
        .bind(ApprovalKind::BitwardenRead.as_str())
        .bind(plugin_key)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM plugin_connections WHERE plugin_key = $1")
            .bind(plugin_key)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM process_secrets WHERE owner_key = $1")
            .bind(format!("plugin:{plugin_key}"))
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM saved_skills WHERE source_plugin_id = $1")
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

    /// Synchronize a plugin's declared skills into `14 saved_skills` (`source_plugin_id = plugin_key`).
    pub async fn sync_plugin_skills(
        &self,
        plugin_key: &str,
        skills: &[(String, String, Option<String>, String)],
    ) -> Result<usize, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM saved_skills WHERE source_plugin_id = $1")
            .bind(plugin_key)
            .execute(&mut *tx)
            .await?;
        let mut inserted = 0usize;
        for (slug, name, desc, body) in skills {
            let scoped_slug = format!("{plugin_key}--{slug}");
            sqlx::query(
                r#"
                INSERT INTO saved_skills (
                    id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
                )
                VALUES ($1, NULL, $2, $3, $4, '{}'::jsonb, $5, $6, now(), now())
                ON CONFLICT (COALESCE(bot_id, '00000000-0000-0000-0000-000000000000'::uuid), slug)
                DO UPDATE SET
                    name = EXCLUDED.name,
                    description = EXCLUDED.description,
                    body = EXCLUDED.body,
                    source_plugin_id = EXCLUDED.source_plugin_id,
                    updated_at = now()
                "#,
            )
            .bind(new_uuid_v7())
            .bind(&scoped_slug)
            .bind(name)
            .bind(desc)
            .bind(body)
            .bind(plugin_key)
            .execute(&mut *tx)
            .await?;
            inserted += 1;
        }
        tx.commit().await?;
        Ok(inserted)
    }

    // -------------------------------------------------------------------------
    // 61. plugin_drafts (dedicated table; never pollutes plugin_installations)
    // -------------------------------------------------------------------------

    pub async fn insert_draft(&self, draft: &PluginDraft) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_drafts (
                id, plugin_key, source_kind, manifest, archive_sha256, validation_errors, status, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#,
        )
        .bind(draft.id)
        .bind(&draft.plugin_key)
        .bind(&draft.source_kind)
        .bind(&draft.manifest)
        .bind(&draft.archive_sha256)
        .bind(&draft.validation_errors)
        .bind(&draft.status)
        .bind(draft.created_at)
        .bind(draft.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_draft(&self, id: Uuid) -> Result<Option<PluginDraft>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, plugin_key, source_kind, manifest, archive_sha256, validation_errors, status, created_at, updated_at
            FROM plugin_drafts
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_draft).transpose()
    }

    pub async fn list_drafts(&self) -> Result<Vec<PluginDraft>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, source_kind, manifest, archive_sha256, validation_errors, status, created_at, updated_at
            FROM plugin_drafts
            ORDER BY updated_at DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_draft).collect()
    }

    pub async fn update_draft(
        &self,
        id: Uuid,
        manifest: &Value,
        validation_errors: &Value,
        status: &str,
    ) -> Result<Option<PluginDraft>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_drafts
            SET manifest = $2,
                validation_errors = $3,
                status = $4,
                updated_at = now()
            WHERE id = $1
            RETURNING id, plugin_key, source_kind, manifest, archive_sha256, validation_errors, status, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(manifest)
        .bind(validation_errors)
        .bind(status)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_draft).transpose()
    }

    pub async fn delete_draft(&self, id: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM plugin_drafts WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn set_draft_package_archive(
        &self,
        id: Uuid,
        archive: Option<&[u8]>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE plugin_drafts
            SET package_archive = $2,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(archive)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_draft_package_archive(&self, id: Uuid) -> Result<Option<Vec<u8>>, DbError> {
        let row = sqlx::query("SELECT package_archive FROM plugin_drafts WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| {
            r.try_get::<Option<Vec<u8>>, _>("package_archive")
                .ok()
                .flatten()
        }))
    }

    // -------------------------------------------------------------------------
    // 62. plugin_connections (with AES-256-GCM envelope secrets & DB-clock leases)
    // -------------------------------------------------------------------------

    pub async fn insert_connection(&self, conn: &PluginConnection) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_connections (
                id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            "#,
        )
        .bind(conn.id)
        .bind(&conn.plugin_key)
        .bind(&conn.account_label)
        .bind(conn.status.as_str())
        .bind(&conn.config)
        .bind(&conn.secrets_enc)
        .bind(&conn.device_link_state)
        .bind(&conn.poll_lease_owner)
        .bind(conn.poll_lease_expires_at)
        .bind(&conn.last_error)
        .bind(conn.created_at)
        .bind(conn.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_connection(&self, id: Uuid) -> Result<Option<PluginConnection>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                   poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            FROM plugin_connections
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_connection).transpose()
    }

    pub async fn list_connections(
        &self,
        plugin_key: Option<&str>,
    ) -> Result<Vec<PluginConnection>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                   poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            FROM plugin_connections
            WHERE ($1::text IS NULL OR plugin_key = $1)
            ORDER BY created_at ASC
            "#,
        )
        .bind(plugin_key)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_connection).collect()
    }

    pub async fn list_connections_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<PluginConnection>, DbError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"
            SELECT id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                   poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            FROM plugin_connections
            WHERE id = ANY($1)
            "#,
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_connection).collect()
    }

    pub async fn update_connection_state(
        &self,
        id: Uuid,
        status: PluginConnectionStatus,
        config: &Value,
        secrets_enc: Option<&[u8]>,
        last_error: Option<&str>,
    ) -> Result<Option<PluginConnection>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_connections
            SET status = $2,
                config = $3,
                secrets_enc = COALESCE($4, secrets_enc),
                last_error = $5,
                updated_at = now()
            WHERE id = $1
            RETURNING id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                      poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(status.as_str())
        .bind(config)
        .bind(secrets_enc)
        .bind(last_error)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_connection).transpose()
    }

    pub async fn set_connection_secrets(
        &self,
        id: Uuid,
        auth_secret: &[u8],
        secrets_json: &Value,
    ) -> Result<(), DbError> {
        let bytes = serde_json::to_vec(secrets_json)
            .map_err(|e| DbError::Crypto(format!("Failed serializing connection secrets: {e}")))?;
        let enc = encrypt_secret(auth_secret, &bytes)?;
        sqlx::query(
            "UPDATE plugin_connections SET secrets_enc = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(&enc)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Run `f` while holding a `FOR UPDATE` lock on one connection row.
    ///
    /// The server and the worker both refresh OAuth tokens, and providers such as Notion rotate
    /// the refresh token on every use, so two unsynchronized refreshes would invalidate each
    /// other. The row lock serializes them across processes. `f` receives the locked row and its
    /// decrypted secrets; the [`LockedConnectionWrite`] it returns is applied in the same
    /// transaction, so a concurrent re-authorization can never be overwritten by a stale result.
    /// `f` must not write this connection through another pool connection, or it would wait on
    /// this lock. Secrets that cannot be decrypted are passed as `{}`, like other callers of
    /// [`Self::decrypt_connection_secrets`]. Returns `Ok(None)` when the connection does not exist.
    pub async fn with_connection_locked<F, Fut, R>(
        &self,
        id: Uuid,
        auth_secret: &[u8],
        f: F,
    ) -> Result<Option<R>, DbError>
    where
        F: FnOnce(PluginConnection, Value) -> Fut,
        Fut: std::future::Future<Output = (LockedConnectionWrite, R)>,
    {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                   poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            FROM plugin_connections
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let conn = row_to_connection(&row)?;
        let secrets = self
            .decrypt_connection_secrets(&conn, auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let (write, result) = f(conn, secrets).await;
        let secrets_enc = match write.secrets {
            Some(next) => {
                let bytes = serde_json::to_vec(&next).map_err(|e| {
                    DbError::Crypto(format!("Failed serializing connection secrets: {e}"))
                })?;
                Some(encrypt_secret(auth_secret, &bytes)?)
            }
            None => None,
        };
        if secrets_enc.is_some() || write.status.is_some() {
            let (status, last_error) = match &write.status {
                Some((status, last_error)) => (Some(status.as_str()), last_error.as_deref()),
                None => (None, None),
            };
            sqlx::query(
                r#"
                UPDATE plugin_connections
                SET secrets_enc = COALESCE($2, secrets_enc),
                    status = COALESCE($3, status),
                    last_error = CASE WHEN $3::text IS NULL THEN last_error ELSE $4 END,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(id)
            .bind(secrets_enc)
            .bind(status)
            .bind(last_error)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(event) = &write.event {
            EventLogRepo::append_in_tx(&mut tx, event).await?;
        }
        tx.commit().await?;
        Ok(Some(result))
    }

    pub async fn decrypt_connection_secrets(
        &self,
        conn: &PluginConnection,
        auth_secret: &[u8],
    ) -> Result<Value, DbError> {
        let Some(ref blob) = conn.secrets_enc else {
            return Ok(json!({}));
        };
        let plain = decrypt_secret(auth_secret, blob)?;
        serde_json::from_slice(&plain)
            .map_err(|e| DbError::Crypto(format!("Invalid decrypted secrets JSON: {e}")))
    }

    pub async fn update_device_link_state(
        &self,
        id: Uuid,
        device_link_state: Option<&Value>,
        status: Option<PluginConnectionStatus>,
    ) -> Result<Option<PluginConnection>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_connections
            SET device_link_state = $2,
                status = COALESCE($3, status),
                updated_at = now()
            WHERE id = $1
            RETURNING id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                      poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(device_link_state)
        .bind(status.map(|s| s.as_str()))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_connection).transpose()
    }

    pub async fn rename_connection_account(
        &self,
        id: Uuid,
        account_label: &str,
    ) -> Result<Option<PluginConnection>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_connections
            SET account_label = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, plugin_key, account_label, status, config, secrets_enc, device_link_state,
                      poll_lease_owner, poll_lease_expires_at, last_error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(account_label)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_connection).transpose()
    }

    pub async fn delete_connection(&self, id: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM plugin_connections WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Acquire or renew DB-clock event poll lease on `plugin_connections` (60s lease).
    pub async fn acquire_connection_poll_lease(
        &self,
        connection_id: Uuid,
        lease_owner: &str,
        lease_secs: i32,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE plugin_connections
            SET poll_lease_owner = $2,
                poll_lease_expires_at = now() + make_interval(secs => $3),
                updated_at = now()
            WHERE id = $1
              AND status = 'ready'
              AND (
                  poll_lease_owner IS NULL
                  OR poll_lease_owner = $2
                  OR poll_lease_expires_at IS NULL
                  OR poll_lease_expires_at <= now()
              )
            "#,
        )
        .bind(connection_id)
        .bind(lease_owner)
        .bind(lease_secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Update `config.event_cursor` strictly if caller still owns the poll lease.
    pub async fn advance_connection_event_cursor(
        &self,
        connection_id: Uuid,
        lease_owner: &str,
        new_cursor: &str,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE plugin_connections
            SET config = jsonb_set(COALESCE(config, '{}'::jsonb), '{event_cursor}', to_jsonb($3::text)),
                updated_at = now()
            WHERE id = $1 AND poll_lease_owner = $2
            "#,
        )
        .bind(connection_id)
        .bind(lease_owner)
        .bind(new_cursor)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    // -------------------------------------------------------------------------
    // 63. plugin_invocations (idempotent call_id + Bot attribution lookup)
    // -------------------------------------------------------------------------

    /// Insert a new invocation row or return the existing row on `call_id` collision.
    /// Returns `(invocation, created_new)`.
    pub async fn begin_invocation(
        &self,
        inv: &PluginInvocation,
    ) -> Result<(PluginInvocation, bool), DbError> {
        let inserted = sqlx::query(
            r#"
            INSERT INTO plugin_invocations (
                id, call_id, connection_id, bot_id, run_id, tool_name, status, duration_ms, error, created_at, completed_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            ON CONFLICT (call_id) DO NOTHING
            RETURNING id, call_id, connection_id, bot_id, run_id, tool_name, status, duration_ms, error, created_at, completed_at
            "#,
        )
        .bind(inv.id)
        .bind(&inv.call_id)
        .bind(inv.connection_id)
        .bind(inv.bot_id)
        .bind(inv.run_id)
        .bind(&inv.tool_name)
        .bind(inv.status.as_str())
        .bind(inv.duration_ms)
        .bind(&inv.error)
        .bind(inv.created_at)
        .bind(inv.completed_at)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = inserted {
            return Ok((row_to_invocation(&row)?, true));
        }

        let existing = self
            .get_invocation_by_call_id(&inv.call_id)
            .await?
            .ok_or_else(|| {
                DbError::Core(botseat_core::CoreError::not_found(
                    "plugin_invocation_not_found",
                    "Plugin invocation record not found after conflict",
                ))
            })?;
        Ok((existing, false))
    }

    pub async fn get_invocation_by_call_id(
        &self,
        call_id: &str,
    ) -> Result<Option<PluginInvocation>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, call_id, connection_id, bot_id, run_id, tool_name, status, duration_ms, error, created_at, completed_at
            FROM plugin_invocations
            WHERE call_id = $1
            "#,
        )
        .bind(call_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_invocation).transpose()
    }

    pub async fn finish_invocation(
        &self,
        call_id: &str,
        status: PluginInvocationStatus,
        duration_ms: i32,
        error: Option<&str>,
    ) -> Result<Option<PluginInvocation>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE plugin_invocations
            SET status = $2,
                duration_ms = $3,
                error = $4,
                completed_at = now()
            WHERE call_id = $1
            RETURNING id, call_id, connection_id, bot_id, run_id, tool_name, status, duration_ms, error, created_at, completed_at
            "#,
        )
        .bind(call_id)
        .bind(status.as_str())
        .bind(duration_ms)
        .bind(error)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_invocation).transpose()
    }

    /// Look up whether a Bot locally invoked `created_by_tool` on `connection_id` (trusted attribution).
    pub async fn find_bot_attribution(
        &self,
        connection_id: Uuid,
        tool_name: &str,
        call_id_hint: Option<&str>,
    ) -> Result<Option<(Uuid, Option<Uuid>)>, DbError> {
        // A connection can be shared by multiple Bots. The latest call may belong to another owner.
        let Some(call_id) = call_id_hint.filter(|id| !id.trim().is_empty()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT bot_id, run_id
            FROM plugin_invocations
            WHERE connection_id = $1
              AND tool_name = $2
              AND bot_id IS NOT NULL
              AND call_id = $3
            "#,
        )
        .bind(connection_id)
        .bind(tool_name)
        .bind(call_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| {
            let bot_id: Option<Uuid> = r.try_get("bot_id").ok().flatten();
            let run_id: Option<Uuid> = r.try_get("run_id").ok().flatten();
            bot_id.map(|b| (b, run_id))
        }))
    }

    // -------------------------------------------------------------------------
    // 64. plugin_work_items & 65. plugin_activities (+ plugin_work.changed event)
    // -------------------------------------------------------------------------

    pub async fn upsert_work_item_and_emit_event(
        &self,
        item: &PluginWorkItem,
        plugin_key: &str,
        revision: u32,
    ) -> Result<(PluginWorkItem, bool), DbError> {
        let mut tx = self.pool.begin().await?;

        let prev = sqlx::query(
            "SELECT * FROM plugin_work_items WHERE connection_id = $1 AND external_id = $2 FOR UPDATE",
        )
        .bind(item.connection_id)
        .bind(&item.external_id)
        .fetch_optional(&mut *tx)
        .await?;

        let changed = match prev {
            None => true,
            Some(r) => {
                let current = row_to_work_item(&r)?;
                let version = u64::from(revision);
                if current.summary["revision"]
                    .as_u64()
                    .is_some_and(|n| n > version)
                    || (current.summary["acknowledgedRevision"].as_u64() == Some(version)
                        && current.state == item.state
                        && item.attention.is_some())
                {
                    tx.commit().await?;
                    return Ok((current, false));
                }
                current.state != item.state
                    || current.attention != item.attention
                    || current.summary["revision"] != item.summary["revision"]
            }
        };

        let row = sqlx::query(
            r#"
            INSERT INTO plugin_work_items (
                id, connection_id, external_id, agent_type, bot_id, state, attention, summary, updated_at, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (connection_id, external_id) DO UPDATE SET
                agent_type = COALESCE(EXCLUDED.agent_type, plugin_work_items.agent_type),
                bot_id = COALESCE(EXCLUDED.bot_id, plugin_work_items.bot_id),
                state = EXCLUDED.state,
                attention = EXCLUDED.attention,
                summary = EXCLUDED.summary,
                updated_at = now()
            RETURNING id, connection_id, external_id, agent_type, bot_id, state, attention, summary, updated_at, created_at
            "#,
        )
        .bind(item.id)
        .bind(item.connection_id)
        .bind(&item.external_id)
        .bind(&item.agent_type)
        .bind(item.bot_id)
        .bind(&item.state)
        .bind(&item.attention)
        .bind(&item.summary)
        .bind(item.updated_at)
        .bind(item.created_at)
        .fetch_one(&mut *tx)
        .await?;

        let saved = row_to_work_item(&row)?;

        if changed {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: botseat_core::event_topics::PLUGIN_WORK_CHANGED.to_owned(),
                    entity_id: Some(saved.id.to_string()),
                    payload: json!({
                        "connectionId": saved.connection_id,
                        "pluginKey": plugin_key,
                        "workItemId": saved.id,
                        "externalId": saved.external_id,
                        "state": saved.state,
                        "attention": saved.attention,
                        "revision": revision,
                        "changedAt": saved.updated_at,
                    }),
                },
            )
            .await?;

            sqlx::query(
                r#"
                INSERT INTO plugin_activities (id, connection_id, plugin_key, bot_id, kind, summary, payload, created_at)
                VALUES ($1, $2, $3, $4, 'work_item_changed', $5, $6, now())
                "#,
            )
            .bind(new_uuid_v7())
            .bind(saved.connection_id)
            .bind(plugin_key)
            .bind(saved.bot_id)
            .bind(format!("Work item {} -> {}", saved.external_id, saved.state))
            .bind(json!({
                "workItemId": saved.id,
                "externalId": saved.external_id,
                "state": saved.state,
                "attention": saved.attention,
                "revision": revision,
            }))
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok((saved, changed))
    }

    pub async fn insert_activity(&self, act: &PluginActivity) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_activities (id, connection_id, plugin_key, bot_id, kind, summary, payload, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(act.id)
        .bind(act.connection_id)
        .bind(&act.plugin_key)
        .bind(act.bot_id)
        .bind(&act.kind)
        .bind(&act.summary)
        .bind(&act.payload)
        .bind(act.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_activities(
        &self,
        connection_id: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<PluginActivity>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, connection_id, plugin_key, bot_id, kind, summary, payload, created_at
            FROM plugin_activities
            WHERE ($1::uuid IS NULL OR connection_id = $1)
            ORDER BY created_at DESC
            LIMIT $2
            "#,
        )
        .bind(connection_id)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_activity).collect()
    }

    // -------------------------------------------------------------------------
    // 66. external_messaging_bindings (zero sentinel rows!)
    // -------------------------------------------------------------------------

    pub async fn upsert_messaging_binding(
        &self,
        binding: &ExternalMessagingBinding,
    ) -> Result<ExternalMessagingBinding, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO external_messaging_bindings (
                id, platform, connection_id, bot_id, enabled, inbound_cursor,
                poll_lease_owner, poll_lease_expires_at, reply_window_hours, config, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            ON CONFLICT (connection_id) DO UPDATE SET
                platform = EXCLUDED.platform,
                bot_id = EXCLUDED.bot_id,
                enabled = EXCLUDED.enabled,
                reply_window_hours = EXCLUDED.reply_window_hours,
                config = EXCLUDED.config,
                updated_at = now()
            RETURNING id, platform, connection_id, bot_id, enabled, inbound_cursor,
                      poll_lease_owner, poll_lease_expires_at, reply_window_hours, config, created_at, updated_at
            "#,
        )
        .bind(binding.id)
        .bind(&binding.platform)
        .bind(binding.connection_id)
        .bind(binding.bot_id)
        .bind(binding.enabled)
        .bind(&binding.inbound_cursor)
        .bind(&binding.poll_lease_owner)
        .bind(binding.poll_lease_expires_at)
        .bind(binding.reply_window_hours)
        .bind(&binding.config)
        .bind(binding.created_at)
        .bind(binding.updated_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_binding(&row)
    }

    pub async fn get_messaging_binding_by_connection(
        &self,
        connection_id: Uuid,
    ) -> Result<Option<ExternalMessagingBinding>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, platform, connection_id, bot_id, enabled, inbound_cursor,
                   poll_lease_owner, poll_lease_expires_at, reply_window_hours, config, created_at, updated_at
            FROM external_messaging_bindings
            WHERE connection_id = $1
            "#,
        )
        .bind(connection_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_binding).transpose()
    }

    /// Observed external chat peers for a connection: `(external_chat_id, last_inbound_at, updated_at)`.
    pub async fn list_external_chat_peers(
        &self,
        connection_id: Uuid,
    ) -> Result<Vec<(String, Option<DateTime<Utc>>, DateTime<Utc>)>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT external_chat_id, last_inbound_at, updated_at
            FROM external_channel_mappings
            WHERE connection_id = $1
            ORDER BY external_chat_id ASC
            "#,
        )
        .bind(connection_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("external_chat_id")?,
                    row.try_get("last_inbound_at")?,
                    row.try_get("updated_at")?,
                ))
            })
            .collect()
    }

    pub async fn list_enabled_messaging_bindings(
        &self,
    ) -> Result<Vec<ExternalMessagingBinding>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, platform, connection_id, bot_id, enabled, inbound_cursor,
                   poll_lease_owner, poll_lease_expires_at, reply_window_hours, config, created_at, updated_at
            FROM external_messaging_bindings
            WHERE enabled = true
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_binding).collect()
    }

    pub async fn delete_messaging_binding(&self, connection_id: Uuid) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM external_messaging_bindings WHERE connection_id = $1")
            .bind(connection_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Acquire or renew DB-clock 60s poll lease on `external_messaging_bindings`.
    pub async fn acquire_messaging_poll_lease(
        &self,
        connection_id: Uuid,
        lease_owner: &str,
        lease_secs: i32,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE external_messaging_bindings
            SET poll_lease_owner = $2,
                poll_lease_expires_at = now() + make_interval(secs => $3),
                updated_at = now()
            WHERE connection_id = $1
              AND enabled = true
              AND (
                  poll_lease_owner IS NULL
                  OR poll_lease_owner = $2
                  OR poll_lease_expires_at IS NULL
                  OR poll_lease_expires_at <= now()
              )
            "#,
        )
        .bind(connection_id)
        .bind(lease_owner)
        .bind(lease_secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Advance `inbound_cursor` via CAS strictly if the caller still owns the poll lease.
    pub async fn advance_messaging_cursor(
        &self,
        connection_id: Uuid,
        lease_owner: &str,
        new_cursor: &str,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE external_messaging_bindings
            SET inbound_cursor = $3,
                updated_at = now()
            WHERE connection_id = $1 AND poll_lease_owner = $2
            "#,
        )
        .bind(connection_id)
        .bind(lease_owner)
        .bind(new_cursor)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    // -------------------------------------------------------------------------
    // 67. external_channel_mappings & 68. external_message_receipts
    // -------------------------------------------------------------------------

    /// Atomically deduplicate an inbound external message using `(connection_id, provider_message_id)`,
    /// lock per-peer mapping via `pg_advisory_xact_lock(hashtext(...))`, create or reuse
    /// `external_channel_mappings`, and optionally insert the user message into `channel_messages`.
    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_inbound_message_atomic(
        &self,
        platform: &str,
        connection_id: Uuid,
        bot_id: Uuid,
        owner_user_id: &str,
        external_chat_id: &str,
        provider_message_id: &str,
        content_hash: &str,
        message_text: &str,
        metadata: &Value,
        occurred_at: DateTime<Utc>,
        suppress_bot_message: bool,
    ) -> Result<InboundReceiptOutcome, DbError> {
        let mut tx = self.pool.begin().await?;

        // Serialize concurrent inbound messages for the same (connection_id, external_chat_id)
        let lock_key = format!("external-peer:{connection_id}:{external_chat_id}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&lock_key)
            .execute(&mut *tx)
            .await?;

        // 1. Check existing receipt
        if let Some(existing) = sqlx::query(
            r#"
            SELECT id, content_hash, channel_message_id
            FROM external_message_receipts
            WHERE connection_id = $1 AND provider_message_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(provider_message_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            let existing_hash: String = existing.try_get("content_hash")?;
            let receipt_id: Uuid = existing.try_get("id")?;
            let channel_message_id: Option<Uuid> = existing.try_get("channel_message_id")?;
            tx.commit().await?;
            if existing_hash == content_hash {
                return Ok(InboundReceiptOutcome::Duplicate {
                    receipt_id,
                    channel_message_id,
                });
            }
            return Ok(InboundReceiptOutcome::Conflict { existing_hash });
        }

        // 2. Resolve target Bot's home `bot_dm` channel when available so external chat joins the
        //    same conversation thread & context as the desktop app (falling back to ExternalDm if
        //    no home `bot_dm` channel exists yet).
        let home_bot_dm_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT c.id
            FROM channels c
            INNER JOIN channel_members cm ON cm.channel_id = c.id
            WHERE c.kind = 'bot_dm'
              AND cm.bot_id = $1
              AND c.archived_at IS NULL
            ORDER BY c.created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?;

        let (mapping_id, channel_id) = match sqlx::query(
            r#"
            SELECT id, bot_id, channel_id
            FROM external_channel_mappings
            WHERE connection_id = $1 AND external_chat_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(external_chat_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            Some(row) => {
                let mid: Uuid = row.try_get("id")?;
                let existing_bot_id: Uuid = row.try_get("bot_id")?;
                let existing_cid: Uuid = row.try_get("channel_id")?;
                let target_cid = if let Some(home_cid) = home_bot_dm_id {
                    home_cid
                } else if existing_bot_id == bot_id {
                    existing_cid
                } else {
                    // Rebound to a different Bot that has no `bot_dm` channel yet: allocate an
                    // isolated ExternalDm channel owned by the new Bot rather than leaking into
                    // the previous Bot's channel.
                    let new_cid = new_uuid_v7();
                    let direct_key =
                        format!("external:{connection_id}:{external_chat_id}:{bot_id}");
                    sqlx::query(
                        r#"
                        INSERT INTO channels (id, kind, name, direct_key, metadata, created_at, updated_at)
                        VALUES ($1, $2, $3, $4, $5, now(), now())
                        "#,
                    )
                    .bind(new_cid)
                    .bind(ChannelKind::ExternalDm.as_str())
                    .bind(format!("{platform}:{external_chat_id}"))
                    .bind(&direct_key)
                    .bind(json!({
                        "ownerUserId": owner_user_id,
                        "platform": platform,
                        "connectionId": connection_id,
                        "externalChatId": external_chat_id,
                        "botId": bot_id,
                    }))
                    .execute(&mut *tx)
                    .await?;

                    sqlx::query(
                        r#"
                        INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
                        VALUES ($1, $2, 0, now())
                        ON CONFLICT (channel_id, bot_id) DO NOTHING
                        "#,
                    )
                    .bind(new_cid)
                    .bind(bot_id)
                    .execute(&mut *tx)
                    .await?;
                    new_cid
                };
                if existing_bot_id != bot_id || existing_cid != target_cid {
                    sqlx::query(
                        r#"
                        UPDATE external_channel_mappings
                        SET bot_id = $2, channel_id = $3, last_inbound_at = $4, updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(mid)
                    .bind(bot_id)
                    .bind(target_cid)
                    .bind(occurred_at)
                    .execute(&mut *tx)
                    .await?;
                } else {
                    sqlx::query(
                        "UPDATE external_channel_mappings SET last_inbound_at = $2, updated_at = now() WHERE id = $1",
                    )
                    .bind(mid)
                    .bind(occurred_at)
                    .execute(&mut *tx)
                    .await?;
                }
                (mid, target_cid)
            }
            None => {
                let cid = if let Some(home_cid) = home_bot_dm_id {
                    home_cid
                } else {
                    let new_cid = new_uuid_v7();
                    let direct_key =
                        format!("external:{connection_id}:{external_chat_id}:{bot_id}");
                    sqlx::query(
                        r#"
                        INSERT INTO channels (id, kind, name, direct_key, metadata, created_at, updated_at)
                        VALUES ($1, $2, $3, $4, $5, now(), now())
                        "#,
                    )
                    .bind(new_cid)
                    .bind(ChannelKind::ExternalDm.as_str())
                    .bind(format!("{platform}:{external_chat_id}"))
                    .bind(&direct_key)
                    .bind(json!({
                        "ownerUserId": owner_user_id,
                        "platform": platform,
                        "connectionId": connection_id,
                        "externalChatId": external_chat_id,
                        "botId": bot_id,
                    }))
                    .execute(&mut *tx)
                    .await?;

                    sqlx::query(
                        r#"
                        INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
                        VALUES ($1, $2, 0, now())
                        ON CONFLICT (channel_id, bot_id) DO NOTHING
                        "#,
                    )
                    .bind(new_cid)
                    .bind(bot_id)
                    .execute(&mut *tx)
                    .await?;
                    new_cid
                };

                let mid = new_uuid_v7();
                sqlx::query(
                    r#"
                    INSERT INTO external_channel_mappings (
                        id, platform, connection_id, external_chat_id, bot_id, channel_id,
                        last_inbound_at, created_at, updated_at
                    )
                    VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now())
                    "#,
                )
                .bind(mid)
                .bind(platform)
                .bind(connection_id)
                .bind(external_chat_id)
                .bind(bot_id)
                .bind(cid)
                .bind(occurred_at)
                .execute(&mut *tx)
                .await?;
                (mid, cid)
            }
        };

        // 3. Write channel message (unless renewal reply suppresses bot wake/message)
        let msg_id = new_uuid_v7();
        let stored_msg_id = if suppress_bot_message {
            None
        } else {
            sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, conversation_source,
                    content, message_status, metadata, created_at, updated_at
                )
                VALUES ($1, $2, $3, NULL, 'external', $4, $5, $6, $7, $7)
                "#,
            )
            .bind(msg_id)
            .bind(channel_id)
            .bind(MessageSenderKind::User.as_str())
            .bind(message_text)
            .bind(MessageStatus::Completed.as_str())
            .bind(metadata)
            .bind(occurred_at)
            .execute(&mut *tx)
            .await?;

            sqlx::query("UPDATE channels SET updated_at = now() WHERE id = $1")
                .bind(channel_id)
                .execute(&mut *tx)
                .await?;

            crate::EventLogRepo::append_in_tx(
                &mut tx,
                &botseat_core::models::NewEvent {
                    topic: botseat_core::event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(msg_id.to_string()),
                    payload: json!({
                        "channelId": channel_id,
                        "messageId": msg_id,
                        "botId": bot_id,
                        "platform": platform,
                        "conversationSource": "external",
                    }),
                },
            )
            .await?;
            Some(msg_id)
        };

        // 4. Write idempotent receipt
        let receipt_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO external_message_receipts (
                id, connection_id, provider_message_id, content_hash, channel_message_id, received_at
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(receipt_id)
        .bind(connection_id)
        .bind(provider_message_id)
        .bind(content_hash)
        .bind(stored_msg_id)
        .bind(occurred_at)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(InboundReceiptOutcome::Accepted {
            receipt_id,
            mapping_id,
            channel_id,
            channel_message_id: msg_id,
        })
    }

    pub async fn get_channel_mapping(
        &self,
        connection_id: Uuid,
        external_chat_id: &str,
    ) -> Result<Option<ExternalChannelMapping>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, platform, connection_id, external_chat_id, bot_id, channel_id,
                   last_inbound_at, window_reminder_sent_at, created_at, updated_at
            FROM external_channel_mappings
            WHERE connection_id = $1 AND external_chat_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(external_chat_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_channel_mapping).transpose()
    }

    pub async fn list_channel_mappings_for_connection(
        &self,
        connection_id: Uuid,
    ) -> Result<Vec<ExternalChannelMapping>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, platform, connection_id, external_chat_id, bot_id, channel_id,
                   last_inbound_at, window_reminder_sent_at, created_at, updated_at
            FROM external_channel_mappings
            WHERE connection_id = $1
            ORDER BY updated_at DESC
            "#,
        )
        .bind(connection_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_channel_mapping).collect()
    }

    pub async fn mark_mapping_window_reminder_sent(
        &self,
        mapping_id: Uuid,
        sent_at: DateTime<Utc>,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE external_channel_mappings SET window_reminder_sent_at = $2, updated_at = now() WHERE id = $1",
        )
        .bind(mapping_id)
        .bind(sent_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_receipt(
        &self,
        connection_id: Uuid,
        provider_message_id: &str,
    ) -> Result<Option<ExternalMessageReceipt>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, connection_id, provider_message_id, content_hash, channel_message_id, received_at
            FROM external_message_receipts
            WHERE connection_id = $1 AND provider_message_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(provider_message_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_receipt).transpose()
    }

    // -------------------------------------------------------------------------
    // 69. external_outbound_deliveries (120s lease, `sending` -> `uncertain` NEVER resends)
    // -------------------------------------------------------------------------

    /// Create or return an existing outbound delivery by unique `delivery_key`.
    /// Returns `(delivery, created_new)`.
    pub async fn create_or_get_outbound_delivery(
        &self,
        delivery: &ExternalOutboundDelivery,
    ) -> Result<(ExternalOutboundDelivery, bool), DbError> {
        let inserted = sqlx::query(
            r#"
            INSERT INTO external_outbound_deliveries (
                id, connection_id, mapping_id, delivery_key, source_message_id, status,
                lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
            ON CONFLICT (delivery_key) DO NOTHING
            RETURNING id, connection_id, mapping_id, delivery_key, source_message_id, status,
                      lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                      created_at, updated_at
            "#,
        )
        .bind(delivery.id)
        .bind(delivery.connection_id)
        .bind(delivery.mapping_id)
        .bind(&delivery.delivery_key)
        .bind(delivery.source_message_id)
        .bind(delivery.status.as_str())
        .bind(&delivery.lease_owner)
        .bind(delivery.lease_expires_at)
        .bind(&delivery.provider_message_id)
        .bind(&delivery.payload)
        .bind(delivery.attempts)
        .bind(&delivery.last_error)
        .bind(delivery.created_at)
        .bind(delivery.updated_at)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = inserted {
            return Ok((row_to_outbound_delivery(&row)?, true));
        }

        let existing = self
            .get_outbound_delivery_by_key(&delivery.delivery_key)
            .await?
            .ok_or_else(|| {
                DbError::Core(botseat_core::CoreError::not_found(
                    "external_outbound_delivery_not_found",
                    "External outbound delivery record not found after conflict",
                ))
            })?;
        Ok((existing, false))
    }

    pub async fn get_outbound_delivery_by_key(
        &self,
        delivery_key: &str,
    ) -> Result<Option<ExternalOutboundDelivery>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, connection_id, mapping_id, delivery_key, source_message_id, status,
                   lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                   created_at, updated_at
            FROM external_outbound_deliveries
            WHERE delivery_key = $1
            "#,
        )
        .bind(delivery_key)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_outbound_delivery).transpose()
    }

    pub async fn get_outbound_delivery_by_source_message(
        &self,
        source_message_id: Uuid,
    ) -> Result<Option<ExternalOutboundDelivery>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, connection_id, mapping_id, delivery_key, source_message_id, status,
                   lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                   created_at, updated_at
            FROM external_outbound_deliveries
            WHERE source_message_id = $1
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(source_message_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_outbound_delivery).transpose()
    }

    /// Atomically transition a `pending` delivery to `sending` while claiming a 120s DB-clock lease.
    /// Will NEVER transition a delivery already in `sending`, `delivered`, `failed`, or `uncertain`.
    pub async fn claim_outbound_for_sending(
        &self,
        id: Uuid,
        lease_owner: &str,
        lease_secs: i32,
    ) -> Result<Option<ExternalOutboundDelivery>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE external_outbound_deliveries
            SET status = 'sending',
                lease_owner = $2,
                lease_expires_at = now() + make_interval(secs => $3),
                attempts = attempts + 1,
                updated_at = now()
            WHERE id = $1
              AND status = 'pending'
              AND (lease_owner IS NULL OR lease_owner = $2 OR lease_expires_at IS NULL OR lease_expires_at <= now())
            RETURNING id, connection_id, mapping_id, delivery_key, source_message_id, status,
                      lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                      created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(lease_owner)
        .bind(lease_secs as f64)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_outbound_delivery).transpose()
    }

    /// Extend the lease heartbeat (10s interval) while `sending`.
    pub async fn renew_outbound_lease(
        &self,
        id: Uuid,
        lease_owner: &str,
        lease_secs: i32,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE external_outbound_deliveries
            SET lease_expires_at = now() + make_interval(secs => $3),
                updated_at = now()
            WHERE id = $1 AND status = 'sending' AND lease_owner = $2
            "#,
        )
        .bind(id)
        .bind(lease_owner)
        .bind(lease_secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Finalize a `sending` outbound delivery into `delivered`, `failed`, or `uncertain`.
    pub async fn finalize_outbound_delivery(
        &self,
        id: Uuid,
        lease_owner: &str,
        status: ExternalOutboundStatus,
        provider_message_id: Option<&str>,
        last_error: Option<&str>,
    ) -> Result<Option<ExternalOutboundDelivery>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE external_outbound_deliveries
            SET status = $3,
                provider_message_id = COALESCE($4, provider_message_id),
                last_error = $5,
                lease_owner = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE id = $1 AND status = 'sending' AND lease_owner = $2
            RETURNING id, connection_id, mapping_id, delivery_key, source_message_id, status,
                      lease_owner, lease_expires_at, provider_message_id, payload, attempts, last_error,
                      created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(lease_owner)
        .bind(status.as_str())
        .bind(provider_message_id)
        .bind(last_error)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_outbound_delivery).transpose()
    }

    /// Crash/lease-expiry recovery for outbound deliveries:
    /// - Expired `pending` rows become `failed` (`external_delivery_abandoned`);
    /// - Expired `sending` rows become `uncertain` and are NEVER automatically resent!
    ///
    /// Returns `(pending_abandoned, sending_marked_uncertain)`.
    pub async fn recover_expired_outbound_deliveries(&self) -> Result<(u64, u64), DbError> {
        let abandoned = sqlx::query(
            r#"
            UPDATE external_outbound_deliveries
            SET status = 'failed',
                last_error = 'external_delivery_abandoned',
                lease_owner = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE status = 'pending'
              AND lease_expires_at IS NOT NULL
              AND lease_expires_at <= now()
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        let uncertain = sqlx::query(
            r#"
            UPDATE external_outbound_deliveries
            SET status = 'uncertain',
                last_error = 'external_delivery_lease_expired_during_send',
                lease_owner = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE status = 'sending'
              AND lease_expires_at IS NOT NULL
              AND lease_expires_at <= now()
            "#,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();

        Ok((abandoned, uncertain))
    }

    // -------------------------------------------------------------------------
    // 70. approval_requests (Bitwarden read, External draft, Plugin tool write)
    // -------------------------------------------------------------------------

    pub async fn insert_approval(&self, req: &ApprovalRequest) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO approval_requests (
                id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                status, policy_version, read_lease_digest, request_payload, decision_payload,
                expires_at, decided_at, consumed_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18
            )
            "#,
        )
        .bind(req.id)
        .bind(req.kind.as_str())
        .bind(&req.owner_user_id)
        .bind(req.bot_id)
        .bind(req.run_id)
        .bind(req.channel_id)
        .bind(req.message_id)
        .bind(&req.source_call_id)
        .bind(req.status.as_str())
        .bind(req.policy_version)
        .bind(&req.read_lease_digest)
        .bind(&req.request_payload)
        .bind(&req.decision_payload)
        .bind(req.expires_at)
        .bind(req.decided_at)
        .bind(req.consumed_at)
        .bind(req.created_at)
        .bind(req.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Idempotently insert an approval request keyed by `source_call_id`.
    /// Returns `(approval, created_new)`.
    pub async fn insert_or_get_approval(
        &self,
        req: &ApprovalRequest,
    ) -> Result<(ApprovalRequest, bool), DbError> {
        let inserted = sqlx::query(
            r#"
            INSERT INTO approval_requests (
                id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                status, policy_version, read_lease_digest, request_payload, decision_payload,
                expires_at, decided_at, consumed_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18
            )
            ON CONFLICT (source_call_id) DO NOTHING
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(req.id)
        .bind(req.kind.as_str())
        .bind(&req.owner_user_id)
        .bind(req.bot_id)
        .bind(req.run_id)
        .bind(req.channel_id)
        .bind(req.message_id)
        .bind(&req.source_call_id)
        .bind(req.status.as_str())
        .bind(req.policy_version)
        .bind(&req.read_lease_digest)
        .bind(&req.request_payload)
        .bind(&req.decision_payload)
        .bind(req.expires_at)
        .bind(req.decided_at)
        .bind(req.consumed_at)
        .bind(req.created_at)
        .bind(req.updated_at)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = inserted {
            return Ok((row_to_approval(&row)?, true));
        }

        if let Some(ref call_id) = req.source_call_id
            && let Some(existing) = self.get_approval_by_source_call_id(call_id).await?
        {
            return Ok((existing, false));
        }

        Err(DbError::Core(botseat_core::CoreError::not_found(
            "approval_not_found",
            "Approval request not found after conflict",
        )))
    }

    pub async fn get_approval_by_source_call_id(
        &self,
        source_call_id: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                   status, policy_version, read_lease_digest, request_payload, decision_payload,
                   expires_at, decided_at, consumed_at, created_at, updated_at
            FROM approval_requests
            WHERE source_call_id = $1
            "#,
        )
        .bind(source_call_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Link a channel approval card (`channel_id`, `message_id`) onto an existing approval request.
    pub async fn link_approval_channel_message(
        &self,
        approval_id: Uuid,
        channel_id: Uuid,
        message_id: Uuid,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE approval_requests
            SET channel_id = COALESCE(channel_id, $2),
                message_id = COALESCE(message_id, $3),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(approval_id)
        .bind(channel_id)
        .bind(message_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically verify and consume a single-use `host_action` write approval matching
    /// `(owner_user_id, source_call_id, connection_id, tool_name, args_hash)`.
    pub async fn consume_plugin_tool_write_approval(
        &self,
        owner_user_id: &str,
        source_call_id: &str,
        connection_id: Uuid,
        tool_name: &str,
        args_hash: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = (
                SELECT id FROM approval_requests
                WHERE kind = $1
                  AND owner_user_id = $2
                  AND source_call_id = $3
                  AND status = 'approved'
                  AND (expires_at IS NULL OR expires_at > now())
                  AND request_payload->>'connectionId' = $4
                  AND request_payload->>'toolName' = $5
                  AND request_payload->>'argsHash' = $6
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(source_call_id)
        .bind(connection_id.to_string())
        .bind(tool_name)
        .bind(args_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Atomically consume one unexpired, already-approved single-use `plugin_tool_write`
    /// approval for a bot retrying with a fresh LLM-generated `call_id`.
    /// Prefers an exact `argsHash` match first, then falls back to the oldest approved
    /// request for the same `(owner_user_id, bot_id, connection_id, tool_name)`.
    pub async fn consume_approved_plugin_tool_write_for_bot(
        &self,
        owner_user_id: &str,
        bot_id: Option<Uuid>,
        connection_id: Uuid,
        tool_name: &str,
        args_hash: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = (
                SELECT id FROM approval_requests
                WHERE kind = $1
                  AND owner_user_id = $2
                  AND bot_id IS NOT DISTINCT FROM $3
                  AND status = 'approved'
                  AND (expires_at IS NULL OR expires_at > now())
                  AND request_payload->>'approvalType' = 'plugin_tool_write'
                  AND request_payload->>'connectionId' = $4
                  AND request_payload->>'toolName' = $5
                ORDER BY
                  CASE WHEN request_payload->>'argsHash' = $6 THEN 0 ELSE 1 END ASC,
                  decided_at ASC NULLS LAST,
                  created_at ASC
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(connection_id.to_string())
        .bind(tool_name)
        .bind(args_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Find an existing unexpired pending `plugin_tool_write` approval for the same
    /// `(owner_user_id, bot_id, connection_id, tool_name, args_hash)` so retrying bots
    /// reuse the existing pending card instead of creating duplicate approval cards.
    pub async fn find_pending_plugin_tool_write_approval(
        &self,
        owner_user_id: &str,
        bot_id: Option<Uuid>,
        connection_id: Uuid,
        tool_name: &str,
        args_hash: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                   status, policy_version, read_lease_digest, request_payload, decision_payload,
                   expires_at, decided_at, consumed_at, created_at, updated_at
            FROM approval_requests
            WHERE kind = $1
              AND owner_user_id = $2
              AND bot_id IS NOT DISTINCT FROM $3
              AND status IN ('pending', 'approval_pending', 'verification_pending')
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'approvalType' = 'plugin_tool_write'
              AND request_payload->>'connectionId' = $4
              AND request_payload->>'toolName' = $5
              AND request_payload->>'argsHash' = $6
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(connection_id.to_string())
        .bind(tool_name)
        .bind(args_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// When the owner selects "always allow this tool" on a `plugin_tool_write` card,
    /// settle any sibling pending approval cards for the same `(owner_user_id, tool_id)`.
    pub async fn approve_pending_plugin_tool_writes_for_tool(
        &self,
        owner_user_id: &str,
        tool_id: &str,
        exclude_approval_id: Uuid,
        decision_payload: Option<&Value>,
    ) -> Result<Vec<ApprovalRequest>, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'approved',
                decision_payload = COALESCE($4, decision_payload),
                decided_at = now(),
                updated_at = now()
            WHERE kind = $1
              AND owner_user_id = $2
              AND id <> $3
              AND status IN ('pending', 'approval_pending')
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'approvalType' = 'plugin_tool_write'
              AND request_payload->>'toolId' = $5
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(exclude_approval_id)
        .bind(decision_payload)
        .bind(tool_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_approval).collect()
    }

    /// When the owner selects "always allow all tools of this plugin" on a `plugin_tool_write`
    /// card, settle any sibling pending approval cards for the same `(owner_user_id, plugin_key)`.
    pub async fn approve_pending_plugin_tool_writes_for_plugin(
        &self,
        owner_user_id: &str,
        plugin_key: &str,
        exclude_approval_id: Uuid,
        decision_payload: Option<&Value>,
    ) -> Result<Vec<ApprovalRequest>, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'approved',
                decision_payload = COALESCE($4, decision_payload),
                decided_at = now(),
                updated_at = now()
            WHERE kind = $1
              AND owner_user_id = $2
              AND id <> $3
              AND status IN ('pending', 'approval_pending')
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'approvalType' = 'plugin_tool_write'
              AND request_payload->>'pluginKey' = $5
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(exclude_approval_id)
        .bind(decision_payload)
        .bind(plugin_key)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_approval).collect()
    }

    /// Atomically verify and consume a single-use `storage_bot_write` approval strictly bound to
    /// `(owner_user_id, bot_id, source_call_id, connection_id, tool_name, args_hash)`.
    pub async fn consume_storage_bot_write_approval(
        &self,
        owner_user_id: &str,
        bot_id: Uuid,
        source_call_id: &str,
        connection_id: Uuid,
        tool_name: &str,
        args_hash: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = (
                SELECT id FROM approval_requests
                WHERE kind = $1
                  AND owner_user_id = $2
                  AND bot_id = $3
                  AND source_call_id = $4
                  AND status = 'approved'
                  AND (expires_at IS NULL OR expires_at > now())
                  AND request_payload->>'approvalType' = 'storage_bot_write'
                  AND request_payload->>'connectionId' = $5
                  AND request_payload->>'toolName' = $6
                  AND request_payload->>'argsHash' = $7
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(source_call_id)
        .bind(connection_id.to_string())
        .bind(tool_name)
        .bind(args_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Atomically consume a specific approved `storage_bot_write` request by ID for immediate execution
    /// on owner approval (`POST /api/approvals/{id}/approve`).
    pub async fn consume_storage_bot_write_approval_by_id(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
        bot_id: Uuid,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = $1
              AND kind = $2
              AND owner_user_id = $3
              AND bot_id = $4
              AND status = 'approved'
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'approvalType' = 'storage_bot_write'
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(approval_id)
        .bind(ApprovalKind::HostAction.as_str())
        .bind(owner_user_id)
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    // -------------------------------------------------------------------------
    // Spec 017: Per-(connection, bot) default-deny storage access grants
    // -------------------------------------------------------------------------

    pub async fn list_storage_bot_grants_for_connection(
        &self,
        connection_id: Uuid,
    ) -> Result<Vec<StorageBotGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                   require_write_approval, created_at, updated_at
            FROM plugin_storage_bot_grants
            WHERE connection_id = $1
            ORDER BY created_at ASC, bot_id ASC
            "#,
        )
        .bind(connection_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_storage_bot_grant).collect()
    }

    pub async fn list_storage_bot_grants_for_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<StorageBotGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                   require_write_approval, created_at, updated_at
            FROM plugin_storage_bot_grants
            WHERE bot_id = $1
            ORDER BY created_at ASC, connection_id ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_storage_bot_grant).collect()
    }

    pub async fn get_storage_bot_grant(
        &self,
        connection_id: Uuid,
        bot_id: Uuid,
    ) -> Result<Option<StorageBotGrant>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                   require_write_approval, created_at, updated_at
            FROM plugin_storage_bot_grants
            WHERE connection_id = $1 AND bot_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_storage_bot_grant).transpose()
    }

    /// Upsert a single `(connection_id, bot_id)` grant; empty `permissions` deletes the row (revokes access).
    pub async fn upsert_storage_bot_grant(
        &self,
        grant: &StorageBotGrant,
    ) -> Result<Option<StorageBotGrant>, DbError> {
        let norm_perms = normalize_storage_permissions(&grant.permissions);
        if norm_perms.is_empty() {
            sqlx::query(
                "DELETE FROM plugin_storage_bot_grants WHERE connection_id = $1 AND bot_id = $2",
            )
            .bind(grant.connection_id)
            .bind(grant.bot_id)
            .execute(&self.pool)
            .await?;
            return Ok(None);
        }

        let norm_scopes: Vec<StorageScope> = grant
            .allowed_scopes
            .iter()
            .map(StorageScope::normalized)
            .collect::<Result<_, _>>()
            .map_err(DbError::Core)?;
        let perm_strs: Vec<&str> = norm_perms.iter().map(StoragePermission::as_str).collect();
        let scopes_json = serde_json::to_value(&norm_scopes).unwrap_or_else(|_| json!([]));

        let row = sqlx::query(
            r#"
            INSERT INTO plugin_storage_bot_grants (
                connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                require_write_approval, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, now(), now())
            ON CONFLICT (connection_id, bot_id) DO UPDATE SET
                owner_user_id = EXCLUDED.owner_user_id,
                permissions = EXCLUDED.permissions,
                allowed_scopes = EXCLUDED.allowed_scopes,
                require_write_approval = EXCLUDED.require_write_approval,
                updated_at = now()
            RETURNING connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                      require_write_approval, created_at, updated_at
            "#,
        )
        .bind(grant.connection_id)
        .bind(grant.bot_id)
        .bind(&grant.owner_user_id)
        .bind(&perm_strs)
        .bind(&scopes_json)
        .bind(grant.require_write_approval)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(row_to_storage_bot_grant(&row)?))
    }

    /// Atomically replace all bot grants for a storage connection inside a single transaction.
    pub async fn replace_storage_bot_grants_for_connection(
        &self,
        connection_id: Uuid,
        owner_user_id: &str,
        grants: &[StorageBotGrant],
    ) -> Result<Vec<StorageBotGrant>, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM plugin_storage_bot_grants WHERE connection_id = $1")
            .bind(connection_id)
            .execute(&mut *tx)
            .await?;

        let mut saved = Vec::new();
        for grant in grants {
            let norm_perms = normalize_storage_permissions(&grant.permissions);
            if norm_perms.is_empty() {
                continue;
            }
            let norm_scopes: Vec<StorageScope> = grant
                .allowed_scopes
                .iter()
                .map(StorageScope::normalized)
                .collect::<Result<_, _>>()
                .map_err(DbError::Core)?;
            let perm_strs: Vec<&str> = norm_perms.iter().map(StoragePermission::as_str).collect();
            let scopes_json = serde_json::to_value(&norm_scopes).unwrap_or_else(|_| json!([]));

            let row = sqlx::query(
                r#"
                INSERT INTO plugin_storage_bot_grants (
                    connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                    require_write_approval, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, now(), now())
                ON CONFLICT (connection_id, bot_id) DO UPDATE SET
                    owner_user_id = EXCLUDED.owner_user_id,
                    permissions = EXCLUDED.permissions,
                    allowed_scopes = EXCLUDED.allowed_scopes,
                    require_write_approval = EXCLUDED.require_write_approval,
                    updated_at = now()
                RETURNING connection_id, bot_id, owner_user_id, permissions, allowed_scopes,
                          require_write_approval, created_at, updated_at
                "#,
            )
            .bind(connection_id)
            .bind(grant.bot_id)
            .bind(owner_user_id)
            .bind(&perm_strs)
            .bind(&scopes_json)
            .bind(grant.require_write_approval)
            .fetch_one(&mut *tx)
            .await?;
            saved.push(row_to_storage_bot_grant(&row)?);
        }

        tx.commit().await?;
        Ok(saved)
    }

    /// Clear all bot grants for a connection (invoked when storage endpoint/root or OAuth account subject changes).
    pub async fn clear_storage_bot_grants_for_connection(
        &self,
        connection_id: Uuid,
    ) -> Result<u64, DbError> {
        let res = sqlx::query("DELETE FROM plugin_storage_bot_grants WHERE connection_id = $1")
            .bind(connection_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Scoped update of `require_write_approval` for a single `(connection_id, bot_id)` grant
    /// (used when owner ticks "always allow for this bot on this drive" on a `storage_bot_write` approval card).
    pub async fn set_storage_bot_write_approval(
        &self,
        connection_id: Uuid,
        bot_id: Uuid,
        require_write_approval: bool,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE plugin_storage_bot_grants
            SET require_write_approval = $3,
                updated_at = now()
            WHERE connection_id = $1 AND bot_id = $2
            "#,
        )
        .bind(connection_id)
        .bind(bot_id)
        .bind(require_write_approval)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Atomically transition an `external-draft` card from `pending` -> `sending`
    /// while checking `ownerUserId`, preventing concurrent double-send races.
    pub async fn claim_external_draft_card_for_send(
        &self,
        message_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<Value>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE channel_messages
            SET metadata = jsonb_set(
                    jsonb_set(metadata, '{cardState}', '"sending"'::jsonb, true),
                    '{sendStartedAt}', to_jsonb(now()::text), true
                ),
                updated_at = now()
            WHERE id = $1
              AND metadata->>'cardType' = 'external-draft'
              AND metadata->>'ownerUserId' = $2
              AND metadata->>'cardState' = 'pending'
            RETURNING metadata
            "#,
        )
        .bind(message_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some(r) => Some(r.try_get("metadata")?),
            None => None,
        })
    }

    pub async fn get_approval(&self, id: Uuid) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                   status, policy_version, read_lease_digest, request_payload, decision_payload,
                   expires_at, decided_at, consumed_at, created_at, updated_at
            FROM approval_requests
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Approve an approval request (checking owner isolation and pending status) and store `read_lease_digest`.
    pub async fn approve_request(
        &self,
        id: Uuid,
        owner_user_id: &str,
        read_lease_digest: Option<&str>,
        decision_payload: Option<&Value>,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'approved',
                read_lease_digest = COALESCE($3, read_lease_digest),
                decision_payload = COALESCE($4, decision_payload),
                decided_at = now(),
                updated_at = now()
            WHERE id = $1
              AND owner_user_id = $2
              AND status IN ('pending', 'approval_pending', 'verification_pending')
              AND (expires_at IS NULL OR expires_at > now())
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(owner_user_id)
        .bind(read_lease_digest)
        .bind(decision_payload)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    pub async fn deny_request(
        &self,
        id: Uuid,
        owner_user_id: &str,
        decision_payload: Option<&Value>,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'denied',
                read_lease_digest = CASE WHEN kind = 'bitwarden_read' THEN NULL ELSE read_lease_digest END,
                decision_payload = COALESCE($3, decision_payload),
                decided_at = now(),
                updated_at = now()
            WHERE id = $1
              AND owner_user_id = $2
              AND (
                  status IN ('pending', 'approval_pending', 'verification_pending')
                  OR (kind = 'bitwarden_read' AND status = 'approved' AND consumed_at IS NULL)
              )
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(owner_user_id)
        .bind(decision_payload)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Revoke all pending or approved-but-unconsumed `bitwarden_read` approvals tied to a
    /// credential provider connection (invoked on disconnect, delete, reconfigure, or uninstall)
    /// and atomically synchronize their DM approval cards (`metadata.cardState = "rejected"`).
    pub async fn revoke_credential_approvals_for_connection(
        &self,
        connection_id: Uuid,
        reason: &str,
    ) -> Result<u64, DbError> {
        let count: i64 = sqlx::query_scalar(
            r#"
            WITH revoked AS (
                UPDATE approval_requests
                SET status = 'denied',
                    read_lease_digest = NULL,
                    decision_payload = jsonb_build_object('revokedReason', $2::text),
                    decided_at = now(),
                    updated_at = now()
                WHERE kind = $1
                  AND request_payload->>'connectionId' = $3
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
                WHERE id IN (SELECT message_id FROM revoked WHERE message_id IS NOT NULL)
            )
            SELECT COUNT(*)::bigint FROM revoked
            "#,
        )
        .bind(ApprovalKind::BitwardenRead.as_str())
        .bind(reason)
        .bind(connection_id.to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(count.max(0) as u64)
    }

    /// Revoke all pending or approved-but-unconsumed `bitwarden_read` approvals strictly bound to
    /// any of `run_ids` inside an existing transaction and atomically update their DM approval
    /// cards (`metadata.cardState = "rejected"`). Never touches approvals with `run_id IS NULL`
    /// or belonging to other runs.
    pub async fn revoke_credential_approvals_for_runs_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        run_ids: &[Uuid],
        reason: &str,
    ) -> Result<u64, DbError> {
        if run_ids.is_empty() {
            return Ok(0);
        }
        let count: i64 = sqlx::query_scalar(
            r#"
            WITH revoked AS (
                UPDATE approval_requests
                SET status = 'denied',
                    read_lease_digest = NULL,
                    decision_payload = jsonb_build_object('revokedReason', $2::text),
                    decided_at = now(),
                    updated_at = now()
                WHERE kind = $1
                  AND run_id = ANY($3)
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
                WHERE id IN (SELECT message_id FROM revoked WHERE message_id IS NOT NULL)
            )
            SELECT COUNT(*)::bigint FROM revoked
            "#,
        )
        .bind(ApprovalKind::BitwardenRead.as_str())
        .bind(reason)
        .bind(run_ids)
        .fetch_one(&mut **tx)
        .await?;
        Ok(count.max(0) as u64)
    }

    /// Pool-backed convenience wrapper around [`Self::revoke_credential_approvals_for_runs_in_tx`].
    pub async fn revoke_credential_approvals_for_runs(
        &self,
        run_ids: &[Uuid],
        reason: &str,
    ) -> Result<u64, DbError> {
        if run_ids.is_empty() {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        let count =
            Self::revoke_credential_approvals_for_runs_in_tx(&mut tx, run_ids, reason).await?;
        tx.commit().await?;
        Ok(count)
    }

    /// Atomically verify and consume a single-use `bitwarden_read` approval matching
    /// `(owner_user_id, connection_id, item_id, task_scope_id, read_lease_digest)` and bound
    /// `(bot_id, run_id)` when present on the approval request.
    #[allow(clippy::too_many_arguments)]
    pub async fn consume_bitwarden_approval(
        &self,
        owner_user_id: &str,
        connection_id: Uuid,
        item_id: &str,
        task_scope_id: &str,
        expected_digest: &str,
        bot_id: Option<Uuid>,
        run_id: Option<Uuid>,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        if expected_digest.trim().is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = (
                SELECT id FROM approval_requests
                WHERE kind = $1
                  AND owner_user_id = $2
                  AND status = 'approved'
                  AND (expires_at IS NULL OR expires_at > now())
                  AND request_payload->>'connectionId' = $3
                  AND request_payload->>'itemId' = $4
                  AND request_payload->>'taskScopeId' = $5
                  AND read_lease_digest = $6
                  AND (bot_id IS NULL OR bot_id = $7)
                  AND (run_id IS NULL OR run_id = $8)
                ORDER BY decided_at DESC NULLS LAST
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(ApprovalKind::BitwardenRead.as_str())
        .bind(owner_user_id)
        .bind(connection_id.to_string())
        .bind(item_id)
        .bind(task_scope_id)
        .bind(expected_digest)
        .bind(bot_id)
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Atomically verify and consume one or more approved Login fields on a `bitwarden_read`
    /// approval (shared by Bitwarden and 1Password). Marks `status = 'consumed'` once all
    /// approved fields have been consumed or when `consume_entire_approval` is true.
    #[allow(clippy::too_many_arguments)]
    pub async fn consume_credential_approval_fields(
        &self,
        owner_user_id: &str,
        connection_id: Uuid,
        item_id: &str,
        vault_id: Option<&str>,
        requested_fields: &[String],
        approval_id: Option<Uuid>,
        task_scope_id: Option<&str>,
        expected_digest: Option<&str>,
        bot_id: Option<Uuid>,
        run_id: Option<Uuid>,
        consume_entire_approval: bool,
    ) -> Result<ConsumeCredentialApprovalOutcome, DbError> {
        if requested_fields.is_empty() {
            return Ok(ConsumeCredentialApprovalOutcome::NotFound);
        }
        let vault_id_opt = vault_id.map(str::trim).filter(|s| !s.is_empty());
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                   status, policy_version, read_lease_digest, request_payload, decision_payload,
                   expires_at, decided_at, consumed_at, created_at, updated_at
            FROM approval_requests
            WHERE kind = $1
              AND owner_user_id = $2
              AND status = 'approved'
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'connectionId' = $3
              AND request_payload->>'itemId' = $4
              AND ($5::uuid IS NULL OR id = $5)
              AND ($6::text IS NULL OR request_payload->>'taskScopeId' = $6)
              AND ($7::text IS NULL OR read_lease_digest = $7)
              AND (bot_id IS NULL OR bot_id = $8)
              AND ($9::uuid IS NULL OR run_id IS NULL OR run_id = $9)
              AND (
                  $10::text IS NULL
                  OR COALESCE(request_payload->>'vaultId', '') = ''
                  OR request_payload->>'vaultId' = $10
              )
              AND read_lease_digest IS NOT NULL
              AND read_lease_digest <> ''
            ORDER BY decided_at DESC NULLS LAST
            LIMIT 1
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(ApprovalKind::BitwardenRead.as_str())
        .bind(owner_user_id)
        .bind(connection_id.to_string())
        .bind(item_id)
        .bind(approval_id)
        .bind(task_scope_id)
        .bind(expected_digest)
        .bind(bot_id)
        .bind(run_id)
        .bind(vault_id_opt)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            tx.rollback().await?;
            return Ok(ConsumeCredentialApprovalOutcome::NotFound);
        };
        let approval = row_to_approval(&row)?;

        let allowed_fields: Vec<String> = approval
            .request_payload
            .get("fields")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for f in requested_fields {
            if !allowed_fields.contains(f) {
                tx.rollback().await?;
                return Ok(ConsumeCredentialApprovalOutcome::FieldNotApproved(
                    f.clone(),
                ));
            }
        }

        let mut decision_obj = approval
            .decision_payload
            .clone()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let mut consumed_fields: Vec<String> = decision_obj
            .get("consumedFields")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for f in requested_fields {
            if consumed_fields.contains(f) {
                tx.rollback().await?;
                return Ok(ConsumeCredentialApprovalOutcome::FieldAlreadyConsumed(
                    f.clone(),
                ));
            }
        }
        for f in requested_fields {
            if !consumed_fields.contains(f) {
                consumed_fields.push(f.clone());
            }
        }
        decision_obj.insert(
            "consumedFields".to_owned(),
            serde_json::json!(consumed_fields),
        );
        let new_decision = Value::Object(decision_obj);
        let all_consumed =
            consume_entire_approval || allowed_fields.iter().all(|af| consumed_fields.contains(af));

        let updated_row = if all_consumed {
            sqlx::query(
                r#"
                UPDATE approval_requests
                SET status = 'consumed',
                    consumed_at = now(),
                    decision_payload = $2,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                          status, policy_version, read_lease_digest, request_payload, decision_payload,
                          expires_at, decided_at, consumed_at, created_at, updated_at
                "#,
            )
            .bind(approval.id)
            .bind(&new_decision)
            .fetch_one(&mut *tx)
            .await?
        } else {
            sqlx::query(
                r#"
                UPDATE approval_requests
                SET decision_payload = $2,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                          status, policy_version, read_lease_digest, request_payload, decision_payload,
                          expires_at, decided_at, consumed_at, created_at, updated_at
                "#,
            )
            .bind(approval.id)
            .bind(&new_decision)
            .fetch_one(&mut *tx)
            .await?
        };
        let updated = row_to_approval(&updated_row)?;
        tx.commit().await?;
        Ok(ConsumeCredentialApprovalOutcome::Consumed(Box::new(
            updated,
        )))
    }

    /// Expire overdue pending/approved approval requests using DB clock and synchronize their
    /// linked DM approval cards to a terminal state (`"dismissed"` for external drafts, `"rejected"`
    /// for credential/plugin write cards so desktop/mobile clients render them non-pending).
    pub async fn expire_overdue_approvals(&self) -> Result<u64, DbError> {
        let count: i64 = sqlx::query_scalar(
            r#"
            WITH expired AS (
                UPDATE approval_requests
                SET status = 'expired',
                    read_lease_digest = NULL,
                    updated_at = now()
                WHERE status IN ('pending', 'approval_pending', 'verification_pending', 'approved')
                  AND expires_at IS NOT NULL
                  AND expires_at <= now()
                RETURNING message_id
            ),
            updated_cards AS (
                UPDATE channel_messages
                SET metadata = jsonb_set(
                        COALESCE(metadata, '{}'::jsonb),
                        '{cardState}',
                        CASE
                            WHEN COALESCE(metadata->>'type', '') = 'external-draft' THEN '"dismissed"'::jsonb
                            ELSE '"rejected"'::jsonb
                        END,
                        true
                    ),
                    updated_at = now()
                WHERE id IN (SELECT message_id FROM expired WHERE message_id IS NOT NULL)
            )
            SELECT COUNT(*)::bigint FROM expired
            "#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(count.max(0) as u64)
    }

    // -------------------------------------------------------------------------
    // Spec 010.4.1: routine_credential_grants (pre-authorized routine reads)
    // -------------------------------------------------------------------------

    /// Persist or merge (`allowed_fields` union) a remembered routine credential grant
    /// strictly scoped to `(owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname)`.
    pub async fn upsert_routine_credential_grant(
        &self,
        input: &UpsertRoutineCredentialGrantInput,
    ) -> Result<RoutineCredentialGrant, DbError> {
        let mut clean_fields: Vec<String> = Vec::new();
        for f in &input.allowed_fields {
            let trimmed = f.trim();
            if matches!(trimmed, "username" | "password" | "totp")
                && !clean_fields.iter().any(|x| x == trimmed)
            {
                clean_fields.push(trimmed.to_owned());
            }
        }
        clean_fields.sort();
        if clean_fields.is_empty() {
            return Err(DbError::Core(botseat_core::CoreError::validation(
                "invalid_routine_credential_fields",
                "Routine credential grant requires at least one valid field (username, password, totp)",
            )));
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO routine_credential_grants (
                id, owner_user_id, bot_id, connection_id, provider,
                item_id, vault_id, item_title, account_label,
                target_hostname, allowed_fields, allow_in_chat, allow_in_routines, expires_at,
                source_approval_id, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, now(), now())
            ON CONFLICT (owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allow_in_routines)
            DO UPDATE SET
                item_title = CASE
                    WHEN EXCLUDED.item_title <> '' THEN EXCLUDED.item_title
                    ELSE routine_credential_grants.item_title
                END,
                account_label = CASE
                    WHEN EXCLUDED.account_label <> '' THEN EXCLUDED.account_label
                    ELSE routine_credential_grants.account_label
                END,
                allowed_fields = CASE
                    WHEN routine_credential_grants.expires_at IS NOT NULL
                         AND routine_credential_grants.expires_at <= now()
                    THEN EXCLUDED.allowed_fields
                    ELSE ARRAY(
                        SELECT DISTINCT f
                        FROM unnest(routine_credential_grants.allowed_fields || EXCLUDED.allowed_fields) AS f
                        ORDER BY f
                    )
                END,
                allow_in_chat = CASE
                    WHEN routine_credential_grants.expires_at IS NOT NULL
                         AND routine_credential_grants.expires_at <= now()
                    THEN EXCLUDED.allow_in_chat
                    ELSE routine_credential_grants.allow_in_chat OR EXCLUDED.allow_in_chat
                END,
                allow_in_routines = CASE
                    WHEN routine_credential_grants.expires_at IS NOT NULL
                         AND routine_credential_grants.expires_at <= now()
                    THEN EXCLUDED.allow_in_routines
                    ELSE routine_credential_grants.allow_in_routines OR EXCLUDED.allow_in_routines
                END,
                expires_at = CASE
                    WHEN routine_credential_grants.expires_at IS NOT NULL
                         AND routine_credential_grants.expires_at <= now()
                    THEN EXCLUDED.expires_at
                    WHEN routine_credential_grants.expires_at IS NULL OR EXCLUDED.expires_at IS NULL
                    THEN NULL
                    ELSE GREATEST(routine_credential_grants.expires_at, EXCLUDED.expires_at)
                END,
                source_approval_id = COALESCE(EXCLUDED.source_approval_id, routine_credential_grants.source_approval_id),
                updated_at = now()
            RETURNING
                id, owner_user_id, bot_id, connection_id, provider,
                item_id, vault_id, item_title, account_label,
                target_hostname, allowed_fields, allow_in_chat, allow_in_routines, expires_at,
                source_approval_id, created_at, updated_at, last_used_at
            "#,
        )
        .bind(id)
        .bind(&input.owner_user_id)
        .bind(input.bot_id)
        .bind(input.connection_id)
        .bind(&input.provider)
        .bind(&input.item_id)
        .bind(&input.vault_id)
        .bind(&input.item_title)
        .bind(&input.account_label)
        .bind(&input.target_hostname)
        .bind(&clean_fields)
        .bind(input.allow_in_chat)
        .bind(input.allow_in_routines)
        .bind(input.expires_at)
        .bind(input.source_approval_id)
        .fetch_one(&self.pool)
        .await?;

        row_to_routine_credential_grant(&row, None)
    }

    /// List active (non-expired) remembered credential grants owned by `owner_user_id`,
    /// optionally filtered by `bot_id` and/or `connection_id`, joined with live `plugin_connections.status`.
    pub async fn list_routine_credential_grants(
        &self,
        owner_user_id: &str,
        bot_id: Option<Uuid>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<RoutineCredentialGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT
                g.id, g.owner_user_id, g.bot_id, g.connection_id, g.provider,
                g.item_id, g.vault_id, g.item_title, g.account_label,
                g.target_hostname, g.allowed_fields, g.allow_in_chat, g.allow_in_routines, g.expires_at,
                g.source_approval_id, g.created_at, g.updated_at, g.last_used_at,
                pc.status AS connection_status
            FROM routine_credential_grants g
            INNER JOIN plugin_connections pc ON pc.id = g.connection_id
            WHERE g.owner_user_id = $1
              AND (g.expires_at IS NULL OR g.expires_at > now())
              AND (NULLIF(BTRIM(pc.config->>'ownerUserId'), '') IS NULL OR BTRIM(pc.config->>'ownerUserId') = $1)
              AND ($2::uuid IS NULL OR g.bot_id = $2)
              AND ($3::uuid IS NULL OR g.connection_id = $3)
            ORDER BY g.updated_at DESC, g.created_at DESC
            "#,
        )
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(connection_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| {
                let status: Option<String> = r.try_get("connection_status").ok();
                row_to_routine_credential_grant(r, status)
            })
            .collect()
    }

    /// Fast check for Worker routine turn planning: does `bot_id` have at least one active
    /// routine-eligible credential grant (`allow_in_routines = true`, not expired) backed by a
    /// `ready` Bitwarden/1Password connection?
    pub async fn has_active_routine_credential_grants(
        &self,
        owner_user_id: &str,
        bot_id: Uuid,
    ) -> Result<bool, DbError> {
        let exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM routine_credential_grants g
                INNER JOIN plugin_connections pc ON pc.id = g.connection_id
                WHERE g.owner_user_id = $1
                  AND g.bot_id = $2
                  AND g.allow_in_routines = TRUE
                  AND (g.expires_at IS NULL OR g.expires_at > now())
                  AND (NULLIF(BTRIM(pc.config->>'ownerUserId'), '') IS NULL OR BTRIM(pc.config->>'ownerUserId') = $1)
                  AND pc.status = 'ready'
                  AND cardinality(g.allowed_fields) > 0
            )
            "#,
        )
        .bind(owner_user_id)
        .bind(bot_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Find an active pre-authorized credential grant matching the exact bot, connection,
    /// item, optional vault, optional target hostname, and requested fields subset (backed by a
    /// `ready` connection). When `for_routine` is `true`, requires `allow_in_routines = TRUE`;
    /// otherwise requires `allow_in_chat = TRUE`. When `stamp_used` is `true`, atomically stamps
    /// `last_used_at = now()` on the single matched row.
    #[allow(clippy::too_many_arguments)]
    pub async fn find_matching_credential_grant(
        &self,
        owner_user_id: &str,
        bot_id: Uuid,
        connection_id: Uuid,
        item_id: &str,
        vault_id: Option<&str>,
        target_hostname: Option<&str>,
        requested_fields: &[String],
        for_routine: bool,
        stamp_used: bool,
    ) -> Result<Option<RoutineCredentialGrant>, DbError> {
        if requested_fields.is_empty() {
            return Ok(None);
        }
        let norm_vault = vault_id.map(str::trim).filter(|s| !s.is_empty());
        let norm_host = target_hostname
            .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let row = if stamp_used {
            sqlx::query(
                r#"
                WITH matched AS (
                    SELECT g.id, pc.status AS connection_status
                    FROM routine_credential_grants g
                    INNER JOIN plugin_connections pc ON pc.id = g.connection_id
                    WHERE g.owner_user_id = $1
                      AND g.bot_id = $2
                      AND g.connection_id = $3
                      AND g.item_id = $4
                      AND ($5::text IS NULL OR g.vault_id = '' OR g.vault_id = $5)
                      AND ($6::text IS NULL OR g.target_hostname = $6)
                      AND (g.expires_at IS NULL OR g.expires_at > now())
                      AND (($8::bool AND g.allow_in_routines = TRUE) OR (NOT $8::bool AND g.allow_in_chat = TRUE))
                      AND (NULLIF(BTRIM(pc.config->>'ownerUserId'), '') IS NULL OR BTRIM(pc.config->>'ownerUserId') = $1)
                      AND pc.status = 'ready'
                      AND $7::text[] <@ g.allowed_fields
                    ORDER BY g.updated_at DESC, g.created_at DESC
                    LIMIT 1
                )
                UPDATE routine_credential_grants g
                SET last_used_at = now()
                FROM matched m
                WHERE g.id = m.id
                RETURNING
                    g.id, g.owner_user_id, g.bot_id, g.connection_id, g.provider,
                    g.item_id, g.vault_id, g.item_title, g.account_label,
                    g.target_hostname, g.allowed_fields, g.allow_in_chat, g.allow_in_routines, g.expires_at,
                    g.source_approval_id, g.created_at, g.updated_at, g.last_used_at,
                    m.connection_status
                "#,
            )
            .bind(owner_user_id)
            .bind(bot_id)
            .bind(connection_id)
            .bind(item_id)
            .bind(norm_vault)
            .bind(norm_host)
            .bind(requested_fields)
            .bind(for_routine)
            .fetch_optional(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT
                    g.id, g.owner_user_id, g.bot_id, g.connection_id, g.provider,
                    g.item_id, g.vault_id, g.item_title, g.account_label,
                    g.target_hostname, g.allowed_fields, g.allow_in_chat, g.allow_in_routines, g.expires_at,
                    g.source_approval_id, g.created_at, g.updated_at, g.last_used_at,
                    pc.status AS connection_status
                FROM routine_credential_grants g
                INNER JOIN plugin_connections pc ON pc.id = g.connection_id
                WHERE g.owner_user_id = $1
                  AND g.bot_id = $2
                  AND g.connection_id = $3
                  AND g.item_id = $4
                  AND ($5::text IS NULL OR g.vault_id = '' OR g.vault_id = $5)
                  AND ($6::text IS NULL OR g.target_hostname = $6)
                  AND (g.expires_at IS NULL OR g.expires_at > now())
                  AND (($8::bool AND g.allow_in_routines = TRUE) OR (NOT $8::bool AND g.allow_in_chat = TRUE))
                  AND (NULLIF(BTRIM(pc.config->>'ownerUserId'), '') IS NULL OR BTRIM(pc.config->>'ownerUserId') = $1)
                  AND pc.status = 'ready'
                  AND $7::text[] <@ g.allowed_fields
                ORDER BY g.updated_at DESC, g.created_at DESC
                LIMIT 1
                "#,
            )
            .bind(owner_user_id)
            .bind(bot_id)
            .bind(connection_id)
            .bind(item_id)
            .bind(norm_vault)
            .bind(norm_host)
            .bind(requested_fields)
            .bind(for_routine)
            .fetch_optional(&self.pool)
            .await?
        };

        match row {
            Some(r) => {
                let status: Option<String> = r.try_get("connection_status").ok();
                Ok(Some(row_to_routine_credential_grant(&r, status)?))
            }
            None => Ok(None),
        }
    }

    /// Backwards-compatible wrapper for routine-scoped matching.
    #[allow(clippy::too_many_arguments)]
    pub async fn find_matching_routine_credential_grant(
        &self,
        owner_user_id: &str,
        bot_id: Uuid,
        connection_id: Uuid,
        item_id: &str,
        vault_id: Option<&str>,
        target_hostname: Option<&str>,
        requested_fields: &[String],
    ) -> Result<Option<RoutineCredentialGrant>, DbError> {
        self.find_matching_credential_grant(
            owner_user_id,
            bot_id,
            connection_id,
            item_id,
            vault_id,
            target_hostname,
            requested_fields,
            true,
            true,
        )
        .await
    }

    /// Revoke a remembered routine credential grant owned by `owner_user_id`.
    pub async fn delete_routine_credential_grant(
        &self,
        owner_user_id: &str,
        grant_id: Uuid,
    ) -> Result<Option<RoutineCredentialGrant>, DbError> {
        let row = sqlx::query(
            r#"
            DELETE FROM routine_credential_grants
            WHERE id = $1 AND owner_user_id = $2
            RETURNING
                id, owner_user_id, bot_id, connection_id, provider,
                item_id, vault_id, item_title, account_label,
                target_hostname, allowed_fields, allow_in_chat, allow_in_routines, expires_at,
                source_approval_id, created_at, updated_at, last_used_at
            "#,
        )
        .bind(grant_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some(row_to_routine_credential_grant(&r, None)?)),
            None => Ok(None),
        }
    }

    // -------------------------------------------------------------------------
    // 71. process_secrets (plugin global env uniqueness)
    // -------------------------------------------------------------------------

    pub async fn list_all_process_secret_names(
        &self,
        exclude_owner_key: Option<&str>,
    ) -> Result<Vec<String>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT name
            FROM process_secrets
            WHERE ($1::text IS NULL OR owner_key <> $1)
            "#,
        )
        .bind(exclude_owner_key)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| Ok(r.try_get::<String, _>("name")?))
            .collect()
    }

    pub async fn upsert_process_secret_encrypted(
        &self,
        owner_key: &str,
        name: &str,
        bot_id: Option<Uuid>,
        protected: bool,
        auth_secret: &[u8],
        plaintext_value: &str,
    ) -> Result<(), DbError> {
        let enc = encrypt_secret(auth_secret, plaintext_value.as_bytes())?;
        let now = Utc::now();
        let secret = ProcessSecret {
            owner_key: owner_key.to_owned(),
            name: name.to_owned(),
            bot_id,
            protected,
            secret_enc: enc,
            created_at: now,
            updated_at: now,
        };
        crate::PluginRepo::new(self.pool.clone())
            .upsert_process_secret(&secret)
            .await
    }

    pub async fn delete_process_secret(
        &self,
        owner_key: &str,
        name: &str,
    ) -> Result<bool, DbError> {
        let res = sqlx::query("DELETE FROM process_secrets WHERE owner_key = $1 AND name = $2")
            .bind(owner_key)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Reused 35. outbox_deliveries (`topic = 'plugin_notification'`)
    // -------------------------------------------------------------------------

    pub async fn enqueue_plugin_notification(
        &self,
        connection_id: Uuid,
        entity_id: Option<&str>,
        payload: &Value,
    ) -> Result<Uuid, DbError> {
        let id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO outbox_deliveries (id, channel_key, topic, entity_id, payload, status, attempts, available_at, created_at)
            VALUES ($1, $2, 'plugin_notification', $3, $4, 'pending', 0, now(), now())
            "#,
        )
        .bind(id)
        .bind(format!("plugin_conn:{connection_id}"))
        .bind(entity_id)
        .bind(payload)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Cancel all pending/delivering plugin notifications for a disconnected or disabled connection.
    pub async fn cancel_pending_notifications_for_connection(
        &self,
        connection_id: Uuid,
        reason: &str,
    ) -> Result<u64, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'failed',
                last_error = $2
            WHERE topic = 'plugin_notification'
              AND channel_key = $1
              AND status IN ('pending', 'delivering')
            "#,
        )
        .bind(format!("plugin_conn:{connection_id}"))
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Claim at most one pending notification per subscription (`channel_key`) so per-subscription
    /// concurrency is strictly 1.
    pub async fn claim_next_plugin_notification(
        &self,
        connection_id: Uuid,
    ) -> Result<Option<(Uuid, Value, i32, DateTime<Utc>)>, DbError> {
        let channel_key = format!("plugin_conn:{connection_id}");
        let mut tx: Transaction<'_, Postgres> = self.pool.begin().await?;

        // Enforce strict per-subscription concurrency = 1
        let active: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM outbox_deliveries
            WHERE topic = 'plugin_notification'
              AND channel_key = $1
              AND status = 'delivering'
            "#,
        )
        .bind(&channel_key)
        .fetch_one(&mut *tx)
        .await?;
        if active > 0 {
            tx.commit().await?;
            return Ok(None);
        }

        let row = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'delivering',
                attempts = attempts + 1
            WHERE id = (
                SELECT id FROM outbox_deliveries
                WHERE topic = 'plugin_notification'
                  AND channel_key = $1
                  AND status = 'pending'
                  AND available_at <= now()
                ORDER BY available_at ASC, created_at ASC
                LIMIT 1
                FOR UPDATE SKIP LOCKED
            )
            RETURNING id, payload, attempts, created_at
            "#,
        )
        .bind(&channel_key)
        .fetch_optional(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(match row {
            Some(r) => Some((
                r.try_get("id")?,
                r.try_get("payload")?,
                r.try_get("attempts")?,
                r.try_get("created_at")?,
            )),
            None => None,
        })
    }

    pub async fn finish_plugin_notification(
        &self,
        id: Uuid,
        status: OutboxStatus,
        next_available_at: Option<DateTime<Utc>>,
        last_error: Option<&str>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = $2,
                available_at = COALESCE($3, available_at),
                delivered_at = CASE WHEN $2 = 'delivered' THEN now() ELSE delivered_at END,
                last_error = $4
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(status.as_str())
        .bind(next_available_at)
        .bind(last_error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Reclaim stale `delivering` notifications older than `stale_secs` (120s).
    pub async fn reclaim_stale_plugin_notifications(
        &self,
        stale_secs: i64,
    ) -> Result<u64, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE outbox_deliveries
            SET status = 'pending',
                available_at = now()
            WHERE topic = 'plugin_notification'
              AND status = 'delivering'
              AND available_at <= now() - make_interval(secs => $1)
            "#,
        )
        .bind(stale_secs as f64)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }
}

fn row_to_source(r: &sqlx::postgres::PgRow) -> Result<PluginSource, DbError> {
    Ok(PluginSource {
        id: r.try_get("id")?,
        name: r.try_get("name")?,
        kind: r.try_get("kind")?,
        url: r.try_get("url")?,
        enabled: r.try_get("enabled")?,
        last_synced_at: r.try_get("last_synced_at")?,
        catalog_cache: r.try_get("catalog_cache")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_installation(r: &sqlx::postgres::PgRow) -> Result<PluginInstallation, DbError> {
    Ok(PluginInstallation {
        id: r.try_get("id")?,
        plugin_key: r.try_get("plugin_key")?,
        version: r.try_get("version")?,
        source_id: r.try_get("source_id")?,
        status: r
            .try_get::<String, _>("status")?
            .parse::<PluginInstallationStatus>()?,
        manifest: r.try_get("manifest")?,
        install_path: r.try_get("install_path")?,
        sha256: r.try_get("sha256")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_draft(r: &sqlx::postgres::PgRow) -> Result<PluginDraft, DbError> {
    Ok(PluginDraft {
        id: r.try_get("id")?,
        plugin_key: r.try_get("plugin_key")?,
        source_kind: r.try_get("source_kind")?,
        manifest: r.try_get("manifest")?,
        archive_sha256: r.try_get("archive_sha256")?,
        validation_errors: r.try_get("validation_errors")?,
        status: r.try_get("status")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_connection(r: &sqlx::postgres::PgRow) -> Result<PluginConnection, DbError> {
    Ok(PluginConnection {
        id: r.try_get("id")?,
        plugin_key: r.try_get("plugin_key")?,
        account_label: r.try_get("account_label")?,
        status: r
            .try_get::<String, _>("status")?
            .parse::<PluginConnectionStatus>()?,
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

fn row_to_invocation(r: &sqlx::postgres::PgRow) -> Result<PluginInvocation, DbError> {
    Ok(PluginInvocation {
        id: r.try_get("id")?,
        call_id: r.try_get("call_id")?,
        connection_id: r.try_get("connection_id")?,
        bot_id: r.try_get("bot_id")?,
        run_id: r.try_get("run_id")?,
        tool_name: r.try_get("tool_name")?,
        status: r
            .try_get::<String, _>("status")?
            .parse::<PluginInvocationStatus>()?,
        duration_ms: r.try_get("duration_ms")?,
        error: r.try_get("error")?,
        created_at: r.try_get("created_at")?,
        completed_at: r.try_get("completed_at")?,
    })
}

fn row_to_work_item(r: &sqlx::postgres::PgRow) -> Result<PluginWorkItem, DbError> {
    Ok(PluginWorkItem {
        id: r.try_get("id")?,
        connection_id: r.try_get("connection_id")?,
        external_id: r.try_get("external_id")?,
        agent_type: r.try_get("agent_type")?,
        bot_id: r.try_get("bot_id")?,
        state: r.try_get("state")?,
        attention: r.try_get("attention")?,
        summary: r.try_get("summary")?,
        updated_at: r.try_get("updated_at")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_activity(r: &sqlx::postgres::PgRow) -> Result<PluginActivity, DbError> {
    Ok(PluginActivity {
        id: r.try_get("id")?,
        connection_id: r.try_get("connection_id")?,
        plugin_key: r.try_get("plugin_key")?,
        bot_id: r.try_get("bot_id")?,
        kind: r.try_get("kind")?,
        summary: r.try_get("summary")?,
        payload: r.try_get("payload")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_binding(r: &sqlx::postgres::PgRow) -> Result<ExternalMessagingBinding, DbError> {
    Ok(ExternalMessagingBinding {
        id: r.try_get("id")?,
        platform: r.try_get("platform")?,
        connection_id: r.try_get("connection_id")?,
        bot_id: r.try_get("bot_id")?,
        enabled: r.try_get("enabled")?,
        inbound_cursor: r.try_get("inbound_cursor")?,
        poll_lease_owner: r.try_get("poll_lease_owner")?,
        poll_lease_expires_at: r.try_get("poll_lease_expires_at")?,
        reply_window_hours: r.try_get("reply_window_hours")?,
        config: r.try_get("config")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_channel_mapping(r: &sqlx::postgres::PgRow) -> Result<ExternalChannelMapping, DbError> {
    Ok(ExternalChannelMapping {
        id: r.try_get("id")?,
        platform: r.try_get("platform")?,
        connection_id: r.try_get("connection_id")?,
        external_chat_id: r.try_get("external_chat_id")?,
        bot_id: r.try_get("bot_id")?,
        channel_id: r.try_get("channel_id")?,
        last_inbound_at: r.try_get("last_inbound_at")?,
        window_reminder_sent_at: r.try_get("window_reminder_sent_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_receipt(r: &sqlx::postgres::PgRow) -> Result<ExternalMessageReceipt, DbError> {
    Ok(ExternalMessageReceipt {
        id: r.try_get("id")?,
        connection_id: r.try_get("connection_id")?,
        provider_message_id: r.try_get("provider_message_id")?,
        content_hash: r.try_get("content_hash")?,
        channel_message_id: r.try_get("channel_message_id")?,
        received_at: r.try_get("received_at")?,
    })
}

fn row_to_outbound_delivery(
    r: &sqlx::postgres::PgRow,
) -> Result<ExternalOutboundDelivery, DbError> {
    Ok(ExternalOutboundDelivery {
        id: r.try_get("id")?,
        connection_id: r.try_get("connection_id")?,
        mapping_id: r.try_get("mapping_id")?,
        delivery_key: r.try_get("delivery_key")?,
        source_message_id: r.try_get("source_message_id")?,
        status: r
            .try_get::<String, _>("status")?
            .parse::<ExternalOutboundStatus>()?,
        lease_owner: r.try_get("lease_owner")?,
        lease_expires_at: r.try_get("lease_expires_at")?,
        provider_message_id: r.try_get("provider_message_id")?,
        payload: r.try_get("payload")?,
        attempts: r.try_get("attempts")?,
        last_error: r.try_get("last_error")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_approval(r: &sqlx::postgres::PgRow) -> Result<ApprovalRequest, DbError> {
    Ok(ApprovalRequest {
        id: r.try_get("id")?,
        kind: r.try_get::<String, _>("kind")?.parse::<ApprovalKind>()?,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        run_id: r.try_get("run_id")?,
        channel_id: r.try_get("channel_id")?,
        message_id: r.try_get("message_id")?,
        source_call_id: r.try_get("source_call_id")?,
        status: r
            .try_get::<String, _>("status")?
            .parse::<ApprovalStatus>()?,
        policy_version: r.try_get("policy_version")?,
        read_lease_digest: r.try_get("read_lease_digest")?,
        request_payload: r.try_get("request_payload")?,
        decision_payload: r.try_get("decision_payload")?,
        expires_at: r.try_get("expires_at")?,
        decided_at: r.try_get("decided_at")?,
        consumed_at: r.try_get("consumed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_storage_bot_grant(r: &sqlx::postgres::PgRow) -> Result<StorageBotGrant, DbError> {
    let raw_perms: Vec<String> = r.try_get("permissions")?;
    let mut permissions = Vec::with_capacity(raw_perms.len());
    for raw in raw_perms {
        let parsed = StoragePermission::parse(&raw).map_err(DbError::Core)?;
        permissions.push(parsed);
    }
    let scopes_val: Value = r.try_get("allowed_scopes")?;
    let allowed_scopes: Vec<StorageScope> =
        serde_json::from_value(scopes_val).map_err(DbError::Json)?;

    Ok(StorageBotGrant {
        connection_id: r.try_get("connection_id")?,
        bot_id: r.try_get("bot_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        permissions: normalize_storage_permissions(&permissions),
        allowed_scopes,
        require_write_approval: r.try_get("require_write_approval")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_routine_credential_grant(
    r: &sqlx::postgres::PgRow,
    connection_status: Option<String>,
) -> Result<RoutineCredentialGrant, DbError> {
    Ok(RoutineCredentialGrant {
        id: r.try_get("id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        connection_id: r.try_get("connection_id")?,
        provider: r.try_get("provider")?,
        item_id: r.try_get("item_id")?,
        vault_id: r.try_get("vault_id")?,
        item_title: r.try_get("item_title")?,
        account_label: r.try_get("account_label")?,
        target_hostname: r.try_get("target_hostname")?,
        allowed_fields: r.try_get("allowed_fields")?,
        allow_in_chat: r.try_get("allow_in_chat")?,
        allow_in_routines: r.try_get("allow_in_routines")?,
        expires_at: r.try_get("expires_at")?,
        source_approval_id: r.try_get("source_approval_id")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        last_used_at: r.try_get("last_used_at")?,
        connection_status,
    })
}
