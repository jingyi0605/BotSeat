//! Spec 011 two-phase enterprise Bot handover, revocation, `retired_agents` tombstones,
//! group membership detachment, and startup ownership reconciliation repository (`FP-080`).

use botseat_core::enterprise::{
    HandoverAuthorityReceipt, HandoverBusinessMemory, HandoverPausedRoutine, HandoverProfile,
    HandoverSavedSkill, SanitizedBotHandoverBundle, UncertainSideEffect,
    compute_handover_bundle_sha256, scan_handover_privacy_separation,
};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle};
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{Bot, BotHandover, NewEvent};
use botseat_core::{CoreError, OwnershipGuard};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::repos::spec005_bots::{release_bot_group_tasks_in_tx, row_to_bot};
use crate::repos::spec005_skills::normalize_skill_slug;

const HANDOVER_LOCK_NAMESPACE: i32 = 742_311;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeBotReport {
    pub bot_id: Uuid,
    pub enterprise_lifecycle: String,
    pub ownership_epoch: i32,
    pub cancelled_runs: u64,
    pub cancelled_subagents: u64,
    pub released_leases: u64,
    pub paused_routines: u64,
    pub disabled_webhooks: u64,
    pub disabled_external_bindings: u64,
    pub expired_approvals: u64,
    pub ended_voice_sessions: u64,
    pub uncertain_side_effects: Vec<UncertainSideEffect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageImportReport {
    pub handover_id: String,
    pub bot_id: Uuid,
    pub target_owner_user_id: String,
    pub target_epoch: i32,
    pub dm_channel_id: Uuid,
    pub imported_skills: usize,
    pub imported_memories: usize,
    pub imported_routines: usize,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalizeSourceCleanupReport {
    pub bot_id: Uuid,
    pub lifecycle_status: String,
    pub target_epoch: i32,
    pub detached_group_channel_ids: Vec<Uuid>,
    pub released_group_task_channel_ids: Vec<Uuid>,
    pub retired_cleanup_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetiredAgentRecord {
    pub bot_id: Uuid,
    pub enterprise_id: Option<String>,
    pub source_owner_user_id: Option<String>,
    pub target_epoch: i32,
    pub cleanup_status: String,
    pub pending_cleanup: Value,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub retired_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubAuthoritativeBotRecord {
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub lifecycle: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnershipReconcileReport {
    pub checked_bots: usize,
    pub frozen_bots: Vec<Uuid>,
    pub transferred_bots: Vec<Uuid>,
    pub updated_epochs: Vec<Uuid>,
}

/// Receiver-side view of one handover (`78 bot_handovers` joined with `07 bots`), safe for the
/// target owner: no bundle digest, no predecessor private chats, memories or credentials.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingHandoverRecord {
    pub handover_id: String,
    pub bot_id: Uuid,
    pub bot_name: Option<String>,
    pub status: String,
    pub trigger_type: String,
    pub source_owner_user_id: String,
    pub source_epoch: i32,
    pub target_epoch: i32,
    pub bot_lifecycle: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Spec011HandoverRepo {
    pool: PgPool,
}

impl Spec011HandoverRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List handovers whose target owner is `user_id` (receiving side), newest first.
    pub async fn list_incoming_for_user(
        &self,
        enterprise_id: &str,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<IncomingHandoverRecord>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT h.handover_id, h.bot_id, b.name AS bot_name, h.status, h.trigger_type,
                   h.source_owner_user_id, h.source_epoch, h.target_epoch,
                   b.enterprise_lifecycle AS bot_lifecycle, h.created_at, h.updated_at
            FROM bot_handovers h
            LEFT JOIN bots b ON b.id = h.bot_id
            WHERE h.target_owner_user_id = $1
              AND h.enterprise_id = $2
              AND h.direction = 'import'
            ORDER BY h.updated_at DESC, h.handover_id ASC
            LIMIT $3
            "#,
        )
        .bind(user_id)
        .bind(enterprise_id)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(IncomingHandoverRecord {
                    handover_id: r.try_get("handover_id")?,
                    bot_id: r.try_get("bot_id")?,
                    bot_name: r.try_get("bot_name")?,
                    status: r.try_get("status")?,
                    trigger_type: r.try_get("trigger_type")?,
                    source_owner_user_id: r.try_get("source_owner_user_id")?,
                    source_epoch: r.try_get("source_epoch")?,
                    target_epoch: r.try_get("target_epoch")?,
                    bot_lifecycle: r.try_get("bot_lifecycle")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    async fn lock_bot_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        bot_id: Uuid,
    ) -> Result<(), DbError> {
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
            .bind(HANDOVER_LOCK_NAMESPACE)
            .bind(bot_id.to_string())
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    async fn fetch_bot_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        bot_id: Uuid,
    ) -> Result<Option<Bot>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, title, description, instructions, voice, icon, color,
                   named_by, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                   ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                   default_working_directory, inference_config, drafting_policy, template_recipe,
                   notify_level, preferences, created_at, updated_at, archived_at
            FROM bots
            WHERE id = $1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_bot).transpose()
    }

    /// Freeze an enterprise bot atomically: cancel runs/subagents, release leases, pause routines,
    /// disable webhooks/external bindings, expire approvals, end voice sessions, and scan uncertain
    /// external side effects (NEVER auto-retry). Strictly rejects personal bots.
    pub async fn freeze_bot(
        &self,
        bot_id: Uuid,
        reason: Option<&str>,
    ) -> Result<FreezeBotReport, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let bot = Self::fetch_bot_in_tx(&mut tx, bot_id)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        OwnershipGuard::check_enterprise_handover_target(bot.space_type).map_err(DbError::Core)?;

        if bot.enterprise_lifecycle == EnterpriseLifecycle::Transferred {
            return Err(DbError::Core(CoreError::forbidden(
                "bot_transferred",
                "Transferred bot cannot be frozen",
            )));
        }

        let freeze_reason = reason.unwrap_or("enterprise_handover_freeze");
        sqlx::query(
            r#"
            UPDATE bots
            SET enterprise_lifecycle = 'frozen',
                freeze_reason = $2,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(bot_id)
        .bind(freeze_reason)
        .execute(&mut *tx)
        .await?;

        // 1. Cancel active/queued runs
        let cancelled_runs = sqlx::query(
            r#"
            UPDATE runs
            SET status = 'cancelled',
                pause_reason_code = 'bot_frozen',
                completed_at = now(),
                updated_at = now()
            WHERE bot_id = $1 AND status IN ('queued', 'running')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 2. Cancel active subagents, parallel tasks, and queued jobs
        let cancelled_subagents = sqlx::query(
            r#"
            UPDATE subagents
            SET status = 'stopped',
                error = COALESCE(error, 'bot_frozen'),
                updated_at = now()
            WHERE (parent_bot_id = $1 OR child_bot_id = $1)
              AND status IN ('queued', 'running', 'waiting')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        sqlx::query(
            r#"
            UPDATE bot_tasks
            SET status = 'cancelled',
                generation = generation + 1,
                last_error = COALESCE(last_error, 'bot_frozen'),
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE bot_id = $1
              AND status IN ('queued', 'running', 'waiting_approval')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE status IN ('queued', 'running')
              AND (payload->>'botId' = $1 OR payload->>'parentBotId' = $1)
            "#,
        )
        .bind(bot_id.to_string())
        .execute(&mut *tx)
        .await?;

        // 3. Release bot_run_leases
        let released_leases = sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();

        // 4. Pause routines
        let paused_routines = sqlx::query(
            r#"
            UPDATE routines
            SET enabled = false,
                next_run_at = NULL,
                updated_at = now()
            WHERE (bot_id = $1 OR executor_bot_id = $1) AND enabled = true
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 5. Disable automation webhooks attached to this bot's routines
        let disabled_webhooks = sqlx::query(
            r#"
            UPDATE automation_webhooks aw
            SET enabled = false, updated_at = now()
            FROM routines r
            WHERE aw.routine_id = r.id
              AND (r.bot_id = $1 OR r.executor_bot_id = $1)
              AND aw.enabled = true
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 6. Disable external messaging bindings
        let disabled_external_bindings = sqlx::query(
            r#"
            UPDATE external_messaging_bindings
            SET enabled = false,
                poll_lease_owner = NULL,
                poll_lease_expires_at = NULL,
                updated_at = now()
            WHERE bot_id = $1 AND enabled = true
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 7. Expire pending approval_requests (Bitwarden, network policy, external drafts, host, imessage)
        let expired_approvals = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'expired',
                updated_at = now()
            WHERE bot_id = $1
              AND status IN ('verification_pending', 'approval_pending', 'pending', 'approved')
              AND consumed_at IS NULL
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 7b. Revoke bot-scoped host_machine_grants so a handed-over bot cannot access the previous owner's devices
        sqlx::query(
            r#"
            UPDATE host_machine_grants
            SET revoked_at = now(),
                updated_at = now()
            WHERE scope_type = 'bot'
              AND scope_id = $1::text
              AND revoked_at IS NULL
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        // 8. End active voice_sessions
        let ended_voice_sessions = sqlx::query(
            r#"
            UPDATE voice_sessions
            SET status = 'ended',
                ended_at = now(),
                updated_at = now()
            WHERE bot_id = $1 AND status IN ('created', 'active', 'closing')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        // 9. Scan uncertain external side effects (mark pending_verify; NEVER auto-retry)
        let side_effect_rows = sqlx::query(
            r#"
            SELECT id, run_id, action_type, action_id, COALESCE(target_summary, action_type) AS summary
            FROM run_side_effects
            WHERE (bot_id = $1 OR run_id IN (SELECT id FROM runs WHERE bot_id = $1))
              AND state = 'pending_verify'
            ORDER BY created_at ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut uncertain_side_effects = Vec::with_capacity(side_effect_rows.len());
        for r in side_effect_rows {
            uncertain_side_effects.push(UncertainSideEffect {
                run_id: r.try_get("run_id")?,
                tool_name: r.try_get("action_type")?,
                call_id: r.try_get("action_id")?,
                summary: r.try_get("summary")?,
            });
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_STATE_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "enterpriseLifecycle": "frozen",
                    "ownershipEpoch": bot.ownership_epoch,
                    "freezeReason": freeze_reason,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(FreezeBotReport {
            bot_id,
            enterprise_lifecycle: "frozen".to_owned(),
            ownership_epoch: bot.ownership_epoch,
            cancelled_runs,
            cancelled_subagents,
            released_leases,
            paused_routines,
            disabled_webhooks,
            disabled_external_bindings,
            expired_approvals,
            ended_voice_sessions,
            uncertain_side_effects,
        })
    }

    /// Unfreeze a frozen enterprise bot back to `active` (only allowed before transfer finalization).
    pub async fn unfreeze_bot(&self, bot_id: Uuid) -> Result<Bot, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let bot = Self::fetch_bot_in_tx(&mut tx, bot_id)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        OwnershipGuard::check_enterprise_handover_target(bot.space_type).map_err(DbError::Core)?;

        if bot.enterprise_lifecycle != EnterpriseLifecycle::Frozen {
            return Err(DbError::Core(CoreError::conflict(
                "bot_not_frozen",
                "Only a frozen enterprise bot can be unfrozen",
            )));
        }

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET enterprise_lifecycle = 'active',
                freeze_reason = NULL,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot_id)
        .fetch_one(&mut *tx)
        .await?;

        let updated = row_to_bot(&row)?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_STATE_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "enterpriseLifecycle": "active",
                    "ownershipEpoch": updated.ownership_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(updated)
    }

    /// Export a sanitized handover bundle from a frozen, zero-active-runs enterprise bot.
    /// Fails closed (`409 privacy_separation_uncertain`) and keeps bot `frozen` if privacy scan fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_bot_bundle(
        &self,
        handover_id: &str,
        idempotency_key: &str,
        bot_id: Uuid,
        enterprise_id: &str,
        target_owner_user_id: &str,
        expected_source_epoch: i32,
        target_epoch: i32,
        trigger_type: &str,
    ) -> Result<SanitizedBotHandoverBundle, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let bot = Self::fetch_bot_in_tx(&mut tx, bot_id)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        OwnershipGuard::check_enterprise_handover_target(bot.space_type).map_err(DbError::Core)?;

        if target_owner_user_id.trim().is_empty() || target_owner_user_id == bot.owner_user_id {
            return Err(DbError::Core(CoreError::validation(
                "handover_assignee_invalid",
                "Target successor must be non-empty and differ from source owner",
            )));
        }
        if bot.ownership_epoch != expected_source_epoch || target_epoch != expected_source_epoch + 1
        {
            return Err(DbError::Core(CoreError::conflict(
                "ownership_epoch_stale",
                "expectedSourceEpoch/targetEpoch mismatch with current bot ownership_epoch",
            )));
        }
        if bot.enterprise_lifecycle != EnterpriseLifecycle::Frozen {
            return Err(DbError::Core(CoreError::conflict(
                "bot_not_frozen",
                "Bot must be frozen before handover export",
            )));
        }

        // Zero dual-control window: ensure 0 active/queued runs
        let active_runs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE bot_id = $1 AND status IN ('queued', 'running')",
        )
        .bind(bot_id)
        .fetch_one(&mut *tx)
        .await?;
        if active_runs > 0 {
            return Err(DbError::Core(CoreError::conflict(
                "bot_runs_not_drained",
                format!("Bot still has {active_runs} active/queued runs"),
            )));
        }

        // Whitelist-only assets: saved skills, current-epoch business_approved agent memories, paused routines
        let skill_rows = sqlx::query(
            r#"
            SELECT slug, name, description, frontmatter, body
            FROM saved_skills
            WHERE bot_id = $1
            ORDER BY slug ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut saved_skills = Vec::with_capacity(skill_rows.len());
        for r in skill_rows {
            saved_skills.push(HandoverSavedSkill {
                slug: r.try_get("slug")?,
                name: r.try_get("name")?,
                description: r.try_get("description")?,
                frontmatter: r.try_get("frontmatter")?,
                body: r.try_get("body")?,
            });
        }

        let mem_rows = sqlx::query(
            r#"
            SELECT namespace, scope, tier, visibility_class, fact, logical_id, origin
            FROM memory_facts
            WHERE bot_id = $1
              AND deleted_at IS NULL
              AND visibility_class = 'business_approved'
              AND scope = 'agent'
              AND ownership_epoch = $2
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(bot_id)
        .bind(bot.ownership_epoch)
        .fetch_all(&mut *tx)
        .await?;
        let mut business_memories = Vec::with_capacity(mem_rows.len());
        for r in mem_rows {
            business_memories.push(HandoverBusinessMemory {
                namespace: r.try_get("namespace")?,
                scope: r.try_get("scope")?,
                tier: r.try_get("tier")?,
                visibility_class: r.try_get("visibility_class")?,
                fact: r.try_get("fact")?,
                logical_id: r.try_get("logical_id")?,
                origin: r.try_get("origin")?,
            });
        }

        let routine_rows = sqlx::query(
            r#"
            SELECT name, prompt, schedule_kind, cron_expression, interval_seconds, timezone, trigger_config
            FROM routines
            WHERE bot_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut paused_routines = Vec::with_capacity(routine_rows.len());
        for r in routine_rows {
            let schedule_kind: String = r.try_get("schedule_kind")?;
            let raw_trigger_cfg = r.try_get::<Value, _>("trigger_config")?;
            let sanitized_trigger_cfg =
                botseat_core::plugin_triggers::sanitize_whatsapp_handover_trigger(&raw_trigger_cfg);
            let trigger_spec = json!({
                "cronExpression": r.try_get::<Option<String>, _>("cron_expression")?,
                "intervalSeconds": r.try_get::<Option<i32>, _>("interval_seconds")?,
                "timezone": r.try_get::<Option<String>, _>("timezone")?,
                "triggerConfig": sanitized_trigger_cfg,
            });
            paused_routines.push(HandoverPausedRoutine {
                name: r.try_get("name")?,
                description: None,
                prompt: r.try_get("prompt")?,
                trigger_kind: schedule_kind,
                trigger_spec,
                enabled: false, // STRICTLY forced false
            });
        }

        let se_rows = sqlx::query(
            r#"
            SELECT run_id, action_type, action_id, COALESCE(target_summary, action_type) AS summary
            FROM run_side_effects
            WHERE (bot_id = $1 OR run_id IN (SELECT id FROM runs WHERE bot_id = $1))
              AND state = 'pending_verify'
            ORDER BY created_at ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut uncertain_side_effects = Vec::with_capacity(se_rows.len());
        for r in se_rows {
            uncertain_side_effects.push(UncertainSideEffect {
                run_id: r.try_get("run_id")?,
                tool_name: r.try_get("action_type")?,
                call_id: r.try_get("action_id")?,
                summary: r.try_get("summary")?,
            });
        }

        let mut bundle = SanitizedBotHandoverBundle {
            schema_version: 1,
            handover_id: handover_id.to_owned(),
            bot_id,
            enterprise_id: enterprise_id.to_owned(),
            source_owner_user_id: bot.owner_user_id.clone(),
            target_owner_user_id: target_owner_user_id.to_owned(),
            source_epoch: bot.ownership_epoch,
            target_epoch,
            profile: HandoverProfile {
                name: bot.name.clone(),
                title: bot.title.clone(),
                description: bot.description.clone(),
                voice: bot.voice.clone(),
                icon: bot.icon.clone(),
                color: bot.color.clone(),
                notify_level: bot.notify_level.clone(),
            },
            business_instructions: bot.instructions.clone(),
            saved_skills,
            business_memories,
            paused_routines,
            uncertain_side_effects,
            bundle_sha256: String::new(),
        };

        // Fail-Closed privacy separation scan BEFORE transitioning to handover_pending!
        // If scan fails, tx rolls back so bot remains `frozen`.
        scan_handover_privacy_separation(&bundle).map_err(DbError::Core)?;
        bundle.bundle_sha256 = compute_handover_bundle_sha256(&bundle);

        sqlx::query(
            r#"
            UPDATE bots
            SET enterprise_lifecycle = 'handover_pending',
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO bot_handovers (
                handover_id, bot_id, enterprise_id, direction, trigger_type,
                source_owner_user_id, target_owner_user_id, source_epoch, target_epoch,
                status, idempotency_key, handover_format, bundle_sha256, created_at, updated_at
            )
            VALUES ($1, $2, $3, 'export', $4, $5, $6, $7, $8, 'exported', $9, 'bundle-v1', $10, now(), now())
            ON CONFLICT (handover_id) DO UPDATE SET
                status = 'exported',
                bundle_sha256 = EXCLUDED.bundle_sha256,
                updated_at = now()
            "#,
        )
        .bind(handover_id)
        .bind(bot_id)
        .bind(enterprise_id)
        .bind(trigger_type)
        .bind(&bot.owner_user_id)
        .bind(target_owner_user_id)
        .bind(bot.ownership_epoch)
        .bind(target_epoch)
        .bind(idempotency_key)
        .bind(&bundle.bundle_sha256)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(bundle)
    }

    /// Roll back an exported source handover back to `frozen` (preserving source assets).
    pub async fn rollback_export(&self, handover_id: &str, bot_id: Uuid) -> Result<Bot, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let bot = Self::fetch_bot_in_tx(&mut tx, bot_id)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        if bot.enterprise_lifecycle == EnterpriseLifecycle::Transferred {
            return Err(DbError::Core(CoreError::conflict(
                "handover_already_completed",
                "Cannot rollback an already transferred bot",
            )));
        }

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET enterprise_lifecycle = 'frozen',
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot_id)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE bot_handovers
            SET status = 'rolled_back', updated_at = now()
            WHERE handover_id = $1 AND bot_id = $2
            "#,
        )
        .bind(handover_id)
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        row_to_bot(&row)
    }

    /// Target-side invisible staging import (`status = 'provisioning'`, `enterprise_lifecycle = 'handover_pending'`).
    /// Idempotent on repeated calls for the same `handover_id`.
    pub async fn stage_import(
        &self,
        bundle: &SanitizedBotHandoverBundle,
        idempotency_key: &str,
        trigger_type: &str,
    ) -> Result<StageImportReport, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bundle.bot_id).await?;

        // Idempotency check
        let existing_ho =
            sqlx::query("SELECT status, bundle_sha256 FROM bot_handovers WHERE handover_id = $1")
                .bind(&bundle.handover_id)
                .fetch_optional(&mut *tx)
                .await?;

        let dm_direct_key = format!("bot_dm:{}:epoch:{}", bundle.bot_id, bundle.target_epoch);

        if let Some(ho) = existing_ho {
            let status: String = ho.try_get("status")?;
            let existing_sha: Option<String> = ho.try_get("bundle_sha256")?;
            if matches!(status.as_str(), "staged" | "activated")
                && existing_sha.as_deref() == Some(bundle.bundle_sha256.as_str())
            {
                let dm_id: Uuid =
                    sqlx::query_scalar("SELECT id FROM channels WHERE direct_key = $1 LIMIT 1")
                        .bind(&dm_direct_key)
                        .fetch_optional(&mut *tx)
                        .await?
                        .unwrap_or_else(new_uuid_v7);
                tx.commit().await?;
                return Ok(StageImportReport {
                    handover_id: bundle.handover_id.clone(),
                    bot_id: bundle.bot_id,
                    target_owner_user_id: bundle.target_owner_user_id.clone(),
                    target_epoch: bundle.target_epoch,
                    dm_channel_id: dm_id,
                    imported_skills: bundle.saved_skills.len(),
                    imported_memories: bundle.business_memories.len(),
                    imported_routines: bundle.paused_routines.len(),
                    status,
                });
            }
        }

        // Ensure target owner shadow user exists
        sqlx::query(
            r#"
            INSERT INTO users (id, username, display_name, account_source, is_shadow, created_at, updated_at)
            VALUES ($1, $1, $1, 'hub_shadow', true, now(), now())
            ON CONFLICT (id) DO NOTHING
            "#,
        )
        .bind(&bundle.target_owner_user_id)
        .execute(&mut *tx)
        .await?;

        // Check if bot already exists locally (same-instance transfer or higher-epoch return)
        let existing_bot = Self::fetch_bot_in_tx(&mut tx, bundle.bot_id).await?;
        if let Some(prev) = existing_bot {
            if bundle.target_epoch <= prev.ownership_epoch {
                return Err(DbError::Core(CoreError::conflict(
                    "ownership_epoch_stale",
                    format!(
                        "Incoming targetEpoch {} must be > existing local epoch {}",
                        bundle.target_epoch, prev.ownership_epoch
                    ),
                )));
            }
            // Isolate predecessor bot_dm and bot_side_chat channels, stop predecessor tasks/subagents,
            // and remove prior group memberships
            sqlx::query(
                r#"
                UPDATE channels c
                SET archived_at = COALESCE(c.archived_at, now()),
                    updated_at = now()
                WHERE c.kind IN ('bot_dm', 'bot_side_chat')
                  AND (
                      c.id IN (SELECT channel_id FROM channel_members WHERE bot_id = $1)
                      OR c.metadata->>'botId' = $2
                      OR c.metadata->'sideChat'->>'botId' = $2
                  )
                "#,
            )
            .bind(bundle.bot_id)
            .bind(bundle.bot_id.to_string())
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE bot_tasks
                SET status = 'cancelled',
                    generation = generation + 1,
                    last_error = COALESCE(last_error, 'enterprise_handover_transferred'),
                    completed_at = COALESCE(completed_at, now()),
                    updated_at = now()
                WHERE bot_id = $1
                  AND ownership_epoch < $2
                  AND status IN ('queued', 'running', 'waiting_approval')
                "#,
            )
            .bind(bundle.bot_id)
            .bind(bundle.target_epoch)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE subagents
                SET status = 'stopped',
                    error = COALESCE(error, 'enterprise_handover_transferred'),
                    updated_at = now()
                WHERE (parent_bot_id = $1 OR child_bot_id = $1)
                  AND status IN ('queued', 'running', 'waiting')
                "#,
            )
            .bind(bundle.bot_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM channel_members WHERE bot_id = $1")
                .bind(bundle.bot_id)
                .execute(&mut *tx)
                .await?;
            // Remove predecessor epoch memory snapshots so rollback can NEVER touch predecessor snapshots
            sqlx::query("DELETE FROM memory_snapshots WHERE bot_id = $1")
                .bind(bundle.bot_id)
                .execute(&mut *tx)
                .await?;

            sqlx::query(
                r#"
                UPDATE bots
                SET owner_user_id = $2,
                    name = $3,
                    title = $4,
                    description = $5,
                    instructions = $6,
                    voice = $7,
                    icon = $8,
                    color = $9,
                    status = 'provisioning',
                    space_type = 'enterprise',
                    enterprise_lifecycle = 'handover_pending',
                    freeze_reason = NULL,
                    ownership_epoch = $10,
                    default_working_directory = NULL,
                    inference_config = NULL,
                    drafting_policy = '{}'::jsonb,
                    notify_level = $11,
                    preferences = '{}'::jsonb,
                    archived_at = NULL,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(bundle.bot_id)
            .bind(&bundle.target_owner_user_id)
            .bind(&bundle.profile.name)
            .bind(&bundle.profile.title)
            .bind(&bundle.profile.description)
            .bind(&bundle.business_instructions)
            .bind(&bundle.profile.voice)
            .bind(&bundle.profile.icon)
            .bind(&bundle.profile.color)
            .bind(bundle.target_epoch)
            .bind(&bundle.profile.notify_level)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                r#"
                INSERT INTO bots (
                    id, owner_user_id, name, title, description, instructions, voice, icon, color,
                    named_by, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                    ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                    default_working_directory, inference_config, drafting_policy, template_recipe,
                    notify_level, preferences, created_at, updated_at, archived_at
                )
                VALUES (
                    $1, $2, $3, $4, $5, $6, $7, $8, $9,
                    'handover', 'provisioning', 'ready', 'enterprise', 'handover_pending', NULL,
                    $10, 'box', NULL, 0,
                    NULL, NULL, '{}'::jsonb, NULL,
                    $11, '{}'::jsonb, now(), now(), NULL
                )
                "#,
            )
            .bind(bundle.bot_id)
            .bind(&bundle.target_owner_user_id)
            .bind(&bundle.profile.name)
            .bind(&bundle.profile.title)
            .bind(&bundle.profile.description)
            .bind(&bundle.business_instructions)
            .bind(&bundle.profile.voice)
            .bind(&bundle.profile.icon)
            .bind(&bundle.profile.color)
            .bind(bundle.target_epoch)
            .bind(&bundle.profile.notify_level)
            .execute(&mut *tx)
            .await?;
        }

        // 1. Create fresh blank bot_dm channel for the new epoch
        let dm_channel_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channels (
                id, kind, name, direct_key, group_mode, metadata, created_at, updated_at
            )
            VALUES ($1, 'bot_dm', $2, $3, 'relay', $4, now(), now())
            "#,
        )
        .bind(dm_channel_id)
        .bind(&bundle.profile.name)
        .bind(&dm_direct_key)
        .bind(json!({
            "ownershipEpoch": bundle.target_epoch,
            "handoverId": bundle.handover_id,
            "ownerUserId": bundle.target_owner_user_id,
        }))
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
        )
        .bind(dm_channel_id)
        .bind(bundle.bot_id)
        .execute(&mut *tx)
        .await?;

        // 2. Fresh blank context_sessions row
        sqlx::query(
            r#"
            INSERT INTO context_sessions (
                id, bot_id, scope, scope_id, continuity, created_at, updated_at
            )
            VALUES ($1, $2, 'bot_dm', $3, 'empty', now(), now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(bundle.bot_id)
        .bind(dm_channel_id.to_string())
        .execute(&mut *tx)
        .await?;

        // 3. Write handover_baseline identity revision
        sqlx::query(
            r#"
            INSERT INTO bot_identity_revisions (
                id, bot_id, ownership_epoch, content, source, actor_user_id, created_at
            )
            VALUES ($1, $2, $3, $4, 'handover_baseline', $5, now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(bundle.bot_id)
        .bind(bundle.target_epoch)
        .bind(&bundle.business_instructions)
        .bind(&bundle.target_owner_user_id)
        .execute(&mut *tx)
        .await?;

        // 4. Import saved skills with conflict-free slug derivation (`<slug>-<botId8>` on collision)
        let bot_suffix = &bundle.bot_id.simple().to_string()[..8];
        for sk in &bundle.saved_skills {
            let base_slug = normalize_skill_slug(&sk.slug);
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM saved_skills WHERE bot_id = $1 AND slug = $2)",
            )
            .bind(bundle.bot_id)
            .bind(&base_slug)
            .fetch_one(&mut *tx)
            .await?;
            let final_slug = if exists {
                format!("{base_slug}-{bot_suffix}")
            } else {
                base_slug
            };
            sqlx::query(
                r#"
                INSERT INTO saved_skills (
                    id, bot_id, slug, name, description, frontmatter, body, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now())
                ON CONFLICT (COALESCE(bot_id, '00000000-0000-0000-0000-000000000000'::uuid), slug)
                DO UPDATE SET
                    name = EXCLUDED.name,
                    description = EXCLUDED.description,
                    frontmatter = EXCLUDED.frontmatter,
                    body = EXCLUDED.body,
                    updated_at = now()
                "#,
            )
            .bind(new_uuid_v7())
            .bind(bundle.bot_id)
            .bind(&final_slug)
            .bind(&sk.name)
            .bind(&sk.description)
            .bind(&sk.frontmatter)
            .bind(&sk.body)
            .execute(&mut *tx)
            .await?;
        }

        // 5. Import business_approved memories with new owner & epoch, severing source_outcome_id!
        let mut snapshot_facts = Vec::with_capacity(bundle.business_memories.len());
        for (idx, mem) in bundle.business_memories.iter().enumerate() {
            let fact_id = new_uuid_v7();
            let fact_hash = sha256_hex(mem.fact.as_bytes());
            sqlx::query(
                r#"
                INSERT INTO memory_facts (
                    id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                    fact, fact_hash, logical_id, source_ordinal, importance, origin,
                    turn_id, source_outcome_id, ownership_epoch, created_at, updated_at
                )
                VALUES (
                    $1, $2, $3, $4, 'agent', $5, 'business_approved',
                    $6, $7, $8, $9, 0.5, $10,
                    NULL, NULL, $11, now(), now()
                )
                "#,
            )
            .bind(fact_id)
            .bind(bundle.bot_id)
            .bind(&bundle.target_owner_user_id)
            .bind(&mem.namespace)
            .bind(&mem.tier)
            .bind(&mem.fact)
            .bind(&fact_hash)
            .bind(&mem.logical_id)
            .bind(idx as i32)
            .bind(&mem.origin)
            .bind(bundle.target_epoch)
            .execute(&mut *tx)
            .await?;

            snapshot_facts.push(json!({
                "id": fact_id,
                "namespace": mem.namespace,
                "tier": mem.tier,
                "fact": mem.fact,
                "logicalId": mem.logical_id,
                "visibilityClass": "business_approved",
                "ownershipEpoch": bundle.target_epoch,
            }));
        }

        // 6. Write seq = 1 new-epoch baseline memory snapshot (prevents rollback to predecessor epoch)
        sqlx::query(
            r#"
            INSERT INTO memory_snapshots (
                id, bot_id, seq, kind, source, ownership_epoch, actor_user_id,
                fact_count, facts, changes, created_at
            )
            VALUES ($1, $2, 1, 'handover_baseline', 'handover_import', $3, $4, $5, $6, '[]'::jsonb, now())
            ON CONFLICT (bot_id, seq) DO UPDATE SET
                ownership_epoch = EXCLUDED.ownership_epoch,
                actor_user_id = EXCLUDED.actor_user_id,
                fact_count = EXCLUDED.fact_count,
                facts = EXCLUDED.facts,
                created_at = now()
            "#,
        )
        .bind(new_uuid_v7())
        .bind(bundle.bot_id)
        .bind(bundle.target_epoch)
        .bind(&bundle.target_owner_user_id)
        .bind(snapshot_facts.len() as i32)
        .bind(Value::Array(snapshot_facts))
        .execute(&mut *tx)
        .await?;

        // 7. Import paused routines (`enabled = false`)
        for (idx, rt) in bundle.paused_routines.iter().enumerate() {
            let slug = format!(
                "{}-ho-{}-{}",
                normalize_skill_slug(&rt.name),
                bundle.target_epoch,
                idx
            );
            let cron_expr = rt
                .trigger_spec
                .get("cronExpression")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let interval_secs = rt
                .trigger_spec
                .get("intervalSeconds")
                .and_then(Value::as_i64)
                .map(|v| v as i32);
            let tz = rt
                .trigger_spec
                .get("timezone")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let trigger_cfg = rt
                .trigger_spec
                .get("triggerConfig")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let schedule_kind = match rt.trigger_kind.as_str() {
                "cron" | "interval" | "event" => rt.trigger_kind.as_str(),
                _ => "cron",
            };
            sqlx::query(
                r#"
                INSERT INTO routines (
                    id, bot_id, channel_id, executor_bot_id, slug, name, prompt,
                    schedule_kind, cron_expression, interval_seconds, timezone_mode, timezone,
                    trigger_config, enabled, current_revision, next_run_at, created_at, updated_at
                )
                VALUES (
                    $1, $2, $3, $2, $4, $5, $6,
                    $7, $8, $9, 'user', $10,
                    $11, false, 1, NULL, now(), now()
                )
                "#,
            )
            .bind(new_uuid_v7())
            .bind(bundle.bot_id)
            .bind(dm_channel_id)
            .bind(&slug)
            .bind(&rt.name)
            .bind(&rt.prompt)
            .bind(schedule_kind)
            .bind(&cron_expr)
            .bind(interval_secs)
            .bind(&tz)
            .bind(&trigger_cfg)
            .execute(&mut *tx)
            .await?;
        }

        // 8. Record handover staged status
        sqlx::query(
            r#"
            INSERT INTO bot_handovers (
                handover_id, bot_id, enterprise_id, direction, trigger_type,
                source_owner_user_id, target_owner_user_id, source_epoch, target_epoch,
                status, idempotency_key, handover_format, bundle_sha256, created_at, updated_at
            )
            VALUES ($1, $2, $3, 'import', $4, $5, $6, $7, $8, 'staged', $9, 'bundle-v1', $10, now(), now())
            ON CONFLICT (handover_id) DO UPDATE SET
                status = 'staged',
                bundle_sha256 = EXCLUDED.bundle_sha256,
                updated_at = now()
            "#,
        )
        .bind(&bundle.handover_id)
        .bind(bundle.bot_id)
        .bind(&bundle.enterprise_id)
        .bind(trigger_type)
        .bind(&bundle.source_owner_user_id)
        .bind(&bundle.target_owner_user_id)
        .bind(bundle.source_epoch)
        .bind(bundle.target_epoch)
        .bind(idempotency_key)
        .bind(&bundle.bundle_sha256)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(StageImportReport {
            handover_id: bundle.handover_id.clone(),
            bot_id: bundle.bot_id,
            target_owner_user_id: bundle.target_owner_user_id.clone(),
            target_epoch: bundle.target_epoch,
            dm_channel_id,
            imported_skills: bundle.saved_skills.len(),
            imported_memories: bundle.business_memories.len(),
            imported_routines: bundle.paused_routines.len(),
            status: "staged".to_owned(),
        })
    }

    /// Activate a staged target bot ONLY when presented with a committed Hub `HandoverAuthorityReceipt`.
    pub async fn activate_staged(
        &self,
        receipt: &HandoverAuthorityReceipt,
    ) -> Result<Bot, DbError> {
        if receipt.status != "committed" {
            return Err(DbError::Core(CoreError::conflict(
                "authority_unverified",
                format!(
                    "Hub authority receipt status '{}' is not 'committed'",
                    receipt.status
                ),
            )));
        }

        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, receipt.bot_id).await?;

        let ho = sqlx::query(
            r#"
            SELECT handover_id, bot_id, enterprise_id, target_owner_user_id, target_epoch, status
            FROM bot_handovers
            WHERE handover_id = $1 AND bot_id = $2
            "#,
        )
        .bind(&receipt.handover_id)
        .bind(receipt.bot_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "handover_not_found",
                "Staged handover record not found",
            ))
        })?;

        let ho_ent: String = ho.try_get("enterprise_id")?;
        let ho_owner: String = ho.try_get("target_owner_user_id")?;
        let ho_epoch: i32 = ho.try_get("target_epoch")?;
        let ho_status: String = ho.try_get("status")?;

        if ho_ent != receipt.enterprise_id
            || ho_owner != receipt.authoritative_owner_user_id
            || ho_epoch != receipt.authoritative_epoch
        {
            return Err(DbError::Core(CoreError::conflict(
                "authority_unverified",
                "Authority receipt does not match staged handover owner/epoch/enterprise",
            )));
        }

        if ho_status == "cancelled" {
            return Err(DbError::Core(CoreError::conflict(
                "handover_cancelled",
                "Staged handover was already cancelled",
            )));
        }

        // Idempotent activation
        if ho_status == "activated"
            && let Some(bot) = Self::fetch_bot_in_tx(&mut tx, receipt.bot_id).await?
            && bot.enterprise_lifecycle == EnterpriseLifecycle::Active
            && bot.ownership_epoch == receipt.authoritative_epoch
        {
            tx.commit().await?;
            return Ok(bot);
        }

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET owner_user_id = $2,
                status = 'active',
                enterprise_lifecycle = 'active',
                ownership_epoch = $3,
                freeze_reason = NULL,
                archived_at = NULL,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(receipt.bot_id)
        .bind(&receipt.authoritative_owner_user_id)
        .bind(receipt.authoritative_epoch)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE bot_handovers SET status = 'activated', updated_at = now() WHERE handover_id = $1",
        )
        .bind(&receipt.handover_id)
        .execute(&mut *tx)
        .await?;

        let activated = row_to_bot(&row)?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_STATE_UPDATED.to_owned(),
                entity_id: Some(receipt.bot_id.to_string()),
                payload: json!({
                    "botId": receipt.bot_id,
                    "enterpriseLifecycle": "active",
                    "ownerUserId": activated.owner_user_id,
                    "ownershipEpoch": activated.ownership_epoch,
                    "handoverId": receipt.handover_id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(activated)
    }

    /// Clean up an un-activated staged import after cancellation/failure/timeout rollback.
    pub async fn cleanup_staged(&self, handover_id: &str, bot_id: Uuid) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let ho = sqlx::query(
            "SELECT target_epoch, status FROM bot_handovers WHERE handover_id = $1 AND bot_id = $2",
        )
        .bind(handover_id)
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(ho_row) = ho else {
            tx.commit().await?;
            return Ok(false);
        };
        let target_epoch: i32 = ho_row.try_get("target_epoch")?;
        let status: String = ho_row.try_get("status")?;
        if status == "activated" {
            return Err(DbError::Core(CoreError::conflict(
                "handover_already_completed",
                "Cannot cleanup an already activated handover",
            )));
        }

        let dm_direct_key = format!("bot_dm:{bot_id}:epoch:{target_epoch}");
        sqlx::query("DELETE FROM routines WHERE bot_id = $1 AND slug LIKE $2")
            .bind(bot_id)
            .bind(format!("%-ho-{target_epoch}-%"))
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM memory_facts WHERE bot_id = $1 AND ownership_epoch = $2")
            .bind(bot_id)
            .bind(target_epoch)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM memory_snapshots WHERE bot_id = $1 AND ownership_epoch = $2")
            .bind(bot_id)
            .bind(target_epoch)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM bot_identity_revisions WHERE bot_id = $1 AND ownership_epoch = $2",
        )
        .bind(bot_id)
        .bind(target_epoch)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM channels WHERE direct_key = $1")
            .bind(&dm_direct_key)
            .execute(&mut *tx)
            .await?;

        if let Some(bot) = Self::fetch_bot_in_tx(&mut tx, bot_id).await?
            && bot.status == BotStatus::Provisioning
            && bot.enterprise_lifecycle == EnterpriseLifecycle::HandoverPending
            && bot.ownership_epoch == target_epoch
        {
            sqlx::query("DELETE FROM saved_skills WHERE bot_id = $1")
                .bind(bot_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM bots WHERE id = $1")
                .bind(bot_id)
                .execute(&mut *tx)
                .await?;
        }

        sqlx::query(
            "UPDATE bot_handovers SET status = 'cancelled', updated_at = now() WHERE handover_id = $1",
        )
        .bind(handover_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(true)
    }

    /// Source-side finalization after Hub commit:
    /// 1. Mark bot `transferred` + `archived`.
    /// 2. Detach bot from all original group channels (`channel_members`) and release unclosed `group_tasks`
    ///    (resolving the Spec 005 review handover hook).
    /// 3. Write irreversible `31 retired_agents` tombstone with pending cleanup retry metadata.
    pub async fn finalize_source_cleanup(
        &self,
        handover_id: Option<&str>,
        bot_id: Uuid,
        enterprise_id: &str,
        target_epoch: i32,
        pending_cleanup: Value,
    ) -> Result<FinalizeSourceCleanupReport, DbError> {
        if target_epoch < 2 {
            return Err(DbError::Core(CoreError::conflict(
                "ownership_epoch_stale",
                "finalize-source-cleanup requires targetEpoch >= 2",
            )));
        }

        let mut tx = self.pool.begin().await?;
        Self::lock_bot_in_tx(&mut tx, bot_id).await?;

        let bot = Self::fetch_bot_in_tx(&mut tx, bot_id)
            .await?
            .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        OwnershipGuard::check_enterprise_handover_target(bot.space_type).map_err(DbError::Core)?;

        // 1. Mark source bot permanently transferred & archived
        sqlx::query(
            r#"
            UPDATE bots
            SET enterprise_lifecycle = 'transferred',
                status = 'archived',
                archived_at = COALESCE(archived_at, now()),
                freeze_reason = 'transferred',
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        // 2. Archive predecessor bot_dm & bot_side_chat channels and stop predecessor tasks/subagents
        //    BEFORE detaching channel memberships so predecessor sessions remain permanently isolated.
        sqlx::query(
            r#"
            UPDATE channels c
            SET archived_at = COALESCE(c.archived_at, now()),
                updated_at = now()
            WHERE c.kind IN ('bot_dm', 'bot_side_chat')
              AND (
                  c.id IN (SELECT channel_id FROM channel_members WHERE bot_id = $1)
                  OR c.metadata->>'botId' = $2
                  OR c.metadata->'sideChat'->>'botId' = $2
              )
            "#,
        )
        .bind(bot_id)
        .bind(bot_id.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE bot_tasks
            SET status = 'cancelled',
                generation = generation + 1,
                last_error = COALESCE(last_error, 'enterprise_handover_transferred'),
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE bot_id = $1
              AND status IN ('queued', 'running', 'waiting_approval')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE subagents
            SET status = 'stopped',
                error = COALESCE(error, 'enterprise_handover_transferred'),
                updated_at = now()
            WHERE (parent_bot_id = $1 OR child_bot_id = $1)
              AND status IN ('queued', 'running', 'waiting')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE status IN ('queued', 'running')
              AND (payload->>'botId' = $1 OR payload->>'parentBotId' = $1)
            "#,
        )
        .bind(bot_id.to_string())
        .execute(&mut *tx)
        .await?;

        // 2b. Release unclosed group tasks (Spec 005 helper) and remove from original group channel_members
        let released_task_channels = release_bot_group_tasks_in_tx(&mut tx, bot_id).await?;
        let detached_group_channels: Vec<Uuid> = sqlx::query_scalar(
            r#"
            DELETE FROM channel_members cm
            USING channels c
            WHERE cm.channel_id = c.id
              AND cm.bot_id = $1
              AND c.kind NOT IN ('bot_dm', 'bot_side_chat')
            RETURNING cm.channel_id
            "#,
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;

        for ch_id in &detached_group_channels {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_MEMBERS_UPDATED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "channelId": ch_id,
                        "removedBotId": bot_id,
                        "reason": "enterprise_handover_transferred",
                    }),
                },
            )
            .await?;
        }
        for ch_id in &released_task_channels {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "channelId": ch_id,
                        "releasedBotId": bot_id,
                        "reason": "enterprise_handover_transferred",
                    }),
                },
            )
            .await?;
        }

        // Remove external mappings & leases on source side
        sqlx::query("DELETE FROM external_channel_mappings WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        // 3. Write irreversible `31 retired_agents` tombstone
        let has_pending = pending_cleanup.as_array().is_some_and(|a| !a.is_empty());
        let cleanup_status = if has_pending {
            "pending_retry"
        } else {
            "completed"
        };
        let next_retry_at = if has_pending {
            Some(Utc::now() + Duration::seconds(30))
        } else {
            None
        };

        sqlx::query(
            r#"
            INSERT INTO retired_agents (
                bot_id, enterprise_id, source_owner_user_id, target_epoch,
                cleanup_status, pending_cleanup, next_retry_at, last_error, retired_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, now(), now())
            ON CONFLICT (bot_id) DO UPDATE SET
                target_epoch = GREATEST(retired_agents.target_epoch, EXCLUDED.target_epoch),
                cleanup_status = EXCLUDED.cleanup_status,
                pending_cleanup = EXCLUDED.pending_cleanup,
                next_retry_at = EXCLUDED.next_retry_at,
                updated_at = now()
            "#,
        )
        .bind(bot_id)
        .bind(enterprise_id)
        .bind(&bot.owner_user_id)
        .bind(target_epoch)
        .bind(cleanup_status)
        .bind(&pending_cleanup)
        .bind(next_retry_at)
        .execute(&mut *tx)
        .await?;

        if let Some(hid) = handover_id {
            sqlx::query(
                "UPDATE bot_handovers SET status = 'finalized', updated_at = now() WHERE handover_id = $1",
            )
            .bind(hid)
            .execute(&mut *tx)
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_STATE_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "enterpriseLifecycle": "transferred",
                    "targetEpoch": target_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(FinalizeSourceCleanupReport {
            bot_id,
            lifecycle_status: "transferred".to_owned(),
            target_epoch,
            detached_group_channel_ids: detached_group_channels,
            released_group_task_channel_ids: released_task_channels,
            retired_cleanup_status: cleanup_status.to_owned(),
        })
    }

    /// Reconcile local enterprise bots against Hub authoritative ownership list (`reconcile-ownership`).
    /// Any bot whose owner changed, epoch fell behind, or lifecycle is transferred/revoked is
    /// immediately fenced (`transferred` + `retired_agents` tombstone or `frozen`).
    pub async fn reconcile_ownership(
        &self,
        enterprise_id: &str,
        local_owner_user_id: Option<&str>,
        authoritative: &[HubAuthoritativeBotRecord],
    ) -> Result<OwnershipReconcileReport, DbError> {
        let local_rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, ownership_epoch, enterprise_lifecycle
            FROM bots
            WHERE space_type = 'enterprise'
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        let auth_map: std::collections::HashMap<Uuid, &HubAuthoritativeBotRecord> =
            authoritative.iter().map(|r| (r.bot_id, r)).collect();

        let mut report = OwnershipReconcileReport {
            checked_bots: local_rows.len(),
            frozen_bots: Vec::new(),
            transferred_bots: Vec::new(),
            updated_epochs: Vec::new(),
        };

        for row in local_rows {
            let bot_id: Uuid = row.try_get("id")?;
            let local_owner: String = row.try_get("owner_user_id")?;
            let local_epoch: i32 = row.try_get("ownership_epoch")?;
            let local_lifecycle: String = row.try_get("enterprise_lifecycle")?;

            if local_lifecycle == "transferred" {
                continue;
            }

            if let Some(hub_rec) = auth_map.get(&bot_id) {
                let owner_changed = hub_rec.owner_user_id != local_owner
                    || local_owner_user_id.is_some_and(|u| u != hub_rec.owner_user_id);
                let epoch_stale = hub_rec.ownership_epoch > local_epoch;

                if owner_changed || hub_rec.lifecycle == "transferred" {
                    let target_epoch = hub_rec.ownership_epoch.max(local_epoch + 1).max(2);
                    let _ = self
                        .finalize_source_cleanup(
                            None,
                            bot_id,
                            enterprise_id,
                            target_epoch,
                            json!(["reconcile_sandbox_wipe"]),
                        )
                        .await?;
                    report.transferred_bots.push(bot_id);
                } else if hub_rec.lifecycle == "frozen" && local_lifecycle != "frozen" {
                    let _ = self
                        .freeze_bot(bot_id, Some("hub_ownership_reconcile_frozen"))
                        .await?;
                    report.frozen_bots.push(bot_id);
                } else if epoch_stale {
                    sqlx::query(
                        "UPDATE bots SET ownership_epoch = $2, updated_at = now() WHERE id = $1",
                    )
                    .bind(bot_id)
                    .bind(hub_rec.ownership_epoch)
                    .execute(&self.pool)
                    .await?;
                    report.updated_epochs.push(bot_id);
                }
            }
        }

        Ok(report)
    }

    pub async fn get_handover(&self, handover_id: &str) -> Result<Option<BotHandover>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT handover_id, bot_id, enterprise_id, direction, trigger_type,
                   source_owner_user_id, target_owner_user_id, source_epoch, target_epoch,
                   status, idempotency_key, handover_format, bundle_sha256, created_at, updated_at
            FROM bot_handovers
            WHERE handover_id = $1
            "#,
        )
        .bind(handover_id)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<BotHandover, DbError> {
            Ok(BotHandover {
                handover_id: r.try_get("handover_id")?,
                bot_id: r.try_get("bot_id")?,
                enterprise_id: r.try_get("enterprise_id")?,
                direction: r.try_get("direction")?,
                trigger_type: r.try_get("trigger_type")?,
                source_owner_user_id: r.try_get("source_owner_user_id")?,
                target_owner_user_id: r.try_get("target_owner_user_id")?,
                source_epoch: r.try_get("source_epoch")?,
                target_epoch: r.try_get("target_epoch")?,
                status: r.try_get("status")?,
                idempotency_key: r.try_get("idempotency_key")?,
                handover_format: r.try_get("handover_format")?,
                bundle_sha256: r.try_get("bundle_sha256")?,
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    pub async fn get_retired_agent(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<RetiredAgentRecord>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT bot_id, enterprise_id, source_owner_user_id, target_epoch,
                   cleanup_status, pending_cleanup, next_retry_at, last_error, retired_at, updated_at
            FROM retired_agents
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<RetiredAgentRecord, DbError> {
            Ok(RetiredAgentRecord {
                bot_id: r.try_get("bot_id")?,
                enterprise_id: r.try_get("enterprise_id")?,
                source_owner_user_id: r.try_get("source_owner_user_id")?,
                target_epoch: r.try_get("target_epoch")?,
                cleanup_status: r.try_get("cleanup_status")?,
                pending_cleanup: r.try_get("pending_cleanup")?,
                next_retry_at: r.try_get("next_retry_at")?,
                last_error: r.try_get("last_error")?,
                retired_at: r.try_get("retired_at")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    pub async fn list_due_retired_cleanups(
        &self,
        limit: i64,
    ) -> Result<Vec<RetiredAgentRecord>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT bot_id, enterprise_id, source_owner_user_id, target_epoch,
                   cleanup_status, pending_cleanup, next_retry_at, last_error, retired_at, updated_at
            FROM retired_agents
            WHERE cleanup_status = 'pending_retry'
              AND (next_retry_at IS NULL OR next_retry_at <= now())
            ORDER BY retired_at ASC
            LIMIT $1
            "#,
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<RetiredAgentRecord, DbError> {
                Ok(RetiredAgentRecord {
                    bot_id: r.try_get("bot_id")?,
                    enterprise_id: r.try_get("enterprise_id")?,
                    source_owner_user_id: r.try_get("source_owner_user_id")?,
                    target_epoch: r.try_get("target_epoch")?,
                    cleanup_status: r.try_get("cleanup_status")?,
                    pending_cleanup: r.try_get("pending_cleanup")?,
                    next_retry_at: r.try_get("next_retry_at")?,
                    last_error: r.try_get("last_error")?,
                    retired_at: r.try_get("retired_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    pub async fn update_retired_cleanup_status(
        &self,
        bot_id: Uuid,
        status: &str,
        remaining_items: &Value,
        next_retry_at: Option<DateTime<Utc>>,
        last_error: Option<&str>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE retired_agents
            SET cleanup_status = $2,
                pending_cleanup = $3,
                next_retry_at = $4,
                last_error = $5,
                updated_at = now()
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .bind(status)
        .bind(remaining_items)
        .bind(next_retry_at)
        .bind(last_error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_enterprise_bots_for_reconcile(
        &self,
    ) -> Result<Vec<(Uuid, String, i32, String)>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, ownership_epoch, enterprise_lifecycle
            FROM bots
            WHERE space_type = 'enterprise'
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((
                r.try_get("id")?,
                r.try_get("owner_user_id")?,
                r.try_get("ownership_epoch")?,
                r.try_get("enterprise_lifecycle")?,
            ));
        }
        Ok(out)
    }
}
