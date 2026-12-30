//! Spec 005 Chat, Context Compaction, Advisory-Locked Question Card Lifecycle,
//! User Form Receipts, Process Secrets, and Plugin Place Reference Index repository (`FP-028`, `FP-030`, `FP-031`, `FP-032`).

use std::collections::BTreeMap;

use botseat_core::OwnershipGuard;
use botseat_core::chat::{
    CompactionEntry, PlaceReferenceIndex, QuestionCardState, QuestionDismissalReason,
    UserFormReceipt, evaluate_question_dismiss, evaluate_question_response,
    extract_place_references_from_plugin_json,
};
use botseat_core::enums::{
    ChannelKind, ContextContinuity, EnterpriseLifecycle, JobQueueName, MessageSenderKind,
    MessageStatus,
};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Channel, ChannelMessage, ContextSession, EnqueueJob, NewEvent};
use botseat_core::subagent::normalize_side_chat_title;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::queue::JobQueueRepo;

const CHANNEL_ADVISORY_LOCK_NS: i32 = 742_305;

fn channel_lock_key(channel_id: Uuid) -> i32 {
    let b = channel_id.as_bytes();
    i32::from_be_bytes([b[12], b[13], b[14], b[15]])
}

// Serialize message publication with a concurrent user stop.
async fn check_source_run(
    tx: &mut Transaction<'_, Postgres>,
    source: Option<Uuid>,
) -> Result<(), DbError> {
    if let Some(id) = source
        && sqlx::query_scalar::<_, bool>(
            "SELECT status = 'cancelled' FROM runs WHERE id = $1 FOR SHARE",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
            == Some(true)
    {
        return Err(DbError::Core(CoreError::conflict(
            "run_cancelled",
            "Run was cancelled",
        )));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Spec005ChatRepo {
    pool: PgPool,
}

#[derive(Debug, Clone)]
pub struct SendMessageResult {
    pub message: ChannelMessage,
    pub was_duplicate: bool,
    pub dismissed_question_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
pub struct QuestionActionResult {
    pub message: ChannelMessage,
    pub transitioned: bool,
    pub should_wake_bot: bool,
}

#[derive(Debug, Clone)]
pub struct CancelledChannelRun {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub target_computer_id: Option<Uuid>,
    pub was_running: bool,
}

#[derive(Debug, Clone)]
pub struct ClearChannelHistoryOutcome {
    pub channel_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub deleted_messages: u64,
    pub reset_context_sessions: u64,
    pub cancelled_runs: Vec<CancelledChannelRun>,
}

/// Bounded message text carried in `channel.message.created` events so clients can update
/// sidebar previews without refetching the transcript.
fn event_content_preview(content: &str) -> String {
    const MAX_CHARS: usize = 280;
    if content.chars().count() <= MAX_CHARS {
        content.to_owned()
    } else {
        content.chars().take(MAX_CHARS).collect()
    }
}

impl Spec005ChatRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // Context Sessions & Compaction (`FP-028`)
    // ------------------------------------------------------------------------

    pub async fn get_or_create_context_session(
        &self,
        bot_id: Uuid,
        scope: &str,
        scope_id: &str,
    ) -> Result<ContextSession, DbError> {
        if let Some(row) = sqlx::query(
            r#"
            SELECT id, bot_id, scope, scope_id, continuity, runtime_session_id, runtime_session_path,
                   inference_provider, inference_model, compaction_epoch, last_archive_id,
                   prompt_snapshot, compactions, file_states, created_at, updated_at
            FROM context_sessions
            WHERE bot_id = $1 AND scope = $2 AND scope_id = $3
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(scope)
        .bind(scope_id)
        .fetch_optional(&self.pool)
        .await?
        {
            return row_to_context_session(&row);
        }

        let mut tx = self.pool.begin().await?;
        let lock_key = format!("ctx_session:{bot_id}:{scope}:{scope_id}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&lock_key)
            .execute(&mut *tx)
            .await?;

        if let Some(row) = sqlx::query(
            r#"
            SELECT id, bot_id, scope, scope_id, continuity, runtime_session_id, runtime_session_path,
                   inference_provider, inference_model, compaction_epoch, last_archive_id,
                   prompt_snapshot, compactions, file_states, created_at, updated_at
            FROM context_sessions
            WHERE bot_id = $1 AND scope = $2 AND scope_id = $3
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(scope)
        .bind(scope_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.commit().await?;
            return row_to_context_session(&row);
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO context_sessions (
                id, bot_id, scope, scope_id, continuity, compaction_epoch,
                prompt_snapshot, compactions, file_states, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, 'empty', 0, '{}'::jsonb, '[]'::jsonb, '{}'::jsonb, now(), now())
            RETURNING id, bot_id, scope, scope_id, continuity, runtime_session_id, runtime_session_path,
                      inference_provider, inference_model, compaction_epoch, last_archive_id,
                      prompt_snapshot, compactions, file_states, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(bot_id)
        .bind(scope)
        .bind(scope_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_context_session(&row)
    }

    /// Conditionally persist updated `prompt_snapshot` ONLY when the session is still at
    /// `expected_epoch`, preventing cancelled or late turns from overwriting a newer Epoch
    /// or a permanent-forget invalidation (`Spec 004.2` §4.2).
    pub async fn update_context_session_prompt_snapshot_if_epoch(
        &self,
        session_id: Uuid,
        expected_epoch: i32,
        merged_snapshot: &Value,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query(
            r#"
            UPDATE context_sessions
            SET prompt_snapshot = $3,
                updated_at = now()
            WHERE id = $1 AND compaction_epoch = $2
            "#,
        )
        .bind(session_id)
        .bind(expected_epoch)
        .bind(merged_snapshot)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected == 1)
    }

    /// Atomically persist a context compaction archive: appends to `context_sessions.compactions`,
    /// bumps `compaction_epoch`, refreshes `prompt_snapshot` + `continuity`, and records
    /// `run_items(kind = 'compaction')` without modifying `channel_messages`.
    pub async fn record_compaction(
        &self,
        session_id: Uuid,
        run_id: Option<Uuid>,
        entry: &CompactionEntry,
        prompt_snapshot: &Value,
        continuity: ContextContinuity,
    ) -> Result<ContextSession, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT compaction_epoch, compactions
            FROM context_sessions
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "context_session_not_found",
                "Context session not found",
            ))
        })?;

        let cur_epoch: i32 = row.try_get("compaction_epoch")?;
        let mut compactions: Vec<Value> = row
            .try_get::<Value, _>("compactions")?
            .as_array()
            .cloned()
            .unwrap_or_default();

        let next_epoch = cur_epoch + 1;
        let mut entry_val = serde_json::to_value(entry).unwrap_or_else(|_| json!({}));
        if let Some(obj) = entry_val.as_object_mut() {
            obj.insert("epoch".to_owned(), json!(next_epoch));
        }
        compactions.push(entry_val.clone());

        let updated = sqlx::query(
            r#"
            UPDATE context_sessions
            SET compaction_epoch = $2,
                last_archive_id = $3,
                continuity = $4,
                prompt_snapshot = $5,
                compactions = $6,
                updated_at = now()
            WHERE id = $1
            RETURNING id, bot_id, scope, scope_id, continuity, runtime_session_id, runtime_session_path,
                      inference_provider, inference_model, compaction_epoch, last_archive_id,
                      prompt_snapshot, compactions, file_states, created_at, updated_at
            "#,
        )
        .bind(session_id)
        .bind(next_epoch)
        .bind(&entry.archive_id)
        .bind(continuity.as_str())
        .bind(prompt_snapshot)
        .bind(Value::Array(compactions))
        .fetch_one(&mut *tx)
        .await?;

        if let Some(rid) = run_id {
            let next_seq: i32 = sqlx::query_scalar(
                "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_items WHERE run_id = $1",
            )
            .bind(rid)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                INSERT INTO run_items (id, run_id, sequence, kind, status, payload, created_at, updated_at)
                VALUES ($1, $2, $3, 'compaction', 'completed', $4, now(), now())
                "#,
            )
            .bind(new_uuid_v7())
            .bind(rid)
            .bind(next_seq)
            .bind(&entry_val)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        row_to_context_session(&updated)
    }

    /// Atomically clear all conversation messages, rounds, notifications, read cursors, active
    /// runs/jobs, and reset context sessions for a channel while preserving the channel itself,
    /// long-term memory facts, todos, skills, routines, and library files.
    pub async fn clear_channel_history(
        &self,
        channel_id: Uuid,
        bot_id: Option<Uuid>,
    ) -> Result<Option<ClearChannelHistoryOutcome>, DbError> {
        let mut tx = self.pool.begin().await?;

        // Serialize against concurrent message sends and stop operations on this channel.
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(CHANNEL_ADVISORY_LOCK_NS)
            .bind(channel_lock_key(channel_id))
            .execute(&mut *tx)
            .await?;

        let channel_exists: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM channels WHERE id = $1 FOR UPDATE")
                .bind(channel_id)
                .fetch_optional(&mut *tx)
                .await?;
        if channel_exists.is_none() {
            return Ok(None);
        }

        let now = Utc::now();

        // 1. Fence queued/running runs tied to this channel so in-flight agent writes are rejected.
        let active_run_rows = sqlx::query(
            r#"
            SELECT id, bot_id, target_computer_id, status
            FROM runs
            WHERE channel_id = $1
              AND status IN ('queued', 'running')
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut cancelled_runs = Vec::with_capacity(active_run_rows.len());
        let mut cancelled_run_ids = Vec::with_capacity(active_run_rows.len());
        let mut cancelled_run_id_strs = Vec::with_capacity(active_run_rows.len());
        for row in active_run_rows {
            let run_id: Uuid = row.try_get("id")?;
            let run_bot_id: Uuid = row.try_get("bot_id")?;
            let target_computer_id: Option<Uuid> = row.try_get("target_computer_id")?;
            let status: String = row.try_get("status")?;
            cancelled_run_ids.push(run_id);
            cancelled_run_id_strs.push(run_id.to_string());
            cancelled_runs.push(CancelledChannelRun {
                run_id,
                bot_id: run_bot_id,
                target_computer_id,
                was_running: status == "running",
            });
        }

        if !cancelled_run_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE runs
                SET status = 'cancelled',
                    error = 'cleared_by_user',
                    result_summary = jsonb_set(
                        COALESCE(result_summary, '{}'::jsonb),
                        '{cancelTransportPending}',
                        to_jsonb(status = 'running')
                    ),
                    request_next_check_at = NULL,
                    completed_at = $2,
                    updated_at = $2
                WHERE id = ANY($1)
                  AND status IN ('queued', 'running')
                "#,
            )
            .bind(&cancelled_run_ids)
            .bind(now)
            .execute(&mut *tx)
            .await?;

            sqlx::query("DELETE FROM bot_run_leases WHERE run_id = ANY($1)")
                .bind(&cancelled_run_ids)
                .execute(&mut *tx)
                .await?;
        }

        // 2. Cancel queued/running jobs in job_queue targeting this channel or cancelled runs.
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = $3
            WHERE status IN ('queued', 'running')
              AND (
                  payload->>'channelId' = $1
                  OR (cardinality($2::text[]) > 0 AND payload->>'runId' = ANY($2))
              )
            "#,
        )
        .bind(channel_id.to_string())
        .bind(&cancelled_run_id_strs)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        // 3. Delete rounds first (`channel_rounds.trigger_message_id` references `channel_messages`),
        //    which cascades to `channel_deliveries`, then delete messages, notifications, and read state.
        sqlx::query("DELETE FROM channel_rounds WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;

        let deleted_messages = sqlx::query("DELETE FROM channel_messages WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();

        sqlx::query("DELETE FROM channel_notifications WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;

        sqlx::query("DELETE FROM channel_read_states WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;

        // 4. Reset persisted context sessions in place so historical `runs.context_session_id`
        //    foreign keys remain valid while model continuity, runtime session IDs, compaction
        //    summaries, and file states start fresh on the next turn.
        let scope_id = channel_id.to_string();
        let scope_prefix = format!("{scope_id}:%");
        let reset_context_sessions = sqlx::query(
            r#"
            UPDATE context_sessions
            SET continuity = 'empty',
                runtime_session_id = NULL,
                runtime_session_path = NULL,
                compaction_epoch = compaction_epoch + 1,
                last_archive_id = NULL,
                prompt_snapshot = '{}'::jsonb,
                compactions = '[]'::jsonb,
                file_states = '{}'::jsonb,
                updated_at = $3
            WHERE (scope_id = $1 OR scope_id LIKE $2)
              AND ($4::uuid IS NULL OR bot_id = $4)
            "#,
        )
        .bind(&scope_id)
        .bind(&scope_prefix)
        .bind(now)
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        sqlx::query("UPDATE channels SET updated_at = $2 WHERE id = $1")
            .bind(channel_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;

        // 5. Emit commit-ordered events for cancelled runs and channel clearance.
        for cancelled in &cancelled_runs {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::RUN_CANCELLED.to_owned(),
                    entity_id: Some(cancelled.run_id.to_string()),
                    payload: json!({
                        "runId": cancelled.run_id,
                        "botId": cancelled.bot_id,
                        "channelId": channel_id,
                        "reason": "cleared_by_user",
                    }),
                },
            )
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_CLEARED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "botId": bot_id,
                    "deletedMessages": deleted_messages,
                    "cancelledRunIds": cancelled_run_ids,
                }),
            },
        )
        .await?;

        tx.commit().await?;

        Ok(Some(ClearChannelHistoryOutcome {
            channel_id,
            bot_id,
            deleted_messages,
            reset_context_sessions,
            cancelled_runs,
        }))
    }

    // ------------------------------------------------------------------------
    // Channel Queries, Pagination, Context Window, Delivery Lookup (`FP-030`)
    // ------------------------------------------------------------------------

    pub async fn get_channel(&self, channel_id: Uuid) -> Result<Option<Channel>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels
            WHERE id = $1
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_channel).transpose()
    }

    pub async fn list_channels_for_owner(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<Channel>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT c.id, c.kind, c.name, c.description, c.direct_key, c.group_mode,
                   c.avatar_path, c.working_directory, c.notifications_muted,
                   c.muted_through_notification_seq, c.hidden_from_sidebar, c.metadata,
                   c.created_at, c.updated_at, c.archived_at
            FROM channels c
            LEFT JOIN channel_members cm ON cm.channel_id = c.id
            LEFT JOIN bots b ON b.id = cm.bot_id
            WHERE c.archived_at IS NULL
              AND c.kind <> 'bot_side_chat'
              AND (b.owner_user_id = $1 OR c.metadata->>'ownerUserId' = $1)
            ORDER BY c.updated_at DESC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_channel).collect()
    }

    pub async fn verify_channel_owner(
        &self,
        channel_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Channel, DbError> {
        self.verify_channel_access(channel_id, owner_user_id, None)
            .await
    }

    /// Enforce single-owner exclusivity, `ownership_epoch`, and active enterprise lifecycle
    /// (`OwnershipGuard::check_bot_owner`) across all bots associated with `channel_id` (`P1-11`).
    pub async fn verify_channel_access(
        &self,
        channel_id: Uuid,
        owner_user_id: &str,
        actor_ownership_epoch: Option<i32>,
    ) -> Result<Channel, DbError> {
        let channel = self.get_channel(channel_id).await?.ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "channel_not_found",
                "Channel not found",
            ))
        })?;

        // Collect all bots bound to this channel (members + metadata.botId)
        let meta_bot_id = channel
            .metadata
            .get("botId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let bot_rows = sqlx::query(
            r#"
            SELECT DISTINCT b.id, b.owner_user_id, b.ownership_epoch, b.enterprise_lifecycle
            FROM bots b
            WHERE b.id IN (SELECT bot_id FROM channel_members WHERE channel_id = $1)
               OR ($2::uuid IS NOT NULL AND b.id = $2)
            "#,
        )
        .bind(channel_id)
        .bind(meta_bot_id)
        .fetch_all(&self.pool)
        .await?;

        if !bot_rows.is_empty() {
            if channel.kind == ChannelKind::BotSideChat {
                if channel.archived_at.is_some()
                    || channel
                        .metadata
                        .get("sideChat")
                        .and_then(|v| v.get("deletingAt"))
                        .and_then(Value::as_str)
                        .is_some()
                {
                    return Err(DbError::Core(CoreError::not_found(
                        "side_chat_not_found",
                        "Temporary session is not available",
                    )));
                }
                let sc_epoch = channel
                    .metadata
                    .get("sideChat")
                    .and_then(|v| v.get("ownershipEpoch"))
                    .and_then(Value::as_i64)
                    .map(|v| v as i32);
                if let Some(ep) = sc_epoch {
                    for r in &bot_rows {
                        let bot_epoch: i32 = r.try_get("ownership_epoch")?;
                        if ep != bot_epoch {
                            return Err(DbError::Core(CoreError::forbidden(
                                "ownership_epoch_stale",
                                "Temporary session belongs to a previous ownership epoch",
                            )));
                        }
                    }
                }
            }
            for r in &bot_rows {
                let bot_owner: String = r.try_get("owner_user_id")?;
                let bot_epoch: i32 = r.try_get("ownership_epoch")?;
                let lifecycle: EnterpriseLifecycle =
                    r.try_get::<String, _>("enterprise_lifecycle")?.parse()?;
                let actor_epoch = actor_ownership_epoch.unwrap_or(bot_epoch);
                OwnershipGuard::check_bot_owner(
                    owner_user_id,
                    &bot_owner,
                    actor_epoch,
                    bot_epoch,
                    lifecycle,
                )
                .map_err(DbError::Core)?;
            }
            return Ok(channel);
        }

        let meta_owner = channel.metadata.get("ownerUserId").and_then(Value::as_str);
        if meta_owner == Some(owner_user_id) {
            return Ok(channel);
        }
        Err(DbError::Core(CoreError::forbidden(
            "bot_ownership_forbidden",
            "You do not own this channel",
        )))
    }

    pub async fn list_history(
        &self,
        channel_id: Uuid,
        before_sequence: Option<i64>,
        limit: i64,
    ) -> Result<Vec<ChannelMessage>, DbError> {
        let clamped = limit.clamp(1, 200);
        let rows = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1
              AND COALESCE(metadata->>'kind', '') <> 'task_anchor'
              AND ($2::bigint IS NULL OR sequence < $2)
            ORDER BY sequence DESC
            LIMIT $3
            "#,
        )
        .bind(channel_id)
        .bind(before_sequence)
        .bind(clamped)
        .fetch_all(&self.pool)
        .await?;
        let mut msgs: Vec<ChannelMessage> =
            rows.iter().map(row_to_message).collect::<Result<_, _>>()?;
        msgs.reverse();
        Ok(msgs)
    }

    /// Live bot activity for a channel: every queued/running run that belongs to the
    /// channel (for a `bot_dm`, also that bot's agent-to-agent runs), with its newest
    /// in-flight run item so clients can render "Thinking" / "Searching the web" captions.
    pub async fn list_channel_activity(&self, channel_id: Uuid) -> Result<Vec<Value>, DbError> {
        let rows = sqlx::query(
            r#"
            WITH dm_bots AS (
                SELECT cm.bot_id
                FROM channel_members cm
                JOIN channels c ON c.id = cm.channel_id
                WHERE c.id = $1 AND c.kind = 'bot_dm'
            )
            SELECT r.id AS run_id, r.bot_id, r.status, r.channel_id, r.created_at, r.started_at, r.origin,
                   (r.origin = 'routine' OR EXISTS (
                       SELECT 1 FROM channel_deliveries d
                       JOIN channel_rounds cr ON cr.id = d.round_id
                       JOIN routine_executions re ON re.channel_message_id IN (cr.trigger_message_id, cr.root_message_id)
                       WHERE d.run_id = r.id
                   )) AS routine,
                   li.kind AS item_kind, li.status AS item_status,
                   COALESCE(li.payload->>'toolName', li.payload->>'tool') AS tool_name,
                   li.created_at AS item_created_at,
                   EXISTS (
                       SELECT 1 FROM run_items x
                       WHERE x.run_id = r.id AND x.kind IN ('tool', 'command', 'file_change')
                   ) AS committed
            FROM runs r
            LEFT JOIN LATERAL (
                SELECT kind, status, payload, created_at
                FROM run_items
                WHERE run_id = r.id AND status IN ('running', 'pending')
                ORDER BY sequence DESC
                LIMIT 1
            ) li ON true
            WHERE r.status IN ('queued', 'running')
              AND (
                  r.channel_id = $1
                  OR (
                      r.bot_id IN (SELECT bot_id FROM dm_bots)
                      AND r.channel_id IN (SELECT id FROM channels WHERE kind = 'agent_dm')
                  )
              )
            ORDER BY r.created_at ASC
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| -> Result<Value, DbError> {
                let item_kind: Option<String> = r.try_get("item_kind")?;
                let activity = match item_kind {
                    Some(kind) => json!({
                        "kind": kind,
                        "status": r.try_get::<Option<String>, _>("item_status")?,
                        "toolName": r.try_get::<Option<String>, _>("tool_name")?,
                        "createdAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("item_created_at")?,
                    }),
                    None => Value::Null,
                };
                Ok(json!({
                    "runId": r.try_get::<Uuid, _>("run_id")?,
                    "origin": r.try_get::<String, _>("origin")?,
                    "routine": r.try_get::<bool, _>("routine")?,
                    "botId": r.try_get::<Uuid, _>("bot_id")?,
                    "status": r.try_get::<String, _>("status")?,
                    "channelId": r.try_get::<Option<Uuid>, _>("channel_id")?,
                    "createdAt": r.try_get::<chrono::DateTime<Utc>, _>("created_at")?,
                    "startedAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("started_at")?,
                    "committed": r.try_get::<bool, _>("committed")?,
                    "activity": activity,
                }))
            })
            .collect()
    }

    /// `created_at` of the first message at or after `sequence` in a channel (history page boundary).
    pub async fn message_created_at_from_sequence(
        &self,
        channel_id: Uuid,
        sequence: i64,
    ) -> Result<Option<chrono::DateTime<Utc>>, DbError> {
        let at = sqlx::query_scalar(
            "SELECT created_at FROM channel_messages WHERE channel_id = $1 AND sequence >= $2 ORDER BY sequence ASC LIMIT 1",
        )
        .bind(channel_id)
        .bind(sequence)
        .fetch_optional(&self.pool)
        .await?;
        Ok(at)
    }

    /// Agent-to-agent (`agent_dm`) messages involving the bot that owns `bot_dm_channel_id`,
    /// projected into that DM's timeline with `toAgent` / `fromAgent` metadata.
    /// Only messages created inside `[after, before)` are returned so they interleave with a
    /// history page. Returns an empty list for non-`bot_dm` channels.
    pub async fn list_a2a_projection(
        &self,
        bot_dm_channel_id: Uuid,
        after: Option<chrono::DateTime<Utc>>,
        before: Option<chrono::DateTime<Utc>>,
    ) -> Result<Vec<Value>, DbError> {
        let rows = sqlx::query(
            r#"
            WITH dm_bot AS (
                SELECT cm.bot_id
                FROM channel_members cm
                JOIN channels c ON c.id = cm.channel_id
                WHERE c.id = $1 AND c.kind = 'bot_dm'
                ORDER BY cm.ordinal ASC
                LIMIT 1
            )
            SELECT m.id, m.sequence, m.channel_id, m.sender_bot_id, m.source_run_id, m.content,
                   m.metadata, m.created_at, m.updated_at,
                   d.bot_id AS self_bot_id,
                   peer.bot_id AS peer_bot_id,
                   pb.name AS peer_name,
                   sb.name AS sender_name
            FROM dm_bot d
            JOIN channel_members mine ON mine.bot_id = d.bot_id
            JOIN channels ac ON ac.id = mine.channel_id AND ac.kind = 'agent_dm'
            JOIN channel_members peer ON peer.channel_id = ac.id AND peer.bot_id <> d.bot_id
            JOIN bots pb ON pb.id = peer.bot_id
            JOIN channel_messages m ON m.channel_id = ac.id
            LEFT JOIN bots sb ON sb.id = m.sender_bot_id
            WHERE ($2::timestamptz IS NULL OR m.created_at >= $2)
              AND ($3::timestamptz IS NULL OR m.created_at < $3)
            ORDER BY m.created_at ASC, m.sequence ASC
            LIMIT 500
            "#,
        )
        .bind(bot_dm_channel_id)
        .bind(after)
        .bind(before)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| -> Result<Value, DbError> {
                let self_bot: Uuid = r.try_get("self_bot_id")?;
                let peer_bot: Uuid = r.try_get("peer_bot_id")?;
                let peer_name: String = r.try_get("peer_name")?;
                let sender: Option<Uuid> = r.try_get("sender_bot_id")?;
                let mut metadata = r
                    .try_get::<Option<Value>, _>("metadata")?
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let peer = json!({ "id": peer_bot, "name": peer_name, "kind": "agent" });
                if sender == Some(self_bot) {
                    metadata["toAgent"] = peer;
                } else {
                    metadata["fromAgent"] = peer;
                }
                metadata["a2aChannelId"] = json!(r.try_get::<Uuid, _>("channel_id")?);
                Ok(json!({
                    "id": r.try_get::<Uuid, _>("id")?,
                    "sequence": r.try_get::<i64, _>("sequence")?,
                    "channel_id": bot_dm_channel_id,
                    "sender_kind": "agent",
                    "sender_bot_id": sender,
                    "senderName": r.try_get::<Option<String>, _>("sender_name")?,
                    "source_run_id": r.try_get::<Option<Uuid>, _>("source_run_id")?,
                    "conversation_source": "a2a",
                    "message_status": "completed",
                    "content": r.try_get::<String, _>("content")?,
                    "metadata": metadata,
                    "created_at": r.try_get::<chrono::DateTime<Utc>, _>("created_at")?,
                    "updated_at": r.try_get::<chrono::DateTime<Utc>, _>("updated_at")?,
                }))
            })
            .collect()
    }

    pub async fn get_message(&self, message_id: Uuid) -> Result<Option<ChannelMessage>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE id = $1
            "#,
        )
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_message).transpose()
    }

    pub async fn get_message_context(
        &self,
        message_id: Uuid,
        before: i64,
        after: i64,
    ) -> Result<Option<(ChannelMessage, Vec<ChannelMessage>)>, DbError> {
        let Some(target) = self.get_message(message_id).await? else {
            return Ok(None);
        };
        let b_limit = before.clamp(0, 100);
        let a_limit = after.clamp(0, 100);

        let before_rows = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1 AND sequence < $2
            ORDER BY sequence DESC
            LIMIT $3
            "#,
        )
        .bind(target.channel_id)
        .bind(target.sequence)
        .bind(b_limit)
        .fetch_all(&self.pool)
        .await?;

        let after_rows = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1 AND sequence > $2
            ORDER BY sequence ASC
            LIMIT $3
            "#,
        )
        .bind(target.channel_id)
        .bind(target.sequence)
        .bind(a_limit)
        .fetch_all(&self.pool)
        .await?;

        let mut window = Vec::with_capacity(before_rows.len() + 1 + after_rows.len());
        let mut before_msgs: Vec<ChannelMessage> = before_rows
            .iter()
            .map(row_to_message)
            .collect::<Result<_, _>>()?;
        before_msgs.reverse();
        window.extend(before_msgs);
        window.push(target.clone());
        for r in &after_rows {
            window.push(row_to_message(r)?);
        }
        Ok(Some((target, window)))
    }

    pub async fn get_message_by_client_id(
        &self,
        channel_id: Uuid,
        client_id: &str,
    ) -> Result<Option<ChannelMessage>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1 AND client_id = $2
            ORDER BY sequence DESC
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .bind(client_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_message).transpose()
    }

    pub async fn set_channel_hidden(
        &self,
        channel_id: Uuid,
        hidden: bool,
    ) -> Result<Option<Channel>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE channels
            SET hidden_from_sidebar = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(hidden)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_SIDEBAR_VISIBILITY_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({ "channelId": channel_id, "hidden": hidden }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(Some(row_to_channel(&r)?))
    }

    pub async fn update_channel_name_or_profile(
        &self,
        channel_id: Uuid,
        name: Option<&str>,
        description: Option<Option<&str>>,
        working_directory: Option<Option<&str>>,
    ) -> Result<Option<Channel>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(existing) = self.get_channel(channel_id).await? else {
            return Ok(None);
        };
        let next_name = name.map(str::to_owned).or(existing.name);
        let next_desc = description
            .map(|o| o.map(str::to_owned))
            .unwrap_or(existing.description);
        let next_wd = working_directory
            .map(|o| o.map(str::to_owned))
            .unwrap_or(existing.working_directory);

        let row = sqlx::query(
            r#"
            UPDATE channels
            SET name = $2, description = $3, working_directory = $4, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(&next_name)
        .bind(&next_desc)
        .bind(&next_wd)
        .fetch_one(&mut *tx)
        .await?;

        let topic = if name.is_some() && description.is_none() && working_directory.is_none() {
            event_topics::CHANNEL_RENAMED
        } else {
            event_topics::CHANNEL_PROFILE_UPDATED
        };
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: topic.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "name": next_name,
                    "description": next_desc,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(row_to_channel(&row)?))
    }

    pub async fn toggle_reaction(
        &self,
        message_id: Uuid,
        actor_key: &str,
        emoji: &str,
        is_user: bool,
    ) -> Result<Option<ChannelMessage>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(message_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut msg = row_to_message(&r)?;
        let mut meta = msg.metadata.as_object().cloned().unwrap_or_default();
        let mut reactions = meta
            .get("reactions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut actors: Vec<String> = reactions
            .get(emoji)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(pos) = actors.iter().position(|a| a == actor_key) {
            actors.remove(pos);
        } else {
            actors.push(actor_key.to_owned());
        }
        if actors.is_empty() {
            reactions.remove(emoji);
        } else {
            reactions.insert(
                emoji.to_owned(),
                Value::Array(actors.into_iter().map(Value::String).collect()),
            );
        }
        meta.insert("reactions".to_owned(), Value::Object(reactions));
        let new_meta = Value::Object(meta);

        let updated = sqlx::query(
            r#"
            UPDATE channel_messages SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(message_id)
        .bind(&new_meta)
        .fetch_one(&mut *tx)
        .await?;
        msg = row_to_message(&updated)?;

        let topic = if is_user {
            event_topics::CHANNEL_MESSAGE_USER_REACTION
        } else {
            event_topics::CHANNEL_MESSAGE_REACTION
        };
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: topic.to_owned(),
                entity_id: Some(msg.channel_id.to_string()),
                payload: json!({
                    "channelId": msg.channel_id,
                    "messageId": msg.id,
                    "emoji": emoji,
                    "actor": actor_key,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(Some(msg))
    }

    // ------------------------------------------------------------------------
    // Advisory-Locked Atomic Question Card Lifecycle (`FP-031`, §6.1 & §6.2)
    // ------------------------------------------------------------------------

    /// Publish a Question Card under per-channel advisory lock, automatically settling any
    /// previous open Question Card in the same `(channel_id, root_message_id)` scope as `superseded`.
    #[allow(clippy::too_many_arguments)]
    pub async fn publish_question_card_atomic(
        &self,
        channel_id: Uuid,
        sender_bot_id: Option<Uuid>,
        source_run_id: Option<Uuid>,
        root_message_id: Option<Uuid>,
        prompt: &str,
        options: &[Value],
        multi_select: bool,
        client_id: Option<&str>,
    ) -> Result<(ChannelMessage, Vec<Uuid>), DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, channel_id).await?;
        check_source_run(&mut tx, source_run_id).await?;

        let superseded = settle_open_questions_in_scope_tx(
            &mut tx,
            channel_id,
            root_message_id,
            QuestionDismissalReason::Superseded,
        )
        .await?;

        let mut meta = json!({
            "type": "question",
            "widget": {
                "kind": "question",
                "prompt": prompt,
                "options": options,
                "multiSelect": multi_select,
                "respondedValue": null,
                "widgetDismissalReason": null,
            }
        });
        if let Some(root_id) = root_message_id {
            meta["rootMessageId"] = json!(root_id);
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, client_id, client_id_scope,
                content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, $4, 'channel', 'completed', $5, $6, $7, $8, now(), now())
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(channel_id)
        .bind(sender_bot_id)
        .bind(source_run_id)
        .bind(client_id)
        .bind(client_id.map(|_| "agent"))
        .bind(prompt)
        .bind(&meta)
        .fetch_one(&mut *tx)
        .await?;
        let msg = row_to_message(&row)?;

        let channel_kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                .bind(channel_id)
                .fetch_optional(&mut *tx)
                .await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "channelKind": channel_kind,
                    "messageId": msg.id,
                    "sequence": msg.sequence,
                    "senderKind": msg.sender_kind,
                    "content": event_content_preview(&msg.content),
                    "supersededQuestionIds": superseded,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((msg, superseded))
    }

    /// Accept an ordinary user message under per-channel advisory lock:
    /// 1. First re-checks `(channel_id, 'user', client_id)` idempotency INSIDE the lock so
    ///    concurrent duplicate retries return the existing message and NEVER dismiss a newer question card.
    /// 2. If accepted as new, settles any open question card in the same `(channel_id, root_message_id)`
    ///    scope to `moved-on`.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_user_message_atomic(
        &self,
        channel_id: Uuid,
        content: &str,
        client_id: Option<&str>,
        root_message_id: Option<Uuid>,
        extra_metadata: Option<Value>,
    ) -> Result<SendMessageResult, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, channel_id).await?;

        // Fence writes to archived or deleting temporary sessions before touching messages
        let ch_info = sqlx::query(
            "SELECT kind, name, metadata, archived_at FROM channels WHERE id = $1 FOR UPDATE",
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?;
        let ch_kind = ch_info
            .as_ref()
            .and_then(|r| r.try_get::<String, _>("kind").ok());
        if let Some(ref ch_row) = ch_info {
            let archived_at: Option<chrono::DateTime<Utc>> = ch_row.try_get("archived_at")?;
            let meta: Value = ch_row.try_get("metadata")?;
            let deleting = meta
                .get("sideChat")
                .and_then(|v| v.get("deletingAt"))
                .and_then(Value::as_str)
                .is_some();
            if archived_at.is_some() || deleting {
                return Err(DbError::Core(CoreError::conflict(
                    "channel_not_writable",
                    "Channel is archived or being deleted",
                )));
            }
        }

        // Inside-lock idempotency re-check (`Spec 005` §6.2)
        if let Some(cid) = client_id
            && !cid.trim().is_empty()
            && let Some(existing) = sqlx::query(
                r#"
                SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                       conversation_source, upstream_item_id, message_status, client_id,
                       client_id_scope, content, metadata, created_at, updated_at
                FROM channel_messages
                WHERE channel_id = $1 AND client_id_scope = 'user' AND client_id = $2
                LIMIT 1
                "#,
            )
            .bind(channel_id)
            .bind(cid)
            .fetch_optional(&mut *tx)
            .await?
        {
            tx.commit().await?;
            return Ok(SendMessageResult {
                message: row_to_message(&existing)?,
                was_duplicate: true,
                dismissed_question_ids: Vec::new(),
            });
        }

        // Newly accepted message settles any open Question Card in the same scope as `moved-on`
        let dismissed = settle_open_questions_in_scope_tx(
            &mut tx,
            channel_id,
            root_message_id,
            QuestionDismissalReason::MovedOn,
        )
        .await?;

        let mut meta_obj = extra_metadata
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(root_id) = root_message_id {
            meta_obj.insert("rootMessageId".to_owned(), json!(root_id));
        }

        let id = new_uuid_v7();
        let clean_cid = client_id.map(str::trim).filter(|s| !s.is_empty());
        let row = sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, client_id, client_id_scope,
                content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'user', NULL, NULL, 'channel', 'completed', $3, $4, $5, $6, now(), now())
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(channel_id)
        .bind(clean_cid)
        .bind(clean_cid.map(|_| "user"))
        .bind(content)
        .bind(Value::Object(meta_obj))
        .fetch_one(&mut *tx)
        .await?;
        let msg = row_to_message(&row)?;
        super::LibraryRepo::index_group_files_in_tx(&mut tx, &msg).await?;

        let delivery_mode = msg
            .metadata
            .get("deliveryMode")
            .and_then(Value::as_str)
            .map(str::to_owned);

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "channelKind": ch_kind.as_deref(),
                    "messageId": msg.id,
                    "sequence": msg.sequence,
                    "senderKind": msg.sender_kind,
                    "content": event_content_preview(&msg.content),
                    "dismissedQuestionIds": dismissed,
                }),
            },
        )
        .await?;

        // For `bot_dm` and `bot_side_chat` channels, atomically enqueue a `BotWake` (`kind = "user_turn"`)
        // job in the same transaction (`P1-8` / `P1-9` / Spec 023).
        if let Some(ch_row) = ch_info {
            let kind_str: String = ch_row.try_get("kind")?;
            if kind_str == "bot_dm" || kind_str == "bot_side_chat" {
                let mut ch_meta: Value = ch_row.try_get("metadata")?;
                let meta_bot = ch_meta
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .or_else(|| {
                        ch_meta
                            .get("sideChat")
                            .and_then(|v| v.get("botId"))
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok())
                    });
                let dm_bot_id = match meta_bot {
                    Some(bid) => Some(bid),
                    None => {
                        sqlx::query_scalar::<_, Uuid>(
                            "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
                        )
                        .bind(channel_id)
                        .fetch_optional(&mut *tx)
                        .await?
                    }
                };

                // Auto-title an unnamed temporary session from its first user message unless explicitly renamed.
                if kind_str == "bot_side_chat" {
                    let current_name: Option<String> = ch_row.try_get("name")?;
                    let user_renamed = ch_meta
                        .get("sideChat")
                        .and_then(|v| v.get("userRenamed"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let needs_auto_title = !user_renamed
                        && matches!(
                            current_name.as_deref().map(str::trim),
                            None | Some("") | Some("临时会话") | Some("Temporary Session")
                        )
                        && !content.trim().is_empty();
                    if needs_auto_title {
                        let auto_title = normalize_side_chat_title(content);
                        if let Some(sc) = ch_meta.get_mut("sideChat").and_then(Value::as_object_mut)
                        {
                            sc.insert("autoTitled".to_owned(), Value::Bool(true));
                        }
                        sqlx::query(
                            "UPDATE channels SET name = $2, metadata = $3, updated_at = now() WHERE id = $1",
                        )
                        .bind(channel_id)
                        .bind(&auto_title)
                        .bind(&ch_meta)
                        .execute(&mut *tx)
                        .await?;
                        if let Some(bot_id) = dm_bot_id {
                            let is_open = ch_meta
                                .get("sideChat")
                                .and_then(|v| v.get("isOpen"))
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            EventLogRepo::append_in_tx(
                                &mut tx,
                                &NewEvent {
                                    topic: event_topics::SIDE_CHAT_UPDATED.to_owned(),
                                    entity_id: Some(channel_id.to_string()),
                                    payload: json!({
                                        "botId": bot_id,
                                        "channelId": channel_id,
                                        "name": auto_title,
                                        "isOpen": is_open,
                                    }),
                                },
                            )
                            .await?;
                        }
                    } else {
                        sqlx::query("UPDATE channels SET updated_at = now() WHERE id = $1")
                            .bind(channel_id)
                            .execute(&mut *tx)
                            .await?;
                    }
                }

                if let Some(bot_id) = dm_bot_id {
                    let mut wake_payload = json!({
                        "kind": "user_turn",
                        "channelId": channel_id,
                        "messageId": msg.id,
                        "botId": bot_id,
                        "rootMessageId": root_message_id,
                    });
                    if let Some(dm) = delivery_mode.as_deref() {
                        wake_payload["deliveryMode"] = json!(dm);
                    }
                    let mut wake_job = EnqueueJob::new(JobQueueName::BotWake, wake_payload);
                    wake_job.dedupe_key = Some(format!("user-turn:{}", msg.id));
                    let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
                }
            }
        }

        tx.commit().await?;
        Ok(SendMessageResult {
            message: msg,
            was_duplicate: false,
            dismissed_question_ids: dismissed,
        })
    }

    /// Submit a structured response to a Question Card under per-channel advisory lock.
    pub async fn respond_question_card_atomic(
        &self,
        message_id: Uuid,
        response_value: Value,
    ) -> Result<Option<QuestionActionResult>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(channel_id) =
            sqlx::query_scalar::<_, Uuid>("SELECT channel_id FROM channel_messages WHERE id = $1")
                .bind(message_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        lock_channel_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(message_id)
        .fetch_one(&mut *tx)
        .await?;
        let msg = row_to_message(&row)?;

        let current_state = QuestionCardState::from_metadata(&msg.metadata).ok_or_else(|| {
            DbError::Core(CoreError::validation(
                "not_a_question_card",
                "Target message is not a question card",
            ))
        })?;
        let outcome = evaluate_question_response(&current_state, response_value.clone());
        if !outcome.transitioned {
            tx.commit().await?;
            return Ok(Some(QuestionActionResult {
                message: msg,
                transitioned: false,
                should_wake_bot: false,
            }));
        }

        let mut new_meta = msg.metadata.clone();
        if let Some(widget) = new_meta.get_mut("widget").and_then(Value::as_object_mut) {
            widget.insert("respondedValue".to_owned(), response_value.clone());
            widget.insert("widgetDismissalReason".to_owned(), Value::Null);
            widget.insert("respondedAt".to_owned(), json!(Utc::now()));
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE channel_messages SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(message_id)
        .bind(&new_meta)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_message(&updated_row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "messageId": message_id,
                    "widgetState": "answered",
                }),
            },
        )
        .await?;

        // Atomically enqueue `BotWake` (`kind = "question_answered"`) in the same transaction (`P1-8` / `P1-9`)
        if outcome.should_wake_bot {
            let target_bot_id = match updated.sender_bot_id {
                Some(bid) => Some(bid),
                None => {
                    sqlx::query_scalar::<_, Uuid>(
                        "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
                    )
                    .bind(channel_id)
                    .fetch_optional(&mut *tx)
                    .await?
                }
            };
            if let Some(bot_id) = target_bot_id {
                let answer_summary =
                    botseat_core::chat::format_question_response_value(&response_value);
                let question_label = updated
                    .metadata
                    .get("widget")
                    .and_then(|w| w.get("question").or_else(|| w.get("title")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|q| format!(" (\"{q}\")"))
                    .unwrap_or_default();
                let mut wake_job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "kind": "question_answered",
                        "channelId": channel_id,
                        "messageId": message_id,
                        "botId": bot_id,
                        "respondedValue": response_value,
                        "replacePrompt": true,
                        "prompt": format!(
                            "<system_reminder>\nThe user has answered your question card{question_label}. User's answer: {answer_summary}. Continue your task based on this answer without asking the same question again.\n</system_reminder>"
                        ),
                    }),
                );
                wake_job.dedupe_key = Some(format!("question-answered:{message_id}"));
                let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
            }
        }

        tx.commit().await?;
        Ok(Some(QuestionActionResult {
            message: updated,
            transitioned: true,
            should_wake_bot: outcome.should_wake_bot,
        }))
    }

    /// Explicitly dismiss a Question Card under per-channel advisory lock (never wakes Bot).
    pub async fn dismiss_question_card_atomic(
        &self,
        message_id: Uuid,
    ) -> Result<Option<QuestionActionResult>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(channel_id) =
            sqlx::query_scalar::<_, Uuid>("SELECT channel_id FROM channel_messages WHERE id = $1")
                .bind(message_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        lock_channel_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(message_id)
        .fetch_one(&mut *tx)
        .await?;
        let msg = row_to_message(&row)?;

        let current_state = QuestionCardState::from_metadata(&msg.metadata).ok_or_else(|| {
            DbError::Core(CoreError::validation(
                "not_a_question_card",
                "Target message is not a question card",
            ))
        })?;
        let outcome = evaluate_question_dismiss(&current_state, QuestionDismissalReason::Dismissed);
        if !outcome.transitioned {
            tx.commit().await?;
            return Ok(Some(QuestionActionResult {
                message: msg,
                transitioned: false,
                should_wake_bot: false,
            }));
        }

        let mut new_meta = msg.metadata.clone();
        if let Some(widget) = new_meta.get_mut("widget").and_then(Value::as_object_mut) {
            widget.insert("widgetDismissalReason".to_owned(), json!("dismissed"));
            widget.insert("dismissedAt".to_owned(), json!(Utc::now()));
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE channel_messages SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(message_id)
        .bind(&new_meta)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_message(&updated_row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "messageId": message_id,
                    "widgetState": "dismissed",
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(QuestionActionResult {
            message: updated,
            transitioned: true,
            should_wake_bot: false,
        }))
    }

    /// Persist a strictly allowlisted `UserFormReceipt` on a user-form message (zero plaintext values).
    pub async fn save_user_form_receipt(
        &self,
        message_id: Uuid,
        receipt: &UserFormReceipt,
    ) -> Result<Option<ChannelMessage>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(message_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let msg = row_to_message(&r)?;
        if msg.metadata.get("userFormSubmittedAt").is_some()
            || msg.metadata.get("userFormReceipt").is_some()
        {
            return Err(DbError::Core(CoreError::conflict(
                "user_form_already_submitted",
                "This user form card has already been submitted",
            )));
        }
        let mut meta = msg.metadata.as_object().cloned().unwrap_or_default();
        let submitted_at = Utc::now();
        let form_title = meta
            .get("userForm")
            .and_then(|v| v.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let form_domain = meta
            .get("userForm")
            .and_then(|v| v.get("domain"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        meta.insert(
            "userFormReceipt".to_owned(),
            serde_json::to_value(receipt).unwrap_or_else(|_| json!({})),
        );
        meta.insert("userFormSubmittedAt".to_owned(), json!(submitted_at));

        let updated = sqlx::query(
            r#"
            UPDATE channel_messages SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(message_id)
        .bind(Value::Object(meta))
        .fetch_one(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                entity_id: Some(msg.channel_id.to_string()),
                payload: json!({
                    "channelId": msg.channel_id,
                    "messageId": message_id,
                    "userFormReceipt": receipt,
                }),
            },
        )
        .await?;

        // Atomically enqueue `BotWake` (`kind = "user_form_submitted"`) inside the same
        // transaction so the requesting bot immediately resumes its task with ONLY the
        // strictly allowlisted receipt (ZERO plaintext values in job payload!).
        let wake_bot_id = match msg.sender_bot_id {
            Some(bid) => Some(bid),
            None => {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
                )
                .bind(msg.channel_id)
                .fetch_optional(&mut *tx)
                .await?
            }
        };
        if let Some(wake_bot_id) = wake_bot_id {
            let receipt_summary = botseat_core::chat::format_user_form_receipt_summary(receipt);
            let card_label = match (form_title.as_deref(), form_domain.as_deref()) {
                (Some(title), Some(domain)) => format!("\"{title}\" (domain: {domain})"),
                (Some(title), None) => format!("\"{title}\""),
                (None, Some(domain)) => format!("(domain: {domain})"),
                (None, None) => "user-form".to_owned(),
            };
            let has_pending = receipt
                .fields
                .iter()
                .any(|f| f.status == botseat_core::chat::UserFormReceiptStatus::Pending);
            let has_unfilled = receipt
                .fields
                .iter()
                .any(|f| f.status == botseat_core::chat::UserFormReceiptStatus::Unfilled);
            let guidance = if !has_pending && !has_unfilled && !receipt.fields.is_empty() {
                "The host browser has filled the submitted fields directly (zero plaintext was stored or shown in chat). Inspect the page state and continue your task (for example click submit/login if needed); do not ask the user to re-enter filled fields."
            } else {
                "Inspect the allowlisted field statuses/diagnostics above and continue accordingly (e.g., if domain_mismatch, navigate to the target domain first; if target_not_found, verify the page selectors; if pending_host_fill, no host browser was available to fill the form)."
            };
            let mut wake_job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "user_form_submitted",
                    "channelId": msg.channel_id,
                    "messageId": message_id,
                    "botId": wake_bot_id,
                    "receipt": receipt,
                    "replacePrompt": true,
                    "prompt": format!(
                        "<system_reminder>\nThe user has submitted the user-form card {card_label}. Allowlisted host fill receipt (zero plaintext): {receipt_summary}. {guidance}\n</system_reminder>"
                    ),
                }),
            );
            wake_job.dedupe_key = Some(format!(
                "user-form-submitted:{message_id}:{}",
                submitted_at.timestamp_millis()
            ));
            let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
        }

        tx.commit().await?;
        Ok(Some(row_to_message(&updated)?))
    }

    // ------------------------------------------------------------------------
    // Process Secrets (table 71 `process_secrets`, AEAD encrypted) (`FP-031`)
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_process_secret(
        &self,
        auth_secret: &[u8],
        owner_key: &str,
        name: &str,
        bot_id: Option<Uuid>,
        protected: bool,
        plaintext_value: &str,
        card_message_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        let encrypted = encrypt_secret(auth_secret, plaintext_value.as_bytes())?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"
            INSERT INTO process_secrets (owner_key, name, bot_id, protected, secret_enc, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, now(), now())
            ON CONFLICT (owner_key, name) DO UPDATE SET
                bot_id = COALESCE(EXCLUDED.bot_id, process_secrets.bot_id),
                protected = EXCLUDED.protected,
                secret_enc = EXCLUDED.secret_enc,
                updated_at = now()
            "#,
        )
        .bind(owner_key)
        .bind(name)
        .bind(bot_id)
        .bind(protected)
        .bind(&encrypted)
        .execute(&mut *tx)
        .await?;

        if let Some(mid) = card_message_id
            && let Some(row) = sqlx::query(
                "SELECT channel_id, sender_bot_id, metadata FROM channel_messages WHERE id = $1 FOR UPDATE",
            )
            .bind(mid)
            .fetch_optional(&mut *tx)
            .await?
        {
            let ch_id: Uuid = row.try_get("channel_id")?;
            let sender_bot_id: Option<Uuid> = row.try_get("sender_bot_id")?;
            let mut meta = row
                .try_get::<Value, _>("metadata")?
                .as_object()
                .cloned()
                .unwrap_or_default();
            let stored_at = Utc::now();
            // Redacted receipt ONLY — plaintext value NEVER stored in channel_messages or events!
            meta.insert(
                "secretReceipt".to_owned(),
                json!({
                    "name": name,
                    "stored": true,
                    "protected": protected,
                    "storedAt": stored_at,
                }),
            );
            sqlx::query(
                "UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1",
            )
            .bind(mid)
            .bind(Value::Object(meta))
            .execute(&mut *tx)
            .await?;

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "channelId": ch_id,
                        "messageId": mid,
                        "secretStored": true,
                        "secretName": name,
                    }),
                },
            )
            .await?;

            // Atomically enqueue `BotWake` (`kind = "secret_submitted"`) inside the same
            // transaction so the requesting bot immediately resumes its task with the stored
            // process secret (ZERO plaintext in job payload!).
            let wake_bot_id = match bot_id.or(sender_bot_id) {
                Some(bid) => Some(bid),
                None => {
                    sqlx::query_scalar::<_, Uuid>(
                        "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
                    )
                    .bind(ch_id)
                    .fetch_optional(&mut *tx)
                    .await?
                }
            };
            if let Some(wake_bot_id) = wake_bot_id {
                let mut wake_job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "kind": "secret_submitted",
                        "channelId": ch_id,
                        "messageId": mid,
                        "botId": wake_bot_id,
                        "secretName": name,
                        "replacePrompt": true,
                        "prompt": format!(
                            "<system_reminder>\nThe user has securely submitted secret `{name}` via the encrypted secret card. Its value is encrypted in process secrets (never shown in chat or logs) and is automatically injected as environment variable `${name}` in your sandbox `Shell` commands, and can also be passed verbatim as `${name}` (or `$BOTSEAT_SECRET_{name}`) to `browser_type.text`, `browser_fill_form.fields[].value`, or `Computer(action=\"type\").text` for zero-plaintext host fill. Do not ask the user for `{name}` again and never print or echo its plaintext value; continue your task directly using `${name}`.\n</system_reminder>"
                        ),
                    }),
                );
                wake_job.dedupe_key = Some(format!(
                    "secret-submitted:{mid}:{}",
                    stored_at.timestamp_millis()
                ));
                let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
            }
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn read_process_secrets(
        &self,
        auth_secret: &[u8],
        owner_key: &str,
        bot_id: Option<Uuid>,
    ) -> Result<BTreeMap<String, String>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT name, secret_enc
            FROM process_secrets
            WHERE owner_key = $1
              AND (bot_id IS NULL OR bot_id = $2)
            ORDER BY name ASC
            "#,
        )
        .bind(owner_key)
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = BTreeMap::new();
        for r in rows {
            let name: String = r.try_get("name")?;
            let enc: Vec<u8> = r.try_get("secret_enc")?;
            let plain = decrypt_secret(auth_secret, &enc)?;
            let val = String::from_utf8(plain)
                .map_err(|e| DbError::Crypto(format!("Secret '{name}' is not valid UTF-8: {e}")))?;
            out.insert(name, val);
        }
        Ok(out)
    }

    // ------------------------------------------------------------------------
    // Plugin Place/Route Reference Index in `run_items` (`FP-032`)
    // ------------------------------------------------------------------------

    pub async fn record_plugin_tool_result_with_place_index(
        &self,
        run_id: Uuid,
        tool_name: &str,
        plugin_json: &Value,
    ) -> Result<PlaceReferenceIndex, DbError> {
        let index = extract_place_references_from_plugin_json(plugin_json);
        let next_seq: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_items WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?;

        let payload = json!({
            "toolName": tool_name,
            "placeIndex": index,
        });

        sqlx::query(
            r#"
            INSERT INTO run_items (id, run_id, sequence, kind, status, payload, created_at, updated_at)
            VALUES ($1, $2, $3, 'tool', 'completed', $4, now(), now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(run_id)
        .bind(next_seq)
        .bind(&payload)
        .execute(&self.pool)
        .await?;

        Ok(index)
    }

    /// Lookup merged place & route references indexed in the last 24h for `bot_id` and its subagents.
    pub async fn lookup_recent_place_references(
        &self,
        bot_id: Uuid,
    ) -> Result<PlaceReferenceIndex, DbError> {
        let cutoff = Utc::now() - Duration::hours(24);
        let rows = sqlx::query(
            r#"
            SELECT ri.payload->'placeIndex' AS place_index
            FROM run_items ri
            INNER JOIN runs r ON r.id = ri.run_id
            WHERE ri.kind = 'tool'
              AND ri.created_at >= $2
              AND ri.payload ? 'placeIndex'
              AND (
                  r.bot_id = $1
                  OR r.id IN (
                      SELECT s.current_run_id FROM subagents s
                      WHERE s.parent_bot_id = $1 AND s.current_run_id IS NOT NULL
                  )
              )
            ORDER BY ri.created_at ASC
            "#,
        )
        .bind(bot_id)
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?;

        let mut merged = PlaceReferenceIndex::default();
        for r in rows {
            if let Ok(Some(idx_val)) = r.try_get::<Option<Value>, _>("place_index")
                && let Ok(parsed) = serde_json::from_value::<PlaceReferenceIndex>(idx_val)
            {
                merged.places.extend(parsed.places);
                merged.routes.extend(parsed.routes);
            }
        }
        Ok(merged)
    }

    /// Append a bot or system message directly with `(channel_id, client_id)` idempotency.
    #[allow(clippy::too_many_arguments)]
    pub async fn append_agent_message(
        &self,
        channel_id: Uuid,
        sender_bot_id: Option<Uuid>,
        source_run_id: Option<Uuid>,
        content: &str,
        client_id: Option<&str>,
        metadata: Value,
    ) -> Result<(ChannelMessage, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        let result = Self::append_agent_message_in_tx(
            &mut tx,
            channel_id,
            sender_bot_id,
            source_run_id,
            content,
            client_id,
            metadata,
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    /// Let attachment delivery commit the message and its library entry together.
    pub async fn append_agent_message_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        channel_id: Uuid,
        sender_bot_id: Option<Uuid>,
        source_run_id: Option<Uuid>,
        content: &str,
        client_id: Option<&str>,
        metadata: Value,
    ) -> Result<(ChannelMessage, bool), DbError> {
        lock_channel_in_tx(tx, channel_id).await?;
        check_source_run(tx, source_run_id).await?;

        let clean_cid = client_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(cid) = clean_cid
            && let Some(existing) = sqlx::query(
                r#"
                SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                       conversation_source, upstream_item_id, message_status, client_id,
                       client_id_scope, content, metadata, created_at, updated_at
                FROM channel_messages
                WHERE channel_id = $1 AND client_id_scope = 'agent' AND client_id = $2
                LIMIT 1
                "#,
            )
            .bind(channel_id)
            .bind(cid)
            .fetch_optional(&mut **tx)
            .await?
        {
            return Ok((row_to_message(&existing)?, true));
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, client_id, client_id_scope,
                content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, $4, 'channel', 'completed', $5, $6, $7, $8, now(), now())
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(channel_id)
        .bind(sender_bot_id)
        .bind(source_run_id)
        .bind(clean_cid)
        .bind(clean_cid.map(|_| "agent"))
        .bind(content)
        .bind(&metadata)
        .fetch_one(&mut **tx)
        .await?;
        let msg = row_to_message(&row)?;
        super::LibraryRepo::index_group_files_in_tx(tx, &msg).await?;

        // Create channel_notification row for unread tracking
        let notif_key = format!("msg:{}:{}", channel_id, msg.sequence);
        sqlx::query(
            r#"
            INSERT INTO channel_notifications (key, channel_id, bot_id, kind, message_sequence, payload, created_at)
            VALUES ($1, $2, $3, 'message', $4, $5, now())
            ON CONFLICT (key) DO NOTHING
            "#,
        )
        .bind(&notif_key)
        .bind(channel_id)
        .bind(sender_bot_id)
        .bind(msg.sequence)
        .bind(json!({ "messageId": msg.id }))
        .execute(&mut **tx)
        .await?;

        if let Some(bot_id) = sender_bot_id {
            enqueue_bot_message_push_in_tx(tx, channel_id, bot_id, source_run_id, &msg).await?;
        }

        let channel_kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                .bind(channel_id)
                .fetch_optional(&mut **tx)
                .await?;
        EventLogRepo::append_in_tx(
            tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "channelKind": channel_kind,
                    "messageId": msg.id,
                    "sequence": msg.sequence,
                    "senderKind": msg.sender_kind,
                    "senderBotId": sender_bot_id,
                    "content": event_content_preview(&msg.content),
                }),
            },
        )
        .await?;

        Ok((msg, false))
    }
}

/// Enqueue a mobile `push.notification` outbox row for the bot owner when they have an active
/// push device (Spec 014.1). Messages produced inside a run are marked non-final so the
/// dispatcher can honour `final_only`; the dispatcher releases the last message once the run ends.
async fn enqueue_bot_message_push_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    bot_id: Uuid,
    source_run_id: Option<Uuid>,
    msg: &ChannelMessage,
) -> Result<(), DbError> {
    let Some(row) = sqlx::query(
        r#"
        SELECT b.owner_user_id, b.name AS bot_name, c.kind AS channel_kind, c.name AS channel_name
        FROM bots b
        JOIN channels c ON c.id = $2
        WHERE b.id = $1
          AND c.kind <> 'agent_dm'
          AND c.archived_at IS NULL
          AND EXISTS (
              SELECT 1 FROM push_devices pd WHERE pd.user_id = b.owner_user_id AND pd.active = true
          )
        "#,
    )
    .bind(bot_id)
    .bind(channel_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let owner: String = row.try_get("owner_user_id")?;
    let bot_name: String = row.try_get("bot_name")?;
    let channel_kind: String = row.try_get("channel_kind")?;
    let channel_name: Option<String> = row.try_get("channel_name")?;
    let title = match channel_name.filter(|n| !n.trim().is_empty()) {
        Some(name) if channel_kind != "bot_dm" => format!("{bot_name} · {name}"),
        _ => bot_name,
    };
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, entity_id, payload, status, attempts, available_at, created_at)
        VALUES ($1, 'push', 'push.notification', $2, $3, 'pending', 0, now(), now())
        "#,
    )
    .bind(new_uuid_v7())
    .bind(channel_id.to_string())
    .bind(json!({
        "userId": owner,
        "kind": "message",
        "title": title,
        "body": msg.content,
        "channelId": channel_id,
        "runId": source_run_id,
        "isFinal": source_run_id.is_none(),
        "data": {
            "kind": "message",
            "channelId": channel_id,
            "messageId": msg.id,
        }
    }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_channel_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(CHANNEL_ADVISORY_LOCK_NS)
        .bind(channel_lock_key(channel_id))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn settle_open_questions_in_scope_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    root_message_id: Option<Uuid>,
    reason: QuestionDismissalReason,
) -> Result<Vec<Uuid>, DbError> {
    let root_str = root_message_id.map(|u| u.to_string());
    let rows = sqlx::query(
        r#"
        SELECT id, metadata
        FROM channel_messages
        WHERE channel_id = $1
          AND (metadata->>'type' = 'question' OR metadata->'widget'->>'kind' = 'question')
          AND (
              ($2::text IS NULL AND (metadata->>'rootMessageId' IS NULL OR metadata->>'rootMessageId' = ''))
              OR ($2::text IS NOT NULL AND metadata->>'rootMessageId' = $2)
          )
        FOR UPDATE
        "#,
    )
    .bind(channel_id)
    .bind(&root_str)
    .fetch_all(&mut **tx)
    .await?;

    let mut settled_ids = Vec::new();
    for r in rows {
        let mid: Uuid = r.try_get("id")?;
        let mut meta: Value = r.try_get("metadata")?;
        if let Some(state) = QuestionCardState::from_metadata(&meta)
            && state.is_open()
        {
            if let Some(widget) = meta.get_mut("widget").and_then(Value::as_object_mut) {
                widget.insert("widgetDismissalReason".to_owned(), json!(reason.as_str()));
                widget.insert("dismissedAt".to_owned(), json!(Utc::now()));
            }
            sqlx::query(
                "UPDATE channel_messages SET metadata = $2, updated_at = now() WHERE id = $1",
            )
            .bind(mid)
            .bind(&meta)
            .execute(&mut **tx)
            .await?;
            settled_ids.push(mid);
        }
    }
    Ok(settled_ids)
}

pub(crate) fn row_to_channel(r: &sqlx::postgres::PgRow) -> Result<Channel, DbError> {
    let kind: ChannelKind = r.try_get::<String, _>("kind")?.parse()?;
    Ok(Channel {
        id: r.try_get("id")?,
        kind,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        direct_key: r.try_get("direct_key")?,
        group_mode: r.try_get::<String, _>("group_mode")?.parse()?,
        avatar_path: r.try_get("avatar_path")?,
        working_directory: r.try_get("working_directory")?,
        notifications_muted: r.try_get("notifications_muted")?,
        muted_through_notification_seq: r.try_get("muted_through_notification_seq")?,
        hidden_from_sidebar: r.try_get("hidden_from_sidebar")?,
        metadata: r.try_get("metadata")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        archived_at: r.try_get("archived_at")?,
    })
}

pub(crate) fn row_to_message(r: &sqlx::postgres::PgRow) -> Result<ChannelMessage, DbError> {
    let sender_kind: MessageSenderKind = r.try_get::<String, _>("sender_kind")?.parse()?;
    let message_status: MessageStatus = r.try_get::<String, _>("message_status")?.parse()?;
    Ok(ChannelMessage {
        id: r.try_get("id")?,
        sequence: r.try_get("sequence")?,
        channel_id: r.try_get("channel_id")?,
        sender_kind,
        sender_bot_id: r.try_get("sender_bot_id")?,
        source_run_id: r.try_get("source_run_id")?,
        conversation_source: r.try_get("conversation_source")?,
        upstream_item_id: r.try_get("upstream_item_id")?,
        message_status,
        client_id: r.try_get("client_id")?,
        client_id_scope: r.try_get("client_id_scope")?,
        content: r.try_get("content")?,
        metadata: r.try_get("metadata")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_context_session(r: &sqlx::postgres::PgRow) -> Result<ContextSession, DbError> {
    let continuity: ContextContinuity = r.try_get::<String, _>("continuity")?.parse()?;
    Ok(ContextSession {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        scope: r.try_get("scope")?,
        scope_id: r.try_get("scope_id")?,
        continuity,
        runtime_session_id: r.try_get("runtime_session_id")?,
        runtime_session_path: r.try_get("runtime_session_path")?,
        inference_provider: r.try_get("inference_provider")?,
        inference_model: r.try_get("inference_model")?,
        compaction_epoch: r.try_get("compaction_epoch")?,
        last_archive_id: r.try_get("last_archive_id")?,
        prompt_snapshot: r.try_get("prompt_snapshot")?,
        compactions: r.try_get("compactions")?,
        file_states: r.try_get("file_states")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
