//! Spec 023 Parallel Tasks (`bot_tasks`), Step-Boundary Steering (`subagent_messages`),
//! and Temporary Sessions (`channels.kind = 'bot_side_chat'`) repository.

use std::collections::BTreeSet;

use botseat_core::enums::{
    BotTaskDeliveryMode, BotTaskStatus, ChannelKind, JobQueueName, SubagentMessageSenderKind,
};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::group::routing::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    BotTask, Channel, ChannelMessage, EnqueueJob, NewEvent, Subagent, SubagentMessage,
};
use botseat_core::subagent::{
    MAX_TASK_RESULT_SUMMARY_CHARS, normalize_side_chat_title, normalize_subagent_title,
    normalize_subagent_type, truncate_utf8_chars,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::queue::JobQueueRepo;
use crate::repos::spec005_chat::{row_to_channel, row_to_message};
use crate::repos::spec005_groups::row_to_subagent;

const SPEC023_CHANNEL_LOCK_NS: i32 = 742_305;

fn channel_lock_key(channel_id: Uuid) -> i32 {
    let b = channel_id.as_bytes();
    i32::from_be_bytes([b[12], b[13], b[14], b[15]])
}

async fn lock_channel_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(SPEC023_CHANNEL_LOCK_NS)
        .bind(channel_lock_key(channel_id))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Spec023Repo {
    pool: PgPool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTaskView {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub origin_channel_id: Uuid,
    pub origin_channel_name: Option<String>,
    pub origin_channel_kind: Option<String>,
    pub origin_message_id: Option<Uuid>,
    pub assignment_no: i32,
    pub generation: i64,
    pub delivery_mode: BotTaskDeliveryMode,
    pub viewed_generation: i64,
    pub has_unread_result: bool,
    pub result_ref: Option<Value>,
    pub active_subagent_id: Option<Uuid>,
    pub latest_run_id: Option<Uuid>,
    pub title: String,
    pub status: BotTaskStatus,
    pub workspace_subdir: String,
    pub result_summary: Option<String>,
    pub last_error: Option<String>,
    pub pending_approval_id: Option<Uuid>,
    pub pending_approval_message_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTaskRunStep {
    pub id: Uuid,
    pub sequence: i32,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub detail: Option<String>,
    pub tool_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTaskDetailView {
    #[serde(flatten)]
    pub task: BotTaskView,
    pub subagent_type: Option<String>,
    pub subagent_status: Option<String>,
    pub prompt: Option<String>,
    pub result_text: Option<String>,
    pub messages: Vec<SubagentMessage>,
    #[serde(default)]
    pub steps: Vec<BotTaskRunStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SideChatView {
    pub channel_id: Uuid,
    pub bot_id: Uuid,
    pub name: String,
    pub is_open: bool,
    pub unread_count: i64,
    pub last_message_preview: Option<String>,
    pub active_task_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct CreateTaskWithSubagentInput {
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub origin_channel_id: Uuid,
    pub origin_message_id: Option<Uuid>,
    pub assignment_no: i32,
    pub delivery_mode: BotTaskDeliveryMode,
    pub parent_run_id: Uuid,
    pub launch_call_id: String,
    pub raw_subagent_type: Option<String>,
    pub title: Option<String>,
    pub prompt: String,
    pub model: Option<String>,
    pub executor_profile: Option<String>,
    pub inference_provider: Option<String>,
    pub inference_reasoning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreateQuickTaskInput {
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub origin_channel_id: Uuid,
    pub client_id: String,
    pub title: Option<String>,
    pub prompt: String,
    pub delivery_mode: BotTaskDeliveryMode,
    pub raw_subagent_type: Option<String>,
    pub model: Option<String>,
    pub executor_profile: Option<String>,
    pub inference_provider: Option<String>,
    pub inference_reasoning: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SteerTaskOutcome {
    pub task: BotTask,
    pub message: SubagentMessage,
    pub delivery: String,
    pub was_duplicate: bool,
    pub subagent_id: Uuid,
}

#[derive(Debug, Clone)]
pub struct CancelTaskOutcome {
    pub task: BotTask,
    pub cancelled_subagent_ids: Vec<Uuid>,
    pub cancelled_run_ids: Vec<Uuid>,
    pub cancelled_approval_ids: Vec<Uuid>,
    pub active_remote_runs: Vec<(Uuid, Uuid)>,
}

#[derive(Debug, Clone)]
pub struct CreateSideChatInput {
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub client_id: String,
    pub name: Option<String>,
    pub initial_message: Option<String>,
    pub delivery_mode: BotTaskDeliveryMode,
}

#[derive(Debug, Clone)]
pub struct CreateSideChatOutcome {
    pub side_chat: SideChatView,
    pub channel: Channel,
    pub initial_message: Option<ChannelMessage>,
    pub was_duplicate: bool,
}

#[derive(Debug, Clone)]
pub struct BeginDeleteSideChatOutcome {
    pub channel_id: Uuid,
    pub bot_id: Uuid,
    pub task_ids: Vec<Uuid>,
    pub subagent_ids: Vec<Uuid>,
    pub run_ids: Vec<Uuid>,
    pub context_session_ids: Vec<Uuid>,
    pub active_remote_runs: Vec<(Uuid, Uuid)>,
    pub already_deleted: bool,
}

impl Spec023Repo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // Parallel Tasks (`bot_tasks`)
    // ------------------------------------------------------------------------

    /// Atomically create a user-facing `bot_tasks` row together with its internal `subagents`
    /// worker, commit-ordered events, and `BotWake(subagent_run)` job.
    /// Deduplicates by `(origin_channel_id, origin_message_id, assignment_no)` when
    /// `origin_message_id` is provided.
    pub async fn create_task_with_subagent(
        &self,
        input: &CreateTaskWithSubagentInput,
    ) -> Result<(BotTask, Subagent, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, input.origin_channel_id).await?;

        ensure_channel_writable_in_tx(&mut tx, input.origin_channel_id).await?;

        if let Some(origin_msg_id) = input.origin_message_id
            && let Some(existing_row) = sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                       origin_message_id, assignment_no, generation, delivery_mode,
                       viewed_generation, result_ref, active_subagent_id, latest_run_id,
                       title, status, workspace_subdir, result_summary, last_error,
                       created_at, updated_at, completed_at
                FROM bot_tasks
                WHERE origin_channel_id = $1
                  AND origin_message_id = $2
                  AND assignment_no = $3
                LIMIT 1
                "#,
            )
            .bind(input.origin_channel_id)
            .bind(origin_msg_id)
            .bind(input.assignment_no.max(1))
            .fetch_optional(&mut *tx)
            .await?
        {
            let task = row_to_bot_task(&existing_row)?;
            if let Some(sub_id) = task.active_subagent_id
                && let Some(sub_row) = fetch_subagent_in_tx(&mut tx, sub_id).await?
            {
                tx.commit().await?;
                return Ok((task, sub_row, true));
            }
        }

        let (task, sub) = insert_task_and_subagent_in_tx(&mut tx, input).await?;
        tx.commit().await?;
        Ok((task, sub, false))
    }

    /// Create a user-facing background task directly from the `+` quick-dispatch endpoint.
    /// Writes a non-waking `sender_kind='system'` anchor message (`metadata.kind='task_anchor'`)
    /// deduplicated by `(origin_channel_id, 'task_anchor', client_id)`, and dispatches the
    /// background subagent WITHOUT creating a foreground `user_turn` wake.
    pub async fn create_quick_task(
        &self,
        input: &CreateQuickTaskInput,
    ) -> Result<(BotTask, Subagent, bool), DbError> {
        let client_id = input.client_id.trim();
        if client_id.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "client_id_required",
                "clientId is required for task creation",
            )));
        }
        let prompt = input.prompt.trim();
        if prompt.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "prompt_required",
                "prompt is required",
            )));
        }

        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, input.origin_channel_id).await?;
        ensure_channel_writable_in_tx(&mut tx, input.origin_channel_id).await?;

        // Check idempotent anchor message
        if let Some(anchor_msg_id) = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT id FROM channel_messages
            WHERE channel_id = $1 AND client_id_scope = 'task_anchor' AND client_id = $2
            LIMIT 1
            "#,
        )
        .bind(input.origin_channel_id)
        .bind(client_id)
        .fetch_optional(&mut *tx)
        .await?
            && let Some(task_row) = sqlx::query(
                r#"
                SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                       origin_message_id, assignment_no, generation, delivery_mode,
                       viewed_generation, result_ref, active_subagent_id, latest_run_id,
                       title, status, workspace_subdir, result_summary, last_error,
                       created_at, updated_at, completed_at
                FROM bot_tasks
                WHERE origin_channel_id = $1 AND origin_message_id = $2 AND assignment_no = 1
                LIMIT 1
                "#,
            )
            .bind(input.origin_channel_id)
            .bind(anchor_msg_id)
            .fetch_optional(&mut *tx)
            .await?
        {
            let task = row_to_bot_task(&task_row)?;
            if let Some(sub_id) = task.active_subagent_id
                && let Some(sub) = fetch_subagent_in_tx(&mut tx, sub_id).await?
            {
                tx.commit().await?;
                return Ok((task, sub, true));
            }
        }

        let anchor_msg_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, client_id, client_id_scope,
                content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'system', NULL, NULL, 'channel', 'completed', $3, 'task_anchor', '', $4, now(), now())
            "#,
        )
        .bind(anchor_msg_id)
        .bind(input.origin_channel_id)
        .bind(client_id)
        .bind(json!({
            "kind": "task_anchor",
            "wakeBot": false,
            "skipHistory": true,
            "clientId": client_id,
        }))
        .execute(&mut *tx)
        .await?;

        let synthetic_parent_run_id = new_uuid_v7();
        let launch_call_id = format!("quick-task:{client_id}");
        let create_in = CreateTaskWithSubagentInput {
            bot_id: input.bot_id,
            owner_user_id: input.owner_user_id.clone(),
            ownership_epoch: input.ownership_epoch,
            origin_channel_id: input.origin_channel_id,
            origin_message_id: Some(anchor_msg_id),
            assignment_no: 1,
            delivery_mode: input.delivery_mode,
            parent_run_id: synthetic_parent_run_id,
            launch_call_id,
            raw_subagent_type: input.raw_subagent_type.clone(),
            title: input.title.clone(),
            prompt: prompt.to_owned(),
            model: input.model.clone(),
            executor_profile: input.executor_profile.clone(),
            inference_provider: input.inference_provider.clone(),
            inference_reasoning: input.inference_reasoning.clone(),
        };

        let (task, sub) = insert_task_and_subagent_in_tx(&mut tx, &create_in).await?;
        tx.commit().await?;
        Ok((task, sub, false))
    }

    pub async fn get_task(&self, task_id: Uuid) -> Result<Option<BotTask>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                   origin_message_id, assignment_no, generation, delivery_mode,
                   viewed_generation, result_ref, active_subagent_id, latest_run_id,
                   title, status, workspace_subdir, result_summary, last_error,
                   created_at, updated_at, completed_at
            FROM bot_tasks
            WHERE id = $1
            "#,
        )
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_bot_task).transpose()
    }

    pub async fn get_task_by_subagent(
        &self,
        subagent_id: Uuid,
    ) -> Result<Option<BotTask>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT t.id, t.bot_id, t.owner_user_id, t.ownership_epoch, t.origin_channel_id,
                   t.origin_message_id, t.assignment_no, t.generation, t.delivery_mode,
                   t.viewed_generation, t.result_ref, t.active_subagent_id, t.latest_run_id,
                   t.title, t.status, t.workspace_subdir, t.result_summary, t.last_error,
                   t.created_at, t.updated_at, t.completed_at
            FROM bot_tasks t
            JOIN subagents s ON s.task_id = t.id
            WHERE s.id = $1
            LIMIT 1
            "#,
        )
        .bind(subagent_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_bot_task).transpose()
    }

    /// List tasks for a bot scoped to `(owner_user_id, ownership_epoch)`:
    /// active tasks ordered by `created_at ASC`, followed by recent completed/failed/cancelled
    /// tasks ordered by `updated_at DESC`.
    pub async fn list_tasks_for_bot(
        &self,
        bot_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        include_completed: bool,
        limit: i64,
    ) -> Result<Vec<BotTaskView>, DbError> {
        let clamped = limit.clamp(1, 100);
        let rows = sqlx::query(
            r#"
            SELECT t.id, t.bot_id, t.owner_user_id, t.ownership_epoch, t.origin_channel_id,
                   c.name AS origin_channel_name, c.kind AS origin_channel_kind,
                   t.origin_message_id, t.assignment_no, t.generation, t.delivery_mode,
                   t.viewed_generation, t.result_ref, t.active_subagent_id, t.latest_run_id,
                   t.title, t.status, t.workspace_subdir, t.result_summary, t.last_error,
                   t.created_at, t.updated_at, t.completed_at,
                   pa.id AS pending_approval_id,
                   pa.message_id AS pending_approval_message_id
            FROM bot_tasks t
            LEFT JOIN channels c ON c.id = t.origin_channel_id
            LEFT JOIN LATERAL (
                SELECT a.id, a.message_id
                FROM approval_requests a
                WHERE a.bot_id = t.bot_id
                  AND a.status IN ('verification_pending', 'approval_pending', 'pending')
                  AND (
                      a.request_payload->>'taskId' = t.id::text
                      OR (t.latest_run_id IS NOT NULL AND a.run_id = t.latest_run_id)
                  )
                ORDER BY a.created_at DESC
                LIMIT 1
            ) pa ON true
            WHERE t.bot_id = $1
              AND t.owner_user_id = $2
              AND t.ownership_epoch = $3
              AND (c.id IS NULL OR (c.archived_at IS NULL AND c.metadata->'sideChat'->>'deletingAt' IS NULL))
              AND ($4::bool OR t.status IN ('queued', 'running', 'waiting_approval'))
            ORDER BY
                CASE WHEN t.status IN ('queued', 'running', 'waiting_approval') THEN 0 ELSE 1 END ASC,
                CASE WHEN t.status IN ('queued', 'running', 'waiting_approval') THEN EXTRACT(EPOCH FROM t.created_at) ELSE -EXTRACT(EPOCH FROM t.updated_at) END ASC
            LIMIT $5
            "#,
        )
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .bind(include_completed)
        .bind(clamped)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_bot_task_view).collect()
    }

    pub async fn get_task_detail(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<Option<BotTaskDetailView>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT t.id, t.bot_id, t.owner_user_id, t.ownership_epoch, t.origin_channel_id,
                   c.name AS origin_channel_name, c.kind AS origin_channel_kind,
                   t.origin_message_id, t.assignment_no, t.generation, t.delivery_mode,
                   t.viewed_generation, t.result_ref, t.active_subagent_id, t.latest_run_id,
                   t.title, t.status, t.workspace_subdir, t.result_summary, t.last_error,
                   t.created_at, t.updated_at, t.completed_at,
                   s.subagent_type, s.status AS subagent_status,
                   s.prompt AS subagent_prompt, s.result AS subagent_result,
                   s.current_run_id AS subagent_current_run_id,
                   pa.id AS pending_approval_id,
                   pa.message_id AS pending_approval_message_id
            FROM bot_tasks t
            LEFT JOIN channels c ON c.id = t.origin_channel_id
            LEFT JOIN subagents s ON s.id = t.active_subagent_id
            LEFT JOIN LATERAL (
                SELECT a.id, a.message_id
                FROM approval_requests a
                WHERE a.bot_id = t.bot_id
                  AND a.status IN ('verification_pending', 'approval_pending', 'pending')
                  AND (
                      a.request_payload->>'taskId' = t.id::text
                      OR (t.latest_run_id IS NOT NULL AND a.run_id = t.latest_run_id)
                  )
                ORDER BY a.created_at DESC
                LIMIT 1
            ) pa ON true
            WHERE t.id = $1
              AND t.bot_id = $2
              AND t.owner_user_id = $3
              AND t.ownership_epoch = $4
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let task = row_to_bot_task_view(&row)?;
        let subagent_type: Option<String> = row.try_get("subagent_type")?;
        let subagent_status: Option<String> = row.try_get("subagent_status")?;
        let prompt: Option<String> = row.try_get("subagent_prompt")?;
        let subagent_result: Option<Value> = row.try_get("subagent_result")?;
        let subagent_current_run_id: Option<Uuid> = row.try_get("subagent_current_run_id")?;
        let result_text = subagent_result.as_ref().and_then(|val| {
            if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_owned());
            }
            for key in ["lastAgentMessage", "text", "summary", "content", "message"] {
                if let Some(s) = val
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_owned());
                }
            }
            None
        });
        let messages = self.list_messages_for_task(task_id).await?;
        let steps_run_id = task.latest_run_id.or(subagent_current_run_id);
        let steps = if let Some(run_id) = steps_run_id {
            let step_rows = sqlx::query(
                r#"
                SELECT id, sequence, kind, status, payload, created_at, updated_at
                FROM run_items
                WHERE run_id = $1
                ORDER BY sequence ASC
                LIMIT 120
                "#,
            )
            .bind(run_id)
            .fetch_all(&self.pool)
            .await?;
            let mut out = Vec::with_capacity(step_rows.len());
            for sr in step_rows {
                let kind: String = sr.try_get("kind")?;
                let status: String = sr.try_get("status")?;
                let payload: Value = sr.try_get("payload")?;
                let tool_name = payload
                    .get("toolName")
                    .or_else(|| payload.get("tool"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let title = payload
                    .get("title")
                    .or_else(|| payload.get("toolName"))
                    .or_else(|| payload.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or(&kind)
                    .chars()
                    .take(160)
                    .collect::<String>();
                let raw_detail = payload
                    .get("detail")
                    .or_else(|| payload.get("text"))
                    .or_else(|| payload.get("summary"))
                    .or_else(|| payload.get("command"))
                    .or_else(|| payload.get("error"))
                    .or_else(|| payload.get("errorMessage"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.chars().take(600).collect::<String>());
                out.push(BotTaskRunStep {
                    id: sr.try_get("id")?,
                    sequence: sr.try_get("sequence")?,
                    kind,
                    status,
                    title,
                    detail: raw_detail,
                    tool_name,
                    created_at: sr.try_get("created_at")?,
                    updated_at: sr.try_get("updated_at")?,
                });
            }
            out
        } else {
            Vec::new()
        };
        Ok(Some(BotTaskDetailView {
            task,
            subagent_type,
            subagent_status,
            prompt,
            result_text,
            messages,
            steps,
        }))
    }

    /// Permanently delete a single parallel task record (and cascade its steering messages,
    /// while detaching historical `subagents.task_id` via `ON DELETE SET NULL`), emitting
    /// `bot_task.updated` so all connected clients refresh immediately.
    pub async fn delete_task(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let deleted = sqlx::query(
            r#"
            DELETE FROM bot_tasks
            WHERE id = $1
              AND bot_id = $2
              AND owner_user_id = $3
              AND ownership_epoch = $4
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;

        if deleted {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::BOT_TASK_UPDATED.to_owned(),
                    entity_id: Some(task_id.to_string()),
                    payload: json!({
                        "taskId": task_id,
                        "botId": bot_id,
                        "ownerUserId": owner_user_id,
                        "ownershipEpoch": ownership_epoch,
                        "deleted": true,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok(deleted)
    }

    /// Permanently delete all finished (`completed` / `failed` / `cancelled`) parallel task
    /// records for a bot within the caller's ownership epoch.
    pub async fn clear_finished_tasks(
        &self,
        bot_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut tx = self.pool.begin().await?;
        let deleted_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            DELETE FROM bot_tasks
            WHERE bot_id = $1
              AND owner_user_id = $2
              AND ownership_epoch = $3
              AND status IN ('completed', 'failed', 'cancelled')
            RETURNING id
            "#,
        )
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .fetch_all(&mut *tx)
        .await?;

        if !deleted_ids.is_empty() {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::BOT_TASK_UPDATED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "ownerUserId": owner_user_id,
                        "ownershipEpoch": ownership_epoch,
                        "deleted": true,
                        "deletedIds": deleted_ids,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok(deleted_ids)
    }

    pub async fn mark_task_viewed(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        viewed_generation: Option<i64>,
    ) -> Result<Option<BotTask>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE bot_tasks
            SET viewed_generation = GREATEST(viewed_generation, COALESCE($5, generation)),
                updated_at = now()
            WHERE id = $1
              AND bot_id = $2
              AND owner_user_id = $3
              AND ownership_epoch = $4
            RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                      origin_message_id, assignment_no, generation, delivery_mode,
                      viewed_generation, result_ref, active_subagent_id, latest_run_id,
                      title, status, workspace_subdir, result_summary, last_error,
                      created_at, updated_at, completed_at
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .bind(viewed_generation)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let task = row_to_bot_task(&r)?;
        emit_bot_task_updated_in_tx(&mut tx, &task).await?;
        tx.commit().await?;
        Ok(Some(task))
    }

    /// Explicitly bring a task's completed result back into its originating conversation.
    /// Strictly idempotent by `(task_id, generation, 'share')`. Never wakes the bot.
    pub async fn share_task_result_to_channel(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        expected_generation: Option<i64>,
    ) -> Result<(ChannelMessage, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                   origin_message_id, assignment_no, generation, delivery_mode,
                   viewed_generation, result_ref, active_subagent_id, latest_run_id,
                   title, status, workspace_subdir, result_summary, last_error,
                   created_at, updated_at, completed_at
            FROM bot_tasks
            WHERE id = $1 AND bot_id = $2 AND owner_user_id = $3 AND ownership_epoch = $4
            FOR UPDATE
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::Core(CoreError::not_found("task_not_found", "Task not found")))?;
        let task = row_to_bot_task(&row)?;

        if let Some(exp) = expected_generation
            && exp != task.generation
        {
            return Err(DbError::Core(CoreError::conflict(
                "task_version_conflict",
                "Task has been updated; refresh before sharing its result",
            )));
        }

        ensure_channel_writable_in_tx(&mut tx, task.origin_channel_id).await?;
        lock_channel_in_tx(&mut tx, task.origin_channel_id).await?;

        let share_key = format!("task-share:{}:g{}:share", task.id, task.generation);
        if let Some(existing) = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status, client_id,
                   client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1 AND client_id_scope = 'task_share' AND client_id = $2
            LIMIT 1
            "#,
        )
        .bind(task.origin_channel_id)
        .bind(&share_key)
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.commit().await?;
            return Ok((row_to_message(&existing)?, true));
        }

        let summary_body = task
            .result_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(task.last_error.as_deref())
            .unwrap_or("任务已完成。");
        let content = format!("**{}**\n\n{}", task.title, summary_body);
        let msg_id = new_uuid_v7();
        let inserted = sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, client_id, client_id_scope,
                content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, $4, 'channel', 'completed', $5, 'task_share', $6, $7, now(), now())
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status, client_id,
                      client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(msg_id)
        .bind(task.origin_channel_id)
        .bind(bot_id)
        .bind(task.latest_run_id)
        .bind(&share_key)
        .bind(&content)
        .bind(json!({
            "kind": "task_result_share",
            "taskId": task.id,
            "generation": task.generation,
            "title": task.title,
            "status": task.status.as_str(),
            "resultRef": task.result_ref,
        }))
        .fetch_one(&mut *tx)
        .await?;
        let msg = row_to_message(&inserted)?;

        sqlx::query(
            "UPDATE bot_tasks SET viewed_generation = GREATEST(viewed_generation, generation), updated_at = now() WHERE id = $1",
        )
        .bind(task.id)
        .execute(&mut *tx)
        .await?;

        let origin_kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                .bind(task.origin_channel_id)
                .fetch_optional(&mut *tx)
                .await?;
        let preview = truncate_utf8_chars(&msg.content, 280);
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                entity_id: Some(task.origin_channel_id.to_string()),
                payload: json!({
                    "channelId": task.origin_channel_id,
                    "channelKind": origin_kind,
                    "messageId": msg.id,
                    "sequence": msg.sequence,
                    "senderKind": msg.sender_kind,
                    "senderBotId": bot_id,
                    "content": preview,
                    "taskId": task.id,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((msg, false))
    }

    /// Fenced state transition for worker execution (running / waiting_approval / completed / failed).
    /// Rejects stale generations, stale ownership epochs, already-cancelled tasks, or deleted channels.
    #[allow(clippy::too_many_arguments)]
    pub async fn transition_task_fenced(
        &self,
        task_id: Uuid,
        expected_generation: i64,
        expected_ownership_epoch: i32,
        next_status: BotTaskStatus,
        latest_run_id: Option<Uuid>,
        result_summary: Option<&str>,
        result_ref: Option<Value>,
        last_error: Option<&str>,
    ) -> Result<Option<BotTask>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT t.id, t.bot_id, t.owner_user_id, t.ownership_epoch, t.origin_channel_id,
                   t.origin_message_id, t.assignment_no, t.generation, t.delivery_mode,
                   t.viewed_generation, t.result_ref, t.active_subagent_id, t.latest_run_id,
                   t.title, t.status, t.workspace_subdir, t.result_summary, t.last_error,
                   t.created_at, t.updated_at, t.completed_at,
                   c.archived_at AS channel_archived_at,
                   c.metadata->'sideChat'->>'deletingAt' AS channel_deleting_at,
                   b.ownership_epoch AS current_bot_epoch,
                   b.enterprise_lifecycle AS bot_lifecycle
            FROM bot_tasks t
            JOIN channels c ON c.id = t.origin_channel_id
            JOIN bots b ON b.id = t.bot_id
            WHERE t.id = $1
            FOR UPDATE OF t
            "#,
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let current = row_to_bot_task(&r)?;
        let ch_archived: Option<DateTime<Utc>> = r.try_get("channel_archived_at")?;
        let ch_deleting: Option<String> = r.try_get("channel_deleting_at")?;
        let current_bot_epoch: i32 = r.try_get("current_bot_epoch")?;
        let bot_lifecycle: String = r.try_get("bot_lifecycle")?;

        if current.generation != expected_generation
            || current.ownership_epoch != expected_ownership_epoch
            || current_bot_epoch != expected_ownership_epoch
            || current.status == BotTaskStatus::Cancelled
            || ch_archived.is_some()
            || ch_deleting.is_some()
            || matches!(bot_lifecycle.as_str(), "frozen" | "transferred")
        {
            tx.commit().await?;
            return Ok(None);
        }

        let truncated_summary =
            result_summary.map(|s| truncate_utf8_chars(s, MAX_TASK_RESULT_SUMMARY_CHARS));
        let completed_at = if next_status.is_terminal() {
            Some(Utc::now())
        } else {
            None
        };

        let updated_row = sqlx::query(
            r#"
            UPDATE bot_tasks
            SET status = $2,
                latest_run_id = COALESCE($3, latest_run_id),
                result_summary = COALESCE($4, result_summary),
                result_ref = COALESCE($5, result_ref),
                last_error = $6,
                completed_at = COALESCE($7, completed_at),
                updated_at = now()
            WHERE id = $1
            RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                      origin_message_id, assignment_no, generation, delivery_mode,
                      viewed_generation, result_ref, active_subagent_id, latest_run_id,
                      title, status, workspace_subdir, result_summary, last_error,
                      created_at, updated_at, completed_at
            "#,
        )
        .bind(task_id)
        .bind(next_status.as_str())
        .bind(latest_run_id)
        .bind(truncated_summary)
        .bind(result_ref)
        .bind(last_error)
        .bind(completed_at)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_bot_task(&updated_row)?;
        emit_bot_task_updated_in_tx(&mut tx, &updated).await?;
        tx.commit().await?;
        Ok(Some(updated))
    }

    /// Resume a task that was paused in `waiting_approval` once its approval request is approved.
    /// Increments `generation`, reactivates the existing root subagent, and enqueues `subagent_run`.
    pub async fn resume_task_after_approval(
        &self,
        task_id: Uuid,
        expected_generation: i64,
        approval_id: Uuid,
        approval_note: Option<&str>,
    ) -> Result<Option<BotTask>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                   origin_message_id, assignment_no, generation, delivery_mode,
                   viewed_generation, result_ref, active_subagent_id, latest_run_id,
                   title, status, workspace_subdir, result_summary, last_error,
                   created_at, updated_at, completed_at
            FROM bot_tasks
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let task = row_to_bot_task(&r)?;
        if task.generation < expected_generation
            || task.status == BotTaskStatus::Cancelled
            || !matches!(
                task.status,
                BotTaskStatus::WaitingApproval | BotTaskStatus::Running | BotTaskStatus::Queued
            )
        {
            tx.commit().await?;
            return Ok(None);
        }
        ensure_channel_writable_in_tx(&mut tx, task.origin_channel_id).await?;

        let Some(sub_id) = task.active_subagent_id else {
            tx.commit().await?;
            return Ok(None);
        };

        // When a sibling approval card from the same earlier generation already resumed the task
        // (`task.generation > expected_generation`) and the task is currently running/queued, deliver
        // the additional approval notification to the active subagent without invalidating the
        // in-flight generation. If the task is waiting for approval again, bump generation and resume.
        if task.generation > expected_generation && task.status != BotTaskStatus::WaitingApproval {
            if let Some(note) = approval_note.filter(|s| !s.trim().is_empty()) {
                let _ = enqueue_subagent_message_in_tx(
                    &mut tx,
                    sub_id,
                    Some(task_id),
                    SubagentMessageSenderKind::ParentAgent,
                    &format!("approval-resume:{approval_id}"),
                    note,
                )
                .await?;
            }
            tx.commit().await?;
            return Ok(Some(task));
        }

        let next_gen = task.generation + 1;
        let updated_row = sqlx::query(
            r#"
            UPDATE bot_tasks
            SET generation = $2,
                status = 'queued',
                last_error = NULL,
                completed_at = NULL,
                updated_at = now()
            WHERE id = $1
            RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                      origin_message_id, assignment_no, generation, delivery_mode,
                      viewed_generation, result_ref, active_subagent_id, latest_run_id,
                      title, status, workspace_subdir, result_summary, last_error,
                      created_at, updated_at, completed_at
            "#,
        )
        .bind(task_id)
        .bind(next_gen)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_bot_task(&updated_row)?;

        if let Some(note) = approval_note.filter(|s| !s.trim().is_empty()) {
            let _ = enqueue_subagent_message_in_tx(
                &mut tx,
                sub_id,
                Some(task_id),
                SubagentMessageSenderKind::ParentAgent,
                &format!("approval-resume:{approval_id}"),
                note,
            )
            .await?;
        }

        sqlx::query(
            r#"
            UPDATE subagents
            SET status = 'queued',
                task_generation = $2,
                current_run_id = NULL,
                error = NULL,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(sub_id)
        .bind(next_gen)
        .execute(&mut *tx)
        .await?;

        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "subagent_run",
                "subagentId": sub_id,
                "parentBotId": updated.bot_id,
                "taskId": updated.id,
                "taskGeneration": next_gen,
                "resumedFromApprovalId": approval_id,
            }),
        );
        job.dedupe_key = Some(format!(
            "subagent-run:{sub_id}:g{next_gen}:approval-{approval_id}"
        ));
        let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SUBAGENT_RESUMED.to_owned(),
                entity_id: Some(sub_id.to_string()),
                payload: json!({
                    "subagentId": sub_id,
                    "taskId": updated.id,
                    "parentBotId": updated.bot_id,
                    "parentChannelId": updated.origin_channel_id,
                    "generation": next_gen,
                    "approvalId": approval_id,
                }),
            },
        )
        .await?;
        emit_bot_task_updated_in_tx(&mut tx, &updated).await?;

        tx.commit().await?;
        Ok(Some(updated))
    }

    /// Targeted cancellation of a single user task and its descendant subagents only.
    /// Never cancels sibling tasks that may share the same parent foreground run.
    pub async fn cancel_task(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        expected_generation: Option<i64>,
        reason: &str,
    ) -> Result<Option<CancelTaskOutcome>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                   origin_message_id, assignment_no, generation, delivery_mode,
                   viewed_generation, result_ref, active_subagent_id, latest_run_id,
                   title, status, workspace_subdir, result_summary, last_error,
                   created_at, updated_at, completed_at
            FROM bot_tasks
            WHERE id = $1 AND bot_id = $2 AND owner_user_id = $3 AND ownership_epoch = $4
            FOR UPDATE
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let task = row_to_bot_task(&r)?;

        if task.status == BotTaskStatus::Cancelled {
            tx.commit().await?;
            return Ok(Some(CancelTaskOutcome {
                task,
                cancelled_subagent_ids: Vec::new(),
                cancelled_run_ids: Vec::new(),
                cancelled_approval_ids: Vec::new(),
                active_remote_runs: Vec::new(),
            }));
        }

        if let Some(exp) = expected_generation
            && exp != task.generation
        {
            return Err(DbError::Core(CoreError::conflict(
                "task_version_conflict",
                "Task version changed; refresh before stopping",
            )));
        }

        let now = Utc::now();
        let next_gen = task.generation + 1;

        // Collect ONLY subagents belonging to this task and descendants launched by those subagents' own runs
        let sub_rows = sqlx::query(
            r#"
            WITH RECURSIVE target_subs AS (
                SELECT id, current_run_id
                FROM subagents
                WHERE task_id = $1
                   OR ($2::uuid IS NOT NULL AND id = $2)
                UNION
                SELECT child.id, child.current_run_id
                FROM subagents child
                JOIN target_subs parent ON parent.current_run_id IS NOT NULL
                    AND child.parent_run_id = parent.current_run_id
            )
            SELECT DISTINCT id, current_run_id FROM target_subs
            "#,
        )
        .bind(task_id)
        .bind(task.active_subagent_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut sub_ids = Vec::new();
        let mut run_id_set = BTreeSet::new();
        if let Some(rid) = task.latest_run_id {
            run_id_set.insert(rid);
        }
        for sr in sub_rows {
            let sid: Uuid = sr.try_get("id")?;
            sub_ids.push(sid);
            if let Some(crid) = sr.try_get::<Option<Uuid>, _>("current_run_id")? {
                run_id_set.insert(crid);
            }
        }
        let run_ids: Vec<Uuid> = run_id_set.into_iter().collect();

        // 1. Fence bot_tasks row
        let updated_row = sqlx::query(
            r#"
            UPDATE bot_tasks
            SET status = 'cancelled',
                generation = $2,
                last_error = $3,
                completed_at = COALESCE(completed_at, $4),
                updated_at = $4
            WHERE id = $1
            RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                      origin_message_id, assignment_no, generation, delivery_mode,
                      viewed_generation, result_ref, active_subagent_id, latest_run_id,
                      title, status, workspace_subdir, result_summary, last_error,
                      created_at, updated_at, completed_at
            "#,
        )
        .bind(task_id)
        .bind(next_gen)
        .bind(reason)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        let updated_task = row_to_bot_task(&updated_row)?;

        // 2. Stop target subagents
        if !sub_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE subagents
                SET status = 'stopped',
                    error = COALESCE(error, $2),
                    updated_at = $3
                WHERE id = ANY($1)
                  AND status NOT IN ('completed', 'failed', 'stopped', 'cancelled')
                "#,
            )
            .bind(&sub_ids)
            .bind(reason)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        // 3. Cancel active/queued runs & release leases
        let mut active_remote_runs = Vec::new();
        let mut actually_cancelled_runs = Vec::new();
        if !run_ids.is_empty() {
            let active_rows = sqlx::query(
                r#"
                SELECT id, target_computer_id, status
                FROM runs
                WHERE id = ANY($1)
                  AND status IN ('queued', 'running')
                FOR UPDATE
                "#,
            )
            .bind(&run_ids)
            .fetch_all(&mut *tx)
            .await?;

            for ar in active_rows {
                let rid: Uuid = ar.try_get("id")?;
                let comp_id: Option<Uuid> = ar.try_get("target_computer_id")?;
                let st: String = ar.try_get("status")?;
                actually_cancelled_runs.push(rid);
                if st == "running"
                    && let Some(cid) = comp_id
                {
                    active_remote_runs.push((rid, cid));
                }
            }

            if !actually_cancelled_runs.is_empty() {
                sqlx::query(
                    r#"
                    UPDATE runs
                    SET status = 'cancelled',
                        error = $2,
                        result_summary = jsonb_set(
                            COALESCE(result_summary, '{}'::jsonb),
                            '{cancelTransportPending}',
                            to_jsonb(status = 'running' AND target_computer_id IS NOT NULL)
                        ),
                        request_next_check_at = NULL,
                        completed_at = $3,
                        updated_at = $3
                    WHERE id = ANY($1)
                    "#,
                )
                .bind(&actually_cancelled_runs)
                .bind(reason)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            }

            sqlx::query("DELETE FROM bot_run_leases WHERE run_id = ANY($1)")
                .bind(&run_ids)
                .execute(&mut *tx)
                .await?;
        }

        if !sub_ids.is_empty() {
            let scopes: Vec<String> = sub_ids
                .iter()
                .map(|id| BotLeaseScope::Subagent(*id).as_scope_key())
                .collect();
            sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1 AND scope = ANY($2)")
                .bind(bot_id)
                .bind(&scopes)
                .execute(&mut *tx)
                .await?;
        }

        // 4. Cancel queued/running job_queue wakes for this task, its subagents, and its runs
        let sub_id_strs: Vec<String> = sub_ids.iter().map(Uuid::to_string).collect();
        let run_id_strs: Vec<String> = run_ids.iter().map(Uuid::to_string).collect();
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = $4
            WHERE status IN ('queued', 'running')
              AND (
                  payload->>'taskId' = $1
                  OR (cardinality($2::text[]) > 0 AND payload->>'subagentId' = ANY($2))
                  OR (cardinality($3::text[]) > 0 AND payload->>'runId' = ANY($3))
              )
            "#,
        )
        .bind(task_id.to_string())
        .bind(&sub_id_strs)
        .bind(&run_id_strs)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        // 5. Expire pending approvals belonging to this task / subagents / runs
        let cancelled_approval_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            UPDATE approval_requests
            SET status = 'expired',
                updated_at = $4
            WHERE status IN ('verification_pending', 'approval_pending', 'pending', 'approved')
              AND consumed_at IS NULL
              AND (
                  request_payload->>'taskId' = $1
                  OR (cardinality($2::text[]) > 0 AND request_payload->>'subagentId' = ANY($2))
                  OR (cardinality($3::uuid[]) > 0 AND run_id = ANY($3))
              )
            RETURNING id
            "#,
        )
        .bind(task_id.to_string())
        .bind(&sub_id_strs)
        .bind(&run_ids)
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;

        // 6. Emit commit-ordered events
        for sid in &sub_ids {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::SUBAGENT_STOPPED.to_owned(),
                    entity_id: Some(sid.to_string()),
                    payload: json!({
                        "subagentId": sid,
                        "taskId": task_id,
                        "parentBotId": bot_id,
                        "parentChannelId": updated_task.origin_channel_id,
                        "status": "stopped",
                        "reason": reason,
                    }),
                },
            )
            .await?;
        }
        for rid in &actually_cancelled_runs {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::RUN_CANCELLED.to_owned(),
                    entity_id: Some(rid.to_string()),
                    payload: json!({
                        "runId": rid,
                        "botId": bot_id,
                        "channelId": updated_task.origin_channel_id,
                        "taskId": task_id,
                        "reason": reason,
                    }),
                },
            )
            .await?;
        }
        emit_bot_task_updated_in_tx(&mut tx, &updated_task).await?;

        tx.commit().await?;
        Ok(Some(CancelTaskOutcome {
            task: updated_task,
            cancelled_subagent_ids: sub_ids,
            cancelled_run_ids: actually_cancelled_runs,
            cancelled_approval_ids,
            active_remote_runs,
        }))
    }

    // ------------------------------------------------------------------------
    // Step-Boundary Steering (`subagent_messages`)
    // ------------------------------------------------------------------------

    /// Append a steering message to a subagent inbox (idempotent on `(subagent_id, client_id)`).
    pub async fn enqueue_subagent_message(
        &self,
        subagent_id: Uuid,
        task_id: Option<Uuid>,
        sender_kind: SubagentMessageSenderKind,
        client_id: &str,
        content: &str,
    ) -> Result<(SubagentMessage, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        let res = enqueue_subagent_message_in_tx(
            &mut tx,
            subagent_id,
            task_id,
            sender_kind,
            client_id,
            content,
        )
        .await?;
        tx.commit().await?;
        Ok(res)
    }

    /// Deliver user-targeted steering to a task.
    /// - Active (`queued` / `running`): queues into `subagent_messages` (`delivery = "queued"`).
    /// - `waiting_approval`: queues into `subagent_messages` (`delivery = "waiting_approval"`).
    /// - `completed` / `failed`: increments `generation`, queues the instruction, and resumes the
    ///   existing subagent (`delivery = "resumed"`).
    /// - `cancelled`: returns `409 task_version_conflict`.
    #[allow(clippy::too_many_arguments)]
    pub async fn steer_or_resume_task(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        expected_generation: Option<i64>,
        client_id: &str,
        content: &str,
    ) -> Result<SteerTaskOutcome, DbError> {
        let clean_cid = client_id.trim();
        let clean_content = content.trim();
        if clean_cid.is_empty() || clean_content.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "invalid_steer_message",
                "clientId and non-empty content are required",
            )));
        }

        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                   origin_message_id, assignment_no, generation, delivery_mode,
                   viewed_generation, result_ref, active_subagent_id, latest_run_id,
                   title, status, workspace_subdir, result_summary, last_error,
                   created_at, updated_at, completed_at
            FROM bot_tasks
            WHERE id = $1 AND bot_id = $2 AND owner_user_id = $3 AND ownership_epoch = $4
            FOR UPDATE
            "#,
        )
        .bind(task_id)
        .bind(bot_id)
        .bind(owner_user_id)
        .bind(ownership_epoch)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::Core(CoreError::not_found("task_not_found", "Task not found")))?;

        let task = row_to_bot_task(&row)?;
        ensure_channel_writable_in_tx(&mut tx, task.origin_channel_id).await?;

        let sub_id = task.active_subagent_id.ok_or_else(|| {
            DbError::Core(CoreError::conflict(
                "subagent_not_found",
                "Task has no backing subagent",
            ))
        })?;

        // Check client_id idempotency BEFORE generation check so retried requests after a resume
        // succeed idempotently with their original message.
        if let Some(existing_msg) = sqlx::query(
            r#"
            SELECT id, subagent_id, task_id, sender_kind, client_id, sequence, content,
                   consumed_at, created_at
            FROM subagent_messages
            WHERE subagent_id = $1 AND client_id = $2
            LIMIT 1
            "#,
        )
        .bind(sub_id)
        .bind(clean_cid)
        .fetch_optional(&mut *tx)
        .await?
        {
            let msg = row_to_subagent_message(&existing_msg)?;
            let delivery = match task.status {
                BotTaskStatus::WaitingApproval => "waiting_approval",
                BotTaskStatus::Queued => "resumed",
                _ => "queued",
            };
            tx.commit().await?;
            return Ok(SteerTaskOutcome {
                task,
                message: msg,
                delivery: delivery.to_owned(),
                was_duplicate: true,
                subagent_id: sub_id,
            });
        }

        if task.status == BotTaskStatus::Cancelled {
            return Err(DbError::Core(CoreError::conflict(
                "task_version_conflict",
                "Cancelled tasks cannot be resumed or steered",
            )));
        }

        if let Some(exp) = expected_generation
            && exp != task.generation
        {
            return Err(DbError::Core(CoreError::conflict(
                "task_version_conflict",
                "Task has been updated; refresh and retry",
            )));
        }

        let (msg, was_duplicate) = enqueue_subagent_message_in_tx(
            &mut tx,
            sub_id,
            Some(task.id),
            SubagentMessageSenderKind::UserSteer,
            clean_cid,
            clean_content,
        )
        .await?;

        match task.status {
            BotTaskStatus::Queued | BotTaskStatus::Running => {
                tx.commit().await?;
                Ok(SteerTaskOutcome {
                    task,
                    message: msg,
                    delivery: "queued".to_owned(),
                    was_duplicate,
                    subagent_id: sub_id,
                })
            }
            BotTaskStatus::WaitingApproval => {
                tx.commit().await?;
                Ok(SteerTaskOutcome {
                    task,
                    message: msg,
                    delivery: "waiting_approval".to_owned(),
                    was_duplicate,
                    subagent_id: sub_id,
                })
            }
            BotTaskStatus::Completed | BotTaskStatus::Failed => {
                let next_gen = task.generation + 1;
                let updated_row = sqlx::query(
                    r#"
                    UPDATE bot_tasks
                    SET generation = $2,
                        status = 'queued',
                        last_error = NULL,
                        completed_at = NULL,
                        updated_at = now()
                    WHERE id = $1
                    RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                              origin_message_id, assignment_no, generation, delivery_mode,
                              viewed_generation, result_ref, active_subagent_id, latest_run_id,
                              title, status, workspace_subdir, result_summary, last_error,
                              created_at, updated_at, completed_at
                    "#,
                )
                .bind(task.id)
                .bind(next_gen)
                .fetch_one(&mut *tx)
                .await?;
                let updated_task = row_to_bot_task(&updated_row)?;

                sqlx::query(
                    r#"
                    UPDATE subagents
                    SET status = 'queued',
                        task_generation = $2,
                        current_run_id = NULL,
                        error = NULL,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(sub_id)
                .bind(next_gen)
                .execute(&mut *tx)
                .await?;

                let mut job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "kind": "subagent_run",
                        "subagentId": sub_id,
                        "parentBotId": updated_task.bot_id,
                        "taskId": updated_task.id,
                        "taskGeneration": next_gen,
                        "resumed": true,
                    }),
                );
                job.dedupe_key = Some(format!("subagent-run:{sub_id}:g{next_gen}:resume"));
                let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;

                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::SUBAGENT_RESUMED.to_owned(),
                        entity_id: Some(sub_id.to_string()),
                        payload: json!({
                            "subagentId": sub_id,
                            "taskId": updated_task.id,
                            "parentBotId": updated_task.bot_id,
                            "parentChannelId": updated_task.origin_channel_id,
                            "generation": next_gen,
                        }),
                    },
                )
                .await?;
                emit_bot_task_updated_in_tx(&mut tx, &updated_task).await?;

                tx.commit().await?;
                Ok(SteerTaskOutcome {
                    task: updated_task,
                    message: msg,
                    delivery: "resumed".to_owned(),
                    was_duplicate,
                    subagent_id: sub_id,
                })
            }
            BotTaskStatus::Cancelled => unreachable!(),
        }
    }

    pub async fn list_messages_for_task(
        &self,
        task_id: Uuid,
    ) -> Result<Vec<SubagentMessage>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, subagent_id, task_id, sender_kind, client_id, sequence, content,
                   consumed_at, created_at
            FROM subagent_messages
            WHERE task_id = $1
            ORDER BY sequence ASC
            "#,
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_subagent_message).collect()
    }

    pub async fn list_unconsumed_subagent_messages(
        &self,
        subagent_id: Uuid,
    ) -> Result<Vec<SubagentMessage>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, subagent_id, task_id, sender_kind, client_id, sequence, content,
                   consumed_at, created_at
            FROM subagent_messages
            WHERE subagent_id = $1 AND consumed_at IS NULL
            ORDER BY sequence ASC
            "#,
        )
        .bind(subagent_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_subagent_message).collect()
    }

    /// Atomically drain all unconsumed steering messages for `subagent_id` in strict sequence order.
    pub async fn consume_pending_subagent_messages(
        &self,
        subagent_id: Uuid,
    ) -> Result<Vec<SubagentMessage>, DbError> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            r#"
            SELECT id, subagent_id, task_id, sender_kind, client_id, sequence, content,
                   consumed_at, created_at
            FROM subagent_messages
            WHERE subagent_id = $1 AND consumed_at IS NULL
            ORDER BY sequence ASC
            FOR UPDATE
            "#,
        )
        .bind(subagent_id)
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            tx.commit().await?;
            return Ok(Vec::new());
        }
        let now = Utc::now();
        let ids: Vec<Uuid> = rows
            .iter()
            .map(|r| r.try_get("id"))
            .collect::<Result<_, _>>()?;
        sqlx::query("UPDATE subagent_messages SET consumed_at = $2 WHERE id = ANY($1)")
            .bind(&ids)
            .bind(now)
            .execute(&mut *tx)
            .await?;

        let mut msgs = Vec::with_capacity(rows.len());
        for r in &rows {
            let mut m = row_to_subagent_message(r)?;
            m.consumed_at = Some(now);
            msgs.push(m);
        }
        tx.commit().await?;
        Ok(msgs)
    }

    pub async fn has_unconsumed_subagent_messages(
        &self,
        subagent_id: Uuid,
    ) -> Result<bool, DbError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM subagent_messages WHERE subagent_id = $1 AND consumed_at IS NULL)",
        )
        .bind(subagent_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    // ------------------------------------------------------------------------
    // Temporary Sessions (`channels.kind = 'bot_side_chat'`)
    // ------------------------------------------------------------------------

    /// Create a temporary session (`bot_side_chat`) for a bot.
    /// Idempotent by `(bot_id, owner_user_id, ownership_epoch, client_id)`.
    /// If `initial_message` is provided, atomically writes it and enqueues a `user_turn` wake.
    pub async fn create_side_chat(
        &self,
        input: &CreateSideChatInput,
    ) -> Result<CreateSideChatOutcome, DbError> {
        let client_id = input.client_id.trim();
        if client_id.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "client_id_required",
                "clientId is required for side chat creation",
            )));
        }

        let mut tx = self.pool.begin().await?;
        let lock_key = format!(
            "side_chat_create:{}:{}:{}:{}",
            input.bot_id, input.owner_user_id, input.ownership_epoch, client_id
        );
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&lock_key)
            .execute(&mut *tx)
            .await?;

        // Inside-lock idempotency check
        if let Some(existing) = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels
            WHERE kind = 'bot_side_chat'
              AND metadata->'sideChat'->>'botId' = $1
              AND metadata->'sideChat'->>'createdByUserId' = $2
              AND metadata->'sideChat'->>'ownershipEpoch' = $3
              AND metadata->'sideChat'->>'clientId' = $4
            LIMIT 1
            "#,
        )
        .bind(input.bot_id.to_string())
        .bind(&input.owner_user_id)
        .bind(input.ownership_epoch.to_string())
        .bind(client_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            let channel = row_to_channel(&existing)?;
            let view = build_side_chat_view_in_tx(&mut tx, &channel, input.bot_id).await?;
            let initial_msg = sqlx::query(
                r#"
                SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                       conversation_source, upstream_item_id, message_status, client_id,
                       client_id_scope, content, metadata, created_at, updated_at
                FROM channel_messages
                WHERE channel_id = $1 AND client_id_scope = 'user' AND client_id = $2
                LIMIT 1
                "#,
            )
            .bind(channel.id)
            .bind(client_id)
            .fetch_optional(&mut *tx)
            .await?
            .as_ref()
            .map(row_to_message)
            .transpose()?;
            tx.commit().await?;
            return Ok(CreateSideChatOutcome {
                side_chat: view,
                channel,
                initial_message: initial_msg,
                was_duplicate: true,
            });
        }

        let explicit_name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let initial_text = input
            .initial_message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let user_renamed = explicit_name.is_some();
        let resolved_name = match (explicit_name, initial_text) {
            (Some(n), _) => truncate_utf8_chars(n, 80),
            (None, Some(msg)) => normalize_side_chat_title(msg),
            (None, None) => "临时会话".to_owned(),
        };

        let channel_id = new_uuid_v7();
        let metadata = json!({
            "ownerUserId": input.owner_user_id,
            "botId": input.bot_id,
            "sideChat": {
                "botId": input.bot_id,
                "createdByUserId": input.owner_user_id,
                "ownershipEpoch": input.ownership_epoch,
                "clientId": client_id,
                "isOpen": true,
                "userRenamed": user_renamed,
                "deletingAt": null,
            }
        });

        let ch_row = sqlx::query(
            r#"
            INSERT INTO channels (
                id, kind, name, direct_key, group_mode, hidden_from_sidebar, metadata,
                created_at, updated_at
            )
            VALUES ($1, 'bot_side_chat', $2, NULL, 'relay', true, $3, now(), now())
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(&resolved_name)
        .bind(&metadata)
        .fetch_one(&mut *tx)
        .await?;
        let channel = row_to_channel(&ch_row)?;

        sqlx::query(
            "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
        )
        .bind(channel_id)
        .bind(input.bot_id)
        .execute(&mut *tx)
        .await?;

        let mut initial_msg = None;
        if let Some(text) = initial_text {
            let msg_id = new_uuid_v7();
            let msg_row = sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, source_run_id,
                    conversation_source, message_status, client_id, client_id_scope,
                    content, metadata, created_at, updated_at
                )
                VALUES ($1, $2, 'user', NULL, NULL, 'channel', 'completed', $3, 'user', $4, $5, now(), now())
                RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                          conversation_source, upstream_item_id, message_status, client_id,
                          client_id_scope, content, metadata, created_at, updated_at
                "#,
            )
            .bind(msg_id)
            .bind(channel_id)
            .bind(client_id)
            .bind(text)
            .bind(json!({
                "deliveryMode": input.delivery_mode.as_str(),
            }))
            .fetch_one(&mut *tx)
            .await?;
            let msg = row_to_message(&msg_row)?;

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(channel_id.to_string()),
                    payload: json!({
                        "channelId": channel_id,
                        "channelKind": ChannelKind::BotSideChat.as_str(),
                        "botId": input.bot_id,
                        "messageId": msg.id,
                        "sequence": msg.sequence,
                        "senderKind": msg.sender_kind,
                        "content": truncate_utf8_chars(&msg.content, 280),
                    }),
                },
            )
            .await?;

            let mut wake_job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "user_turn",
                    "channelId": channel_id,
                    "messageId": msg.id,
                    "botId": input.bot_id,
                    "deliveryMode": input.delivery_mode.as_str(),
                }),
            );
            wake_job.dedupe_key = Some(format!("user-turn:{}", msg.id));
            let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
            initial_msg = Some(msg);
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SIDE_CHAT_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "botId": input.bot_id,
                    "channelId": channel_id,
                    "name": resolved_name,
                    "isOpen": true,
                    "ownershipEpoch": input.ownership_epoch,
                }),
            },
        )
        .await?;

        let view = build_side_chat_view_in_tx(&mut tx, &channel, input.bot_id).await?;
        tx.commit().await?;
        Ok(CreateSideChatOutcome {
            side_chat: view,
            channel,
            initial_message: initial_msg,
            was_duplicate: false,
        })
    }

    /// List all non-archived, non-deleting temporary sessions for a bot in its current ownership epoch.
    pub async fn list_side_chats_for_bot(
        &self,
        bot_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<Vec<SideChatView>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT c.id AS channel_id,
                   COALESCE(c.name, '临时会话') AS name,
                   COALESCE((c.metadata->'sideChat'->>'isOpen')::boolean, true) AS is_open,
                   c.created_at,
                   c.updated_at,
                   COALESCE((
                       SELECT COUNT(*)
                       FROM channel_messages m
                       LEFT JOIN channel_read_states rs ON rs.channel_id = c.id
                       WHERE m.channel_id = c.id
                         AND m.sender_kind = 'agent'
                         AND COALESCE(m.metadata->>'kind', '') <> 'task_anchor'
                         AND m.sequence > COALESCE(rs.last_read_sequence, 0)
                   ), 0) AS unread_count,
                   (
                       SELECT m.content
                       FROM channel_messages m
                       WHERE m.channel_id = c.id
                         AND COALESCE(m.metadata->>'kind', '') <> 'task_anchor'
                         AND length(btrim(m.content)) > 0
                       ORDER BY m.sequence DESC
                       LIMIT 1
                   ) AS last_message_preview,
                   COALESCE((
                       SELECT COUNT(*)
                       FROM bot_tasks t
                       WHERE t.origin_channel_id = c.id
                         AND t.status IN ('queued', 'running', 'waiting_approval')
                   ), 0) AS active_task_count
            FROM channels c
            WHERE c.kind = 'bot_side_chat'
              AND c.archived_at IS NULL
              AND c.metadata->'sideChat'->>'botId' = $1
              AND c.metadata->'sideChat'->>'createdByUserId' = $2
              AND c.metadata->'sideChat'->>'ownershipEpoch' = $3
              AND c.metadata->'sideChat'->>'deletingAt' IS NULL
            ORDER BY c.updated_at DESC, c.created_at DESC
            "#,
        )
        .bind(bot_id.to_string())
        .bind(owner_user_id)
        .bind(ownership_epoch.to_string())
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| {
                let preview = r
                    .try_get::<Option<String>, _>("last_message_preview")?
                    .map(|s| truncate_utf8_chars(&s, 120));
                Ok(SideChatView {
                    channel_id: r.try_get("channel_id")?,
                    bot_id,
                    name: r.try_get("name")?,
                    is_open: r.try_get("is_open")?,
                    unread_count: r.try_get("unread_count")?,
                    last_message_preview: preview,
                    active_task_count: r.try_get("active_task_count")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    /// Update a temporary session's display name and/or `isOpen` collapsed/reopened metadata.
    /// Server-bound `botId`, `createdByUserId`, `ownershipEpoch`, and `clientId` are immutable.
    pub async fn update_side_chat(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
        name: Option<&str>,
        is_open: Option<bool>,
    ) -> Result<Option<SideChatView>, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels
            WHERE id = $1
              AND kind = 'bot_side_chat'
              AND archived_at IS NULL
              AND metadata->'sideChat'->>'botId' = $2
              AND metadata->'sideChat'->>'createdByUserId' = $3
              AND metadata->'sideChat'->>'ownershipEpoch' = $4
              AND metadata->'sideChat'->>'deletingAt' IS NULL
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .bind(bot_id.to_string())
        .bind(owner_user_id)
        .bind(ownership_epoch.to_string())
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let existing = row_to_channel(&r)?;
        let mut metadata = existing.metadata.clone();
        let next_name = match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => {
                if let Some(sc) = metadata.get_mut("sideChat").and_then(Value::as_object_mut) {
                    sc.insert("userRenamed".to_owned(), Value::Bool(true));
                }
                truncate_utf8_chars(n, 80)
            }
            None => existing.name.unwrap_or_else(|| "临时会话".to_owned()),
        };

        let next_is_open = is_open.unwrap_or_else(|| {
            metadata
                .get("sideChat")
                .and_then(|v| v.get("isOpen"))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        });
        if let Some(sc) = metadata.get_mut("sideChat").and_then(Value::as_object_mut) {
            sc.insert("isOpen".to_owned(), Value::Bool(next_is_open));
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE channels
            SET name = $2, metadata = $3, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(&next_name)
        .bind(&metadata)
        .fetch_one(&mut *tx)
        .await?;
        let updated_ch = row_to_channel(&updated_row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SIDE_CHAT_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "channelId": channel_id,
                    "name": next_name,
                    "isOpen": next_is_open,
                    "ownershipEpoch": ownership_epoch,
                }),
            },
        )
        .await?;

        let view = build_side_chat_view_in_tx(&mut tx, &updated_ch, bot_id).await?;
        tx.commit().await?;
        Ok(Some(view))
    }

    /// Phase 1 of temporary session deletion (`design.md` §2.3.4):
    /// Atomically fences writes (`deletingAt`), invalidates tasks & generations, expires pending
    /// approvals, cancels queued wakes and local runs, and emits `side_chat.deleted`.
    /// Returns any active remote runs that require out-of-transaction `turnCancel` before
    /// `finalize_delete_side_chat`.
    pub async fn begin_delete_side_chat(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<BeginDeleteSideChatOutcome, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, metadata
            FROM channels
            WHERE id = $1
              AND kind = 'bot_side_chat'
              AND metadata->'sideChat'->>'botId' = $2
              AND metadata->'sideChat'->>'createdByUserId' = $3
              AND metadata->'sideChat'->>'ownershipEpoch' = $4
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .bind(bot_id.to_string())
        .bind(owner_user_id)
        .bind(ownership_epoch.to_string())
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            tx.commit().await?;
            return Ok(BeginDeleteSideChatOutcome {
                channel_id,
                bot_id,
                task_ids: Vec::new(),
                subagent_ids: Vec::new(),
                run_ids: Vec::new(),
                context_session_ids: Vec::new(),
                active_remote_runs: Vec::new(),
                already_deleted: true,
            });
        };

        let now = Utc::now();
        let mut metadata: Value = r.try_get("metadata")?;
        if let Some(sc) = metadata.get_mut("sideChat").and_then(Value::as_object_mut) {
            if sc.get("deletingAt").and_then(Value::as_str).is_none() {
                sc.insert("deletingAt".to_owned(), json!(now));
            }
            sc.insert("isOpen".to_owned(), Value::Bool(false));
        }

        sqlx::query("UPDATE channels SET metadata = $2, updated_at = $3 WHERE id = $1")
            .bind(channel_id)
            .bind(&metadata)
            .bind(now)
            .execute(&mut *tx)
            .await?;

        let scope = collect_side_chat_graph_in_tx(&mut tx, bot_id, channel_id).await?;

        // Fence tasks
        if !scope.task_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE bot_tasks
                SET status = 'cancelled',
                    generation = generation + 1,
                    last_error = COALESCE(last_error, 'side_chat_deleted'),
                    completed_at = COALESCE(completed_at, $2),
                    updated_at = $2
                WHERE id = ANY($1)
                "#,
            )
            .bind(&scope.task_ids)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        // Stop subagents
        if !scope.subagent_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE subagents
                SET status = 'stopped',
                    error = COALESCE(error, 'side_chat_deleted'),
                    updated_at = $2
                WHERE id = ANY($1)
                  AND status NOT IN ('completed', 'failed', 'stopped', 'cancelled')
                "#,
            )
            .bind(&scope.subagent_ids)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }

        // Fence runs & collect active remote runs
        let mut active_remote_runs = Vec::new();
        if !scope.run_ids.is_empty() {
            let active_rows = sqlx::query(
                r#"
                SELECT id, target_computer_id, status
                FROM runs
                WHERE id = ANY($1) AND status IN ('queued', 'running')
                FOR UPDATE
                "#,
            )
            .bind(&scope.run_ids)
            .fetch_all(&mut *tx)
            .await?;

            let mut active_ids = Vec::with_capacity(active_rows.len());
            for ar in active_rows {
                let rid: Uuid = ar.try_get("id")?;
                let cid: Option<Uuid> = ar.try_get("target_computer_id")?;
                let st: String = ar.try_get("status")?;
                active_ids.push(rid);
                if st == "running"
                    && let Some(comp_id) = cid
                {
                    active_remote_runs.push((rid, comp_id));
                }
            }
            if !active_ids.is_empty() {
                sqlx::query(
                    r#"
                    UPDATE runs
                    SET status = 'cancelled',
                        error = 'side_chat_deleted',
                        result_summary = jsonb_set(
                            COALESCE(result_summary, '{}'::jsonb),
                            '{cancelTransportPending}',
                            to_jsonb(status = 'running' AND target_computer_id IS NOT NULL)
                        ),
                        request_next_check_at = NULL,
                        completed_at = $2,
                        updated_at = $2
                    WHERE id = ANY($1)
                    "#,
                )
                .bind(&active_ids)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            }
        }

        // Release all leases for this side chat and its subagents
        let mut lease_scopes = vec![BotLeaseScope::SideChat(channel_id).as_scope_key()];
        for sid in &scope.subagent_ids {
            lease_scopes.push(BotLeaseScope::Subagent(*sid).as_scope_key());
        }
        sqlx::query(
            r#"
            DELETE FROM bot_run_leases
            WHERE (bot_id = $1 AND scope = ANY($2))
               OR (cardinality($3::uuid[]) > 0 AND run_id = ANY($3))
            "#,
        )
        .bind(bot_id)
        .bind(&lease_scopes)
        .bind(&scope.run_ids)
        .execute(&mut *tx)
        .await?;

        // Cancel all queued/running jobs targeting this channel, its tasks, subagents, or runs
        let task_id_strs: Vec<String> = scope.task_ids.iter().map(Uuid::to_string).collect();
        let sub_id_strs: Vec<String> = scope.subagent_ids.iter().map(Uuid::to_string).collect();
        let run_id_strs: Vec<String> = scope.run_ids.iter().map(Uuid::to_string).collect();
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = $5
            WHERE status IN ('queued', 'running')
              AND (
                  payload->>'channelId' = $1
                  OR (cardinality($2::text[]) > 0 AND payload->>'taskId' = ANY($2))
                  OR (cardinality($3::text[]) > 0 AND payload->>'subagentId' = ANY($3))
                  OR (cardinality($4::text[]) > 0 AND payload->>'runId' = ANY($4))
              )
            "#,
        )
        .bind(channel_id.to_string())
        .bind(&task_id_strs)
        .bind(&sub_id_strs)
        .bind(&run_id_strs)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        // Expire pending approvals for this side chat
        sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'expired',
                updated_at = $5
            WHERE status IN ('verification_pending', 'approval_pending', 'pending', 'approved')
              AND consumed_at IS NULL
              AND (
                  channel_id = $1
                  OR (cardinality($2::text[]) > 0 AND request_payload->>'taskId' = ANY($2))
                  OR (cardinality($3::text[]) > 0 AND request_payload->>'subagentId' = ANY($3))
                  OR (cardinality($4::uuid[]) > 0 AND run_id = ANY($4))
              )
            "#,
        )
        .bind(channel_id)
        .bind(&task_id_strs)
        .bind(&sub_id_strs)
        .bind(&scope.run_ids)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SIDE_CHAT_DELETED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "channelId": channel_id,
                    "ownershipEpoch": ownership_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(BeginDeleteSideChatOutcome {
            channel_id,
            bot_id,
            task_ids: scope.task_ids,
            subagent_ids: scope.subagent_ids,
            run_ids: scope.run_ids,
            context_session_ids: scope.context_session_ids,
            active_remote_runs,
            already_deleted: false,
        })
    }

    /// Phase 2 of temporary session deletion (`design.md` §2.3.4):
    /// Physically deletes the temporary session and every owned row in strict FK-safe order
    /// while preserving `memory_facts`, primary `bot_dm`, and unrelated bot records.
    pub async fn finalize_delete_side_chat(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_channel_in_tx(&mut tx, channel_id).await?;

        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM channels WHERE id = $1 AND kind = 'bot_side_chat' FOR UPDATE",
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?;
        if exists.is_none() {
            tx.commit().await?;
            return Ok(false);
        }

        // Guard: temporary sessions must never have routines or external_channel_mappings bound to them
        let bound_routines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM routines WHERE channel_id = $1")
                .bind(channel_id)
                .fetch_one(&mut *tx)
                .await?;
        let bound_ext: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_channel_mappings WHERE channel_id = $1",
        )
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;
        if bound_routines > 0 || bound_ext > 0 {
            return Err(DbError::Core(CoreError::conflict(
                "side_chat_unexpected_references",
                format!(
                    "Cannot delete side chat with unexpected references (routines={bound_routines}, external_mappings={bound_ext})"
                ),
            )));
        }

        let scope = collect_side_chat_graph_in_tx(&mut tx, bot_id, channel_id).await?;

        // 1. Delete leases
        let mut lease_scopes = vec![BotLeaseScope::SideChat(channel_id).as_scope_key()];
        for sid in &scope.subagent_ids {
            lease_scopes.push(BotLeaseScope::Subagent(*sid).as_scope_key());
        }
        sqlx::query(
            r#"
            DELETE FROM bot_run_leases
            WHERE (bot_id = $1 AND scope = ANY($2))
               OR (cardinality($3::uuid[]) > 0 AND run_id = ANY($3))
            "#,
        )
        .bind(bot_id)
        .bind(&lease_scopes)
        .bind(&scope.run_ids)
        .execute(&mut *tx)
        .await?;

        // 2. Delete subagent_messages, subagents, bot_tasks
        if !scope.subagent_ids.is_empty() || !scope.task_ids.is_empty() {
            sqlx::query(
                r#"
                DELETE FROM subagent_messages
                WHERE (cardinality($1::uuid[]) > 0 AND subagent_id = ANY($1))
                   OR (cardinality($2::uuid[]) > 0 AND task_id = ANY($2))
                "#,
            )
            .bind(&scope.subagent_ids)
            .bind(&scope.task_ids)
            .execute(&mut *tx)
            .await?;
        }
        if !scope.subagent_ids.is_empty() {
            sqlx::query("DELETE FROM subagents WHERE id = ANY($1)")
                .bind(&scope.subagent_ids)
                .execute(&mut *tx)
                .await?;
        }
        if !scope.task_ids.is_empty() {
            sqlx::query("DELETE FROM bot_tasks WHERE id = ANY($1)")
                .bind(&scope.task_ids)
                .execute(&mut *tx)
                .await?;
        }

        // 3. Delete voice_sessions and channel_rounds (before runs/messages)
        sqlx::query("DELETE FROM voice_sessions WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM channel_rounds WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;

        // 4. Delete runs covering channel_id, collected run_ids, and collected context_session_ids
        sqlx::query(
            r#"
            DELETE FROM runs
            WHERE channel_id = $1
               OR (cardinality($2::uuid[]) > 0 AND id = ANY($2))
               OR (cardinality($3::uuid[]) > 0 AND context_session_id = ANY($3))
            "#,
        )
        .bind(channel_id)
        .bind(&scope.run_ids)
        .bind(&scope.context_session_ids)
        .execute(&mut *tx)
        .await?;

        // 5. Delete context_sessions (both channel & subagent scopes)
        if !scope.context_session_ids.is_empty() {
            sqlx::query("DELETE FROM context_sessions WHERE id = ANY($1)")
                .bind(&scope.context_session_ids)
                .execute(&mut *tx)
                .await?;
        }

        // 6. Clean search index entries for this side chat and its messages
        sqlx::query(
            r#"
            DELETE FROM search_documents
            WHERE entity_id = $1
               OR entity_id IN (SELECT id::text FROM channel_messages WHERE channel_id = $2)
            "#,
        )
        .bind(channel_id.to_string())
        .bind(channel_id)
        .execute(&mut *tx)
        .await?;

        // 7. Delete channel itself (cascades channel_members, channel_messages, channel_notifications, channel_read_states)
        let deleted = sqlx::query("DELETE FROM channels WHERE id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;

        tx.commit().await?;
        Ok(deleted)
    }
}

struct SideChatGraph {
    task_ids: Vec<Uuid>,
    subagent_ids: Vec<Uuid>,
    run_ids: Vec<Uuid>,
    context_session_ids: Vec<Uuid>,
}

async fn collect_side_chat_graph_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
    channel_id: Uuid,
) -> Result<SideChatGraph, DbError> {
    let task_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM bot_tasks WHERE origin_channel_id = $1")
            .bind(channel_id)
            .fetch_all(&mut **tx)
            .await?;

    let sub_rows = sqlx::query(
        r#"
        WITH RECURSIVE sc_subs AS (
            SELECT id, current_run_id
            FROM subagents
            WHERE parent_channel_id = $1
               OR (cardinality($2::uuid[]) > 0 AND task_id = ANY($2))
            UNION
            SELECT child.id, child.current_run_id
            FROM subagents child
            JOIN sc_subs parent ON parent.current_run_id IS NOT NULL
                AND child.parent_run_id = parent.current_run_id
        )
        SELECT DISTINCT id, current_run_id FROM sc_subs
        "#,
    )
    .bind(channel_id)
    .bind(&task_ids)
    .fetch_all(&mut **tx)
    .await?;

    let mut subagent_ids = Vec::with_capacity(sub_rows.len());
    let mut run_id_set = BTreeSet::new();
    for r in sub_rows {
        subagent_ids.push(r.try_get("id")?);
        if let Some(crid) = r.try_get::<Option<Uuid>, _>("current_run_id")? {
            run_id_set.insert(crid);
        }
    }

    let sub_id_strs: Vec<String> = subagent_ids.iter().map(Uuid::to_string).collect();
    let ch_str = channel_id.to_string();
    let ch_prefix = format!("{ch_str}:%");
    let context_session_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id FROM context_sessions
        WHERE bot_id = $1
          AND (
              scope_id = $2
              OR scope_id LIKE $3
              OR (scope = 'subagent' AND cardinality($4::text[]) > 0 AND scope_id = ANY($4))
          )
        "#,
    )
    .bind(bot_id)
    .bind(&ch_str)
    .bind(&ch_prefix)
    .bind(&sub_id_strs)
    .fetch_all(&mut **tx)
    .await?;

    let extra_runs: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id FROM runs
        WHERE channel_id = $1
           OR (cardinality($2::uuid[]) > 0 AND context_session_id = ANY($2))
        "#,
    )
    .bind(channel_id)
    .bind(&context_session_ids)
    .fetch_all(&mut **tx)
    .await?;
    for rid in extra_runs {
        run_id_set.insert(rid);
    }

    Ok(SideChatGraph {
        task_ids,
        subagent_ids,
        run_ids: run_id_set.into_iter().collect(),
        context_session_ids,
    })
}

async fn ensure_channel_writable_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<(), DbError> {
    let row = sqlx::query(
        "SELECT archived_at, metadata->'sideChat'->>'deletingAt' AS deleting_at FROM channels WHERE id = $1",
    )
    .bind(channel_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        DbError::Core(CoreError::not_found(
            "channel_not_found",
            "Channel not found",
        ))
    })?;
    let archived_at: Option<DateTime<Utc>> = row.try_get("archived_at")?;
    let deleting_at: Option<String> = row.try_get("deleting_at")?;
    if archived_at.is_some() || deleting_at.is_some() {
        return Err(DbError::Core(CoreError::conflict(
            "channel_not_writable",
            "Channel is archived or being deleted",
        )));
    }
    Ok(())
}

async fn insert_task_and_subagent_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    input: &CreateTaskWithSubagentInput,
) -> Result<(BotTask, Subagent), DbError> {
    let task_id = new_uuid_v7();
    let subagent_id = new_uuid_v7();
    let canonical_type = normalize_subagent_type(input.raw_subagent_type.as_deref());
    let title = normalize_subagent_title(input.title.as_deref(), &input.prompt);
    let workspace_subdir = format!("/workspace/tasks/{task_id}");

    let task_row = sqlx::query(
        r#"
        INSERT INTO bot_tasks (
            id, bot_id, owner_user_id, ownership_epoch, origin_channel_id, origin_message_id,
            assignment_no, generation, delivery_mode, viewed_generation, result_ref,
            active_subagent_id, latest_run_id, title, status, workspace_subdir,
            result_summary, last_error, created_at, updated_at, completed_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6,
            $7, 1, $8, 0, NULL,
            $9, NULL, $10, 'queued', $11,
            NULL, NULL, now(), now(), NULL
        )
        RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                  origin_message_id, assignment_no, generation, delivery_mode,
                  viewed_generation, result_ref, active_subagent_id, latest_run_id,
                  title, status, workspace_subdir, result_summary, last_error,
                  created_at, updated_at, completed_at
        "#,
    )
    .bind(task_id)
    .bind(input.bot_id)
    .bind(&input.owner_user_id)
    .bind(input.ownership_epoch)
    .bind(input.origin_channel_id)
    .bind(input.origin_message_id)
    .bind(input.assignment_no.max(1))
    .bind(input.delivery_mode.as_str())
    .bind(subagent_id)
    .bind(&title)
    .bind(&workspace_subdir)
    .fetch_one(&mut **tx)
    .await?;
    let task = row_to_bot_task(&task_row)?;

    let attempts =
        json!([{ "attempt": 1, "generation": 1, "startedAt": Utc::now(), "status": "queued" }]);
    let sub_row = sqlx::query(
        r#"
        INSERT INTO subagents (
            id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
            current_run_id, launch_call_id, subagent_type, model, executor_profile,
            inference_provider, inference_reasoning, description, prompt, status,
            task_id, task_generation, attempts_json, result, error, created_at, updated_at
        )
        VALUES (
            $1, $2, NULL, $3, $3, $4,
            NULL, $5, $6, $7, $8,
            $9, $10, $11, $12, 'queued',
            $13, 1, $14, NULL, NULL, now(), now()
        )
        RETURNING id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
                  current_run_id, launch_call_id, subagent_type, model, executor_profile,
                  inference_provider, inference_reasoning, description, prompt, status,
                  task_id, task_generation, attempts_json, result, error, created_at, updated_at
        "#,
    )
    .bind(subagent_id)
    .bind(input.bot_id)
    .bind(input.parent_run_id)
    .bind(input.origin_channel_id)
    .bind(&input.launch_call_id)
    .bind(canonical_type.as_str())
    .bind(&input.model)
    .bind(&input.executor_profile)
    .bind(&input.inference_provider)
    .bind(&input.inference_reasoning)
    .bind(&title)
    .bind(&input.prompt)
    .bind(task_id)
    .bind(&attempts)
    .fetch_one(&mut **tx)
    .await?;
    let sub = row_to_subagent(&sub_row)?;

    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "subagent_run",
            "subagentId": sub.id,
            "parentBotId": input.bot_id,
            "taskId": task.id,
            "taskGeneration": 1,
        }),
    );
    job.dedupe_key = Some(format!("subagent-run:{}:g1:a1", sub.id));
    let _ = JobQueueRepo::enqueue_in_tx(tx, &job).await?;

    EventLogRepo::append_in_tx(
        tx,
        &NewEvent {
            topic: event_topics::SUBAGENT_CREATED.to_owned(),
            entity_id: Some(sub.id.to_string()),
            payload: json!({
                "subagentId": sub.id,
                "taskId": task.id,
                "parentBotId": input.bot_id,
                "parentChannelId": input.origin_channel_id,
                "subagentType": canonical_type.as_str(),
                "executorProfile": input.executor_profile,
                "status": "queued",
            }),
        },
    )
    .await?;
    emit_bot_task_updated_in_tx(tx, &task).await?;

    Ok((task, sub))
}

async fn enqueue_subagent_message_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    subagent_id: Uuid,
    task_id: Option<Uuid>,
    sender_kind: SubagentMessageSenderKind,
    client_id: &str,
    content: &str,
) -> Result<(SubagentMessage, bool), DbError> {
    let sub_exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM subagents WHERE id = $1 FOR UPDATE")
            .bind(subagent_id)
            .fetch_optional(&mut **tx)
            .await?;
    if sub_exists.is_none() {
        return Err(DbError::Core(CoreError::not_found(
            "subagent_not_found",
            "Subagent not found",
        )));
    }

    if let Some(existing) = sqlx::query(
        r#"
        SELECT id, subagent_id, task_id, sender_kind, client_id, sequence, content,
               consumed_at, created_at
        FROM subagent_messages
        WHERE subagent_id = $1 AND client_id = $2
        LIMIT 1
        "#,
    )
    .bind(subagent_id)
    .bind(client_id)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok((row_to_subagent_message(&existing)?, true));
    }

    let next_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence), 0) + 1 FROM subagent_messages WHERE subagent_id = $1",
    )
    .bind(subagent_id)
    .fetch_one(&mut **tx)
    .await?;

    let msg_id = new_uuid_v7();
    let row = sqlx::query(
        r#"
        INSERT INTO subagent_messages (
            id, subagent_id, task_id, sender_kind, client_id, sequence, content,
            consumed_at, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, now())
        RETURNING id, subagent_id, task_id, sender_kind, client_id, sequence, content,
                  consumed_at, created_at
        "#,
    )
    .bind(msg_id)
    .bind(subagent_id)
    .bind(task_id)
    .bind(sender_kind.as_str())
    .bind(client_id)
    .bind(next_seq)
    .bind(content)
    .fetch_one(&mut **tx)
    .await?;
    let msg = row_to_subagent_message(&row)?;

    EventLogRepo::append_in_tx(
        tx,
        &NewEvent {
            topic: event_topics::SUBAGENT_MESSAGE_ACCEPTED.to_owned(),
            entity_id: Some(subagent_id.to_string()),
            payload: json!({
                "subagentId": subagent_id,
                "taskId": task_id,
                "messageId": msg.id,
                "sequence": msg.sequence,
                "senderKind": msg.sender_kind.as_str(),
            }),
        },
    )
    .await?;

    Ok((msg, false))
}

async fn fetch_subagent_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    subagent_id: Uuid,
) -> Result<Option<Subagent>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
               current_run_id, launch_call_id, subagent_type, model, executor_profile,
               inference_provider, inference_reasoning, description, prompt, status,
               task_id, task_generation, attempts_json, result, error, created_at, updated_at
        FROM subagents WHERE id = $1
        "#,
    )
    .bind(subagent_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref().map(row_to_subagent).transpose()
}

async fn build_side_chat_view_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel: &Channel,
    bot_id: Uuid,
) -> Result<SideChatView, DbError> {
    let is_open = channel
        .metadata
        .get("sideChat")
        .and_then(|v| v.get("isOpen"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let unread_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM channel_messages m
        LEFT JOIN channel_read_states rs ON rs.channel_id = $1
        WHERE m.channel_id = $1
          AND m.sender_kind = 'agent'
          AND COALESCE(m.metadata->>'kind', '') <> 'task_anchor'
          AND m.sequence > COALESCE(rs.last_read_sequence, 0)
        "#,
    )
    .bind(channel.id)
    .fetch_one(&mut **tx)
    .await?;
    let last_preview: Option<String> = sqlx::query_scalar(
        r#"
        SELECT content
        FROM channel_messages
        WHERE channel_id = $1
          AND COALESCE(metadata->>'kind', '') <> 'task_anchor'
          AND length(btrim(content)) > 0
        ORDER BY sequence DESC
        LIMIT 1
        "#,
    )
    .bind(channel.id)
    .fetch_optional(&mut **tx)
    .await?
    .map(|s: String| truncate_utf8_chars(&s, 120));
    let active_task_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM bot_tasks
        WHERE origin_channel_id = $1
          AND status IN ('queued', 'running', 'waiting_approval')
        "#,
    )
    .bind(channel.id)
    .fetch_one(&mut **tx)
    .await?;

    Ok(SideChatView {
        channel_id: channel.id,
        bot_id,
        name: channel
            .name
            .clone()
            .unwrap_or_else(|| "临时会话".to_owned()),
        is_open,
        unread_count,
        last_message_preview: last_preview,
        active_task_count,
        created_at: channel.created_at,
        updated_at: channel.updated_at,
    })
}

pub(crate) async fn emit_bot_task_updated_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    task: &BotTask,
) -> Result<(), DbError> {
    EventLogRepo::append_in_tx(
        tx,
        &NewEvent {
            topic: event_topics::BOT_TASK_UPDATED.to_owned(),
            entity_id: Some(task.id.to_string()),
            payload: json!({
                "botId": task.bot_id,
                "taskId": task.id,
                "originChannelId": task.origin_channel_id,
                "generation": task.generation,
                "status": task.status.as_str(),
                "ownershipEpoch": task.ownership_epoch,
            }),
        },
    )
    .await?;
    Ok(())
}

pub(crate) fn row_to_bot_task(r: &sqlx::postgres::PgRow) -> Result<BotTask, DbError> {
    let status: BotTaskStatus = r.try_get::<String, _>("status")?.parse()?;
    let delivery_mode: BotTaskDeliveryMode = r.try_get::<String, _>("delivery_mode")?.parse()?;
    Ok(BotTask {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        ownership_epoch: r.try_get("ownership_epoch")?,
        origin_channel_id: r.try_get("origin_channel_id")?,
        origin_message_id: r.try_get("origin_message_id")?,
        assignment_no: r.try_get("assignment_no")?,
        generation: r.try_get("generation")?,
        delivery_mode,
        viewed_generation: r.try_get("viewed_generation")?,
        result_ref: r.try_get("result_ref")?,
        active_subagent_id: r.try_get("active_subagent_id")?,
        latest_run_id: r.try_get("latest_run_id")?,
        title: r.try_get("title")?,
        status,
        workspace_subdir: r.try_get("workspace_subdir")?,
        result_summary: r.try_get("result_summary")?,
        last_error: r.try_get("last_error")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
        completed_at: r.try_get("completed_at")?,
    })
}

fn row_to_bot_task_view(r: &sqlx::postgres::PgRow) -> Result<BotTaskView, DbError> {
    let task = row_to_bot_task(r)?;
    let has_unread_result = matches!(
        task.status,
        BotTaskStatus::Completed | BotTaskStatus::Failed
    ) && task.viewed_generation < task.generation;
    Ok(BotTaskView {
        id: task.id,
        bot_id: task.bot_id,
        owner_user_id: task.owner_user_id,
        ownership_epoch: task.ownership_epoch,
        origin_channel_id: task.origin_channel_id,
        origin_channel_name: r.try_get("origin_channel_name")?,
        origin_channel_kind: r.try_get("origin_channel_kind")?,
        origin_message_id: task.origin_message_id,
        assignment_no: task.assignment_no,
        generation: task.generation,
        delivery_mode: task.delivery_mode,
        viewed_generation: task.viewed_generation,
        has_unread_result,
        result_ref: task.result_ref,
        active_subagent_id: task.active_subagent_id,
        latest_run_id: task.latest_run_id,
        title: task.title,
        status: task.status,
        workspace_subdir: task.workspace_subdir,
        result_summary: task.result_summary,
        last_error: task.last_error,
        pending_approval_id: r.try_get("pending_approval_id")?,
        pending_approval_message_id: r.try_get("pending_approval_message_id")?,
        created_at: task.created_at,
        updated_at: task.updated_at,
        completed_at: task.completed_at,
    })
}

fn row_to_subagent_message(r: &sqlx::postgres::PgRow) -> Result<SubagentMessage, DbError> {
    let sender_kind: SubagentMessageSenderKind = r.try_get::<String, _>("sender_kind")?.parse()?;
    Ok(SubagentMessage {
        id: r.try_get("id")?,
        subagent_id: r.try_get("subagent_id")?,
        task_id: r.try_get("task_id")?,
        sender_kind,
        client_id: r.try_get("client_id")?,
        sequence: r.try_get("sequence")?,
        content: r.try_get("content")?,
        consumed_at: r.try_get("consumed_at")?,
        created_at: r.try_get("created_at")?,
    })
}
