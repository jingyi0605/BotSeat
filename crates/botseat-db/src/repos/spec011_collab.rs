//! Spec 011 cross-employee collaboration repository (`FP-079`):
//! - `79 enterprise_channel_bindings` (with `after_sequence` incremental cursor, zero local `ChannelRound`)
//! - `80 enterprise_delegations` (optimistic locking on `acceptance_lock_version`, terminal late-receipt rejection)
//! - `81 enterprise_delegation_rules` (low-risk auto-accept rules)
//! - `82 enterprise_collab_events` (compound unique `(direction, enterprise_id, dedupe_key)` idempotency & outbox)

use botseat_core::CoreError;
use botseat_core::enterprise::{is_terminal_delegation_status, validate_delegation_transition};
use botseat_core::enums::CollabDirection;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    EnterpriseChannelBinding, EnterpriseCollabEvent, EnterpriseDelegation, EnterpriseDelegationRule,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

/// Result of applying an authoritative Hub lifecycle event to a local delegation record.
#[derive(Debug, Clone)]
pub enum HubDelegationSyncOutcome {
    /// Local delegation transitioned or merged payload idempotently.
    Updated(EnterpriseDelegation),
    /// Event arrived out-of-order or after a terminal state; local state preserved.
    LateReceipt(EnterpriseDelegation),
    /// No local delegation matches `(enterprise_id, hub_delegation_id)`.
    NotFound,
}

#[derive(Debug, Clone)]
pub struct Spec011CollabRepo {
    pool: PgPool,
}

/// Canonical `channel_messages.client_id_scope` for finalized Hub project messages (`client_id = hub_message_id`).
pub const PROJECT_MSG_HUB_SCOPE: &str = "hub_project_msg";
/// Pending `channel_messages.client_id_scope` stamped on a local primary-bot reply BEFORE calling Hub
/// (`client_id = client_request_id`), allowing an inbound `project.message_posted` push arriving before
/// Hub's HTTP 201 response to reconcile into the exact same local row without duplicating it.
pub const PROJECT_MSG_PENDING_RELAY_SCOPE: &str = "hub_project_relay_pending";

const PROJECT_MSG_LOCK_SEED: i64 = 24_014;

impl Spec011CollabRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // 79. enterprise_channel_bindings
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_channel_binding(
        &self,
        enterprise_id: &str,
        hub_channel_id: &str,
        name: &str,
        project_id: Option<&str>,
        member_role: &str,
        permissions: &Value,
        history_visible_from_seq: i64,
    ) -> Result<EnterpriseChannelBinding, DbError> {
        let mut tx = self.pool.begin().await?;

        let existing = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE enterprise_id = $1 AND hub_channel_id = $2
            "#,
        )
        .bind(enterprise_id)
        .bind(hub_channel_id)
        .fetch_optional(&mut *tx)
        .await?;

        let row = if let Some(ex) = existing {
            let id: Uuid = ex.try_get("id")?;
            let channel_id: Uuid = ex.try_get("channel_id")?;
            sqlx::query("UPDATE channels SET name = $2, updated_at = now() WHERE id = $1")
                .bind(channel_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                r#"
                UPDATE enterprise_channel_bindings
                SET project_id = COALESCE($2, project_id),
                    member_role = $3,
                    permissions = $4,
                    history_visible_from_seq = GREATEST(history_visible_from_seq, $5),
                    updated_at = now()
                WHERE id = $1
                RETURNING id, channel_id, enterprise_id, hub_channel_id, project_id,
                          after_sequence, last_synced_sequence, history_visible_from_seq,
                          member_role, permissions, created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(project_id)
            .bind(member_role)
            .bind(permissions)
            .bind(history_visible_from_seq)
            .fetch_one(&mut *tx)
            .await?
        } else {
            let channel_id = new_uuid_v7();
            let direct_key = format!("enterprise_channel:{enterprise_id}:{hub_channel_id}");
            sqlx::query(
                r#"
                INSERT INTO channels (
                    id, kind, name, direct_key, group_mode, metadata, created_at, updated_at
                )
                VALUES ($1, 'enterprise_channel', $2, $3, 'relay', $4, now(), now())
                "#,
            )
            .bind(channel_id)
            .bind(name)
            .bind(&direct_key)
            .bind(json!({
                "enterpriseId": enterprise_id,
                "hubChannelId": hub_channel_id,
                "projectId": project_id,
            }))
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"
                INSERT INTO enterprise_channel_bindings (
                    id, channel_id, enterprise_id, hub_channel_id, project_id,
                    after_sequence, last_synced_sequence, history_visible_from_seq,
                    member_role, permissions, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, 0, 0, $6, $7, $8, now(), now())
                RETURNING id, channel_id, enterprise_id, hub_channel_id, project_id,
                          after_sequence, last_synced_sequence, history_visible_from_seq,
                          member_role, permissions, created_at, updated_at
                "#,
            )
            .bind(new_uuid_v7())
            .bind(channel_id)
            .bind(enterprise_id)
            .bind(hub_channel_id)
            .bind(project_id)
            .bind(history_visible_from_seq)
            .bind(member_role)
            .bind(permissions)
            .fetch_one(&mut *tx)
            .await?
        };

        tx.commit().await?;
        row_to_channel_binding(&row)
    }

    pub async fn get_channel_binding_by_hub_id(
        &self,
        enterprise_id: &str,
        hub_channel_id: &str,
    ) -> Result<Option<EnterpriseChannelBinding>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE enterprise_id = $1 AND hub_channel_id = $2
            "#,
        )
        .bind(enterprise_id)
        .bind(hub_channel_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_channel_binding).transpose()
    }

    pub async fn get_channel_binding_by_project_id(
        &self,
        enterprise_id: &str,
        project_id: &str,
    ) -> Result<Option<EnterpriseChannelBinding>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE enterprise_id = $1 AND project_id = $2
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(enterprise_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_channel_binding).transpose()
    }

    pub async fn get_channel_binding_by_channel_id(
        &self,
        channel_id: Uuid,
    ) -> Result<Option<EnterpriseChannelBinding>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE channel_id = $1
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_channel_binding).transpose()
    }

    /// Ensure a local `enterprise_channel` project-chat channel exists for `(enterprise_id, project_id)`,
    /// with the instance's primary bot as the ONLY local member in `channel_members` (`Hub Spec 014`).
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_project_channel_binding(
        &self,
        enterprise_id: &str,
        hub_channel_id: &str,
        project_id: &str,
        name: &str,
        member_role: &str,
        permissions: &Value,
        primary_bot_id: Option<Uuid>,
        metadata_patch: Option<&Value>,
    ) -> Result<EnterpriseChannelBinding, DbError> {
        let mut tx = self.pool.begin().await?;

        let existing = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE enterprise_id = $1
              AND (hub_channel_id = $2 OR project_id = $3)
            ORDER BY CASE WHEN hub_channel_id = $2 THEN 0 ELSE 1 END, created_at ASC
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(enterprise_id)
        .bind(hub_channel_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;

        let mut base_meta = json!({
            "enterpriseId": enterprise_id,
            "hubChannelId": hub_channel_id,
            "projectId": project_id,
            "channelKind": "project",
        });
        if let Some(patch) = metadata_patch.and_then(Value::as_object)
            && let Some(base_obj) = base_meta.as_object_mut()
        {
            for (k, v) in patch {
                base_obj.insert(k.clone(), v.clone());
            }
        }

        let row = if let Some(ex) = existing {
            let id: Uuid = ex.try_get("id")?;
            let channel_id: Uuid = ex.try_get("channel_id")?;
            let existing_name: Option<String> = if name.trim().is_empty() {
                None
            } else {
                Some(name.trim().to_owned())
            };
            sqlx::query(
                r#"
                UPDATE channels
                SET name = COALESCE($2, name),
                    metadata = COALESCE(metadata, '{}'::jsonb) || $3::jsonb,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(channel_id)
            .bind(existing_name)
            .bind(&base_meta)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE enterprise_channel_bindings
                SET hub_channel_id = $2,
                    project_id = $3,
                    member_role = $4,
                    permissions = COALESCE(permissions, '{}'::jsonb) || $5::jsonb,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, channel_id, enterprise_id, hub_channel_id, project_id,
                          after_sequence, last_synced_sequence, history_visible_from_seq,
                          member_role, permissions, created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(hub_channel_id)
            .bind(project_id)
            .bind(member_role)
            .bind(permissions)
            .fetch_one(&mut *tx)
            .await?
        } else {
            let channel_id = new_uuid_v7();
            let direct_key = format!("enterprise_project:{enterprise_id}:{project_id}");
            let channel_name = if name.trim().is_empty() {
                format!("Project {project_id}")
            } else {
                name.trim().to_owned()
            };
            sqlx::query(
                r#"
                INSERT INTO channels (
                    id, kind, name, direct_key, group_mode, metadata, created_at, updated_at
                )
                VALUES ($1, 'enterprise_channel', $2, $3, 'relay', $4, now(), now())
                "#,
            )
            .bind(channel_id)
            .bind(&channel_name)
            .bind(&direct_key)
            .bind(&base_meta)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"
                INSERT INTO enterprise_channel_bindings (
                    id, channel_id, enterprise_id, hub_channel_id, project_id,
                    after_sequence, last_synced_sequence, history_visible_from_seq,
                    member_role, permissions, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, 0, 0, 0, $6, $7, now(), now())
                RETURNING id, channel_id, enterprise_id, hub_channel_id, project_id,
                          after_sequence, last_synced_sequence, history_visible_from_seq,
                          member_role, permissions, created_at, updated_at
                "#,
            )
            .bind(new_uuid_v7())
            .bind(channel_id)
            .bind(enterprise_id)
            .bind(hub_channel_id)
            .bind(project_id)
            .bind(member_role)
            .bind(permissions)
            .fetch_one(&mut *tx)
            .await?
        };

        let channel_id: Uuid = row.try_get("channel_id")?;
        if let Some(pbot_id) = primary_bot_id {
            let has_member: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1)",
            )
            .bind(channel_id)
            .fetch_one(&mut *tx)
            .await?;
            if !has_member {
                sqlx::query(
                    r#"
                    INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
                    VALUES ($1, $2, 0, now())
                    ON CONFLICT (channel_id, bot_id) DO NOTHING
                    "#,
                )
                .bind(channel_id)
                .bind(pbot_id)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        row_to_channel_binding(&row)
    }

    /// Replace the sole participating bot on a local `enterprise_channel` project chat.
    pub async fn set_project_channel_seat_bot(
        &self,
        channel_id: Uuid,
        bot_id: Uuid,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM channel_members WHERE channel_id = $1 AND bot_id <> $2")
            .bind(channel_id)
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"
            INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
            VALUES ($1, $2, 0, now())
            ON CONFLICT (channel_id, bot_id) DO NOTHING
            "#,
        )
        .bind(channel_id)
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn get_channel_metadata(&self, channel_id: Uuid) -> Result<Option<Value>, DbError> {
        let meta = sqlx::query_scalar::<_, Value>("SELECT metadata FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(meta)
    }

    pub async fn merge_channel_metadata(
        &self,
        channel_id: Uuid,
        patch: &Value,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE channels
            SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(channel_id)
        .bind(patch)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stamp an existing local primary-bot reply row with the relay `client_request_id`
    /// (`client_id_scope = 'hub_project_relay_pending'`) BEFORE posting to Hub so that an inbound
    /// `project.message_posted` event arriving before Hub's HTTP 201 response reconciles into
    /// this exact row instead of inserting a duplicate.
    ///
    /// No-op if the row is already finalized (`client_id_scope = 'hub_project_msg'`).
    pub async fn stamp_project_reply_pending_relay(
        &self,
        channel_id: Uuid,
        local_message_id: Uuid,
        client_request_id: &str,
    ) -> Result<(), DbError> {
        let crid = client_request_id.trim();
        if crid.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, $2))")
            .bind(channel_id)
            .bind(PROJECT_MSG_LOCK_SEED)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            r#"
            UPDATE channel_messages
            SET client_id_scope = $3,
                client_id = $4,
                metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object(
                    'relayStatus', 'relaying',
                    'relayClientRequestId', $4
                ),
                updated_at = now()
            WHERE id = $1
              AND channel_id = $2
              AND COALESCE(client_id_scope, '') <> $5
            "#,
        )
        .bind(local_message_id)
        .bind(channel_id)
        .bind(PROJECT_MSG_PENDING_RELAY_SCOPE)
        .bind(crid)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    /// Idempotently finalize a relayed local primary-bot reply row after Hub returns HTTP 201.
    ///
    /// Serialized per channel with `upsert_project_channel_message` via transaction advisory lock:
    /// - If an inbound `project.message_posted` push already reconciled `local_message_id` to
    ///   `('hub_project_msg', hub_message_id)`, merges metadata idempotently without unique errors.
    /// - If a distinct row already holds `('hub_project_msg', hub_message_id)`, merges metadata
    ///   and `source_run_id` onto that row and removes the redundant unfinalized local row so
    ///   strictly one local row exists.
    /// - Otherwise stamps `local_message_id` with `('hub_project_msg', hub_message_id)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn finalize_relayed_project_reply(
        &self,
        channel_id: Uuid,
        local_message_id: Uuid,
        hub_message_id: &str,
        local_sender_bot_id: Option<Uuid>,
        content: &str,
        metadata: &Value,
    ) -> Result<Uuid, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, $2))")
            .bind(channel_id)
            .bind(PROJECT_MSG_LOCK_SEED)
            .execute(&mut *tx)
            .await?;

        let existing_hub_id = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT id
            FROM channel_messages
            WHERE channel_id = $1
              AND client_id_scope = $2
              AND client_id = $3
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(hub_message_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(existing_id) = existing_hub_id {
            if existing_id == local_message_id {
                sqlx::query(
                    r#"
                    UPDATE channel_messages
                    SET upstream_item_id = $2,
                        metadata = COALESCE(metadata, '{}'::jsonb) || $3::jsonb || '{"relayStatus":"relayed"}'::jsonb,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(local_message_id)
                .bind(hub_message_id)
                .bind(metadata)
                .execute(&mut *tx)
                .await?;
            } else {
                // Defensive reconciliation when a push without `clientRequestId` inserted a row first:
                // preserve `source_run_id` onto the canonical Hub row and remove the duplicate local row.
                let local_run_id = sqlx::query_scalar::<_, Option<Uuid>>(
                    "SELECT source_run_id FROM channel_messages WHERE id = $1 AND channel_id = $2",
                )
                .bind(local_message_id)
                .bind(channel_id)
                .fetch_optional(&mut *tx)
                .await?
                .flatten();

                sqlx::query(
                    r#"
                    UPDATE channel_messages
                    SET source_run_id = COALESCE(source_run_id, $2),
                        sender_bot_id = COALESCE(sender_bot_id, $3),
                        upstream_item_id = $4,
                        metadata = COALESCE(metadata, '{}'::jsonb) || $5::jsonb || '{"relayStatus":"relayed"}'::jsonb,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(existing_id)
                .bind(local_run_id)
                .bind(local_sender_bot_id)
                .bind(hub_message_id)
                .bind(metadata)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    r#"
                    DELETE FROM channel_messages
                    WHERE id = $1
                      AND channel_id = $2
                      AND COALESCE(client_id_scope, '') <> $3
                    "#,
                )
                .bind(local_message_id)
                .bind(channel_id)
                .bind(PROJECT_MSG_HUB_SCOPE)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            return Ok(existing_id);
        }

        let updated = sqlx::query(
            r#"
            UPDATE channel_messages
            SET client_id_scope = $2,
                client_id = $3,
                upstream_item_id = $3,
                metadata = COALESCE(metadata, '{}'::jsonb) || $4::jsonb || '{"relayStatus":"relayed"}'::jsonb,
                updated_at = now()
            WHERE id = $1
              AND channel_id = $5
            "#,
        )
        .bind(local_message_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(hub_message_id)
        .bind(metadata)
        .bind(channel_id)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 1 {
            tx.commit().await?;
            return Ok(local_message_id);
        }

        let new_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, upstream_item_id, message_status,
                client_id, client_id_scope, content, metadata, created_at, updated_at
            )
            VALUES (
                $1, $2, 'agent', $3, NULL,
                'enterprise_project', $4, 'completed',
                $4, $5, $6, $7::jsonb || '{"relayStatus":"relayed"}'::jsonb, now(), now()
            )
            "#,
        )
        .bind(new_id)
        .bind(channel_id)
        .bind(local_sender_bot_id)
        .bind(hub_message_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(content)
        .bind(metadata)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(new_id)
    }

    /// Return the latest `limit` synced Hub `projectMessage` payloads stored in local
    /// `channel_messages` for a project channel, ordered ascending by `hubSequence`.
    pub async fn list_recent_project_channel_messages(
        &self,
        channel_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Value>, DbError> {
        self.list_recent_project_channel_messages_in_range(channel_id, None, None, limit)
            .await
    }

    /// Return the latest `limit` synced Hub `projectMessage` payloads whose `hubSequence` falls
    /// within the contiguous synced range `[min_sequence, max_sequence]`, ordered ascending.
    pub async fn list_recent_project_channel_messages_in_range(
        &self,
        channel_id: Uuid,
        min_sequence: Option<i64>,
        max_sequence: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Value>, DbError> {
        let mut rows = sqlx::query_scalar::<_, Value>(
            r#"
            SELECT metadata->'projectMessage'
            FROM channel_messages
            WHERE channel_id = $1
              AND client_id_scope = $2
              AND metadata ? 'projectMessage'
              AND (metadata->>'hubSequence') ~ '^[0-9]+$'
              AND ($3::bigint IS NULL OR (metadata->>'hubSequence')::bigint >= $3)
              AND ($4::bigint IS NULL OR (metadata->>'hubSequence')::bigint <= $4)
            ORDER BY (metadata->>'hubSequence')::bigint DESC, id DESC
            LIMIT $5
            "#,
        )
        .bind(channel_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(min_sequence)
        .bind(max_sequence)
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        rows.reverse();
        Ok(rows)
    }

    /// Upsert a Hub project chat message into local `channel_messages`, deduplicated strictly
    /// by `hub_message_id` (`client_id_scope = 'hub_project_msg'`) and reconciling an
    /// already-saved local primary-bot reply matching `client_request_id`
    /// (`client_id_scope = 'hub_project_relay_pending'` or non-Hub scope).
    ///
    /// Returns `(local_message_id, was_newly_inserted)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_project_channel_message(
        &self,
        channel_id: Uuid,
        hub_message_id: &str,
        client_request_id: Option<&str>,
        local_sender_kind: &str,
        local_sender_bot_id: Option<Uuid>,
        content: &str,
        metadata: &Value,
    ) -> Result<(Uuid, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, $2))")
            .bind(channel_id)
            .bind(PROJECT_MSG_LOCK_SEED)
            .execute(&mut *tx)
            .await?;

        // 1. Check exact Hub message ID deduplication first
        if let Some(existing_id) = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT id
            FROM channel_messages
            WHERE channel_id = $1
              AND client_id_scope = $2
              AND client_id = $3
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(hub_message_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            sqlx::query(
                r#"
                UPDATE channel_messages
                SET metadata = COALESCE(metadata, '{}'::jsonb) || $2::jsonb,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(existing_id)
            .bind(metadata)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok((existing_id, false));
        }

        // 2. Reconcile with a locally-written primary-bot reply stamped with `client_request_id`
        if let Some(crid) = client_request_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(existing_id) = sqlx::query_scalar::<_, Uuid>(
                r#"
                SELECT id
                FROM channel_messages
                WHERE channel_id = $1
                  AND client_id = $2
                  AND COALESCE(client_id_scope, '') <> $3
                ORDER BY CASE WHEN client_id_scope = $4 THEN 0 ELSE 1 END, created_at ASC
                LIMIT 1
                "#,
            )
            .bind(channel_id)
            .bind(crid)
            .bind(PROJECT_MSG_HUB_SCOPE)
            .bind(PROJECT_MSG_PENDING_RELAY_SCOPE)
            .fetch_optional(&mut *tx)
            .await?
        {
            sqlx::query(
                r#"
                UPDATE channel_messages
                SET client_id_scope = $2,
                    client_id = $3,
                    upstream_item_id = $3,
                    metadata = COALESCE(metadata, '{}'::jsonb) || $4::jsonb || '{"relayStatus":"relayed"}'::jsonb,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(existing_id)
            .bind(PROJECT_MSG_HUB_SCOPE)
            .bind(hub_message_id)
            .bind(metadata)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok((existing_id, false));
        }

        // 3. Atomic insert with ON CONFLICT safety net for concurrent delivery races
        let new_id = new_uuid_v7();
        let inserted = sqlx::query_scalar::<_, Uuid>(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, upstream_item_id, message_status,
                client_id, client_id_scope, content, metadata, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, NULL,
                'enterprise_project', $5, 'completed',
                $5, $6, $7, $8, now(), now()
            )
            ON CONFLICT (channel_id, client_id_scope, client_id) WHERE client_id IS NOT NULL
            DO NOTHING
            RETURNING id
            "#,
        )
        .bind(new_id)
        .bind(channel_id)
        .bind(local_sender_kind)
        .bind(local_sender_bot_id)
        .bind(hub_message_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(content)
        .bind(metadata)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(id) = inserted {
            tx.commit().await?;
            return Ok((id, true));
        }

        let existing_id = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT id
            FROM channel_messages
            WHERE channel_id = $1
              AND client_id_scope = $2
              AND client_id = $3
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .bind(PROJECT_MSG_HUB_SCOPE)
        .bind(hub_message_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((existing_id, false))
    }

    /// Merge updated card status (`project.card_updated`) into matching local project channel messages.
    pub async fn update_project_card_status(
        &self,
        channel_id: Uuid,
        delegation_id: &str,
        delivery_id: Option<&str>,
        status: &str,
        comment: Option<&str>,
    ) -> Result<Vec<Uuid>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, metadata
            FROM channel_messages
            WHERE channel_id = $1
              AND metadata->'projectMessage'->'cardRef'->>'delegationId' = $2
              AND (
                  $3::text IS NULL
                  OR metadata->'projectMessage'->'cardRef'->>'deliveryId' = $3
                  OR metadata->'projectMessage'->>'messageType' = 'task_card'
              )
            "#,
        )
        .bind(channel_id)
        .bind(delegation_id)
        .bind(delivery_id)
        .fetch_all(&self.pool)
        .await?;

        let mut updated_ids = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("id")?;
            let mut meta: Value = row.try_get("metadata")?;
            if let Some(obj) = meta.as_object_mut() {
                obj.insert("cardStatus".to_owned(), Value::String(status.to_owned()));
                if let Some(c) = comment {
                    obj.insert("reviewComment".to_owned(), Value::String(c.to_owned()));
                }
                if let Some(pm) = obj.get_mut("projectMessage").and_then(Value::as_object_mut) {
                    pm.insert("cardStatus".to_owned(), Value::String(status.to_owned()));
                    let inner_meta = pm.entry("metadata".to_owned()).or_insert_with(|| json!({}));
                    if let Some(im) = inner_meta.as_object_mut() {
                        im.insert("status".to_owned(), Value::String(status.to_owned()));
                        if let Some(c) = comment {
                            im.insert("reviewComment".to_owned(), Value::String(c.to_owned()));
                        }
                    }
                }
            }
            sqlx::query(
                "UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1",
            )
            .bind(id)
            .bind(&meta)
            .execute(&self.pool)
            .await?;
            updated_ids.push(id);
        }
        Ok(updated_ids)
    }

    /// Cancel active `enterprise_project` runs on a project channel (Fail-Closed on revoke/archive).
    pub async fn cancel_active_project_runs(
        &self,
        channel_id: Uuid,
        reason_code: &str,
    ) -> Result<u64, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE runs
            SET status = 'cancelled',
                pause_reason_code = $2,
                completed_at = now(),
                updated_at = now()
            WHERE channel_id = $1
              AND origin = 'enterprise_project'
              AND status IN ('queued', 'running')
            "#,
        )
        .bind(channel_id)
        .bind(reason_code)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Compute local unread message count for a project channel via `channel_read_states`.
    pub async fn count_unread_channel_messages(&self, channel_id: Uuid) -> Result<i64, DbError> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM channel_messages m
            LEFT JOIN channel_read_states r ON r.channel_id = m.channel_id
            WHERE m.channel_id = $1
              AND m.sender_kind <> 'system'
              AND m.sequence > COALESCE(r.last_read_sequence, 0)
            "#,
        )
        .bind(channel_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Resolve the active primary enterprise bot on this instance (preferring `owner_user_id` if given).
    pub async fn find_active_enterprise_primary_bot(
        &self,
        owner_user_id: Option<&str>,
    ) -> Result<Option<(Uuid, String, String, i32)>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, ownership_epoch
            FROM bots
            WHERE space_type = 'enterprise'
              AND is_primary = TRUE
              AND status = 'active'
              AND archived_at IS NULL
            ORDER BY
              CASE WHEN $1::text IS NOT NULL AND owner_user_id = $1 THEN 0 ELSE 1 END,
              created_at ASC
            LIMIT 1
            "#,
        )
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some((
                r.try_get("id")?,
                r.try_get("owner_user_id")?,
                r.try_get("name")?,
                r.try_get("ownership_epoch")?,
            ))),
            None => Ok(None),
        }
    }

    pub async fn list_channel_bindings(
        &self,
        enterprise_id: &str,
    ) -> Result<Vec<EnterpriseChannelBinding>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, channel_id, enterprise_id, hub_channel_id, project_id,
                   after_sequence, last_synced_sequence, history_visible_from_seq,
                   member_role, permissions, created_at, updated_at
            FROM enterprise_channel_bindings
            WHERE enterprise_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(enterprise_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_channel_binding).collect()
    }

    /// Advance `after_sequence` and `last_synced_sequence` monotonically and store synced messages
    /// WITHOUT creating any local `channel_rounds`!
    pub async fn advance_channel_sync_cursor(
        &self,
        binding_id: Uuid,
        new_sequence: i64,
    ) -> Result<EnterpriseChannelBinding, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE enterprise_channel_bindings
            SET after_sequence = GREATEST(after_sequence, $2),
                last_synced_sequence = GREATEST(last_synced_sequence, $2),
                updated_at = now()
            WHERE id = $1
            RETURNING id, channel_id, enterprise_id, hub_channel_id, project_id,
                      after_sequence, last_synced_sequence, history_visible_from_seq,
                      member_role, permissions, created_at, updated_at
            "#,
        )
        .bind(binding_id)
        .bind(new_sequence)
        .fetch_one(&self.pool)
        .await?;
        row_to_channel_binding(&row)
    }

    // ------------------------------------------------------------------------
    // 80. enterprise_delegations
    // ------------------------------------------------------------------------

    pub async fn upsert_delegation(
        &self,
        d: &EnterpriseDelegation,
    ) -> Result<EnterpriseDelegation, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO enterprise_delegations (
                id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                status, acceptance_lock_version, payload, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10,
                $11, $12, $13, $14,
                $15, $16, $17, $18, $19
            )
            ON CONFLICT (direction, hub_delegation_id) DO UPDATE SET
                status = EXCLUDED.status,
                payload = EXCLUDED.payload,
                updated_at = now()
            RETURNING id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                      work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                      origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                      status, acceptance_lock_version, payload, created_at, updated_at
            "#,
        )
        .bind(d.id)
        .bind(&d.hub_delegation_id)
        .bind(d.direction.as_str())
        .bind(&d.idempotency_key)
        .bind(&d.enterprise_id)
        .bind(d.outcome_id)
        .bind(d.work_item_id)
        .bind(d.contract_revision_id)
        .bind(&d.origin_initiator_user_id)
        .bind(&d.origin_outcome_ref)
        .bind(&d.origin_scope_ceiling)
        .bind(d.parent_delegation_id)
        .bind(&d.sender_user_id)
        .bind(&d.recipient_user_id)
        .bind(&d.status)
        .bind(d.acceptance_lock_version)
        .bind(&d.payload)
        .bind(d.created_at)
        .bind(d.updated_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_delegation(&row)
    }

    pub async fn get_delegation_by_id_or_hub(
        &self,
        enterprise_id: &str,
        id_or_hub: &str,
    ) -> Result<Option<EnterpriseDelegation>, DbError> {
        let parsed_uuid = Uuid::parse_str(id_or_hub).ok();
        let row = if let Some(uid) = parsed_uuid {
            sqlx::query(
                r#"
                SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                       work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                       origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                       status, acceptance_lock_version, payload, created_at, updated_at
                FROM enterprise_delegations
                WHERE enterprise_id = $1 AND (id = $2 OR hub_delegation_id = $3)
                LIMIT 1
                "#,
            )
            .bind(enterprise_id)
            .bind(uid)
            .bind(id_or_hub)
            .fetch_optional(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                       work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                       origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                       status, acceptance_lock_version, payload, created_at, updated_at
                FROM enterprise_delegations
                WHERE enterprise_id = $1 AND hub_delegation_id = $2
                LIMIT 1
                "#,
            )
            .bind(enterprise_id)
            .bind(id_or_hub)
            .fetch_optional(&self.pool)
            .await?
        };
        row.as_ref().map(row_to_delegation).transpose()
    }

    pub async fn list_delegations(
        &self,
        enterprise_id: &str,
        direction: Option<CollabDirection>,
    ) -> Result<Vec<EnterpriseDelegation>, DbError> {
        let rows = if let Some(dir) = direction {
            sqlx::query(
                r#"
                SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                       work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                       origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                       status, acceptance_lock_version, payload, created_at, updated_at
                FROM enterprise_delegations
                WHERE enterprise_id = $1 AND direction = $2
                ORDER BY created_at DESC
                "#,
            )
            .bind(enterprise_id)
            .bind(dir.as_str())
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                       work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                       origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                       status, acceptance_lock_version, payload, created_at, updated_at
                FROM enterprise_delegations
                WHERE enterprise_id = $1
                ORDER BY created_at DESC
                "#,
            )
            .bind(enterprise_id)
            .fetch_all(&self.pool)
            .await?
        };
        rows.iter().map(row_to_delegation).collect()
    }

    /// Transition a delegation state with optional optimistic locking on `acceptance_lock_version`.
    pub async fn transition_delegation(
        &self,
        id: Uuid,
        next_status: &str,
        expected_lock_version: Option<i32>,
        payload_patch: Option<&Value>,
    ) -> Result<EnterpriseDelegation, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                   work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                   origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                   status, acceptance_lock_version, payload, created_at, updated_at
            FROM enterprise_delegations
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "delegation_not_found",
                "Delegation not found",
            ))
        })?;

        let current = row_to_delegation(&row)?;
        validate_delegation_transition(&current.status, next_status).map_err(DbError::Core)?;

        if let Some(expected_ver) = expected_lock_version
            && current.acceptance_lock_version != expected_ver
        {
            return Err(DbError::Core(CoreError::conflict(
                "delegation_late_receipt_rejected",
                format!(
                    "Optimistic lock mismatch: expected acceptanceLockVersion {expected_ver}, actual {}",
                    current.acceptance_lock_version
                ),
            )));
        }

        let mut merged_payload = current.payload.clone();
        if let Some(patch) = payload_patch {
            if let (Some(base_obj), Some(patch_obj)) =
                (merged_payload.as_object_mut(), patch.as_object())
            {
                for (k, v) in patch_obj {
                    base_obj.insert(k.clone(), v.clone());
                }
            } else {
                merged_payload = patch.clone();
            }
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE enterprise_delegations
            SET status = $2,
                acceptance_lock_version = acceptance_lock_version + 1,
                payload = $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                      work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                      origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                      status, acceptance_lock_version, payload, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(next_status)
        .bind(&merged_payload)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        row_to_delegation(&updated_row)
    }

    /// Synchronize a local outbound/inbound delegation from an authoritative Hub lifecycle event.
    ///
    /// - Never regresses a terminal state (`verified_accepted`, `rejected`, `cancelled`, `revoked_aborted`).
    /// - Supports idempotent same-state payload updates (e.g., repeated `in_progress` updates).
    /// - Allows Hub-authoritative forward catch-up from `pending_acceptance` if an intermediate
    ///   `delegation.accepted` event was missed or delivered out-of-order.
    pub async fn sync_delegation_from_hub_event(
        &self,
        enterprise_id: &str,
        hub_delegation_id: &str,
        next_status: Option<&str>,
        hub_lock_version: Option<i32>,
        payload_patch: Option<&Value>,
    ) -> Result<HubDelegationSyncOutcome, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(row) = sqlx::query(
            r#"
            SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                   work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                   origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                   status, acceptance_lock_version, payload, created_at, updated_at
            FROM enterprise_delegations
            WHERE enterprise_id = $1 AND hub_delegation_id = $2
            FOR UPDATE
            "#,
        )
        .bind(enterprise_id)
        .bind(hub_delegation_id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(HubDelegationSyncOutcome::NotFound);
        };

        let current = row_to_delegation(&row)?;

        if is_terminal_delegation_status(&current.status) {
            if next_status.is_some_and(|s| s != current.status) {
                return Ok(HubDelegationSyncOutcome::LateReceipt(current));
            }
            if next_status.is_none() {
                return Ok(HubDelegationSyncOutcome::LateReceipt(current));
            }
        }

        let (final_status, next_lock) = match next_status {
            None => {
                let lock = hub_lock_version
                    .map(|v| v.max(current.acceptance_lock_version))
                    .unwrap_or(current.acceptance_lock_version);
                (current.status.clone(), lock)
            }
            Some(target) if target == current.status => {
                let lock = hub_lock_version
                    .map(|v| v.max(current.acceptance_lock_version))
                    .unwrap_or(current.acceptance_lock_version);
                (current.status.clone(), lock)
            }
            Some(target)
                if validate_delegation_transition(&current.status, target).is_ok()
                    || (current.status == "pending_acceptance"
                        && matches!(
                            target,
                            "in_progress"
                                | "delivered"
                                | "paused_policy"
                                | "rework_requested"
                                | "verified_accepted"
                        )) =>
            {
                let lock = match hub_lock_version {
                    Some(v) => v.max(current.acceptance_lock_version),
                    None => current.acceptance_lock_version + 1,
                };
                (target.to_owned(), lock)
            }
            Some(_) => {
                return Ok(HubDelegationSyncOutcome::LateReceipt(current));
            }
        };

        let mut merged_payload = current.payload.clone();
        if let Some(patch) = payload_patch {
            if let (Some(base_obj), Some(patch_obj)) =
                (merged_payload.as_object_mut(), patch.as_object())
            {
                for (k, v) in patch_obj {
                    base_obj.insert(k.clone(), v.clone());
                }
            } else {
                merged_payload = patch.clone();
            }
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE enterprise_delegations
            SET status = $2,
                acceptance_lock_version = $3,
                payload = $4,
                updated_at = now()
            WHERE id = $1
            RETURNING id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                      work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                      origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                      status, acceptance_lock_version, payload, created_at, updated_at
            "#,
        )
        .bind(current.id)
        .bind(&final_status)
        .bind(next_lock)
        .bind(&merged_payload)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(HubDelegationSyncOutcome::Updated(row_to_delegation(
            &updated_row,
        )?))
    }

    /// Abort all active delegations affected by a member/project/delegation revocation.
    pub async fn abort_delegations_for_revocation(
        &self,
        enterprise_id: &str,
        target_user_id: Option<&str>,
        target_project_id: Option<&str>,
        target_hub_delegation_id: Option<&str>,
        reason: &str,
    ) -> Result<Vec<String>, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE enterprise_delegations
            SET status = 'revoked_aborted',
                acceptance_lock_version = acceptance_lock_version + 1,
                payload = jsonb_set(payload, '{revocationReason}', to_jsonb($5::text), true),
                updated_at = now()
            WHERE enterprise_id = $1
              AND status NOT IN ('verified_accepted', 'rejected', 'cancelled', 'revoked_aborted')
              AND COALESCE($2::text,$3::text,$4::text) IS NOT NULL
              AND ($2 IS NULL OR sender_user_id = $2 OR recipient_user_id = $2 OR origin_initiator_user_id = $2)
              AND ($3 IS NULL OR COALESCE(origin_scope_ceiling #>> '{originScopeCeiling,projectId}',origin_scope_ceiling->>'projectId',payload->>'projectId') = $3)
              AND ($4 IS NULL OR hub_delegation_id = $4)
            RETURNING hub_delegation_id
            "#,
        )
        .bind(enterprise_id)
        .bind(target_user_id)
        .bind(target_project_id)
        .bind(target_hub_delegation_id)
        .bind(reason)
        .fetch_all(&self.pool)
        .await?;

        let mut ids = Vec::with_capacity(rows.len());
        for r in rows {
            ids.push(r.try_get("hub_delegation_id")?);
        }
        Ok(ids)
    }

    // ------------------------------------------------------------------------
    // 81. enterprise_delegation_rules
    // ------------------------------------------------------------------------

    pub async fn upsert_auto_accept_rule(
        &self,
        rule: &EnterpriseDelegationRule,
    ) -> Result<EnterpriseDelegationRule, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO enterprise_delegation_rules (
                id, enterprise_id, owner_user_id, name, hub_rule_id,
                allowed_sender_user_ids, allowed_project_ids, max_risk_level,
                executor_bot_id, enabled, expires_at, match_count, last_matched_at,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            ON CONFLICT (id) DO UPDATE SET
                name = EXCLUDED.name,
                hub_rule_id = COALESCE(EXCLUDED.hub_rule_id, enterprise_delegation_rules.hub_rule_id),
                allowed_sender_user_ids = EXCLUDED.allowed_sender_user_ids,
                allowed_project_ids = EXCLUDED.allowed_project_ids,
                max_risk_level = EXCLUDED.max_risk_level,
                executor_bot_id = EXCLUDED.executor_bot_id,
                enabled = EXCLUDED.enabled,
                expires_at = EXCLUDED.expires_at,
                updated_at = now()
            RETURNING id, enterprise_id, owner_user_id, name, hub_rule_id,
                      allowed_sender_user_ids, allowed_project_ids, max_risk_level,
                      executor_bot_id, enabled, expires_at, match_count, last_matched_at,
                      created_at, updated_at
            "#,
        )
        .bind(rule.id)
        .bind(&rule.enterprise_id)
        .bind(&rule.owner_user_id)
        .bind(&rule.name)
        .bind(&rule.hub_rule_id)
        .bind(&rule.allowed_sender_user_ids)
        .bind(&rule.allowed_project_ids)
        .bind(&rule.max_risk_level)
        .bind(rule.executor_bot_id)
        .bind(rule.enabled)
        .bind(rule.expires_at)
        .bind(rule.match_count)
        .bind(rule.last_matched_at)
        .bind(rule.created_at)
        .bind(rule.updated_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_rule(&row)
    }

    pub async fn list_auto_accept_rules(
        &self,
        enterprise_id: &str,
        owner_user_id: &str,
    ) -> Result<Vec<EnterpriseDelegationRule>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, enterprise_id, owner_user_id, name, hub_rule_id,
                   allowed_sender_user_ids, allowed_project_ids, max_risk_level,
                   executor_bot_id, enabled, expires_at, match_count, last_matched_at,
                   created_at, updated_at
            FROM enterprise_delegation_rules
            WHERE enterprise_id = $1 AND owner_user_id = $2
            ORDER BY created_at DESC
            "#,
        )
        .bind(enterprise_id)
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_rule).collect()
    }

    pub async fn delete_auto_accept_rule(
        &self,
        enterprise_id: &str,
        owner_user_id: &str,
        rule_id: Uuid,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            "DELETE FROM enterprise_delegation_rules WHERE id = $1 AND enterprise_id = $2 AND owner_user_id = $3",
        )
        .bind(rule_id)
        .bind(enterprise_id)
        .bind(owner_user_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Find a matching enabled low-risk auto-accept rule for an inbound delegation and record the match.
    pub async fn find_and_record_matching_auto_accept_rule(
        &self,
        enterprise_id: &str,
        recipient_user_id: &str,
        sender_user_id: &str,
        project_id: Option<&str>,
        risk_level: &str,
    ) -> Result<Option<EnterpriseDelegationRule>, DbError> {
        if risk_level != "low" {
            return Ok(None);
        }
        let rules = self
            .list_auto_accept_rules(enterprise_id, recipient_user_id)
            .await?;
        let now = Utc::now();
        for rule in rules {
            if !rule.enabled || rule.max_risk_level != "low" {
                continue;
            }
            if let Some(exp) = rule.expires_at
                && exp <= now
            {
                continue;
            }
            let sender_ok = rule.allowed_sender_user_ids.is_empty()
                || rule
                    .allowed_sender_user_ids
                    .iter()
                    .any(|s| s == sender_user_id);
            let project_ok = rule.allowed_project_ids.is_empty()
                || project_id.is_some_and(|p| rule.allowed_project_ids.iter().any(|a| a == p));
            if sender_ok && project_ok {
                let updated = sqlx::query(
                    r#"
                    UPDATE enterprise_delegation_rules
                    SET match_count = match_count + 1,
                        last_matched_at = now(),
                        updated_at = now()
                    WHERE id = $1
                    RETURNING id, enterprise_id, owner_user_id, name, hub_rule_id,
                              allowed_sender_user_ids, allowed_project_ids, max_risk_level,
                              executor_bot_id, enabled, expires_at, match_count, last_matched_at,
                              created_at, updated_at
                    "#,
                )
                .bind(rule.id)
                .fetch_one(&self.pool)
                .await?;
                return Ok(Some(row_to_rule(&updated)?));
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------------------
    // 82. enterprise_collab_events (idempotent inbound & outbox delivery)
    // ------------------------------------------------------------------------

    /// Idempotent insert keyed by `(direction, enterprise_id, dedupe_key)`.
    /// Returns `Ok(true)` if newly inserted, `Ok(false)` if already recorded (deduplicated).
    pub async fn record_collab_event_idempotent(
        &self,
        ev: &EnterpriseCollabEvent,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            INSERT INTO enterprise_collab_events (
                id, direction, enterprise_id, dedupe_key, event_type, hub_delegation_id,
                hub_channel_id, payload, status, attempts, available_at, processed_at, last_error, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                CASE WHEN $10 = 0 AND $9 = 'pending' THEN LEAST($11, now()) ELSE $11 END,
                $12, $13, LEAST($14, now())
            )
            ON CONFLICT (direction, enterprise_id, dedupe_key) DO NOTHING
            "#,
        )
        .bind(ev.id)
        .bind(ev.direction.as_str())
        .bind(&ev.enterprise_id)
        .bind(&ev.dedupe_key)
        .bind(&ev.event_type)
        .bind(&ev.hub_delegation_id)
        .bind(&ev.hub_channel_id)
        .bind(&ev.payload)
        .bind(&ev.status)
        .bind(ev.attempts)
        .bind(ev.available_at)
        .bind(ev.processed_at)
        .bind(&ev.last_error)
        .bind(ev.created_at)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn mark_collab_event_processed(&self, id: Uuid) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE enterprise_collab_events
            SET status = 'processed',
                processed_at = now(),
                last_error = NULL
            WHERE id = $1
            "#,
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn mark_collab_event_retry(
        &self,
        id: Uuid,
        err_msg: &str,
        backoff_secs: i64,
    ) -> Result<(), DbError> {
        let secs = backoff_secs.max(5) as f64;
        sqlx::query(
            r#"
            UPDATE enterprise_collab_events
            SET status = CASE WHEN attempts + 1 >= 10 THEN 'failed' ELSE 'pending' END,
                attempts = attempts + 1,
                available_at = now() + make_interval(secs => $2),
                last_error = $3
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(secs)
        .bind(err_msg)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_pending_outbound_events(
        &self,
        enterprise_id: &str,
        limit: i64,
    ) -> Result<Vec<EnterpriseCollabEvent>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, direction, enterprise_id, dedupe_key, event_type, hub_delegation_id,
                   hub_channel_id, payload, status, attempts, available_at, processed_at,
                   last_error, created_at
            FROM enterprise_collab_events
            WHERE direction = 'outbound'
              AND enterprise_id = $1
              AND status = 'pending'
              AND available_at <= now()
            ORDER BY available_at ASC, created_at ASC
            LIMIT $2
            "#,
        )
        .bind(enterprise_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_collab_event).collect()
    }
}

fn row_to_channel_binding(r: &sqlx::postgres::PgRow) -> Result<EnterpriseChannelBinding, DbError> {
    Ok(EnterpriseChannelBinding {
        id: r.try_get("id")?,
        channel_id: r.try_get("channel_id")?,
        enterprise_id: r.try_get("enterprise_id")?,
        hub_channel_id: r.try_get("hub_channel_id")?,
        project_id: r.try_get("project_id")?,
        after_sequence: r.try_get("after_sequence")?,
        last_synced_sequence: r.try_get("last_synced_sequence")?,
        history_visible_from_seq: r.try_get("history_visible_from_seq")?,
        member_role: r.try_get("member_role")?,
        permissions: r.try_get("permissions")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_delegation(r: &sqlx::postgres::PgRow) -> Result<EnterpriseDelegation, DbError> {
    Ok(EnterpriseDelegation {
        id: r.try_get("id")?,
        hub_delegation_id: r.try_get("hub_delegation_id")?,
        direction: r.try_get::<String, _>("direction")?.parse()?,
        idempotency_key: r.try_get("idempotency_key")?,
        enterprise_id: r.try_get("enterprise_id")?,
        outcome_id: r.try_get("outcome_id")?,
        work_item_id: r.try_get("work_item_id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        origin_initiator_user_id: r.try_get("origin_initiator_user_id")?,
        origin_outcome_ref: r.try_get("origin_outcome_ref")?,
        origin_scope_ceiling: r.try_get("origin_scope_ceiling")?,
        parent_delegation_id: r.try_get("parent_delegation_id")?,
        sender_user_id: r.try_get("sender_user_id")?,
        recipient_user_id: r.try_get("recipient_user_id")?,
        status: r.try_get("status")?,
        acceptance_lock_version: r.try_get("acceptance_lock_version")?,
        payload: r.try_get("payload")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_rule(r: &sqlx::postgres::PgRow) -> Result<EnterpriseDelegationRule, DbError> {
    Ok(EnterpriseDelegationRule {
        id: r.try_get("id")?,
        enterprise_id: r.try_get("enterprise_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        name: r.try_get("name")?,
        hub_rule_id: r.try_get("hub_rule_id")?,
        allowed_sender_user_ids: r.try_get("allowed_sender_user_ids")?,
        allowed_project_ids: r.try_get("allowed_project_ids")?,
        max_risk_level: r.try_get("max_risk_level")?,
        executor_bot_id: r.try_get("executor_bot_id")?,
        enabled: r.try_get("enabled")?,
        expires_at: r.try_get("expires_at")?,
        match_count: r.try_get("match_count")?,
        last_matched_at: r.try_get("last_matched_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_collab_event(r: &sqlx::postgres::PgRow) -> Result<EnterpriseCollabEvent, DbError> {
    Ok(EnterpriseCollabEvent {
        id: r.try_get("id")?,
        direction: r.try_get::<String, _>("direction")?.parse()?,
        enterprise_id: r.try_get("enterprise_id")?,
        dedupe_key: r.try_get("dedupe_key")?,
        event_type: r.try_get("event_type")?,
        hub_delegation_id: r.try_get("hub_delegation_id")?,
        hub_channel_id: r.try_get("hub_channel_id")?,
        payload: r.try_get("payload")?,
        status: r.try_get("status")?,
        attempts: r.try_get("attempts")?,
        available_at: r.try_get("available_at")?,
        processed_at: r.try_get("processed_at")?,
        last_error: r.try_get("last_error")?,
        created_at: r.try_get("created_at")?,
    })
}
