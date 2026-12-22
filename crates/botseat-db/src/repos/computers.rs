//! Repository for `computers` (table 74) supporting multi-computer CRUD, 7-state lifecycle,
//! monotonic `control_epoch`, enterprise Hub allocation sync (`allocationRevision`), and
//! handover preservation checks (`FP-056`, 2026-12-22 BYO Sandbox JSONB metadata).

use botseat_core::enums::{ComputerLifecycleState, ComputerRole, EnterpriseLifecycle};
use botseat_core::models::Computer;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

/// Summary of an enterprise bot bound to a computer for handover preservation checks.
#[derive(Debug, Clone)]
pub struct BoundBotPreservationInfo {
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub enterprise_lifecycle: EnterpriseLifecycle,
    pub has_handover_manifest: bool,
}

#[derive(Debug, Clone)]
pub struct ComputersRepo {
    pool: PgPool,
}

impl ComputersRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert(&self, c: &Computer) -> Result<(), DbError> {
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

    pub async fn get_by_id(&self, id: Uuid) -> Result<Option<Computer>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                   base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                   image_ref, last_heartbeat_at, created_at, updated_at
            FROM computers
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_computer).transpose()
    }

    pub async fn list_for_owner(
        &self,
        owner_user_id: &str,
        enterprise_id: Option<&str>,
    ) -> Result<Vec<Computer>, DbError> {
        let rows = match enterprise_id {
            Some(eid) => {
                sqlx::query(
                    r#"
                    SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                           base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                           image_ref, last_heartbeat_at, created_at, updated_at
                    FROM computers
                    WHERE owner_user_id = $1 AND enterprise_id = $2
                    ORDER BY created_at ASC, id ASC
                    "#,
                )
                .bind(owner_user_id)
                .bind(eid)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(
                    r#"
                    SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                           base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                           image_ref, last_heartbeat_at, created_at, updated_at
                    FROM computers
                    WHERE owner_user_id = $1 AND enterprise_id IS NULL
                    ORDER BY created_at ASC, id ASC
                    "#,
                )
                .bind(owner_user_id)
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(row_to_computer).collect()
    }

    pub async fn list_all(&self) -> Result<Vec<Computer>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                   base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                   image_ref, last_heartbeat_at, created_at, updated_at
            FROM computers
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_computer).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_computer(
        &self,
        id: Uuid,
        name: Option<&str>,
        role: Option<ComputerRole>,
        base_url: Option<&str>,
        control_token_enc: Option<Option<Vec<u8>>>,
        isolation_rank: Option<i32>,
        browser_profile_mode: Option<&str>,
        capabilities: Option<&Value>,
        image_ref: Option<Option<&str>>,
    ) -> Result<Option<Computer>, DbError> {
        let Some(mut cur) = self.get_by_id(id).await? else {
            return Ok(None);
        };
        if let Some(n) = name {
            cur.name = n.to_owned();
        }
        if let Some(r) = role {
            cur.role = r;
        }
        if let Some(u) = base_url {
            cur.base_url = u.to_owned();
        }
        if let Some(tok) = control_token_enc {
            cur.control_token_enc = tok;
        }
        if let Some(rank) = isolation_rank {
            cur.isolation_rank = rank;
        }
        if let Some(bpm) = browser_profile_mode {
            cur.browser_profile_mode = bpm.to_owned();
        }
        if let Some(cap) = capabilities {
            cur.capabilities = cap.clone();
        }
        if let Some(img) = image_ref {
            cur.image_ref = img.map(str::to_owned);
        }
        cur.updated_at = Utc::now();

        let row = sqlx::query(
            r#"
            UPDATE computers
            SET name = $2,
                role = $3,
                base_url = $4,
                control_token_enc = $5,
                isolation_rank = $6,
                browser_profile_mode = $7,
                capabilities = $8,
                image_ref = $9,
                updated_at = $10
            WHERE id = $1
            RETURNING id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                      base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                      image_ref, last_heartbeat_at, created_at, updated_at
            "#,
        )
        .bind(cur.id)
        .bind(&cur.name)
        .bind(cur.role.as_str())
        .bind(&cur.base_url)
        .bind(&cur.control_token_enc)
        .bind(cur.isolation_rank)
        .bind(&cur.browser_profile_mode)
        .bind(&cur.capabilities)
        .bind(&cur.image_ref)
        .bind(cur.updated_at)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_computer).transpose()
    }

    /// Atomically update `lifecycle_state` and optionally increment `control_epoch`.
    pub async fn set_lifecycle_state(
        &self,
        id: Uuid,
        state: ComputerLifecycleState,
        bump_epoch: bool,
    ) -> Result<Option<Computer>, DbError> {
        let delta: i64 = if bump_epoch { 1 } else { 0 };
        let row = sqlx::query(
            r#"
            UPDATE computers
            SET lifecycle_state = $2,
                control_epoch = control_epoch + $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                      base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                      image_ref, last_heartbeat_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(state.as_str())
        .bind(delta)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_computer).transpose()
    }

    pub async fn record_heartbeat(
        &self,
        id: Uuid,
        at: DateTime<Utc>,
        healthy: bool,
    ) -> Result<Option<Computer>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE computers
            SET last_heartbeat_at = $2,
                lifecycle_state = CASE
                    WHEN $3 AND lifecycle_state IN ('provisioning', 'degraded') THEN 'ready'
                    WHEN NOT $3 AND lifecycle_state = 'ready' THEN 'degraded'
                    ELSE lifecycle_state
                END,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                      base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                      image_ref, last_heartbeat_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(at)
        .bind(healthy)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_computer).transpose()
    }

    /// Delete a personal computer, optionally reassigning bound bots to `default_computer_id`.
    pub async fn delete_and_maybe_reassign(
        &self,
        id: Uuid,
        reassign_to: Option<Uuid>,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        if let Some(new_target) = reassign_to {
            sqlx::query(
                "UPDATE bots SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
            )
            .bind(id)
            .bind(new_target)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE bots SET target_computer_id = NULL, updated_at = now() WHERE target_computer_id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        let res = sqlx::query("DELETE FROM computers WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() == 1)
    }

    /// Reassign all bots currently bound to `old_computer_id` to `new_computer_id`.
    pub async fn reassign_bots(
        &self,
        old_computer_id: Uuid,
        new_computer_id: Uuid,
    ) -> Result<u64, DbError> {
        let res = sqlx::query(
            "UPDATE bots SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(old_computer_id)
        .bind(new_computer_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Inspect enterprise bots bound to `computer_id` to enforce the handover preservation gate
    /// before allowing `freeze-reclaim` (`FP-056` §2.3.4).
    pub async fn list_bound_bots_preservation(
        &self,
        computer_id: Uuid,
    ) -> Result<Vec<BoundBotPreservationInfo>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT b.id AS bot_id,
                   b.owner_user_id,
                   b.enterprise_lifecycle,
                   EXISTS (
                       SELECT 1 FROM enterprise_assets ea
                       WHERE ea.bot_id = b.id
                         AND ea.asset_kind = 'handover_manifest'
                   ) AS has_handover_manifest
            FROM bots b
            WHERE b.target_computer_id = $1
              AND b.archived_at IS NULL
            ORDER BY b.created_at ASC
            "#,
        )
        .bind(computer_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<BoundBotPreservationInfo, DbError> {
                Ok(BoundBotPreservationInfo {
                    bot_id: r.try_get("bot_id")?,
                    owner_user_id: r.try_get("owner_user_id")?,
                    enterprise_lifecycle: r
                        .try_get::<String, _>("enterprise_lifecycle")?
                        .parse()?,
                    has_handover_manifest: r.try_get("has_handover_manifest")?,
                })
            })
            .collect()
    }

    /// Upsert an enterprise Hub computer allocation enforcing monotonic `allocationRevision`.
    /// Returns `Ok(true)` if applied, `Ok(false)` if rejected due to stale `allocationRevision`.
    pub async fn upsert_enterprise_allocation(
        &self,
        c: &Computer,
        incoming_allocation_revision: i64,
    ) -> Result<bool, DbError> {
        if let Some(existing) = self.get_by_id(c.id).await? {
            let cur_rev = existing
                .capabilities
                .get("allocationRevision")
                .or_else(|| existing.capabilities.get("allocation_revision"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if incoming_allocation_revision < cur_rev {
                return Ok(false);
            }
            sqlx::query(
                r#"
                UPDATE computers
                SET name = $2,
                    role = $3,
                    lifecycle_state = $4,
                    isolation_rank = $5,
                    base_url = $6,
                    control_token_enc = COALESCE($7, control_token_enc),
                    control_epoch = GREATEST(control_epoch, $8),
                    capabilities = $9,
                    browser_profile_mode = $10,
                    image_ref = $11,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(c.id)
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
            .execute(&self.pool)
            .await?;
            return Ok(true);
        }

        self.insert(c).await?;
        Ok(true)
    }
}

fn row_to_computer(r: &sqlx::postgres::PgRow) -> Result<Computer, DbError> {
    Ok(Computer {
        id: r.try_get("id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        enterprise_id: r.try_get("enterprise_id")?,
        name: r.try_get("name")?,
        role: r.try_get::<String, _>("role")?.parse()?,
        lifecycle_state: r.try_get::<String, _>("lifecycle_state")?.parse()?,
        isolation_rank: r.try_get("isolation_rank")?,
        base_url: r.try_get("base_url")?,
        control_token_enc: r.try_get("control_token_enc")?,
        control_epoch: r.try_get("control_epoch")?,
        capabilities: r.try_get("capabilities")?,
        browser_profile_mode: r.try_get("browser_profile_mode")?,
        image_ref: r.try_get("image_ref")?,
        last_heartbeat_at: r.try_get("last_heartbeat_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
