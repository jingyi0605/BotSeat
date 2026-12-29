//! Repository for `computers` (table 74) supporting multi-computer CRUD, 7-state lifecycle,
//! monotonic `control_epoch`, enterprise Hub allocation sync (`allocationRevision`), and
//! handover preservation checks (`FP-056`, 2026-12-22 BYO Sandbox JSONB metadata).

use botseat_core::enums::{
    ComputerLifecycleState, ComputerRole, EnterpriseLifecycle, SettingsNamespace,
};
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

/// Summary of the fallback personal computer selected during removal.
#[derive(Debug, Clone)]
pub struct RemovedComputerFallback {
    pub id: Uuid,
    pub name: String,
}

/// Result of attempting to atomically remove a personal cloud computer.
#[derive(Debug, Clone)]
pub enum PersonalComputerRemovalOutcome {
    NotFound,
    EnterpriseManaged,
    Forbidden,
    InUse {
        bound_bots: Vec<(Uuid, String)>,
        fallback_default: Option<RemovedComputerFallback>,
    },
    Deleted {
        reassigned_to: Option<Uuid>,
        promoted_default_computer_id: Option<Uuid>,
        vnc_revoke_bot_ids: Vec<Uuid>,
    },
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

    /// Delete a personal computer, optionally reassigning bound bots/routines/work items to
    /// `reassign_to` and optionally promoting another remaining personal computer to `default`.
    pub async fn delete_personal_computer(
        &self,
        id: Uuid,
        reassign_to: Option<Uuid>,
        promote_default_to: Option<Uuid>,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE bots SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(id)
        .bind(reassign_to)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE routines SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(id)
        .bind(reassign_to)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE outcome_work_items SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(id)
        .bind(reassign_to)
        .execute(&mut *tx)
        .await?;
        if let Some(next_default_id) = promote_default_to {
            sqlx::query(
                "UPDATE computers SET role = 'default', updated_at = now() WHERE id = $1 AND enterprise_id IS NULL",
            )
            .bind(next_default_id)
            .execute(&mut *tx)
            .await?;
        }
        let res = sqlx::query("DELETE FROM computers WHERE id = $1 AND enterprise_id IS NULL")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() == 1)
    }

    /// Atomically remove a personal cloud computer under the owner's computer-seed advisory lock:
    /// validates ownership & personal scope, picks any successor default computer, enforces the
    /// bound-bots conflict gate, reassigns/unbinds bots (normalizing `dedicated_isolated` bots
    /// when moved to a non-isolated default or unbound), updates routines & work items, promotes
    /// the successor default, deletes the computer row, and records `personal_computer_seed`
    /// dismissal in one transaction.
    pub async fn remove_personal_computer_atomic(
        &self,
        id: Uuid,
        owner_user_id: &str,
        reassign_to_default: bool,
    ) -> Result<PersonalComputerRemovalOutcome, DbError> {
        let owner = owner_user_id.trim();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext('botseat_default_computer_seed'), hashtext($1))",
        )
        .bind(owner)
        .execute(&mut *tx)
        .await?;

        let existing_row = sqlx::query(
            r#"
            SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                   base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                   image_ref, last_heartbeat_at, created_at, updated_at
            FROM computers
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(existing) = existing_row.as_ref().map(row_to_computer).transpose()? else {
            tx.commit().await?;
            return Ok(PersonalComputerRemovalOutcome::NotFound);
        };
        if existing.enterprise_id.is_some() {
            tx.commit().await?;
            return Ok(PersonalComputerRemovalOutcome::EnterpriseManaged);
        }
        if existing.owner_user_id != owner {
            tx.commit().await?;
            return Ok(PersonalComputerRemovalOutcome::Forbidden);
        }

        let other_rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
                   base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
                   image_ref, last_heartbeat_at, created_at, updated_at
            FROM computers
            WHERE owner_user_id = $1 AND enterprise_id IS NULL AND id <> $2
            ORDER BY created_at ASC, id ASC
            FOR UPDATE
            "#,
        )
        .bind(owner)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let other_computers: Vec<Computer> = other_rows
            .iter()
            .map(row_to_computer)
            .collect::<Result<Vec<_>, _>>()?;

        let fallback_computer: Option<Computer> = if existing.role == ComputerRole::Default {
            other_computers
                .iter()
                .find(|c| c.lifecycle_state == ComputerLifecycleState::Ready)
                .or_else(|| other_computers.first())
                .cloned()
        } else {
            other_computers
                .iter()
                .find(|c| c.role == ComputerRole::Default)
                .cloned()
        };

        let bound_rows = sqlx::query(
            r#"
            SELECT b.id, b.name
            FROM bots b
            WHERE b.target_computer_id = $1
              AND b.archived_at IS NULL
              AND b.status = 'active'
              AND b.enterprise_lifecycle = 'active'
              AND b.environment_mode <> 'headless_only'
              AND b.preferences->'hidden_from_sidebar' IS DISTINCT FROM 'true'::jsonb
              AND b.preferences->>'hidden_from_sidebar' IS DISTINCT FROM 'true'
              AND NOT EXISTS (
                  SELECT 1 FROM subagents s
                  WHERE s.child_bot_id = b.id
                    AND s.child_bot_id <> s.parent_bot_id
              )
              AND NOT EXISTS (
                  SELECT 1 FROM retired_agents ra
                  WHERE ra.bot_id = b.id
              )
            ORDER BY b.created_at ASC
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let bound_bots: Vec<(Uuid, String)> = bound_rows
            .iter()
            .filter_map(|row| {
                let bot_id: Uuid = row.try_get("id").ok()?;
                let bot_name: String = row.try_get("name").ok()?;
                Some((bot_id, bot_name))
            })
            .collect();

        if !bound_bots.is_empty() && !reassign_to_default {
            tx.commit().await?;
            return Ok(PersonalComputerRemovalOutcome::InUse {
                bound_bots,
                fallback_default: fallback_computer.map(|c| RemovedComputerFallback {
                    id: c.id,
                    name: c.name,
                }),
            });
        }

        let promote_default_to = if existing.role == ComputerRole::Default {
            fallback_computer.as_ref().map(|c| c.id)
        } else {
            None
        };
        let reassign_target = if reassign_to_default {
            fallback_computer.as_ref().map(|c| c.id)
        } else {
            None
        };
        let normalize_dedicated_mode = fallback_computer
            .as_ref()
            .is_none_or(|c| c.browser_profile_mode != "isolated");

        let mut vnc_revoke_bot_ids: Vec<Uuid> = bound_bots.iter().map(|(bid, _)| *bid).collect();
        if existing.role == ComputerRole::Default {
            let implicit_default_bots: Vec<Uuid> = sqlx::query_scalar(
                r#"
                SELECT id
                FROM bots
                WHERE owner_user_id = $1
                  AND space_type = 'personal'
                  AND archived_at IS NULL
                  AND target_computer_id IS NULL
                  AND environment_mode NOT IN ('headless_only', 'dedicated_isolated', 'ephemeral_per_task')
                "#,
            )
            .bind(owner)
            .fetch_all(&mut *tx)
            .await?;
            for bid in implicit_default_bots {
                if !vnc_revoke_bot_ids.contains(&bid) {
                    vnc_revoke_bot_ids.push(bid);
                }
            }
        }

        if normalize_dedicated_mode {
            sqlx::query(
                r#"
                UPDATE bots
                SET target_computer_id = $2,
                    environment_mode = CASE
                        WHEN environment_mode = 'dedicated_isolated' THEN 'default_shared'
                        ELSE environment_mode
                    END,
                    updated_at = now()
                WHERE target_computer_id = $1
                "#,
            )
            .bind(id)
            .bind(reassign_target)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE bots SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
            )
            .bind(id)
            .bind(reassign_target)
            .execute(&mut *tx)
            .await?;
        }

        sqlx::query(
            "UPDATE routines SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(id)
        .bind(reassign_target)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE outcome_work_items SET target_computer_id = $2, updated_at = now() WHERE target_computer_id = $1",
        )
        .bind(id)
        .bind(reassign_target)
        .execute(&mut *tx)
        .await?;

        if let Some(next_default_id) = promote_default_to {
            sqlx::query(
                "UPDATE computers SET role = 'default', updated_at = now() WHERE id = $1 AND enterprise_id IS NULL",
            )
            .bind(next_default_id)
            .execute(&mut *tx)
            .await?;
        }

        let res = sqlx::query("DELETE FROM computers WHERE id = $1 AND enterprise_id IS NULL")
            .bind(id)
            .execute(&mut *tx)
            .await?;

        if res.rows_affected() == 1 {
            mark_default_auto_seed_dismissed_in_tx(&mut tx, owner).await?;
        }

        tx.commit().await?;
        if res.rows_affected() != 1 {
            return Ok(PersonalComputerRemovalOutcome::NotFound);
        }

        Ok(PersonalComputerRemovalOutcome::Deleted {
            reassigned_to: reassign_target,
            promoted_default_computer_id: promote_default_to,
            vnc_revoke_bot_ids,
        })
    }

    /// Delete a personal computer, optionally reassigning bound bots to `reassign_to`.
    pub async fn delete_and_maybe_reassign(
        &self,
        id: Uuid,
        reassign_to: Option<Uuid>,
    ) -> Result<bool, DbError> {
        self.delete_personal_computer(id, reassign_to, None).await
    }

    /// Returns `true` if `owner_user_id` has explicitly removed a personal computer, suppressing
    /// future automatic seeding from `BOTSEAT_COMPUTER_URL` and implicit env-URL fallbacks.
    pub async fn is_default_auto_seed_dismissed(
        &self,
        owner_user_id: &str,
    ) -> Result<bool, DbError> {
        let owner = owner_user_id.trim();
        if owner.is_empty() {
            return Ok(false);
        }
        let row = sqlx::query_scalar::<_, Value>(
            "SELECT value FROM system_settings WHERE namespace = $1",
        )
        .bind(SettingsNamespace::PersonalComputerSeed.as_str())
        .fetch_optional(&self.pool)
        .await?;
        let dismissed = row
            .and_then(|v| {
                v.get("dismissedOwners")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().any(|item| item.as_str() == Some(owner)))
            })
            .unwrap_or(false);
        Ok(dismissed)
    }

    /// Returns `true` if any personal owner has explicitly removed a personal computer.
    pub async fn has_any_default_auto_seed_dismissed(&self) -> Result<bool, DbError> {
        let row = sqlx::query_scalar::<_, Value>(
            "SELECT value FROM system_settings WHERE namespace = $1",
        )
        .bind(SettingsNamespace::PersonalComputerSeed.as_str())
        .fetch_optional(&self.pool)
        .await?;
        let any = row
            .and_then(|v| {
                v.get("dismissedOwners")
                    .and_then(Value::as_array)
                    .map(|arr| !arr.is_empty())
            })
            .unwrap_or(false);
        Ok(any)
    }

    /// Record that `owner_user_id` has explicitly removed a personal computer so restarts will not
    /// silently re-seed `BOTSEAT_COMPUTER_URL`.
    pub async fn mark_default_auto_seed_dismissed(
        &self,
        owner_user_id: &str,
    ) -> Result<(), DbError> {
        let owner = owner_user_id.trim();
        if owner.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext('botseat_default_computer_seed'), hashtext($1))",
        )
        .bind(owner)
        .execute(&mut *tx)
        .await?;
        mark_default_auto_seed_dismissed_in_tx(&mut tx, owner).await?;
        tx.commit().await?;
        Ok(())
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

async fn mark_default_auto_seed_dismissed_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner: &str,
) -> Result<(), DbError> {
    if owner.is_empty() {
        return Ok(());
    }
    let ns = SettingsNamespace::PersonalComputerSeed.as_str();
    let existing = sqlx::query_scalar::<_, Value>(
        "SELECT value FROM system_settings WHERE namespace = $1 FOR UPDATE",
    )
    .bind(ns)
    .fetch_optional(&mut **tx)
    .await?;

    let mut obj = match existing {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let mut owners: Vec<Value> = obj
        .get("dismissedOwners")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !owners.iter().any(|item| item.as_str() == Some(owner)) {
        owners.push(Value::String(owner.to_owned()));
    }
    obj.insert("dismissedOwners".to_owned(), Value::Array(owners));

    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES ($1, $2, 1, now())
        ON CONFLICT (namespace) DO UPDATE
        SET value = EXCLUDED.value,
            version = system_settings.version + 1,
            updated_at = now()
        "#,
    )
    .bind(ns)
    .bind(Value::Object(obj))
    .execute(&mut **tx)
    .await?;
    Ok(())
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
