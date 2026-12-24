//! Spec 005 Identity Revisions (`setIdentity`), Tiered Memory (`withMemoryChange`),
//! Snapshots (30 rolling + 7-day pre_curation + permanent erasure), and Daily Curation (`FP-027`).

use botseat_core::bot::MAX_IDENTITY_REVISIONS;
use botseat_core::enums::{MemoryScope, MemoryTier, MemoryVisibility};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::memory::{
    MAX_LIST_MEMORY_PAGE_LIMIT, MAX_OWNER_MEMORIES_LIST, MAX_ROLLING_MEMORY_SNAPSHOTS,
    PRE_CURATION_SNAPSHOT_RETENTION_DAYS, compute_memory_fact_hash,
    erase_logical_id_from_snapshot_changes, erase_logical_id_from_snapshot_facts,
    normalize_memory_fact_text, snapshot_fact_entry,
};
use botseat_core::models::{
    BotIdentityRevision, MemoryCuration, MemoryFact, MemorySnapshot, NewEvent,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;

const MEMORY_ADVISORY_LOCK_NS: i32 = 742_304;

fn uuid_lock_key(id: Uuid) -> i32 {
    let b = id.as_bytes();
    i32::from_be_bytes([b[12], b[13], b[14], b[15]])
}

#[derive(Debug, Clone)]
pub struct Spec005MemoryRepo {
    pool: PgPool,
}

#[derive(Debug, Clone)]
pub struct AddMemoryInput {
    pub bot_id: Option<Uuid>,
    pub owner_user_id: String,
    pub scope: MemoryScope,
    pub tier: MemoryTier,
    pub visibility_class: MemoryVisibility,
    pub fact: String,
    pub logical_id: Option<String>,
    pub importance: f32,
    pub origin: String,
    pub source: String,
    pub run_id: Option<Uuid>,
    pub actor_user_id: Option<String>,
    pub ownership_epoch: i32,
    pub reason: Option<String>,
}

impl Spec005MemoryRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // Identity Revisions (`setIdentity` single entry point)
    // ------------------------------------------------------------------------

    /// Single authoritative write path for `bots.instructions`.
    /// - Auto-inserts baseline revision if none exists and previous instructions were non-empty.
    /// - Retains at most `MAX_IDENTITY_REVISIONS` (50) revisions.
    /// - Appends `identity-changed` system timeline message (NO full text) to `dm_channel_id` when provided.
    /// - Sets `instructionsUpdatePending = true` in `bots.preferences` for next-turn `<instructions_update>`.
    #[allow(clippy::too_many_arguments)]
    pub async fn set_identity(
        &self,
        bot_id: Uuid,
        new_content: &str,
        source: &str,
        run_id: Option<Uuid>,
        restored_from_id: Option<Uuid>,
        actor_user_id: Option<&str>,
        dm_channel_id: Option<Uuid>,
    ) -> Result<BotIdentityRevision, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(MEMORY_ADVISORY_LOCK_NS)
            .bind(uuid_lock_key(bot_id))
            .execute(&mut *tx)
            .await?;

        let bot_row = sqlx::query(
            "SELECT instructions, ownership_epoch, preferences FROM bots WHERE id = $1 FOR UPDATE",
        )
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::Core(CoreError::not_found("bot_not_found", "Bot not found")))?;

        let current_instructions: String = bot_row.try_get("instructions")?;
        let ownership_epoch: i32 = bot_row.try_get("ownership_epoch")?;
        let mut prefs: Value = bot_row.try_get("preferences")?;

        let existing_latest_rev: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM bot_identity_revisions WHERE bot_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?;

        let mut previous_revision_id = existing_latest_rev;
        if existing_latest_rev.is_none() && !current_instructions.trim().is_empty() {
            let baseline_id = new_uuid_v7();
            sqlx::query(
                r#"
                INSERT INTO bot_identity_revisions (
                    id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
                )
                VALUES ($1, $2, $3, $4, 'baseline', NULL, NULL, NULL, now() - interval '1 millisecond')
                "#,
            )
            .bind(baseline_id)
            .bind(bot_id)
            .bind(ownership_epoch)
            .bind(&current_instructions)
            .execute(&mut *tx)
            .await?;
            previous_revision_id = Some(baseline_id);
        }

        if let Some(obj) = prefs.as_object_mut() {
            obj.insert("instructionsUpdatePending".to_owned(), Value::Bool(true));
        }

        sqlx::query(
            "UPDATE bots SET instructions = $2, preferences = $3, updated_at = now() WHERE id = $1",
        )
        .bind(bot_id)
        .bind(new_content)
        .bind(&prefs)
        .execute(&mut *tx)
        .await?;

        let rev_id = new_uuid_v7();
        let rev_row = sqlx::query(
            r#"
            INSERT INTO bot_identity_revisions (
                id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
            RETURNING id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
            "#,
        )
        .bind(rev_id)
        .bind(bot_id)
        .bind(ownership_epoch)
        .bind(new_content)
        .bind(source)
        .bind(run_id)
        .bind(restored_from_id)
        .bind(actor_user_id)
        .fetch_one(&mut *tx)
        .await?;

        // Retain only the latest 50 identity revisions
        sqlx::query(
            r#"
            DELETE FROM bot_identity_revisions
            WHERE bot_id = $1
              AND id NOT IN (
                  SELECT id FROM bot_identity_revisions
                  WHERE bot_id = $1
                  ORDER BY created_at DESC, id DESC
                  LIMIT $2
              )
            "#,
        )
        .bind(bot_id)
        .bind(MAX_IDENTITY_REVISIONS as i64)
        .execute(&mut *tx)
        .await?;

        // Append non-waking system timeline event WITHOUT full identity text
        if let Some(ch_id) = dm_channel_id {
            let char_count = new_content.chars().count();
            let fallback_text = if restored_from_id.is_some() {
                format!("Bot identity was restored ({char_count} characters).")
            } else {
                format!("Bot identity was updated via {source} ({char_count} characters).")
            };
            let msg_id = new_uuid_v7();
            sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, source_run_id,
                    conversation_source, message_status, content, metadata, created_at, updated_at
                )
                VALUES ($1, $2, 'system', $3, $4, 'channel', 'completed', $5, $6, now(), now())
                "#,
            )
            .bind(msg_id)
            .bind(ch_id)
            .bind(bot_id)
            .bind(run_id)
            .bind(&fallback_text)
            .bind(json!({
                "type": "event",
                "event": "identity-changed",
                "revisionId": rev_id,
                "previousRevisionId": previous_revision_id,
                "source": source,
                "charCount": char_count,
                "restoredFromId": restored_from_id,
                "wakeBot": false,
            }))
            .execute(&mut *tx)
            .await?;

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "id": msg_id,
                        "channelId": ch_id,
                        "senderKind": "system",
                        "senderBotId": bot_id,
                        "event": "identity-changed",
                        "revisionId": rev_id,
                        "previousRevisionId": previous_revision_id,
                        "source": source,
                        "charCount": char_count,
                    }),
                },
            )
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "identityRevisionId": rev_id,
                    "source": source,
                    "charCount": new_content.chars().count(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        row_to_identity_rev(&rev_row)
    }

    pub async fn list_identity_revisions(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotIdentityRevision>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
            FROM bot_identity_revisions
            WHERE bot_id = $1
            ORDER BY created_at DESC, id DESC
            LIMIT $2
            "#,
        )
        .bind(bot_id)
        .bind(MAX_IDENTITY_REVISIONS as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_identity_rev).collect()
    }

    pub async fn get_identity_revision(
        &self,
        bot_id: Uuid,
        rev_id: Uuid,
    ) -> Result<Option<BotIdentityRevision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
            FROM bot_identity_revisions
            WHERE bot_id = $1 AND id = $2
            "#,
        )
        .bind(bot_id)
        .bind(rev_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_identity_rev).transpose()
    }

    // ------------------------------------------------------------------------
    // Unified Memory Mutations (`withMemoryChange`) & Snapshots
    // ------------------------------------------------------------------------

    /// Add a memory fact (deduplicating active facts with identical normalized hash).
    /// Returns `(fact, was_duplicate, snapshot_id)`.
    pub async fn add_memory_fact(
        &self,
        input: &AddMemoryInput,
    ) -> Result<(MemoryFact, bool, Option<Uuid>), DbError> {
        let normalized = normalize_memory_fact_text(&input.fact);
        if normalized.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "invalid_memory_fact",
                "Memory fact text must not be empty",
            )));
        }
        let fact_hash = compute_memory_fact_hash(&normalized);
        let logical_id = input
            .logical_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("mem-{}", new_uuid_v7().simple()));

        let mut tx = self.pool.begin().await?;
        if let Some(bid) = input.bot_id {
            lock_bot_memory(&mut tx, bid).await?;
        }

        // Deduplicate against existing active facts in the same scope
        let existing_row = if input.scope == MemoryScope::Agent {
            sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                       fact, fact_hash, logical_id, source_ordinal, importance, origin,
                       turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
                FROM memory_facts
                WHERE bot_id = $1 AND scope = 'agent' AND fact_hash = $2 AND deleted_at IS NULL
                LIMIT 1
                "#,
            )
            .bind(input.bot_id)
            .bind(&fact_hash)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                       fact, fact_hash, logical_id, source_ordinal, importance, origin,
                       turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
                FROM memory_facts
                WHERE owner_user_id = $1 AND scope = 'user' AND fact_hash = $2 AND deleted_at IS NULL
                LIMIT 1
                "#,
            )
            .bind(&input.owner_user_id)
            .bind(&fact_hash)
            .fetch_optional(&mut *tx)
            .await?
        };

        if let Some(row) = existing_row {
            tx.commit().await?;
            return Ok((row_to_memory_fact(&row)?, true, None));
        }

        // Capture baseline or pre_curation snapshot BEFORE applying mutation (agent scope only)
        if input.scope == MemoryScope::Agent
            && let Some(bid) = input.bot_id
        {
            ensure_pre_mutation_snapshots_in_tx(
                &mut tx,
                bid,
                input.ownership_epoch,
                &input.source,
                input.run_id,
            )
            .await?;
        }

        let fact_id = new_uuid_v7();
        let now = Utc::now();
        let next_ordinal: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(source_ordinal), 0) + 1 FROM memory_facts WHERE bot_id IS NOT DISTINCT FROM $1 AND owner_user_id = $2",
        )
        .bind(input.bot_id)
        .bind(&input.owner_user_id)
        .fetch_one(&mut *tx)
        .await?;

        let namespace = match input.scope {
            MemoryScope::Agent => format!(
                "bot:{}",
                input.bot_id.map(|u| u.to_string()).unwrap_or_default()
            ),
            MemoryScope::User => format!("user:{}", input.owner_user_id),
        };

        let inserted_row = sqlx::query(
            r#"
            INSERT INTO memory_facts (
                id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                fact, fact_hash, logical_id, source_ordinal, importance, origin,
                turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NULL, NULL, $14, NULL, $15, $15)
            RETURNING id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                      fact, fact_hash, logical_id, source_ordinal, importance, origin,
                      turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            "#,
        )
        .bind(fact_id)
        .bind(input.bot_id)
        .bind(&input.owner_user_id)
        .bind(&namespace)
        .bind(input.scope.as_str())
        .bind(input.tier.as_str())
        .bind(input.visibility_class.as_str())
        .bind(&normalized)
        .bind(&fact_hash)
        .bind(&logical_id)
        .bind(next_ordinal)
        .bind(input.importance)
        .bind(&input.origin)
        .bind(input.ownership_epoch)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        let fact = row_to_memory_fact(&inserted_row)?;

        let rev_scope = memory_revision_scope(input.scope, input.bot_id, &input.owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        let mut snapshot_id = None;
        if input.scope == MemoryScope::Agent
            && let Some(bid) = input.bot_id
        {
            let trimmed_reason = input
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut change = json!({
                "action": "add",
                "logicalId": logical_id,
                "tier": input.tier.as_str(),
                "fact": normalized,
                "erased": false,
            });
            if let (Some(reason_str), Some(obj)) = (trimmed_reason, change.as_object_mut()) {
                obj.insert("reason".to_owned(), json!(reason_str));
            }
            snapshot_id = Some(
                record_rolling_snapshot_in_tx(
                    &mut tx,
                    bid,
                    &input.source,
                    input.run_id,
                    None,
                    input.ownership_epoch,
                    input.actor_user_id.as_deref(),
                    change,
                )
                .await?,
            );

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::MEMORY_CHANGED.to_owned(),
                    entity_id: Some(bid.to_string()),
                    payload: json!({
                        "botId": bid,
                        "scope": input.scope.as_str(),
                        "revision": new_rev,
                        "source": input.source,
                        "snapshotId": snapshot_id,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok((fact, false, snapshot_id))
    }

    /// Replace/update a bot memory fact with optimistic conflict detection (`409 memory_fact_changed`).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_memory_fact(
        &self,
        bot_id: Uuid,
        fact_id: Uuid,
        new_fact_text: &str,
        new_tier: Option<MemoryTier>,
        expected_fact_hash: Option<&str>,
        source: &str,
        run_id: Option<Uuid>,
        actor_user_id: Option<&str>,
        reason: Option<&str>,
    ) -> Result<(MemoryFact, Uuid), DbError> {
        let normalized = normalize_memory_fact_text(new_fact_text);
        if normalized.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "invalid_memory_fact",
                "Memory fact text must not be empty",
            )));
        }
        let new_hash = compute_memory_fact_hash(&normalized);

        let mut tx = self.pool.begin().await?;
        lock_bot_memory(&mut tx, bot_id).await?;

        let old_row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                   fact, fact_hash, logical_id, source_ordinal, importance, origin,
                   turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            FROM memory_facts
            WHERE id = $1 AND bot_id = $2
            FOR UPDATE
            "#,
        )
        .bind(fact_id)
        .bind(bot_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "memory_fact_not_found",
                "Memory fact not found",
            ))
        })?;
        let old = row_to_memory_fact(&old_row)?;

        if old.deleted_at.is_some() {
            return Err(DbError::Core(CoreError::conflict(
                "memory_fact_changed",
                "Memory fact has already been replaced or retired",
            )));
        }
        if let Some(exp) = expected_fact_hash
            && exp != old.fact_hash
        {
            return Err(DbError::Core(CoreError::conflict(
                "memory_fact_changed",
                "Memory fact was concurrently modified",
            )));
        }

        ensure_pre_mutation_snapshots_in_tx(&mut tx, bot_id, old.ownership_epoch, source, run_id)
            .await?;

        // Replacement semantics: soft-delete old row and insert active successor keeping logical_id
        sqlx::query("UPDATE memory_facts SET deleted_at = now(), updated_at = now() WHERE id = $1")
            .bind(old.id)
            .execute(&mut *tx)
            .await?;

        let tier = new_tier.unwrap_or(old.tier);
        let replacement_id = new_uuid_v7();
        let now = Utc::now();
        let new_row = sqlx::query(
            r#"
            INSERT INTO memory_facts (
                id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                fact, fact_hash, logical_id, source_ordinal, importance, origin,
                turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, 'agent', $5, $6, $7, $8, $9, $10, $11, $12, NULL, NULL, $13, NULL, $14, $14)
            RETURNING id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                      fact, fact_hash, logical_id, source_ordinal, importance, origin,
                      turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            "#,
        )
        .bind(replacement_id)
        .bind(bot_id)
        .bind(&old.owner_user_id)
        .bind(&old.namespace)
        .bind(tier.as_str())
        .bind(old.visibility_class.as_str())
        .bind(&normalized)
        .bind(&new_hash)
        .bind(&old.logical_id)
        .bind(old.source_ordinal + 1)
        .bind(old.importance)
        .bind(if source == "owner" { "owner" } else { &old.origin })
        .bind(old.ownership_epoch)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        let replaced = row_to_memory_fact(&new_row)?;

        let rev_scope = memory_revision_scope(MemoryScope::Agent, Some(bot_id), &old.owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        let trimmed_reason = reason.map(str::trim).filter(|s| !s.is_empty());
        let mut change = json!({
            "action": "replace",
            "logicalId": old.logical_id,
            "tier": tier.as_str(),
            "previousFact": old.fact,
            "fact": normalized,
            "erased": false,
        });
        if let (Some(reason_str), Some(obj)) = (trimmed_reason, change.as_object_mut()) {
            obj.insert("reason".to_owned(), json!(reason_str));
        }
        let snap_id = record_rolling_snapshot_in_tx(
            &mut tx,
            bot_id,
            source,
            run_id,
            None,
            old.ownership_epoch,
            actor_user_id,
            change,
        )
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "scope": "agent",
                    "revision": new_rev,
                    "source": source,
                    "snapshotId": snap_id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((replaced, snap_id))
    }

    /// Soft-retire an active agent memory fact (preserves history & snapshot recoverability).
    pub async fn retire_memory_fact(
        &self,
        bot_id: Uuid,
        fact_id_or_logical: &str,
        reason: &str,
        source: &str,
        run_id: Option<Uuid>,
        actor_user_id: Option<&str>,
    ) -> Result<(MemoryFact, Uuid), DbError> {
        let mut tx = self.pool.begin().await?;
        lock_bot_memory(&mut tx, bot_id).await?;

        let maybe_uuid = Uuid::parse_str(fact_id_or_logical).ok();
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                   fact, fact_hash, logical_id, source_ordinal, importance, origin,
                   turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND deleted_at IS NULL
              AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(bot_id)
        .bind(maybe_uuid)
        .bind(fact_id_or_logical)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "memory_fact_not_found",
                "Active memory fact not found",
            ))
        })?;
        let fact = row_to_memory_fact(&row)?;

        ensure_pre_mutation_snapshots_in_tx(&mut tx, bot_id, fact.ownership_epoch, source, run_id)
            .await?;

        sqlx::query("UPDATE memory_facts SET deleted_at = now(), updated_at = now() WHERE id = $1")
            .bind(fact.id)
            .execute(&mut *tx)
            .await?;

        let rev_scope =
            memory_revision_scope(MemoryScope::Agent, Some(bot_id), &fact.owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        let change = json!({
            "action": "retire",
            "logicalId": fact.logical_id,
            "tier": fact.tier.as_str(),
            "previousFact": fact.fact,
            "reason": reason,
            "erased": false,
        });
        let snap_id = record_rolling_snapshot_in_tx(
            &mut tx,
            bot_id,
            source,
            run_id,
            None,
            fact.ownership_epoch,
            actor_user_id,
            change,
        )
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "scope": "agent",
                    "revision": new_rev,
                    "source": source,
                    "snapshotId": snap_id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((fact, snap_id))
    }

    /// Permanently delete (`forget` or owner single-fact delete) a memory fact and scrub its text
    /// from EVERY retained snapshot (both `rolling` and `pre_curation`) and `changes` JSONB
    /// in the same transaction (`Spec 005` §2.5 & §6.2).
    pub async fn forget_memory_fact(
        &self,
        bot_id: Uuid,
        fact_id_or_logical: &str,
        source: &str,
        run_id: Option<Uuid>,
        actor_user_id: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_bot_memory(&mut tx, bot_id).await?;

        let maybe_uuid = Uuid::parse_str(fact_id_or_logical).ok();
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, logical_id, tier, ownership_epoch
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(bot_id)
        .bind(maybe_uuid)
        .bind(fact_id_or_logical)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let logical_id: String = row.try_get("logical_id")?;
        let owner_user_id: String = row.try_get("owner_user_id")?;
        let tier: String = row.try_get("tier")?;
        let ownership_epoch: i32 = row.try_get("ownership_epoch")?;

        // Physically delete all versions sharing this logical_id for this bot
        sqlx::query(
            "DELETE FROM memory_facts WHERE bot_id = $1 AND scope = 'agent' AND logical_id = $2",
        )
        .bind(bot_id)
        .bind(&logical_id)
        .execute(&mut *tx)
        .await?;

        // Scrub text from EVERY snapshot (rolling + pre_curation) and their changes
        let snap_rows = sqlx::query(
            "SELECT id, facts, changes FROM memory_snapshots WHERE bot_id = $1 FOR UPDATE",
        )
        .bind(bot_id)
        .fetch_all(&mut *tx)
        .await?;

        for sr in snap_rows {
            let sid: Uuid = sr.try_get("id")?;
            let facts: Value = sr.try_get("facts")?;
            let changes: Value = sr.try_get("changes")?;
            let (new_facts, f_changed) = erase_logical_id_from_snapshot_facts(&facts, &logical_id);
            let (new_changes, c_changed) =
                erase_logical_id_from_snapshot_changes(&changes, &logical_id);
            if f_changed || c_changed {
                sqlx::query("UPDATE memory_snapshots SET facts = $2, changes = $3 WHERE id = $1")
                    .bind(sid)
                    .bind(&new_facts)
                    .bind(&new_changes)
                    .execute(&mut *tx)
                    .await?;
            }
        }

        let rev_scope = memory_revision_scope(MemoryScope::Agent, Some(bot_id), &owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        // Record metadata-only forget entry (zero plaintext!)
        let meta_change = json!({
            "action": "forget",
            "logicalId": logical_id,
            "tier": tier,
            "fact": null,
            "erased": true,
        });
        let snap_id = record_rolling_snapshot_in_tx(
            &mut tx,
            bot_id,
            source,
            run_id,
            None,
            ownership_epoch,
            actor_user_id,
            meta_change,
        )
        .await?;

        // Permanently invalidate frozen prompt snapshots & replay buffers for this bot so the
        // forgotten plaintext can never be resent in any subsequent LLM request (`Spec 004.2` §6.4).
        sqlx::query(
            r#"
            UPDATE context_sessions
            SET compaction_epoch = compaction_epoch + 1,
                prompt_snapshot = (prompt_snapshot - 'prefixFreeze' - 'sectionReceipts' - 'modelReplayLog'),
                updated_at = now()
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "scope": "agent",
                    "revision": new_rev,
                    "source": source,
                    "action": "forget",
                    "snapshotId": snap_id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(logical_id))
    }

    /// Permanently delete a shared `user`-scoped memory fact and invalidate frozen prompt snapshots
    /// & replay logs across ALL bots owned by `owner_user_id` in the same transaction (`Spec 004.2` §6.4).
    pub async fn forget_user_memory_fact(
        &self,
        owner_user_id: &str,
        fact_id_or_logical: &str,
        source: &str,
    ) -> Result<Option<String>, DbError> {
        let mut tx = self.pool.begin().await?;
        let maybe_uuid = Uuid::parse_str(fact_id_or_logical).ok();
        let row = sqlx::query(
            r#"
            SELECT id, logical_id
            FROM memory_facts
            WHERE owner_user_id = $1
              AND scope = 'user'
              AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(owner_user_id)
        .bind(maybe_uuid)
        .bind(fact_id_or_logical)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let logical_id: String = row.try_get("logical_id")?;

        sqlx::query(
            "DELETE FROM memory_facts WHERE owner_user_id = $1 AND scope = 'user' AND logical_id = $2",
        )
        .bind(owner_user_id)
        .bind(&logical_id)
        .execute(&mut *tx)
        .await?;

        let rev_scope = memory_revision_scope(MemoryScope::User, None, owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        // Invalidate frozen snapshots & replay logs across EVERY bot owned by this user so the
        // permanently forgotten shared fact can never be resent in any subsequent LLM request.
        sqlx::query(
            r#"
            UPDATE context_sessions
            SET compaction_epoch = compaction_epoch + 1,
                prompt_snapshot = (prompt_snapshot - 'prefixFreeze' - 'sectionReceipts' - 'modelReplayLog'),
                updated_at = now()
            WHERE bot_id IN (SELECT id FROM bots WHERE owner_user_id = $1)
            "#,
        )
        .bind(owner_user_id)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(owner_user_id.to_owned()),
                payload: json!({
                    "ownerUserId": owner_user_id,
                    "scope": "user",
                    "revision": new_rev,
                    "source": source,
                    "action": "forget",
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(logical_id))
    }

    /// Clear ALL agent memories for a bot AND physically delete ALL snapshots (`Spec 005` §2.5),
    /// while preserving & incrementing `memory_revisions`!
    pub async fn clear_all_bot_memories(
        &self,
        bot_id: Uuid,
        owner_user_id: &str,
    ) -> Result<(u64, i64), DbError> {
        let mut tx = self.pool.begin().await?;
        lock_bot_memory(&mut tx, bot_id).await?;

        let deleted_facts =
            sqlx::query("DELETE FROM memory_facts WHERE bot_id = $1 AND scope = 'agent'")
                .bind(bot_id)
                .execute(&mut *tx)
                .await?
                .rows_affected();

        sqlx::query("DELETE FROM memory_snapshots WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        // Permanently invalidate frozen prompt snapshots & replay buffers for this bot (`Spec 004.2` §6.4).
        sqlx::query(
            r#"
            UPDATE context_sessions
            SET compaction_epoch = compaction_epoch + 1,
                prompt_snapshot = (prompt_snapshot - 'prefixFreeze' - 'sectionReceipts' - 'modelReplayLog'),
                updated_at = now()
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        let rev_scope = memory_revision_scope(MemoryScope::Agent, Some(bot_id), owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "scope": "agent",
                    "revision": new_rev,
                    "action": "clear_all",
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((deleted_facts, new_rev))
    }

    pub async fn list_bot_memories(
        &self,
        bot_id: Uuid,
        include_history: bool,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<MemoryFact>, DbError> {
        let clamped_limit = limit.clamp(1, MAX_OWNER_MEMORIES_LIST) as i64;
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                   fact, fact_hash, logical_id, source_ordinal, importance, origin,
                   turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND ($2::bool OR deleted_at IS NULL)
            ORDER BY created_at DESC, id DESC
            LIMIT $3 OFFSET $4
            "#,
        )
        .bind(bot_id)
        .bind(include_history)
        .bind(clamped_limit)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_memory_fact).collect()
    }

    /// Count agent-scoped memories for `bot_id`.
    pub async fn count_bot_memories(
        &self,
        bot_id: Uuid,
        include_history: bool,
    ) -> Result<i64, DbError> {
        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND ($2::bool OR deleted_at IS NULL)
            "#,
        )
        .bind(bot_id)
        .bind(include_history)
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    /// Look up the `origin` of an active agent memory fact by UUID or `logical_id`.
    pub async fn get_active_fact_origin(
        &self,
        bot_id: Uuid,
        fact_id_or_logical: &str,
    ) -> Result<Option<String>, DbError> {
        let maybe_uuid = Uuid::parse_str(fact_id_or_logical).ok();
        let origin: Option<String> = sqlx::query_scalar(
            r#"
            SELECT origin
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND deleted_at IS NULL
              AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(maybe_uuid)
        .bind(fact_id_or_logical)
        .fetch_optional(&self.pool)
        .await?;
        Ok(origin)
    }

    /// Resolve the UUID of an active agent memory fact by UUID or `logical_id`.
    pub async fn find_active_fact_id(
        &self,
        bot_id: Uuid,
        fact_id_or_logical: &str,
    ) -> Result<Option<Uuid>, DbError> {
        let maybe_uuid = Uuid::parse_str(fact_id_or_logical).ok();
        let id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM memory_facts
            WHERE bot_id = $1
              AND scope = 'agent'
              AND deleted_at IS NULL
              AND ($2::uuid IS NOT NULL AND id = $2 OR logical_id = $3)
            ORDER BY created_at DESC, id DESC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(maybe_uuid)
        .bind(fact_id_or_logical)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id)
    }

    /// List active shared `user`-scoped memories for `owner_user_id`, newest first,
    /// along with the optional originating bot name when known.
    pub async fn list_user_memories(
        &self,
        owner_user_id: &str,
        limit: usize,
    ) -> Result<Vec<(MemoryFact, Option<String>)>, DbError> {
        let clamped_limit = limit.clamp(1, MAX_OWNER_MEMORIES_LIST) as i64;
        let rows = sqlx::query(
            r#"
            SELECT mf.id, mf.bot_id, mf.owner_user_id, mf.namespace, mf.scope, mf.tier,
                   mf.visibility_class, mf.fact, mf.fact_hash, mf.logical_id, mf.source_ordinal,
                   mf.importance, mf.origin, mf.turn_id, mf.source_outcome_id,
                   mf.ownership_epoch, mf.deleted_at, mf.created_at, mf.updated_at,
                   b.name AS via_bot_name
            FROM memory_facts mf
            LEFT JOIN bots b ON b.id = mf.bot_id
            WHERE mf.owner_user_id = $1
              AND mf.scope = 'user'
              AND mf.deleted_at IS NULL
            ORDER BY mf.created_at DESC, mf.id DESC
            LIMIT $2
            "#,
        )
        .bind(owner_user_id)
        .bind(clamped_limit)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let fact = row_to_memory_fact(row)?;
            let via: Option<String> = row.try_get("via_bot_name")?;
            out.push((fact, via));
        }
        Ok(out)
    }

    /// Paginated `ListMemory` tool query (reverse chronological, `limit <= 50`).
    pub async fn list_memory_page(
        &self,
        bot_id: Uuid,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<MemoryFact>, DbError> {
        let page_limit = limit.clamp(1, MAX_LIST_MEMORY_PAGE_LIMIT);
        self.list_bot_memories(bot_id, false, page_limit, offset)
            .await
    }

    /// Recall memories matching `query` (optionally including retired/replaced history).
    pub async fn recall_memories(
        &self,
        bot_id: Option<Uuid>,
        owner_user_id: &str,
        scope: MemoryScope,
        query: &str,
        include_history: bool,
        limit: usize,
    ) -> Result<Vec<MemoryFact>, DbError> {
        let pattern = format!("%{}%", query.trim().to_lowercase());
        let clamped = limit.clamp(1, 50) as i64;
        let rows = if scope == MemoryScope::Agent {
            sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                       fact, fact_hash, logical_id, source_ordinal, importance, origin,
                       turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
                FROM memory_facts
                WHERE bot_id = $1
                  AND scope = 'agent'
                  AND ($2::bool OR deleted_at IS NULL)
                  AND ($3 = '%%' OR lower(fact) LIKE $3)
                ORDER BY deleted_at NULLS FIRST, importance DESC, updated_at DESC
                LIMIT $4
                "#,
            )
            .bind(bot_id)
            .bind(include_history)
            .bind(&pattern)
            .bind(clamped)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                       fact, fact_hash, logical_id, source_ordinal, importance, origin,
                       turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
                FROM memory_facts
                WHERE owner_user_id = $1
                  AND scope = 'user'
                  AND ($2::bool OR deleted_at IS NULL)
                  AND ($3 = '%%' OR lower(fact) LIKE $3)
                ORDER BY deleted_at NULLS FIRST, importance DESC, updated_at DESC
                LIMIT $4
                "#,
            )
            .bind(owner_user_id)
            .bind(include_history)
            .bind(&pattern)
            .bind(clamped)
            .fetch_all(&self.pool)
            .await?
        };
        rows.iter().map(row_to_memory_fact).collect()
    }

    pub async fn get_memory_revision(&self, scope_key: &str) -> Result<i64, DbError> {
        let rev: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM memory_revisions WHERE scope = $1")
                .bind(scope_key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(rev.unwrap_or(0))
    }

    pub async fn list_memory_snapshots(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<MemorySnapshot>, DbError> {
        let cutoff = Utc::now() - Duration::days(PRE_CURATION_SNAPSHOT_RETENTION_DAYS);
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                   actor_user_id, fact_count, facts, changes, created_at
            FROM memory_snapshots
            WHERE bot_id = $1
              AND (kind = 'rolling' OR (kind = 'pre_curation' AND created_at >= $2))
            ORDER BY seq DESC
            "#,
        )
        .bind(bot_id)
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_snapshot).collect()
    }

    pub async fn get_memory_snapshot(
        &self,
        bot_id: Uuid,
        snapshot_id: Uuid,
    ) -> Result<Option<MemorySnapshot>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                   actor_user_id, fact_count, facts, changes, created_at
            FROM memory_snapshots
            WHERE bot_id = $1 AND id = $2
            "#,
        )
        .bind(bot_id)
        .bind(snapshot_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_snapshot).transpose()
    }

    /// Restore active agent memory facts from a retained snapshot (`pre_curation` must be within 7 days).
    pub async fn restore_memory_snapshot(
        &self,
        bot_id: Uuid,
        owner_user_id: &str,
        snapshot_id: Uuid,
        actor_user_id: &str,
    ) -> Result<MemorySnapshot, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_bot_memory(&mut tx, bot_id).await?;

        let snap_row = sqlx::query(
            r#"
            SELECT id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                   actor_user_id, fact_count, facts, changes, created_at
            FROM memory_snapshots
            WHERE bot_id = $1 AND id = $2
            FOR UPDATE
            "#,
        )
        .bind(bot_id)
        .bind(snapshot_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "memory_snapshot_not_found",
                "Memory snapshot not found",
            ))
        })?;
        let target_snap = row_to_snapshot(&snap_row)?;

        if target_snap.kind == "pre_curation"
            && target_snap.created_at
                < Utc::now() - Duration::days(PRE_CURATION_SNAPSHOT_RETENTION_DAYS)
        {
            return Err(DbError::Core(CoreError::conflict(
                "memory_snapshot_expired",
                "Pre-curation snapshot has exceeded its 7-day retention window and cannot be restored",
            )));
        }

        // Soft-retire all current active facts
        sqlx::query(
            "UPDATE memory_facts SET deleted_at = now(), updated_at = now() WHERE bot_id = $1 AND scope = 'agent' AND deleted_at IS NULL",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        let namespace = format!("bot:{bot_id}");
        let now = Utc::now();
        let mut ordinal = 1i32;

        if let Some(arr) = target_snap.facts.as_array() {
            for entry in arr {
                if entry
                    .get("erased")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let Some(fact_text) = entry.get("fact").and_then(Value::as_str) else {
                    continue;
                };
                if fact_text.trim().is_empty() {
                    continue;
                }
                let logical_id = entry
                    .get("logicalId")
                    .and_then(Value::as_str)
                    .unwrap_or("restored")
                    .to_owned();
                let tier = entry
                    .get("tier")
                    .and_then(Value::as_str)
                    .unwrap_or("profile");
                let visibility = entry
                    .get("visibilityClass")
                    .and_then(Value::as_str)
                    .unwrap_or("personal_private");
                let origin = entry
                    .get("origin")
                    .and_then(Value::as_str)
                    .unwrap_or("owner");
                let fact_hash = compute_memory_fact_hash(fact_text);

                sqlx::query(
                    r#"
                    INSERT INTO memory_facts (
                        id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                        fact, fact_hash, logical_id, source_ordinal, importance, origin,
                        turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
                    )
                    VALUES ($1, $2, $3, $4, 'agent', $5, $6, $7, $8, $9, $10, 0.5, $11, NULL, NULL, $12, NULL, $13, $13)
                    "#,
                )
                .bind(new_uuid_v7())
                .bind(bot_id)
                .bind(owner_user_id)
                .bind(&namespace)
                .bind(tier)
                .bind(visibility)
                .bind(fact_text)
                .bind(&fact_hash)
                .bind(&logical_id)
                .bind(ordinal)
                .bind(origin)
                .bind(target_snap.ownership_epoch)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                ordinal += 1;
            }
        }

        let rev_scope = memory_revision_scope(MemoryScope::Agent, Some(bot_id), owner_user_id);
        let new_rev = bump_memory_revision_in_tx(&mut tx, &rev_scope).await?;

        let change = json!({
            "action": "restore",
            "logicalId": format!("snapshot:{}", target_snap.seq),
            "tier": "profile",
            "restoredFromSeq": target_snap.seq,
            "erased": false,
        });
        let new_snap_id = record_rolling_snapshot_in_tx(
            &mut tx,
            bot_id,
            "owner",
            None,
            Some(target_snap.seq),
            target_snap.ownership_epoch,
            Some(actor_user_id),
            change,
        )
        .await?;

        let restored_row = sqlx::query(
            r#"
            SELECT id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                   actor_user_id, fact_count, facts, changes, created_at
            FROM memory_snapshots WHERE id = $1
            "#,
        )
        .bind(new_snap_id)
        .fetch_one(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "scope": "agent",
                    "revision": new_rev,
                    "action": "restore",
                    "snapshotId": new_snap_id,
                    "restoredFromSeq": target_snap.seq,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        row_to_snapshot(&restored_row)
    }

    // ------------------------------------------------------------------------
    // Daily Memory Curation Config & Atomic Lease
    // ------------------------------------------------------------------------

    pub async fn get_or_default_curation(&self, bot_id: Uuid) -> Result<MemoryCuration, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO memory_curations (bot_id, enabled, schedule_time, created_at, updated_at)
            VALUES ($1, true, '03:00', now(), now())
            ON CONFLICT (bot_id) DO NOTHING
            "#,
        )
        .bind(bot_id)
        .execute(&self.pool)
        .await?;
        let _ = row;

        let fetched = sqlx::query(
            r#"
            SELECT bot_id, enabled, schedule_time, next_run_at, active_run_id, lease_owner_id,
                   lease_expires_at, last_run_id, last_run_at, last_status, last_skip_reason,
                   last_error, apply_mode, dream_message_cursor, pending_review_run_id,
                   created_at, updated_at
            FROM memory_curations
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .fetch_one(&self.pool)
        .await?;
        row_to_curation(&fetched)
    }

    pub async fn update_curation_config(
        &self,
        bot_id: Uuid,
        enabled: Option<bool>,
        schedule_time: Option<&str>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<MemoryCuration, DbError> {
        let current = self.get_or_default_curation(bot_id).await?;
        let new_enabled = enabled.unwrap_or(current.enabled);
        let new_time = schedule_time
            .map(str::to_owned)
            .or(current.schedule_time)
            .or_else(|| Some("03:00".to_owned()));

        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE memory_curations
            SET enabled = $2,
                schedule_time = $3,
                next_run_at = CASE WHEN $2 THEN COALESCE($4, next_run_at) ELSE NULL END,
                updated_at = now()
            WHERE bot_id = $1
            RETURNING bot_id, enabled, schedule_time, next_run_at, active_run_id, lease_owner_id,
                      lease_expires_at, last_run_id, last_run_at, last_status, last_skip_reason,
                      last_error, apply_mode, dream_message_cursor, pending_review_run_id,
                      created_at, updated_at
            "#,
        )
        .bind(bot_id)
        .bind(new_enabled)
        .bind(&new_time)
        .bind(next_run_at)
        .fetch_one(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CURATION_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "enabled": new_enabled,
                    "scheduleTime": new_time,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        row_to_curation(&row)
    }

    /// Atomically claim the daily memory curation lease for `bot_id`. Returns `None` if already leased.
    pub async fn claim_curation_lease(
        &self,
        bot_id: Uuid,
        lease_owner_id: &str,
        lease_secs: i64,
        run_id: Uuid,
    ) -> Result<Option<MemoryCuration>, DbError> {
        let _ = self.get_or_default_curation(bot_id).await?;
        let secs = lease_secs.max(30) as f64;
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE memory_curations
            SET lease_owner_id = $2,
                lease_expires_at = now() + make_interval(secs => $3),
                active_run_id = $4,
                updated_at = now()
            WHERE bot_id = $1
              AND (lease_owner_id IS NULL OR lease_expires_at < now())
            RETURNING bot_id, enabled, schedule_time, next_run_at, active_run_id, lease_owner_id,
                      lease_expires_at, last_run_id, last_run_at, last_status, last_skip_reason,
                      last_error, apply_mode, dream_message_cursor, pending_review_run_id,
                      created_at, updated_at
            "#,
        )
        .bind(bot_id)
        .bind(lease_owner_id)
        .bind(secs)
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?;
        if row.is_some() {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::MEMORY_CURATION_CHANGED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "status": "running",
                        "activeRunId": run_id,
                    }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        row.as_ref().map(row_to_curation).transpose()
    }

    /// Finish a curation attempt (completed / partial / skipped / failed) and release the lease.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_curation_run(
        &self,
        bot_id: Uuid,
        lease_owner_id: &str,
        run_id: Uuid,
        status: &str,
        skip_reason: Option<&str>,
        error: Option<&str>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let affected = sqlx::query(
            r#"
            UPDATE memory_curations
            SET active_run_id = NULL,
                lease_owner_id = NULL,
                lease_expires_at = NULL,
                last_run_id = $3,
                last_run_at = now(),
                last_status = $4,
                last_skip_reason = $5,
                last_error = $6,
                next_run_at = COALESCE($7, next_run_at),
                updated_at = now()
            WHERE bot_id = $1
              AND lease_owner_id = $2
            "#,
        )
        .bind(bot_id)
        .bind(lease_owner_id)
        .bind(run_id)
        .bind(status)
        .bind(skip_reason)
        .bind(error)
        .bind(next_run_at)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if affected == 1 {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::MEMORY_CURATION_CHANGED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "status": status,
                        "skipReason": skip_reason,
                    }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(affected == 1)
    }

    /// Release a curation lease without fabricating completion or advancing `last_run_at`
    /// when no `BotRunExecutor` is configured yet (`P0-1`).
    pub async fn release_curation_lease_deferred(
        &self,
        bot_id: Uuid,
        lease_owner_id: &str,
        reason: &str,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let affected = sqlx::query(
            r#"
            UPDATE memory_curations
            SET active_run_id = NULL,
                lease_owner_id = NULL,
                lease_expires_at = NULL,
                last_status = 'deferred',
                last_skip_reason = $3,
                updated_at = now()
            WHERE bot_id = $1
              AND lease_owner_id = $2
            "#,
        )
        .bind(bot_id)
        .bind(lease_owner_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if affected == 1 {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::MEMORY_CURATION_CHANGED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "status": "deferred",
                        "skipReason": reason,
                    }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(affected == 1)
    }

    /// Atomically inspect and clear `bots.preferences.instructionsUpdatePending` when injecting
    /// `<instructions_update>` into the next turn's prompt (`P1-9`).
    pub async fn consume_instructions_update_pending(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<String>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row =
            sqlx::query("SELECT instructions, preferences FROM bots WHERE id = $1 FOR UPDATE")
                .bind(bot_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let instructions: String = r.try_get("instructions")?;
        let mut prefs: Value = r.try_get("preferences")?;
        let pending = prefs
            .get("instructionsUpdatePending")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !pending {
            tx.commit().await?;
            return Ok(None);
        }
        if let Some(obj) = prefs.as_object_mut() {
            obj.insert("instructionsUpdatePending".to_owned(), Value::Bool(false));
        }
        sqlx::query("UPDATE bots SET preferences = $2, updated_at = now() WHERE id = $1")
            .bind(bot_id)
            .bind(&prefs)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(instructions))
    }

    pub async fn list_due_curations(&self) -> Result<Vec<Uuid>, DbError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT mc.bot_id
            FROM memory_curations mc
            INNER JOIN bots b ON b.id = mc.bot_id
            WHERE mc.enabled = true
              AND b.status = 'active'
              AND b.enterprise_lifecycle = 'active'
              AND mc.next_run_at IS NOT NULL
              AND mc.next_run_at <= now()
              AND (mc.lease_owner_id IS NULL OR mc.lease_expires_at < now())
            LIMIT 20
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }
}

pub fn memory_revision_scope(
    scope: MemoryScope,
    bot_id: Option<Uuid>,
    owner_user_id: &str,
) -> String {
    match scope {
        MemoryScope::Agent => format!("agent:{}", bot_id.unwrap_or_default()),
        MemoryScope::User => format!("user:{owner_user_id}"),
    }
}

async fn lock_bot_memory(tx: &mut Transaction<'_, Postgres>, bot_id: Uuid) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(MEMORY_ADVISORY_LOCK_NS)
        .bind(uuid_lock_key(bot_id))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn bump_memory_revision_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope_key: &str,
) -> Result<i64, DbError> {
    let rev: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO memory_revisions (scope, revision, updated_at)
        VALUES ($1, 1, now())
        ON CONFLICT (scope) DO UPDATE SET
            revision = memory_revisions.revision + 1,
            updated_at = now()
        RETURNING revision
        "#,
    )
    .bind(scope_key)
    .fetch_one(&mut **tx)
    .await?;
    Ok(rev)
}

async fn load_active_facts_snapshot_json(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
) -> Result<(i32, Value), DbError> {
    let rows = sqlx::query(
        r#"
        SELECT logical_id, tier, visibility_class, origin, fact, fact_hash
        FROM memory_facts
        WHERE bot_id = $1 AND scope = 'agent' AND deleted_at IS NULL
        ORDER BY source_ordinal ASC, created_at ASC, id ASC
        "#,
    )
    .bind(bot_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let logical_id: String = r.try_get("logical_id")?;
        let tier: String = r.try_get("tier")?;
        let visibility_class: String = r.try_get("visibility_class")?;
        let origin: String = r.try_get("origin")?;
        let fact: String = r.try_get("fact")?;
        let fact_hash: String = r.try_get("fact_hash")?;
        items.push(snapshot_fact_entry(
            &logical_id,
            &tier,
            &visibility_class,
            &origin,
            &fact,
            &fact_hash,
        ));
    }
    Ok((items.len() as i32, Value::Array(items)))
}

async fn next_snapshot_seq(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
) -> Result<i64, DbError> {
    let seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM memory_snapshots WHERE bot_id = $1",
    )
    .bind(bot_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(seq)
}

/// Before applying the mutation:
/// 1. If no `rolling` snapshot exists yet and the bot already has active facts, capture a `baseline` snapshot.
/// 2. If `source == "curation"` and no `pre_curation` snapshot exists for this `run_id`, capture one
///    (retained for 7 days outside the 30-rolling quota).
async fn ensure_pre_mutation_snapshots_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
    ownership_epoch: i32,
    source: &str,
    run_id: Option<Uuid>,
) -> Result<(), DbError> {
    let rolling_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM memory_snapshots WHERE bot_id = $1 AND kind = 'rolling'",
    )
    .bind(bot_id)
    .fetch_one(&mut **tx)
    .await?;

    if rolling_count == 0 {
        let (cnt, facts_json) = load_active_facts_snapshot_json(tx, bot_id).await?;
        if cnt > 0 {
            let seq = next_snapshot_seq(tx, bot_id).await?;
            sqlx::query(
                r#"
                INSERT INTO memory_snapshots (
                    id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                    actor_user_id, fact_count, facts, changes, created_at
                )
                VALUES ($1, $2, $3, 'rolling', 'baseline', NULL, NULL, $4, NULL, $5, $6, '[]'::jsonb, now())
                "#,
            )
            .bind(new_uuid_v7())
            .bind(bot_id)
            .bind(seq)
            .bind(ownership_epoch)
            .bind(cnt)
            .bind(&facts_json)
            .execute(&mut **tx)
            .await?;
        }
    }

    if source == "curation" {
        let has_pre_curation: bool = match run_id {
            Some(rid) => {
                sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM memory_snapshots WHERE bot_id = $1 AND kind = 'pre_curation' AND run_id = $2)",
                )
                .bind(bot_id)
                .bind(rid)
                .fetch_one(&mut **tx)
                .await?
            }
            None => false,
        };
        if !has_pre_curation {
            let (cnt, facts_json) = load_active_facts_snapshot_json(tx, bot_id).await?;
            let seq = next_snapshot_seq(tx, bot_id).await?;
            sqlx::query(
                r#"
                INSERT INTO memory_snapshots (
                    id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
                    actor_user_id, fact_count, facts, changes, created_at
                )
                VALUES ($1, $2, $3, 'pre_curation', 'curation', $4, NULL, $5, NULL, $6, $7, '[]'::jsonb, now())
                "#,
            )
            .bind(new_uuid_v7())
            .bind(bot_id)
            .bind(seq)
            .bind(run_id)
            .bind(ownership_epoch)
            .bind(cnt)
            .bind(&facts_json)
            .execute(&mut **tx)
            .await?;
        }
    }

    Ok(())
}

/// Record or merge a `rolling` memory snapshot:
/// - Same `(run_id, source)` merges changes into the latest snapshot and advances its `seq`.
/// - Prunes `rolling` snapshots to `MAX_ROLLING_MEMORY_SNAPSHOTS` (30) WITHOUT touching `pre_curation`.
#[allow(clippy::too_many_arguments)]
async fn record_rolling_snapshot_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
    source: &str,
    run_id: Option<Uuid>,
    restored_from_seq: Option<i64>,
    ownership_epoch: i32,
    actor_user_id: Option<&str>,
    change_entry: Value,
) -> Result<Uuid, DbError> {
    let (fact_count, facts_json) = load_active_facts_snapshot_json(tx, bot_id).await?;
    let next_seq = next_snapshot_seq(tx, bot_id).await?;

    // Merge if same (run_id, source) rolling snapshot already exists
    if let Some(rid) = run_id {
        let existing = sqlx::query(
            r#"
            SELECT id, changes FROM memory_snapshots
            WHERE bot_id = $1 AND kind = 'rolling' AND run_id = $2 AND source = $3
            ORDER BY seq DESC LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(bot_id)
        .bind(rid)
        .bind(source)
        .fetch_optional(&mut **tx)
        .await?;

        if let Some(row) = existing {
            let sid: Uuid = row.try_get("id")?;
            let mut changes: Vec<Value> = row
                .try_get::<Value, _>("changes")?
                .as_array()
                .cloned()
                .unwrap_or_default();
            changes.push(change_entry);
            sqlx::query(
                r#"
                UPDATE memory_snapshots
                SET seq = $2,
                    fact_count = $3,
                    facts = $4,
                    changes = $5,
                    created_at = now()
                WHERE id = $1
                "#,
            )
            .bind(sid)
            .bind(next_seq)
            .bind(fact_count)
            .bind(&facts_json)
            .bind(Value::Array(changes))
            .execute(&mut **tx)
            .await?;
            return Ok(sid);
        }
    }

    let snap_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO memory_snapshots (
            id, bot_id, seq, kind, source, run_id, restored_from_seq, ownership_epoch,
            actor_user_id, fact_count, facts, changes, created_at
        )
        VALUES ($1, $2, $3, 'rolling', $4, $5, $6, $7, $8, $9, $10, $11, now())
        "#,
    )
    .bind(snap_id)
    .bind(bot_id)
    .bind(next_seq)
    .bind(source)
    .bind(run_id)
    .bind(restored_from_seq)
    .bind(ownership_epoch)
    .bind(actor_user_id)
    .bind(fact_count)
    .bind(&facts_json)
    .bind(Value::Array(vec![change_entry]))
    .execute(&mut **tx)
    .await?;

    // Prune rolling snapshots to latest 30 (never deletes pre_curation)
    sqlx::query(
        r#"
        DELETE FROM memory_snapshots
        WHERE bot_id = $1
          AND kind = 'rolling'
          AND id NOT IN (
              SELECT id FROM memory_snapshots
              WHERE bot_id = $1 AND kind = 'rolling'
              ORDER BY seq DESC
              LIMIT $2
          )
        "#,
    )
    .bind(bot_id)
    .bind(MAX_ROLLING_MEMORY_SNAPSHOTS as i64)
    .execute(&mut **tx)
    .await?;

    // Prune expired pre_curation snapshots older than 7 days
    let expired_cutoff = Utc::now() - Duration::days(PRE_CURATION_SNAPSHOT_RETENTION_DAYS);
    sqlx::query(
        "DELETE FROM memory_snapshots WHERE bot_id = $1 AND kind = 'pre_curation' AND created_at < $2",
    )
    .bind(bot_id)
    .bind(expired_cutoff)
    .execute(&mut **tx)
    .await?;

    Ok(snap_id)
}

fn row_to_identity_rev(r: &sqlx::postgres::PgRow) -> Result<BotIdentityRevision, DbError> {
    Ok(BotIdentityRevision {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        ownership_epoch: r.try_get("ownership_epoch")?,
        content: r.try_get("content")?,
        source: r.try_get("source")?,
        run_id: r.try_get("run_id")?,
        restored_from_id: r.try_get("restored_from_id")?,
        actor_user_id: r.try_get("actor_user_id")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_memory_fact(r: &sqlx::postgres::PgRow) -> Result<MemoryFact, DbError> {
    Ok(MemoryFact {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        namespace: r.try_get("namespace")?,
        scope: r.try_get::<String, _>("scope")?.parse()?,
        tier: r.try_get::<String, _>("tier")?.parse()?,
        visibility_class: r.try_get::<String, _>("visibility_class")?.parse()?,
        fact: r.try_get("fact")?,
        fact_hash: r.try_get("fact_hash")?,
        logical_id: r.try_get("logical_id")?,
        source_ordinal: r.try_get("source_ordinal")?,
        importance: r.try_get("importance")?,
        origin: r.try_get("origin")?,
        turn_id: r.try_get("turn_id")?,
        source_outcome_id: r.try_get("source_outcome_id")?,
        ownership_epoch: r.try_get("ownership_epoch")?,
        deleted_at: r.try_get("deleted_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_snapshot(r: &sqlx::postgres::PgRow) -> Result<MemorySnapshot, DbError> {
    Ok(MemorySnapshot {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        seq: r.try_get("seq")?,
        kind: r.try_get("kind")?,
        source: r.try_get("source")?,
        run_id: r.try_get("run_id")?,
        restored_from_seq: r.try_get("restored_from_seq")?,
        ownership_epoch: r.try_get("ownership_epoch")?,
        actor_user_id: r.try_get("actor_user_id")?,
        fact_count: r.try_get("fact_count")?,
        facts: r.try_get("facts")?,
        changes: r.try_get("changes")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_curation(r: &sqlx::postgres::PgRow) -> Result<MemoryCuration, DbError> {
    Ok(MemoryCuration {
        bot_id: r.try_get("bot_id")?,
        enabled: r.try_get("enabled")?,
        schedule_time: r.try_get("schedule_time")?,
        next_run_at: r.try_get("next_run_at")?,
        active_run_id: r.try_get("active_run_id")?,
        lease_owner_id: r.try_get("lease_owner_id")?,
        lease_expires_at: r.try_get("lease_expires_at")?,
        last_run_id: r.try_get("last_run_id")?,
        last_run_at: r.try_get("last_run_at")?,
        last_status: r.try_get("last_status")?,
        last_skip_reason: r.try_get("last_skip_reason")?,
        last_error: r.try_get("last_error")?,
        apply_mode: r.try_get("apply_mode")?,
        dream_message_cursor: r.try_get("dream_message_cursor")?,
        pending_review_run_id: r.try_get("pending_review_run_id")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
