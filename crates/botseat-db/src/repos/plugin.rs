//! Domain 7 repository: plugins, connections, external messaging, approval requests, process secrets.

use botseat_core::enums::ApprovalStatus;
use botseat_core::models::{ApprovalRequest, PluginConnection, PluginInstallation, ProcessSecret};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct PluginRepo {
    pool: PgPool,
}

impl PluginRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_installation(&self, inst: &PluginInstallation) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO plugin_installations (
                id, plugin_key, version, source_id, status, manifest, install_path, sha256, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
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
        .await
        .map_err(|e| DbError::from_sqlx_unique(e, "plugin_already_installed", "Plugin key already installed"))?;
        Ok(())
    }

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

    pub async fn insert_approval_request(&self, req: &ApprovalRequest) -> Result<(), DbError> {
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

    pub async fn get_approval_request(&self, id: Uuid) -> Result<Option<ApprovalRequest>, DbError> {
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

    pub async fn get_approval_by_source_call(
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

    /// Atomic CAS status transition for `approval_requests` (e.g. `verification_pending` ->
    /// `approval_pending` -> `approved` -> `consumed`).
    pub async fn transition_approval_status(
        &self,
        id: Uuid,
        expected_status: ApprovalStatus,
        next_status: ApprovalStatus,
        decision_payload: Option<&Value>,
        mark_consumed: bool,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = $3,
                decision_payload = COALESCE($4, decision_payload),
                decided_at = CASE WHEN $3 IN ('approved', 'denied') THEN now() ELSE decided_at END,
                consumed_at = CASE WHEN $5 THEN now() ELSE consumed_at END,
                updated_at = now()
            WHERE id = $1 AND status = $2
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id, source_call_id,
                      status, policy_version, read_lease_digest, request_payload, decision_payload,
                      expires_at, decided_at, consumed_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(expected_status.as_str())
        .bind(next_status.as_str())
        .bind(decision_payload)
        .bind(mark_consumed)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    pub async fn upsert_process_secret(&self, s: &ProcessSecret) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO process_secrets (owner_key, name, bot_id, protected, secret_enc, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT (owner_key, name) DO UPDATE SET
                bot_id = EXCLUDED.bot_id,
                protected = EXCLUDED.protected,
                secret_enc = EXCLUDED.secret_enc,
                updated_at = EXCLUDED.updated_at
            "#,
        )
        .bind(&s.owner_key)
        .bind(&s.name)
        .bind(s.bot_id)
        .bind(s.protected)
        .bind(&s.secret_enc)
        .bind(s.created_at)
        .bind(s.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_process_secret(
        &self,
        owner_key: &str,
        name: &str,
    ) -> Result<Option<ProcessSecret>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT owner_key, name, bot_id, protected, secret_enc, created_at, updated_at
            FROM process_secrets
            WHERE owner_key = $1 AND name = $2
            "#,
        )
        .bind(owner_key)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<ProcessSecret, DbError> {
            Ok(ProcessSecret {
                owner_key: r.try_get("owner_key")?,
                name: r.try_get("name")?,
                bot_id: r.try_get("bot_id")?,
                protected: r.try_get("protected")?,
                secret_enc: r.try_get("secret_enc")?,
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }
}

fn row_to_approval(r: &sqlx::postgres::PgRow) -> Result<ApprovalRequest, DbError> {
    Ok(ApprovalRequest {
        id: r.try_get("id")?,
        kind: r.try_get::<String, _>("kind")?.parse()?,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        run_id: r.try_get("run_id")?,
        channel_id: r.try_get("channel_id")?,
        message_id: r.try_get("message_id")?,
        source_call_id: r.try_get("source_call_id")?,
        status: r.try_get::<String, _>("status")?.parse()?,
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
