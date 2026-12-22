//! Domain 8 repository: computers, usage records, bot handovers, enterprise delegations & collab events.

use botseat_core::models::{
    BotHandover, Computer, EnterpriseAsset, EnterpriseCollabEvent, EnterpriseDelegation,
    ModelUsageRecord,
};
use sqlx::{PgPool, Row};

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct EnterpriseRepo {
    pool: PgPool,
}

impl EnterpriseRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_computer(&self, c: &Computer) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO computers (
                id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                image_ref, last_heartbeat_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12,
                $13, $14, $15, $16
            )
            "#,
        )
        .bind(c.id)
        .bind(&c.owner_user_id)
        .bind(&c.enterprise_id)
        .bind(&c.name)
        .bind(c.role.as_str())
        .bind(c.lifecycle_state.as_str())
        .bind(c.isolation_rank)
        .bind(&c.base_url)
        .bind(&c.control_token_enc)
        .bind(c.control_epoch)
        .bind(&c.capabilities)
        .bind(&c.browser_profile_mode)
        .bind(&c.image_ref)
        .bind(c.last_heartbeat_at)
        .bind(c.created_at)
        .bind(c.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_model_usage(&self, rec: &ModelUsageRecord) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO model_usage_records (
                id, invocation_id, space_mode, space_id, owner_user_id, bot_id, ownership_epoch,
                run_id, subagent_id, capability, task_kind, runtime_engine, adapter_id,
                provider_id, model_id, accounting_status, input_tokens, output_tokens,
                cache_read_tokens, cache_write_tokens, reasoning_tokens, cost_micros,
                reported_to_hub_at, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18,
                $19, $20, $21, $22,
                $23, $24
            )
            "#,
        )
        .bind(rec.id)
        .bind(&rec.invocation_id)
        .bind(rec.space_mode.as_str())
        .bind(&rec.space_id)
        .bind(&rec.owner_user_id)
        .bind(rec.bot_id)
        .bind(rec.ownership_epoch)
        .bind(rec.run_id)
        .bind(rec.subagent_id)
        .bind(&rec.capability)
        .bind(&rec.task_kind)
        .bind(&rec.runtime_engine)
        .bind(&rec.adapter_id)
        .bind(&rec.provider_id)
        .bind(&rec.model_id)
        .bind(rec.accounting_status.as_str())
        .bind(rec.input_tokens)
        .bind(rec.output_tokens)
        .bind(rec.cache_read_tokens)
        .bind(rec.cache_write_tokens)
        .bind(rec.reasoning_tokens)
        .bind(rec.cost_micros)
        .bind(rec.reported_to_hub_at)
        .bind(rec.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "duplicate_usage_invocation",
                "Usage invocation already recorded",
            )
        })?;
        Ok(())
    }

    pub async fn insert_handover(&self, h: &BotHandover) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO bot_handovers (
                handover_id, bot_id, enterprise_id, direction, trigger_type,
                source_owner_user_id, target_owner_user_id, source_epoch, target_epoch,
                status, idempotency_key, handover_format, bundle_sha256, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            "#,
        )
        .bind(&h.handover_id)
        .bind(h.bot_id)
        .bind(&h.enterprise_id)
        .bind(&h.direction)
        .bind(&h.trigger_type)
        .bind(&h.source_owner_user_id)
        .bind(&h.target_owner_user_id)
        .bind(h.source_epoch)
        .bind(h.target_epoch)
        .bind(&h.status)
        .bind(&h.idempotency_key)
        .bind(&h.handover_format)
        .bind(&h.bundle_sha256)
        .bind(h.created_at)
        .bind(h.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_delegation(&self, d: &EnterpriseDelegation) -> Result<(), DbError> {
        sqlx::query(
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
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(e, "delegation_conflict", "Delegation already exists")
        })?;
        Ok(())
    }

    pub async fn insert_collab_event(&self, ev: &EnterpriseCollabEvent) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            INSERT INTO enterprise_collab_events (
                id, direction, enterprise_id, dedupe_key, event_type, hub_delegation_id,
                hub_channel_id, payload, status, attempts, available_at, processed_at, last_error, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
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

    pub async fn insert_enterprise_asset(&self, asset: &EnterpriseAsset) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO enterprise_assets (
                id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                asset_key, asset_version, policy_version, policy_status, content_sha256,
                local_rel_path, metadata, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
            "#,
        )
        .bind(asset.id)
        .bind(asset.asset_kind.as_str())
        .bind(&asset.enterprise_id)
        .bind(&asset.owner_user_id)
        .bind(asset.bot_id)
        .bind(&asset.entity_type)
        .bind(&asset.entity_id)
        .bind(&asset.asset_key)
        .bind(&asset.asset_version)
        .bind(&asset.policy_version)
        .bind(&asset.policy_status)
        .bind(&asset.content_sha256)
        .bind(&asset.local_rel_path)
        .bind(&asset.metadata)
        .bind(asset.created_at)
        .bind(asset.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_delegations(
        &self,
        enterprise_id: &str,
    ) -> Result<Vec<EnterpriseDelegation>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, hub_delegation_id, direction, idempotency_key, enterprise_id, outcome_id,
                   work_item_id, contract_revision_id, origin_initiator_user_id, origin_outcome_ref,
                   origin_scope_ceiling, parent_delegation_id, sender_user_id, recipient_user_id,
                   status, acceptance_lock_version, payload, created_at, updated_at
            FROM enterprise_delegations
            WHERE enterprise_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(enterprise_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<EnterpriseDelegation, DbError> {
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
            })
            .collect()
    }
}
