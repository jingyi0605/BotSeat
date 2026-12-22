//! Spec 011 enterprise assets repository (`83 enterprise_assets`, `FP-079` & `FP-081`):
//! Manages `template_provenance`, `enterprise_skill`, `knowledge_mount`, and `handover_manifest`
//! plus atomic policy directive status updates and reauthorization.

use botseat_core::enums::EnterpriseAssetKind;
use botseat_core::models::EnterpriseAsset;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct Spec011AssetsRepo {
    pool: PgPool,
}

impl Spec011AssetsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn upsert_asset(&self, asset: &EnterpriseAsset) -> Result<EnterpriseAsset, DbError> {
        // Check if an existing row matches (enterprise_id, owner_user_id, asset_kind, asset_key, entity_id)
        let existing_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id FROM enterprise_assets
            WHERE enterprise_id = $1
              AND owner_user_id = $2
              AND asset_kind = $3
              AND asset_key = $4
              AND COALESCE(entity_id, '') = COALESCE($5, '')
            LIMIT 1
            "#,
        )
        .bind(&asset.enterprise_id)
        .bind(&asset.owner_user_id)
        .bind(asset.asset_kind.as_str())
        .bind(&asset.asset_key)
        .bind(&asset.entity_id)
        .fetch_optional(&self.pool)
        .await?;

        let row = if let Some(id) = existing_id {
            sqlx::query(
                r#"
                UPDATE enterprise_assets
                SET bot_id = $2,
                    entity_type = $3,
                    asset_version = $4,
                    policy_version = $5,
                    policy_status = $6,
                    content_sha256 = $7,
                    local_rel_path = $8,
                    metadata = $9,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                          asset_key, asset_version, policy_version, policy_status, content_sha256,
                          local_rel_path, metadata, created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(asset.bot_id)
            .bind(&asset.entity_type)
            .bind(&asset.asset_version)
            .bind(&asset.policy_version)
            .bind(&asset.policy_status)
            .bind(&asset.content_sha256)
            .bind(&asset.local_rel_path)
            .bind(&asset.metadata)
            .fetch_one(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                INSERT INTO enterprise_assets (
                    id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                    asset_key, asset_version, policy_version, policy_status, content_sha256,
                    local_rel_path, metadata, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
                RETURNING id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                          asset_key, asset_version, policy_version, policy_status, content_sha256,
                          local_rel_path, metadata, created_at, updated_at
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
            .fetch_one(&self.pool)
            .await?
        };
        row_to_asset(&row)
    }

    pub async fn list_assets(
        &self,
        enterprise_id: &str,
        owner_user_id: Option<&str>,
        kind: Option<EnterpriseAssetKind>,
    ) -> Result<Vec<EnterpriseAsset>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                   asset_key, asset_version, policy_version, policy_status, content_sha256,
                   local_rel_path, metadata, created_at, updated_at
            FROM enterprise_assets
            WHERE enterprise_id = $1
              AND ($2::text IS NULL OR owner_user_id = $2)
              AND ($3::text IS NULL OR asset_kind = $3)
            ORDER BY updated_at DESC
            "#,
        )
        .bind(enterprise_id)
        .bind(owner_user_id)
        .bind(kind.map(|k| k.as_str()))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_asset).collect()
    }

    pub async fn get_by_entity(
        &self,
        enterprise_id: &str,
        entity_type: &str,
        entity_id: &str,
    ) -> Result<Option<EnterpriseAsset>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                   asset_key, asset_version, policy_version, policy_status, content_sha256,
                   local_rel_path, metadata, created_at, updated_at
            FROM enterprise_assets
            WHERE enterprise_id = $1
              AND entity_type = $2
              AND entity_id = $3
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(enterprise_id)
        .bind(entity_type)
        .bind(entity_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_asset).transpose()
    }

    pub async fn get_by_key(
        &self,
        enterprise_id: &str,
        kind: EnterpriseAssetKind,
        asset_key: &str,
    ) -> Result<Option<EnterpriseAsset>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                   asset_key, asset_version, policy_version, policy_status, content_sha256,
                   local_rel_path, metadata, created_at, updated_at
            FROM enterprise_assets
            WHERE enterprise_id = $1 AND asset_kind = $2 AND asset_key = $3
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(enterprise_id)
        .bind(kind.as_str())
        .bind(asset_key)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_asset).transpose()
    }

    /// Update `policy_status` across matching assets by `asset_key` or `(entity_type, entity_id)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_policy_status(
        &self,
        enterprise_id: &str,
        asset_key: Option<&str>,
        entity_type: Option<&str>,
        entity_id: Option<&str>,
        new_status: &str,
        policy_version: Option<&str>,
        reason: &str,
    ) -> Result<Vec<EnterpriseAsset>, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE enterprise_assets
            SET policy_status = $5,
                policy_version = COALESCE($6, policy_version),
                metadata = jsonb_set(metadata, '{policyReason}', to_jsonb($7::text), true),
                updated_at = now()
            WHERE enterprise_id = $1
              AND policy_status != 'uninstalled'
              AND (
                  ($2::text IS NOT NULL AND asset_key = $2)
                  OR ($3::text IS NOT NULL AND $4::text IS NOT NULL AND entity_type = $3 AND entity_id = $4)
                  OR ($2::text IS NULL AND $3::text IS NULL AND $4::text IS NULL)
              )
            RETURNING id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                      asset_key, asset_version, policy_version, policy_status, content_sha256,
                      local_rel_path, metadata, created_at, updated_at
            "#,
        )
        .bind(enterprise_id)
        .bind(asset_key)
        .bind(entity_type)
        .bind(entity_id)
        .bind(new_status)
        .bind(policy_version)
        .bind(reason)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_asset).collect()
    }

    pub async fn reauthorize_entity(
        &self,
        enterprise_id: &str,
        owner_user_id: &str,
        entity_type: &str,
        entity_id: &str,
        reauth_metadata: &Value,
    ) -> Result<Option<EnterpriseAsset>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE enterprise_assets
            SET policy_status = 'active',
                metadata = metadata || $5::jsonb,
                updated_at = now()
            WHERE enterprise_id = $1
              AND owner_user_id = $2
              AND entity_type = $3
              AND entity_id = $4
            RETURNING id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                      asset_key, asset_version, policy_version, policy_status, content_sha256,
                      local_rel_path, metadata, created_at, updated_at
            "#,
        )
        .bind(enterprise_id)
        .bind(owner_user_id)
        .bind(entity_type)
        .bind(entity_id)
        .bind(reauth_metadata)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_asset).transpose()
    }

    pub async fn uninstall_skill_asset(
        &self,
        enterprise_id: &str,
        owner_user_id: &str,
        asset_key: &str,
    ) -> Result<Option<EnterpriseAsset>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE enterprise_assets
            SET policy_status = 'uninstalled',
                updated_at = now()
            WHERE enterprise_id = $1
              AND owner_user_id = $2
              AND asset_kind = 'enterprise_skill'
              AND asset_key = $3
            RETURNING id, asset_kind, enterprise_id, owner_user_id, bot_id, entity_type, entity_id,
                      asset_key, asset_version, policy_version, policy_status, content_sha256,
                      local_rel_path, metadata, created_at, updated_at
            "#,
        )
        .bind(enterprise_id)
        .bind(owner_user_id)
        .bind(asset_key)
        .fetch_optional(&mut *tx)
        .await?;

        if row.is_some() {
            let source_id = format!("enterprise_skill:{asset_key}");
            sqlx::query("DELETE FROM saved_skills WHERE source_plugin_id = $1")
                .bind(&source_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        row.as_ref().map(row_to_asset).transpose()
    }
}

fn row_to_asset(r: &sqlx::postgres::PgRow) -> Result<EnterpriseAsset, DbError> {
    Ok(EnterpriseAsset {
        id: r.try_get("id")?,
        asset_kind: r.try_get::<String, _>("asset_kind")?.parse()?,
        enterprise_id: r.try_get("enterprise_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        entity_type: r.try_get("entity_type")?,
        entity_id: r.try_get("entity_id")?,
        asset_key: r.try_get("asset_key")?,
        asset_version: r.try_get("asset_version")?,
        policy_version: r.try_get("policy_version")?,
        policy_status: r.try_get("policy_status")?,
        content_sha256: r.try_get("content_sha256")?,
        local_rel_path: r.try_get("local_rel_path")?,
        metadata: r.try_get("metadata")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
