//! Spec 005 Multi-Bot Relay Groups, A2A `agent_dm`, Advisory-Locked Group Task Board,
//! Coordinated Group Mode (parallel delegation + atomic single-wakeup barrier + GroupGoal),
//! and Subagent lifecycle/crash recovery repository (`FP-033`, `FP-034`, `FP-035`).

use std::collections::BTreeSet;

use botseat_core::enums::{
    ChannelDeliveryStatus, ChannelRoundStatus, GroupMode, GroupTaskStatus, JobQueueName,
};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::group::{
    DelegationAssignmentInput, GroupGoalReviewDecision, GroupGoalStage, GroupGoalStatus,
    GroupMemberDescriptor, GroupTaskAction, GroupTaskMutationInput, MAX_ACTIVE_GROUP_TASKS,
    MAX_GROUP_TASK_DESC_CHARS, MAX_GROUP_TASK_SUBTASKS, MAX_GROUP_TASK_TITLE_CHARS, WakePolicy,
    apply_group_goal_review, normalize_group_task_title_key, validate_delegation_assignments,
    validate_group_goal_input, validate_group_member_count, validate_group_memory,
    validate_group_task_transition,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    Channel, ChannelDelivery, ChannelRound, EnqueueJob, GroupGoal, GroupTask, NewEvent, Subagent,
};
use botseat_core::subagent::{normalize_subagent_title, normalize_subagent_type};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::queue::JobQueueRepo;
use crate::repos::spec005_chat::row_to_channel;

const GROUP_TASK_ADVISORY_LOCK_NS: i32 = 742_306;

fn group_lock_key(channel_id: Uuid) -> i32 {
    let b = channel_id.as_bytes();
    i32::from_be_bytes([b[12], b[13], b[14], b[15]])
}

#[derive(Debug, Clone)]
pub struct Spec005GroupRepo {
    pool: PgPool,
}

#[derive(Debug, Clone)]
pub struct DelegationBatchResult {
    pub parent_task: GroupTask,
    pub child_tasks: Vec<GroupTask>,
    pub rounds: Vec<ChannelRound>,
}

#[derive(Debug, Clone)]
pub struct ReportWorkOutcome {
    pub task: GroupTask,
    pub barrier_summary_round_id: Option<Uuid>,
}

impl Spec005GroupRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // Group Channels & Members (`FP-033`, `FP-034`)
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn create_group_channel(
        &self,
        owner_user_id: &str,
        name: &str,
        description: Option<&str>,
        group_mode: GroupMode,
        member_bot_ids: &[Uuid],
        coordinator_bot_id: Option<Uuid>,
        wake_policy: WakePolicy,
    ) -> Result<(Channel, Vec<GroupMemberDescriptor>), DbError> {
        let dedup_ids = dedup_uuids(member_bot_ids);
        validate_group_member_count(group_mode, dedup_ids.len()).map_err(DbError::Core)?;

        if group_mode == GroupMode::Coordinated {
            let coord = coordinator_bot_id.ok_or_else(|| {
                DbError::Core(CoreError::validation(
                    "invalid_request",
                    "Coordinated group requires coordinatorBotId",
                ))
            })?;
            if !dedup_ids.contains(&coord) {
                return Err(DbError::Core(CoreError::validation(
                    "invalid_request",
                    "coordinatorBotId must be one of the group members",
                )));
            }
        }

        let mut tx = self.pool.begin().await?;
        let members = verify_owned_bots_in_tx(&mut tx, owner_user_id, &dedup_ids).await?;

        let channel_id = new_uuid_v7();
        let metadata = json!({
            "ownerUserId": owner_user_id,
            "coordinatorBotId": coordinator_bot_id,
            "wakePolicy": wake_policy.as_str(),
            "coordinationMemory": "",
        });

        let ch_row = sqlx::query(
            r#"
            INSERT INTO channels (
                id, kind, name, description, group_mode, metadata, created_at, updated_at
            )
            VALUES ($1, 'group', $2, $3, $4, $5, now(), now())
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(name.trim())
        .bind(description)
        .bind(group_mode.as_str())
        .bind(&metadata)
        .fetch_one(&mut *tx)
        .await?;

        for (ordinal, m) in members.iter().enumerate() {
            sqlx::query(
                "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, $3, now())",
            )
            .bind(channel_id)
            .bind(m.bot_id)
            .bind(ordinal as i32)
            .execute(&mut *tx)
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "kind": "group",
                    "groupMode": group_mode.as_str(),
                    "memberBotIds": dedup_ids,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((row_to_channel(&ch_row)?, members))
    }

    pub async fn list_groups(
        &self,
        owner_user_id: &str,
        include_hidden: bool,
    ) -> Result<Vec<(Channel, Vec<GroupMemberDescriptor>)>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels
            WHERE kind = 'group'
              AND archived_at IS NULL
              AND metadata->>'ownerUserId' = $1
              AND ($2::bool OR hidden_from_sidebar = false)
            ORDER BY updated_at DESC
            "#,
        )
        .bind(owner_user_id)
        .bind(include_hidden)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let ch = row_to_channel(&r)?;
            let members = self.list_channel_members(ch.id).await?;
            out.push((ch, members));
        }
        Ok(out)
    }

    pub async fn list_channel_members(
        &self,
        channel_id: Uuid,
    ) -> Result<Vec<GroupMemberDescriptor>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT cm.bot_id, b.name, cm.ordinal
            FROM channel_members cm
            INNER JOIN bots b ON b.id = cm.bot_id
            WHERE cm.channel_id = $1
            ORDER BY cm.ordinal ASC, cm.bot_id ASC
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<GroupMemberDescriptor, DbError> {
                Ok(GroupMemberDescriptor {
                    bot_id: r.try_get("bot_id")?,
                    name: r.try_get("name")?,
                    ordinal: r.try_get("ordinal")?,
                })
            })
            .collect()
    }

    /// Replace group members:
    /// - Validates ownership & member cap (`relay <= 6`, `coordinated <= 24`).
    /// - Rejects removing current coordinator unless `new_coordinator_bot_id` is simultaneously supplied.
    /// - Atomically releases unclosed `group_tasks` owned by removed members and emits `channel.group_tasks.changed`.
    pub async fn update_group_members(
        &self,
        channel_id: Uuid,
        owner_user_id: &str,
        new_member_ids: &[Uuid],
        new_coordinator_bot_id: Option<Uuid>,
    ) -> Result<(Channel, Vec<GroupMemberDescriptor>), DbError> {
        let dedup_ids = dedup_uuids(new_member_ids);
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let ch_row = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "channel_not_found",
                "Channel not found",
            ))
        })?;
        let channel = row_to_channel(&ch_row)?;
        validate_group_member_count(channel.group_mode, dedup_ids.len()).map_err(DbError::Core)?;

        let members = verify_owned_bots_in_tx(&mut tx, owner_user_id, &dedup_ids).await?;

        let mut meta = channel.metadata.as_object().cloned().unwrap_or_default();
        if channel.group_mode == GroupMode::Coordinated {
            let current_coord = meta
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let target_coord = new_coordinator_bot_id.or(current_coord);
            let Some(coord_id) = target_coord else {
                return Err(DbError::Core(CoreError::validation(
                    "invalid_request",
                    "Coordinated group must retain a coordinatorBotId",
                )));
            };
            if !dedup_ids.contains(&coord_id) {
                return Err(DbError::Core(CoreError::conflict(
                    "coordinator_removal_requires_reassignment",
                    "Cannot remove the active coordinator bot without reassigning coordinatorBotId",
                )));
            }
            meta.insert("coordinatorBotId".to_owned(), json!(coord_id));
        }

        // Find removed members
        let existing_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT bot_id FROM channel_members WHERE channel_id = $1")
                .bind(channel_id)
                .fetch_all(&mut *tx)
                .await?;
        let new_set: BTreeSet<Uuid> = dedup_ids.iter().copied().collect();
        let removed: Vec<Uuid> = existing_ids
            .into_iter()
            .filter(|id| !new_set.contains(id))
            .collect();

        sqlx::query("DELETE FROM channel_members WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;

        for (ordinal, m) in members.iter().enumerate() {
            sqlx::query(
                "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, $3, now())",
            )
            .bind(channel_id)
            .bind(m.bot_id)
            .bind(ordinal as i32)
            .execute(&mut *tx)
            .await?;
        }

        let updated_ch_row = sqlx::query(
            r#"
            UPDATE channels SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(Value::Object(meta))
        .fetch_one(&mut *tx)
        .await?;

        // Release unclosed group tasks assigned to any removed member in the SAME transaction
        let mut released_any = false;
        if !removed.is_empty() {
            let released = sqlx::query(
                r#"
                UPDATE group_tasks
                SET status = 'open',
                    assignee_bot_id = NULL,
                    revision = revision + 1,
                    updated_at = now()
                WHERE channel_id = $1
                  AND assignee_bot_id = ANY($2)
                  AND status IN ('open', 'in_progress', 'blocked')
                "#,
            )
            .bind(channel_id)
            .bind(&removed)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            released_any = released > 0;
        }

        if released_any {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                    entity_id: Some(channel_id.to_string()),
                    payload: json!({
                        "channelId": channel_id,
                        "reason": "members_removed",
                        "removedBotIds": removed,
                    }),
                },
            )
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MEMBERS_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "memberBotIds": dedup_ids,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((row_to_channel(&updated_ch_row)?, members))
    }

    pub async fn delete_channel(&self, channel_id: Uuid) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE runs SET channel_id = NULL, group_task_id = NULL WHERE channel_id = $1",
        )
        .bind(channel_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM routines WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;
        // Rows referencing `channels(id)` without ON DELETE CASCADE
        sqlx::query("DELETE FROM external_channel_mappings WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM voice_sessions WHERE channel_id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?;
        let deleted = sqlx::query("DELETE FROM channels WHERE id = $1")
            .bind(channel_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        if deleted {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_DELETED.to_owned(),
                    entity_id: Some(channel_id.to_string()),
                    payload: json!({ "channelId": channel_id }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(deleted)
    }

    /// Update coordinated group settings (`group_mode`, `coordinatorBotId`, `wakePolicy`).
    pub async fn update_coordination_config(
        &self,
        channel_id: Uuid,
        group_mode: Option<GroupMode>,
        coordinator_bot_id: Option<Uuid>,
        wake_policy: Option<WakePolicy>,
    ) -> Result<Channel, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let ch_row = sqlx::query(
            r#"
            SELECT id, kind, name, description, direct_key, group_mode, avatar_path,
                   working_directory, notifications_muted, muted_through_notification_seq,
                   hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            FROM channels WHERE id = $1 FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "channel_not_found",
                "Channel not found",
            ))
        })?;
        let channel = row_to_channel(&ch_row)?;
        let next_mode = group_mode.unwrap_or(channel.group_mode);

        let member_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT bot_id FROM channel_members WHERE channel_id = $1")
                .bind(channel_id)
                .fetch_all(&mut *tx)
                .await?;
        validate_group_member_count(next_mode, member_ids.len()).map_err(DbError::Core)?;

        let mut meta = channel.metadata.as_object().cloned().unwrap_or_default();
        if let Some(cid) = coordinator_bot_id {
            if !member_ids.contains(&cid) {
                return Err(DbError::Core(CoreError::validation(
                    "invalid_request",
                    "coordinatorBotId must belong to the channel members",
                )));
            }
            meta.insert("coordinatorBotId".to_owned(), json!(cid));
        }
        if next_mode == GroupMode::Coordinated {
            let coord = meta
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if coord.is_none() {
                return Err(DbError::Core(CoreError::validation(
                    "invalid_request",
                    "Coordinated group requires coordinatorBotId",
                )));
            }
        }
        if let Some(wp) = wake_policy {
            meta.insert("wakePolicy".to_owned(), json!(wp.as_str()));
        }

        let updated = sqlx::query(
            r#"
            UPDATE channels
            SET group_mode = $2, metadata = $3, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(next_mode.as_str())
        .bind(Value::Object(meta.clone()))
        .fetch_one(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_COORDINATION_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "groupMode": next_mode.as_str(),
                    "coordinatorBotId": meta.get("coordinatorBotId"),
                    "wakePolicy": meta.get("wakePolicy"),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        row_to_channel(&updated)
    }

    pub async fn update_group_memory(
        &self,
        channel_id: Uuid,
        content: &str,
    ) -> Result<Channel, DbError> {
        let validated = validate_group_memory(content).map_err(DbError::Core)?;
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query("SELECT metadata FROM channels WHERE id = $1 FOR UPDATE")
            .bind(channel_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                DbError::Core(CoreError::not_found(
                    "channel_not_found",
                    "Channel not found",
                ))
            })?;
        let mut meta = row
            .try_get::<Value, _>("metadata")?
            .as_object()
            .cloned()
            .unwrap_or_default();
        meta.insert("coordinationMemory".to_owned(), Value::String(validated));

        let updated = sqlx::query(
            r#"
            UPDATE channels SET metadata = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, kind, name, description, direct_key, group_mode, avatar_path,
                      working_directory, notifications_muted, muted_through_notification_seq,
                      hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(channel_id)
        .bind(Value::Object(meta))
        .fetch_one(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_COORDINATION_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "coordinationMemoryUpdated": true,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        row_to_channel(&updated)
    }

    // ------------------------------------------------------------------------
    // Relay Rounds, Deliveries & A2A `agent_dm` (`FP-033`)
    // ------------------------------------------------------------------------

    pub async fn create_round_with_deliveries(
        &self,
        channel_id: Uuid,
        trigger_message_id: Uuid,
        root_message_id: Option<Uuid>,
        initiator_bot_id: Option<Uuid>,
        responder_bot_ids: &[Uuid],
    ) -> Result<(ChannelRound, Vec<ChannelDelivery>), DbError> {
        let mut tx = self.pool.begin().await?;
        let (round, deliveries) = create_round_with_deliveries_in_tx(
            &mut tx,
            channel_id,
            trigger_message_id,
            root_message_id,
            initiator_bot_id,
            responder_bot_ids,
        )
        .await?;

        // Atomically enqueue `BotWake` job inside the same transaction (`P1-8`)
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "channel_round",
                "channelId": channel_id,
                "roundId": round.id,
            }),
        );
        job.dedupe_key = Some(format!("channel-round:{}", round.id));
        let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;

        tx.commit().await?;
        Ok((round, deliveries))
    }

    /// Complete a delivery inside a channel round, emitting `channel.delivery.completed`.
    /// Idempotent on already-terminal deliveries (`completed`/`failed`/`skipped`).
    /// If the round belongs to a coordinated delegated subtask whose assignee ended without calling
    /// `ReportGroupWork`, automatically marks that subtask `blocked` (`"未回报"`) and evaluates the
    /// parent barrier so the coordinator is woken exactly once (`Spec 005` §9.3).
    pub async fn complete_delivery(
        &self,
        delivery_id: Uuid,
        status: ChannelDeliveryStatus,
        error: Option<&str>,
    ) -> Result<Option<Uuid>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT d.id, d.round_id, d.bot_id, d.status, r.channel_id, r.trigger_message_id
            FROM channel_deliveries d
            INNER JOIN channel_rounds r ON r.id = d.round_id
            WHERE d.id = $1
            FOR UPDATE OF d
            "#,
        )
        .bind(delivery_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let cur_status: String = r.try_get("status")?;
        if matches!(cur_status.as_str(), "completed" | "failed" | "skipped") {
            // Already terminal: idempotent no-op preventing duplicate overwrites/events
            tx.commit().await?;
            return Ok(None);
        }
        let round_id: Uuid = r.try_get("round_id")?;
        let bot_id: Uuid = r.try_get("bot_id")?;
        let channel_id: Uuid = r.try_get("channel_id")?;
        let trigger_message_id: Uuid = r.try_get("trigger_message_id")?;

        sqlx::query(
            r#"
            UPDATE channel_deliveries
            SET status = $2, error = $3, completed_at = now(), updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(delivery_id)
        .bind(status.as_str())
        .bind(error)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_DELIVERY_COMPLETED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "roundId": round_id,
                    "deliveryId": delivery_id,
                    "botId": bot_id,
                    "status": status.as_str(),
                }),
            },
        )
        .await?;

        // Check if all deliveries in the round are finished
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM channel_deliveries WHERE round_id = $1 AND status IN ('pending', 'queued', 'processing')",
        )
        .bind(round_id)
        .fetch_one(&mut *tx)
        .await?;
        if remaining == 0 {
            sqlx::query(
                "UPDATE channel_rounds SET status = 'completed', completed_at = now(), updated_at = now() WHERE id = $1",
            )
            .bind(round_id)
            .execute(&mut *tx)
            .await?;
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_ROUND_COMPLETED.to_owned(),
                    entity_id: Some(channel_id.to_string()),
                    payload: json!({ "channelId": channel_id, "roundId": round_id }),
                },
            )
            .await?;
        }

        // Coordinated delegation auto-block hook: if trigger message carries delegatedTaskId
        // and that subtask is still non-terminal, auto-settle as `blocked` ("未回报") + check barrier!
        let trigger_meta: Value =
            sqlx::query_scalar("SELECT metadata FROM channel_messages WHERE id = $1")
                .bind(trigger_message_id)
                .fetch_one(&mut *tx)
                .await?;

        let mut summary_round_id = None;
        if let Some(task_id_str) = trigger_meta.get("delegatedTaskId").and_then(Value::as_str)
            && let Ok(task_id) = Uuid::parse_str(task_id_str)
        {
            lock_group_in_tx(&mut tx, channel_id).await?;
            let task_row =
                sqlx::query("SELECT status, parent_id FROM group_tasks WHERE id = $1 FOR UPDATE")
                    .bind(task_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if let Some(tr) = task_row {
                let st: String = tr.try_get("status")?;
                let parent_id: Option<Uuid> = tr.try_get("parent_id")?;
                if matches!(st.as_str(), "open" | "in_progress") {
                    sqlx::query(
                        r#"
                        UPDATE group_tasks
                        SET status = 'blocked',
                            note = '未回报',
                            revision = revision + 1,
                            updated_at = now()
                        WHERE id = $1
                        "#,
                    )
                    .bind(task_id)
                    .execute(&mut *tx)
                    .await?;
                    EventLogRepo::append_in_tx(
                        &mut tx,
                        &NewEvent {
                            topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                            entity_id: Some(channel_id.to_string()),
                            payload: json!({
                                "channelId": channel_id,
                                "taskId": task_id,
                                "status": "blocked",
                                "reason": "unreported_delivery_completed",
                            }),
                        },
                    )
                    .await?;
                }
                if let Some(pid) = parent_id {
                    summary_round_id =
                        maybe_trigger_barrier_summary_in_tx(&mut tx, channel_id, pid).await?;
                }
            }
        }

        if let Some(srid) = summary_round_id {
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "channel_round",
                    "channelId": channel_id,
                    "roundId": srid,
                }),
            );
            job.dedupe_key = Some(format!("channel-round:{srid}"));
            let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;
        }

        tx.commit().await?;
        Ok(summary_round_id)
    }

    /// Find or create a canonical `agent_dm` channel between two bots owned by the same user,
    /// and record an A2A exchange message preserving `source_run_id` and `/workspace` references.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_agent_dm_message(
        &self,
        owner_user_id: &str,
        from_bot_id: Uuid,
        to_bot_id: Uuid,
        source_run_id: Option<Uuid>,
        content: &str,
        workspace_refs: &[String],
    ) -> Result<(Uuid, Uuid), DbError> {
        let mut tx = self.pool.begin().await?;
        let _ = verify_owned_bots_in_tx(&mut tx, owner_user_id, &[from_bot_id, to_bot_id]).await?;

        let (lo, hi) = if from_bot_id < to_bot_id {
            (from_bot_id, to_bot_id)
        } else {
            (to_bot_id, from_bot_id)
        };
        let direct_key = format!("agent_dm:{lo}:{hi}");

        let existing: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM channels WHERE direct_key = $1")
                .bind(&direct_key)
                .fetch_optional(&mut *tx)
                .await?;

        let channel_id = match existing {
            Some(id) => id,
            None => {
                let cid = new_uuid_v7();
                sqlx::query(
                    r#"
                    INSERT INTO channels (id, kind, name, direct_key, group_mode, metadata, created_at, updated_at)
                    VALUES ($1, 'agent_dm', 'Agent DM', $2, 'relay', $3, now(), now())
                    "#,
                )
                .bind(cid)
                .bind(&direct_key)
                .bind(json!({ "ownerUserId": owner_user_id, "participants": [lo, hi] }))
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now()), ($1, $3, 1, now()) ON CONFLICT DO NOTHING",
                )
                .bind(cid)
                .bind(lo)
                .bind(hi)
                .execute(&mut *tx)
                .await?;
                cid
            }
        };

        let msg_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, message_status, content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, 'agent', $3, $4, 'a2a', 'completed', $5, $6, now(), now())
            "#,
        )
        .bind(msg_id)
        .bind(channel_id)
        .bind(from_bot_id)
        .bind(source_run_id)
        .bind(content)
        .bind(json!({
            "a2a": true,
            "fromBotId": from_bot_id,
            "toBotId": to_bot_id,
            "workspaceRefs": workspace_refs,
        }))
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "messageId": msg_id,
                    "kind": "agent_dm",
                    "a2a": true,
                    "fromBotId": from_bot_id,
                    "toBotId": to_bot_id,
                }),
            },
        )
        .await?;

        // The exchange is projected into both bots' home DMs; notify those timelines too.
        let dm_channels: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"
            SELECT cm.channel_id, cm.bot_id
            FROM channel_members cm
            JOIN channels c ON c.id = cm.channel_id
            WHERE c.kind = 'bot_dm' AND c.archived_at IS NULL AND cm.bot_id = ANY($1)
            "#,
        )
        .bind(vec![from_bot_id, to_bot_id])
        .fetch_all(&mut *tx)
        .await?;
        for (dm_channel_id, dm_bot_id) in dm_channels {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_MESSAGE_CREATED.to_owned(),
                    entity_id: Some(dm_channel_id.to_string()),
                    payload: json!({
                        "channelId": dm_channel_id,
                        "messageId": msg_id,
                        "kind": "bot_dm",
                        "senderKind": "agent",
                        "senderBotId": from_bot_id,
                        "a2a": true,
                        "direction": if dm_bot_id == from_bot_id { "outgoing" } else { "incoming" },
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok((channel_id, msg_id))
    }

    // ------------------------------------------------------------------------
    // Advisory-Locked Group Task Board (`group_tasks` + `group_task_requests`)
    // ------------------------------------------------------------------------

    pub async fn list_group_tasks(
        &self,
        channel_id: Uuid,
        include_closed: bool,
    ) -> Result<Vec<GroupTask>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, channel_id, number, parent_id, title, title_key, description, status,
                   revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            FROM group_tasks
            WHERE channel_id = $1
              AND ($2::bool OR status IN ('open', 'in_progress', 'blocked'))
            ORDER BY number ASC
            "#,
        )
        .bind(channel_id)
        .bind(include_closed)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_group_task).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_group_task(
        &self,
        channel_id: Uuid,
        title: &str,
        description: Option<&str>,
        parent_number: Option<i32>,
        creator_bot_id: Option<Uuid>,
        assignee_bot_id: Option<Uuid>,
        assign_to_me_claim: bool,
        client_request_id: Option<&str>,
    ) -> Result<(GroupTask, bool), DbError> {
        let trimmed_title = title.trim();
        if trimmed_title.is_empty() || trimmed_title.chars().count() > MAX_GROUP_TASK_TITLE_CHARS {
            return Err(DbError::Core(CoreError::validation(
                "invalid_request",
                format!("GroupTask title must be 1..={MAX_GROUP_TASK_TITLE_CHARS} chars"),
            )));
        }
        if let Some(d) = description
            && d.chars().count() > MAX_GROUP_TASK_DESC_CHARS
        {
            return Err(DbError::Core(CoreError::validation(
                "invalid_request",
                format!("GroupTask description exceeds {MAX_GROUP_TASK_DESC_CHARS} chars"),
            )));
        }

        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        // Global idempotency via independent table `24 group_task_requests`
        if let Some(req_id) = client_request_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(existing_task_id) = sqlx::query_scalar::<_, Uuid>(
                "SELECT task_id FROM group_task_requests WHERE request_id = $1",
            )
            .bind(req_id)
            .fetch_optional(&mut *tx)
            .await?
        {
            let row = fetch_group_task_by_id_in_tx(&mut tx, existing_task_id).await?;
            tx.commit().await?;
            return Ok((row, true));
        }

        let parent_id = if let Some(pnum) = parent_number {
            let parent = sqlx::query(
                "SELECT id, parent_id, status FROM group_tasks WHERE channel_id = $1 AND number = $2",
            )
            .bind(channel_id)
            .bind(pnum)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                DbError::Core(CoreError::not_found(
                    "group_task_not_found",
                    format!("Parent task #{pnum} not found"),
                ))
            })?;
            let grand_parent: Option<Uuid> = parent.try_get("parent_id")?;
            if grand_parent.is_some() {
                return Err(DbError::Core(CoreError::conflict(
                    "group_task_depth",
                    "Group tasks support at most 1 level of subtasks",
                )));
            }
            let pid: Uuid = parent.try_get("id")?;
            let sub_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*)::bigint FROM group_tasks WHERE parent_id = $1")
                    .bind(pid)
                    .fetch_one(&mut *tx)
                    .await?;
            if sub_count >= MAX_GROUP_TASK_SUBTASKS as i64 {
                return Err(DbError::Core(CoreError::conflict(
                    "group_task_limit",
                    format!("Parent task cannot exceed {MAX_GROUP_TASK_SUBTASKS} subtasks"),
                )));
            }
            Some(pid)
        } else {
            None
        };

        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM group_tasks WHERE channel_id = $1 AND status IN ('open', 'in_progress', 'blocked')",
        )
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;
        if active_count >= MAX_ACTIVE_GROUP_TASKS as i64 {
            return Err(DbError::Core(CoreError::conflict(
                "group_task_limit",
                format!("Channel cannot exceed {MAX_ACTIVE_GROUP_TASKS} active group tasks"),
            )));
        }

        let title_key = normalize_group_task_title_key(trimmed_title);
        let duplicate: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM group_tasks
                WHERE channel_id = $1
                  AND parent_id IS NOT DISTINCT FROM $2
                  AND title_key = $3
                  AND status IN ('open', 'in_progress', 'blocked')
            )
            "#,
        )
        .bind(channel_id)
        .bind(parent_id)
        .bind(&title_key)
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            return Err(DbError::Core(CoreError::conflict(
                "group_task_duplicate",
                "An open task with the same normalized title already exists at this level",
            )));
        }

        if let Some(assignee) = assignee_bot_id {
            let is_member: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND bot_id = $2)",
            )
            .bind(channel_id)
            .bind(assignee)
            .fetch_one(&mut *tx)
            .await?;
            if !is_member {
                return Err(DbError::Core(CoreError::conflict(
                    "group_task_assignee_invalid",
                    "Assignee bot is not a member of this group",
                )));
            }
        }

        let next_num: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(number), 0) + 1 FROM group_tasks WHERE channel_id = $1",
        )
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;

        let status = if assign_to_me_claim && assignee_bot_id.is_some() {
            GroupTaskStatus::InProgress
        } else {
            GroupTaskStatus::Open
        };

        let task_id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO group_tasks (
                id, channel_id, number, parent_id, title, title_key, description, status,
                revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, $10, NULL, '{}'::jsonb, now(), now())
            RETURNING id, channel_id, number, parent_id, title, title_key, description, status,
                      revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            "#,
        )
        .bind(task_id)
        .bind(channel_id)
        .bind(next_num)
        .bind(parent_id)
        .bind(trimmed_title)
        .bind(&title_key)
        .bind(description)
        .bind(status.as_str())
        .bind(creator_bot_id)
        .bind(assignee_bot_id)
        .fetch_one(&mut *tx)
        .await?;
        let task = row_to_group_task(&row)?;

        if let Some(req_id) = client_request_id.map(str::trim).filter(|s| !s.is_empty()) {
            sqlx::query(
                "INSERT INTO group_task_requests (request_id, task_id, created_at) VALUES ($1, $2, now())",
            )
            .bind(req_id)
            .bind(task_id)
            .execute(&mut *tx)
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "taskNumber": task.number,
                    "revision": task.revision,
                    "status": task.status.as_str(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((task, false))
    }

    pub async fn mutate_group_task(
        &self,
        channel_id: Uuid,
        task_number: i32,
        expected_revision: Option<i32>,
        action: GroupTaskAction,
    ) -> Result<GroupTask, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, channel_id, number, parent_id, title, title_key, description, status,
                   revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            FROM group_tasks
            WHERE channel_id = $1 AND number = $2
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .bind(task_number)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "group_task_not_found",
                format!("Group task #{task_number} not found"),
            ))
        })?;
        let current = row_to_group_task(&row)?;

        let open_subtasks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM group_tasks WHERE parent_id = $1 AND status IN ('open', 'in_progress', 'blocked')",
        )
        .bind(current.id)
        .fetch_one(&mut *tx)
        .await?;

        let patched_action = match action {
            GroupTaskAction::UpdateStatus {
                actor_bot_id,
                is_owner,
                new_status,
                note,
                ..
            } => GroupTaskAction::UpdateStatus {
                actor_bot_id,
                is_owner,
                new_status,
                note,
                has_open_subtasks: open_subtasks > 0,
            },
            other => other,
        };

        let transition = validate_group_task_transition(
            &GroupTaskMutationInput {
                current_status: current.status,
                creator_bot_id: current.creator_bot_id,
                assignee_bot_id: current.assignee_bot_id,
                current_revision: current.revision,
                expected_revision,
            },
            &patched_action,
        )
        .map_err(DbError::Core)?;

        let final_note = if transition.clear_note {
            None
        } else {
            transition.next_note.or(current.note)
        };

        let updated_row = sqlx::query(
            r#"
            UPDATE group_tasks
            SET status = $2,
                assignee_bot_id = $3,
                note = $4,
                revision = $5,
                updated_at = now()
            WHERE id = $1
            RETURNING id, channel_id, number, parent_id, title, title_key, description, status,
                      revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            "#,
        )
        .bind(current.id)
        .bind(transition.next_status.as_str())
        .bind(transition.next_assignee_bot_id)
        .bind(&final_note)
        .bind(transition.next_revision)
        .fetch_one(&mut *tx)
        .await?;

        if transition.cascade_cancel_subtasks {
            sqlx::query(
                r#"
                UPDATE group_tasks
                SET status = 'cancelled',
                    revision = revision + 1,
                    updated_at = now()
                WHERE parent_id = $1
                  AND status IN ('open', 'in_progress', 'blocked')
                "#,
            )
            .bind(current.id)
            .execute(&mut *tx)
            .await?;
        }

        let updated = row_to_group_task(&updated_row)?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "taskNumber": updated.number,
                    "revision": updated.revision,
                    "status": updated.status.as_str(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(updated)
    }

    pub async fn bot_has_active_claimed_task(
        &self,
        channel_id: Uuid,
        bot_id: Uuid,
    ) -> Result<bool, DbError> {
        let has: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM group_tasks
                WHERE channel_id = $1
                  AND assignee_bot_id = $2
                  AND status = 'in_progress'
            )
            "#,
        )
        .bind(channel_id)
        .bind(bot_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(has)
    }

    // ------------------------------------------------------------------------
    // Coordinated Group Delegation, Barrier Summary & GroupGoal (`FP-034`)
    // ------------------------------------------------------------------------

    /// Coordinator invokes `DelegateGroupWork`: creates 1 parent task + N child tasks and
    /// immediately spawns N parallel `channel_rounds` (1 per assigned member).
    pub async fn delegate_group_work(
        &self,
        channel_id: Uuid,
        coordinator_bot_id: Uuid,
        parent_title: &str,
        assignments: &[DelegationAssignmentInput],
    ) -> Result<DelegationBatchResult, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let member_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT bot_id FROM channel_members WHERE channel_id = $1")
                .bind(channel_id)
                .fetch_all(&mut *tx)
                .await?;
        let member_set: BTreeSet<Uuid> = member_ids.into_iter().collect();
        validate_delegation_assignments(assignments, &member_set).map_err(DbError::Core)?;

        // Enforce channel active task cap (100) and top-level normalized title deduplication
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM group_tasks WHERE channel_id = $1 AND status IN ('open', 'in_progress', 'blocked')",
        )
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;
        let needed = 1 + assignments.len() as i64;
        if active_count + needed > MAX_ACTIVE_GROUP_TASKS as i64 {
            return Err(DbError::Core(CoreError::conflict(
                "group_task_limit",
                format!("Channel cannot exceed {MAX_ACTIVE_GROUP_TASKS} active group tasks"),
            )));
        }

        let parent_title_key = normalize_group_task_title_key(parent_title);
        let duplicate_parent: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM group_tasks
                WHERE channel_id = $1
                  AND parent_id IS NULL
                  AND title_key = $2
                  AND status IN ('open', 'in_progress', 'blocked')
            )
            "#,
        )
        .bind(channel_id)
        .bind(&parent_title_key)
        .fetch_one(&mut *tx)
        .await?;
        if duplicate_parent {
            return Err(DbError::Core(CoreError::conflict(
                "group_task_duplicate",
                "An open top-level task with the same normalized title already exists",
            )));
        }

        let batch_id = new_uuid_v7();
        let next_num: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(number), 0) + 1 FROM group_tasks WHERE channel_id = $1",
        )
        .bind(channel_id)
        .fetch_one(&mut *tx)
        .await?;

        let parent_id = new_uuid_v7();
        let parent_row = sqlx::query(
            r#"
            INSERT INTO group_tasks (
                id, channel_id, number, parent_id, title, title_key, description, status,
                revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            )
            VALUES ($1, $2, $3, NULL, $4, $5, NULL, 'in_progress', 1, $6, $6, NULL, $7, now(), now())
            RETURNING id, channel_id, number, parent_id, title, title_key, description, status,
                      revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            "#,
        )
        .bind(parent_id)
        .bind(channel_id)
        .bind(next_num)
        .bind(parent_title.trim())
        .bind(normalize_group_task_title_key(parent_title))
        .bind(coordinator_bot_id)
        .bind(json!({ "batchId": batch_id, "summaryWokenAt": null }))
        .fetch_one(&mut *tx)
        .await?;
        let parent_task = row_to_group_task(&parent_row)?;

        let mut child_tasks = Vec::with_capacity(assignments.len());
        let mut rounds = Vec::with_capacity(assignments.len());

        for (idx, a) in assignments.iter().enumerate() {
            let child_id = new_uuid_v7();
            let child_num = next_num + 1 + idx as i32;
            let child_row = sqlx::query(
                r#"
                INSERT INTO group_tasks (
                    id, channel_id, number, parent_id, title, title_key, description, status,
                    revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, 'in_progress', 1, $8, $9, NULL, $10, now(), now())
                RETURNING id, channel_id, number, parent_id, title, title_key, description, status,
                          revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
                "#,
            )
            .bind(child_id)
            .bind(channel_id)
            .bind(child_num)
            .bind(parent_id)
            .bind(a.title.trim())
            .bind(normalize_group_task_title_key(&a.title))
            .bind(&a.description)
            .bind(coordinator_bot_id)
            .bind(a.bot_id)
            .bind(json!({ "batchId": batch_id }))
            .fetch_one(&mut *tx)
            .await?;
            let child = row_to_group_task(&child_row)?;

            // System delegation trigger message carrying taskId + batchId
            let trigger_msg_id = new_uuid_v7();
            sqlx::query(
                r#"
                INSERT INTO channel_messages (
                    id, channel_id, sender_kind, sender_bot_id, conversation_source,
                    message_status, content, metadata, created_at, updated_at
                )
                VALUES ($1, $2, 'system', $3, 'coordination', 'completed', $4, $5, now(), now())
                "#,
            )
            .bind(trigger_msg_id)
            .bind(channel_id)
            .bind(coordinator_bot_id)
            .bind(format!("Delegated task #{}: {}", child.number, child.title))
            .bind(json!({
                "type": "coordination-delegate",
                "delegatedTaskId": child.id,
                "parentTaskId": parent_id,
                "batchId": batch_id,
                "assigneeBotId": a.bot_id,
            }))
            .execute(&mut *tx)
            .await?;

            let (round, _) = create_round_with_deliveries_in_tx(
                &mut tx,
                channel_id,
                trigger_msg_id,
                None,
                Some(coordinator_bot_id),
                &[a.bot_id],
            )
            .await?;

            child_tasks.push(child);
            rounds.push(round);
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "parentTaskNumber": parent_task.number,
                    "batchId": batch_id,
                    "delegatedCount": child_tasks.len(),
                }),
            },
        )
        .await?;

        for round in &rounds {
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "channel_round",
                    "channelId": channel_id,
                    "roundId": round.id,
                }),
            );
            job.dedupe_key = Some(format!("channel-round:{}", round.id));
            let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;
        }

        tx.commit().await?;

        Ok(DelegationBatchResult {
            parent_task,
            child_tasks,
            rounds,
        })
    }

    /// Member calls `ReportGroupWork` (`done` + `evidence` OR `blocked` + `note`).
    /// Atomically checks barrier under per-group advisory lock and wakes coordinator ONCE when all
    /// sibling subtasks are terminal (`Spec 005` §9.3, §6.4).
    pub async fn report_group_work(
        &self,
        channel_id: Uuid,
        task_number: i32,
        actor_bot_id: Uuid,
        status: GroupTaskStatus,
        evidence: Option<&str>,
        note: Option<&str>,
    ) -> Result<ReportWorkOutcome, DbError> {
        match status {
            GroupTaskStatus::Done => {
                if evidence.map(str::trim).unwrap_or_default().is_empty() {
                    return Err(DbError::Core(CoreError::validation(
                        "invalid_request",
                        "ReportGroupWork with status='done' requires non-empty evidence",
                    )));
                }
            }
            GroupTaskStatus::Blocked => {
                if note.map(str::trim).unwrap_or_default().is_empty() {
                    return Err(DbError::Core(CoreError::validation(
                        "invalid_request",
                        "ReportGroupWork with status='blocked' requires non-empty note",
                    )));
                }
            }
            _ => {
                return Err(DbError::Core(CoreError::validation(
                    "invalid_request",
                    "ReportGroupWork status must be 'done' or 'blocked'",
                )));
            }
        }

        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, channel_id, number, parent_id, title, title_key, description, status,
                   revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            FROM group_tasks
            WHERE channel_id = $1 AND number = $2
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .bind(task_number)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "group_task_not_found",
                format!("Group task #{task_number} not found"),
            ))
        })?;
        let current = row_to_group_task(&row)?;

        if current.assignee_bot_id != Some(actor_bot_id) {
            return Err(DbError::Core(CoreError::forbidden(
                "group_task_forbidden",
                "Only the assigned member may call ReportGroupWork on this task",
            )));
        }

        // Terminal tasks (`done`/`cancelled`) can NEVER be reopened via ReportGroupWork (`P1-5`)
        if matches!(
            current.status,
            GroupTaskStatus::Done | GroupTaskStatus::Cancelled
        ) {
            return Err(DbError::Core(CoreError::conflict(
                "group_task_closed",
                "Terminal group tasks (done/cancelled) cannot be reopened or reported again",
            )));
        }

        let mut ev_obj = current.evidence.as_object().cloned().unwrap_or_default();
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            ev_obj.insert("reportEvidence".to_owned(), Value::String(ev.to_owned()));
        }

        let updated_row = sqlx::query(
            r#"
            UPDATE group_tasks
            SET status = $2,
                note = COALESCE($3, note),
                evidence = $4,
                revision = revision + 1,
                updated_at = now()
            WHERE id = $1
            RETURNING id, channel_id, number, parent_id, title, title_key, description, status,
                      revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
            "#,
        )
        .bind(current.id)
        .bind(status.as_str())
        .bind(note.map(str::trim))
        .bind(Value::Object(ev_obj))
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_group_task(&updated_row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "taskNumber": updated.number,
                    "status": updated.status.as_str(),
                    "revision": updated.revision,
                }),
            },
        )
        .await?;

        let barrier_summary_round_id = if let Some(pid) = updated.parent_id {
            maybe_trigger_barrier_summary_in_tx(&mut tx, channel_id, pid).await?
        } else {
            None
        };

        if let Some(srid) = barrier_summary_round_id {
            let mut job = EnqueueJob::new(
                JobQueueName::BotWake,
                json!({
                    "kind": "channel_round",
                    "channelId": channel_id,
                    "roundId": srid,
                }),
            );
            job.dedupe_key = Some(format!("channel-round:{srid}"));
            let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;
        }

        tx.commit().await?;

        Ok(ReportWorkOutcome {
            task: updated,
            barrier_summary_round_id,
        })
    }

    pub async fn set_group_goal(
        &self,
        channel_id: Uuid,
        title: &str,
        criteria: Option<&str>,
        stages: &[String],
        status: Option<GroupGoalStatus>,
    ) -> Result<GroupGoal, DbError> {
        let stage_structs =
            validate_group_goal_input(title, criteria, stages).map_err(DbError::Core)?;
        let stages_json = serde_json::to_value(&stage_structs).unwrap_or_else(|_| json!([]));
        let goal_status = status.unwrap_or(GroupGoalStatus::Drafting);

        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let existing = sqlx::query(
            "SELECT id, revision FROM group_goals WHERE channel_id = $1 ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?;

        let row = if let Some(ex) = existing {
            let gid: Uuid = ex.try_get("id")?;
            sqlx::query(
                r#"
                UPDATE group_goals
                SET title = $2, criteria = $3, status = $4, stages = $5, revision = revision + 1, updated_at = now()
                WHERE id = $1
                RETURNING id, channel_id, title, criteria, status, stages, revision, created_at, updated_at
                "#,
            )
            .bind(gid)
            .bind(title.trim())
            .bind(criteria)
            .bind(goal_status.as_str())
            .bind(&stages_json)
            .fetch_one(&mut *tx)
            .await?
        } else {
            let gid = new_uuid_v7();
            sqlx::query(
                r#"
                INSERT INTO group_goals (id, channel_id, title, criteria, status, stages, revision, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, 1, now(), now())
                RETURNING id, channel_id, title, criteria, status, stages, revision, created_at, updated_at
                "#,
            )
            .bind(gid)
            .bind(channel_id)
            .bind(title.trim())
            .bind(criteria)
            .bind(goal_status.as_str())
            .bind(&stages_json)
            .fetch_one(&mut *tx)
            .await?
        };
        let goal = row_to_group_goal(&row)?;

        // Dedicated `group_goal.updated` namespace (NEVER conflicts with Outcome `goal.*`)
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::GROUP_GOAL_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "goalId": goal.id,
                    "status": goal.status,
                    "revision": goal.revision,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(goal)
    }

    pub async fn review_group_stage(
        &self,
        channel_id: Uuid,
        stage_index: usize,
        decision: GroupGoalReviewDecision,
    ) -> Result<GroupGoal, DbError> {
        let mut tx = self.pool.begin().await?;
        lock_group_in_tx(&mut tx, channel_id).await?;

        let row = sqlx::query(
            r#"
            SELECT id, channel_id, title, criteria, status, stages, revision, created_at, updated_at
            FROM group_goals
            WHERE channel_id = $1
            ORDER BY created_at DESC
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::not_found(
                "group_goal_not_found",
                "No GroupGoal configured for this channel",
            ))
        })?;
        let current = row_to_group_goal(&row)?;
        let cur_status = GroupGoalStatus::parse(&current.status).map_err(DbError::Core)?;
        let cur_stages: Vec<GroupGoalStage> =
            serde_json::from_value(current.stages.clone()).unwrap_or_default();

        let (next_status, next_stages) =
            apply_group_goal_review(cur_status, &cur_stages, stage_index, decision)
                .map_err(DbError::Core)?;
        let next_stages_json = serde_json::to_value(&next_stages).unwrap_or_else(|_| json!([]));

        let updated_row = sqlx::query(
            r#"
            UPDATE group_goals
            SET status = $2, stages = $3, revision = revision + 1, updated_at = now()
            WHERE id = $1
            RETURNING id, channel_id, title, criteria, status, stages, revision, created_at, updated_at
            "#,
        )
        .bind(current.id)
        .bind(next_status.as_str())
        .bind(&next_stages_json)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_group_goal(&updated_row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::GROUP_GOAL_PROGRESS_UPDATED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "goalId": updated.id,
                    "stageIndex": stage_index,
                    "status": updated.status,
                    "revision": updated.revision,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(updated)
    }

    pub async fn get_group_goal(&self, channel_id: Uuid) -> Result<Option<GroupGoal>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, channel_id, title, criteria, status, stages, revision, created_at, updated_at
            FROM group_goals
            WHERE channel_id = $1
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_group_goal).transpose()
    }

    // ------------------------------------------------------------------------
    // Subagents Dispatch, Lifecycle & Crash Recovery (`FP-035`)
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn create_subagent(
        &self,
        parent_bot_id: Uuid,
        parent_run_id: Uuid,
        parent_channel_id: Option<Uuid>,
        launch_call_id: &str,
        raw_subagent_type: Option<&str>,
        description: Option<&str>,
        prompt: &str,
        model: Option<&str>,
    ) -> Result<Subagent, DbError> {
        self.create_subagent_with_profile(
            parent_bot_id,
            parent_run_id,
            parent_channel_id,
            launch_call_id,
            raw_subagent_type,
            description,
            prompt,
            model,
            None,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_subagent_with_profile(
        &self,
        parent_bot_id: Uuid,
        parent_run_id: Uuid,
        parent_channel_id: Option<Uuid>,
        launch_call_id: &str,
        raw_subagent_type: Option<&str>,
        description: Option<&str>,
        prompt: &str,
        model: Option<&str>,
        executor_profile: Option<&str>,
        inference_provider: Option<&str>,
        inference_reasoning: Option<&str>,
    ) -> Result<Subagent, DbError> {
        let canonical_type = normalize_subagent_type(raw_subagent_type);
        let title = normalize_subagent_title(description, prompt);
        let id = new_uuid_v7();
        let attempts = json!([{ "attempt": 1, "startedAt": Utc::now(), "status": "queued" }]);

        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            INSERT INTO subagents (
                id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
                current_run_id, launch_call_id, subagent_type, model, executor_profile,
                inference_provider, inference_reasoning, description, prompt, status,
                attempts_json, result, error, created_at, updated_at
            )
            VALUES ($1, $2, NULL, $3, $3, $4, NULL, $5, $6, $7, $8, $9, $10, $11, $12, 'queued', $13, NULL, NULL, now(), now())
            RETURNING id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
                      current_run_id, launch_call_id, subagent_type, model, executor_profile,
                      inference_provider, inference_reasoning, description, prompt, status,
                      task_id, task_generation, attempts_json, result, error, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(parent_bot_id)
        .bind(parent_run_id)
        .bind(parent_channel_id)
        .bind(launch_call_id)
        .bind(canonical_type.as_str())
        .bind(model)
        .bind(executor_profile)
        .bind(inference_provider)
        .bind(inference_reasoning)
        .bind(&title)
        .bind(prompt)
        .bind(&attempts)
        .fetch_one(&mut *tx)
        .await?;
        let sub = row_to_subagent(&row)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::SUBAGENT_CREATED.to_owned(),
                entity_id: Some(sub.id.to_string()),
                payload: json!({
                    "subagentId": sub.id,
                    "parentBotId": parent_bot_id,
                    "parentChannelId": parent_channel_id,
                    "subagentType": canonical_type.as_str(),
                    "executorProfile": executor_profile,
                    "status": "queued",
                }),
            },
        )
        .await?;

        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "subagent_run",
                "subagentId": sub.id,
                "parentBotId": parent_bot_id,
            }),
        );
        job.dedupe_key = Some(format!("subagent-run:{}:1", sub.id));
        let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;

        tx.commit().await?;
        Ok(sub)
    }

    pub async fn get_subagent(&self, subagent_id: Uuid) -> Result<Option<Subagent>, DbError> {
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
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_subagent).transpose()
    }

    pub async fn update_subagent_status(
        &self,
        subagent_id: Uuid,
        status: &str,
        result: Option<Value>,
        error: Option<&str>,
    ) -> Result<Option<Subagent>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            UPDATE subagents
            SET status = $2,
                result = COALESCE($3, result),
                error = COALESCE($4, error),
                updated_at = now()
            WHERE id = $1
            RETURNING id, parent_bot_id, child_bot_id, parent_run_id, request_run_id, parent_channel_id,
                      current_run_id, launch_call_id, subagent_type, model, executor_profile,
                      inference_provider, inference_reasoning, description, prompt, status,
                      task_id, task_generation, attempts_json, result, error, created_at, updated_at
            "#,
        )
        .bind(subagent_id)
        .bind(status)
        .bind(result)
        .bind(error)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let sub = row_to_subagent(&r)?;

        let topic = match status {
            "completed" => Some(event_topics::SUBAGENT_COMPLETED),
            "failed" => Some(event_topics::SUBAGENT_FAILED),
            "stopped" => Some(event_topics::SUBAGENT_STOPPED),
            "running" => Some(event_topics::SUBAGENT_PROGRESS),
            _ => None,
        };
        if let Some(t) = topic {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: t.to_owned(),
                    entity_id: Some(sub.id.to_string()),
                    payload: json!({
                        "subagentId": sub.id,
                        "parentBotId": sub.parent_bot_id,
                        "parentChannelId": sub.parent_channel_id,
                        "status": sub.status,
                    }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(sub))
    }

    /// Reconcile orphaned running subagents after a worker/computer crash restart (`Spec 005` §10.4):
    /// retries if under max attempts (3), otherwise transitions to `failed` and publishes `subagent.failed`
    /// to wake the parent bot.
    pub async fn reconcile_orphan_subagents(
        &self,
        stale_after_secs: i64,
    ) -> Result<(u64, u64), DbError> {
        let mut tx = self.pool.begin().await?;
        let secs = stale_after_secs.max(0) as f64;
        let rows = sqlx::query(
            r#"
            SELECT id, parent_bot_id, parent_channel_id, task_id, task_generation, attempts_json
            FROM subagents s
            WHERE s.status = 'running'
              AND s.updated_at <= now() - make_interval(secs => $1)
              AND (
                  s.current_run_id IS NULL
                  OR NOT EXISTS (
                      SELECT 1 FROM bot_run_leases l
                      WHERE l.run_id = s.current_run_id AND l.expires_at >= now()
                  )
              )
            FOR UPDATE SKIP LOCKED
            "#,
        )
        .bind(secs)
        .fetch_all(&mut *tx)
        .await?;

        let mut retried = 0u64;
        let mut failed = 0u64;

        for r in rows {
            let sid: Uuid = r.try_get("id")?;
            let parent_bot_id: Uuid = r.try_get("parent_bot_id")?;
            let parent_channel_id: Option<Uuid> = r.try_get("parent_channel_id")?;
            let task_id: Option<Uuid> = r.try_get("task_id")?;
            let task_generation: Option<i64> = r.try_get("task_generation")?;
            let mut attempts: Vec<Value> = r
                .try_get::<Value, _>("attempts_json")?
                .as_array()
                .cloned()
                .unwrap_or_default();

            if attempts.len() < 3 {
                let next_attempt = attempts.len() + 1;
                attempts.push(json!({
                    "attempt": next_attempt,
                    "requeuedAt": Utc::now(),
                    "reason": "orphan_crash_recovery",
                }));
                sqlx::query(
                    "UPDATE subagents SET status = 'queued', current_run_id = NULL, attempts_json = $2, updated_at = now() WHERE id = $1",
                )
                .bind(sid)
                .bind(Value::Array(attempts))
                .execute(&mut *tx)
                .await?;

                // Atomically re-enqueue `BotWake` job so worker actually resumes the recovered subagent (`P1-8`)
                let mut wake_job = EnqueueJob::new(
                    JobQueueName::BotWake,
                    json!({
                        "kind": "subagent_run",
                        "subagentId": sid,
                        "parentBotId": parent_bot_id,
                        "taskId": task_id,
                        "taskGeneration": task_generation,
                        "attempt": next_attempt,
                    }),
                );
                wake_job.dedupe_key = Some(format!(
                    "subagent-run:{sid}:g{}:a{next_attempt}",
                    task_generation.unwrap_or(1)
                ));
                let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;

                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::SUBAGENT_RECOVERY_SCHEDULED.to_owned(),
                        entity_id: Some(sid.to_string()),
                        payload: json!({
                            "subagentId": sid,
                            "taskId": task_id,
                            "parentBotId": parent_bot_id,
                            "parentChannelId": parent_channel_id,
                            "attempt": next_attempt,
                        }),
                    },
                )
                .await?;
                retried += 1;
            } else {
                let fail_reason = "orphaned after crash recovery attempts exhausted";
                sqlx::query(
                    "UPDATE subagents SET status = 'failed', current_run_id = NULL, error = $2, updated_at = now() WHERE id = $1",
                )
                .bind(sid)
                .bind(fail_reason)
                .execute(&mut *tx)
                .await?;

                // Sync linked user-facing bot_task and emit bot_task.updated (Spec 023 §2.3.2)
                if let Some(tid) = task_id {
                    let updated_task_row = sqlx::query(
                        r#"
                        UPDATE bot_tasks
                        SET status = 'failed',
                            last_error = $2,
                            completed_at = COALESCE(completed_at, now()),
                            updated_at = now()
                        WHERE id = $1
                          AND status NOT IN ('completed', 'cancelled')
                          AND ($3::bigint IS NULL OR generation = $3)
                        RETURNING id, bot_id, owner_user_id, ownership_epoch, origin_channel_id,
                                  origin_message_id, assignment_no, generation, delivery_mode,
                                  viewed_generation, result_ref, active_subagent_id, latest_run_id,
                                  title, status, workspace_subdir, result_summary, last_error,
                                  created_at, updated_at, completed_at
                        "#,
                    )
                    .bind(tid)
                    .bind(fail_reason)
                    .bind(task_generation)
                    .fetch_optional(&mut *tx)
                    .await?;
                    if let Some(tr) = updated_task_row {
                        let task = crate::repos::spec023_tasks_side_chats::row_to_bot_task(&tr)?;
                        crate::repos::spec023_tasks_side_chats::emit_bot_task_updated_in_tx(
                            &mut tx, &task,
                        )
                        .await?;
                    }
                }

                // Enqueue deduplicated terminal failure completion wake so parent / user is always notified
                if let Some(ch_id) = parent_channel_id {
                    let gen_tag = task_generation.unwrap_or(1);
                    let mut wake_job = EnqueueJob::new(
                        JobQueueName::BotWake,
                        json!({
                            "kind": "subagent_completion",
                            "subagentId": sid,
                            "botId": parent_bot_id,
                            "parentBotId": parent_bot_id,
                            "channelId": ch_id,
                            "taskId": task_id,
                            "taskGeneration": task_generation,
                            "status": "failed",
                            "error": fail_reason,
                        }),
                    );
                    wake_job.dedupe_key = Some(format!(
                        "subagent-completion:{sid}:g{gen_tag}:orphan-failed"
                    ));
                    let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &wake_job).await?;
                }

                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::SUBAGENT_FAILED.to_owned(),
                        entity_id: Some(sid.to_string()),
                        payload: json!({
                            "subagentId": sid,
                            "taskId": task_id,
                            "parentBotId": parent_bot_id,
                            "parentChannelId": parent_channel_id,
                            "status": "failed",
                            "reason": "crash_recovery_exhausted",
                        }),
                    },
                )
                .await?;
                failed += 1;
            }
        }

        tx.commit().await?;
        Ok((retried, failed))
    }
}

async fn lock_group_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(GROUP_TASK_ADVISORY_LOCK_NS)
        .bind(group_lock_key(channel_id))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Atomically check if all child tasks under `parent_task_id` are terminal (`done`/`blocked`/`cancelled`)
/// AND parent's `evidence.summaryWokenAt` is null. If so, set `summaryWokenAt = now()` and create
/// EXACTLY ONE coordinator summary `channel_rounds` + `channel_deliveries`.
async fn maybe_trigger_barrier_summary_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    parent_task_id: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let parent_row = sqlx::query(
        "SELECT id, number, title, creator_bot_id, evidence FROM group_tasks WHERE id = $1 FOR UPDATE",
    )
    .bind(parent_task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(pr) = parent_row else {
        return Ok(None);
    };

    let mut ev: Value = pr.try_get("evidence")?;
    if ev.get("summaryWokenAt").is_some_and(|v| !v.is_null()) {
        // Already woken once — guarantee zero double-wake!
        return Ok(None);
    }

    let pending_children: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM group_tasks WHERE parent_id = $1 AND status IN ('open', 'in_progress')",
    )
    .bind(parent_task_id)
    .fetch_one(&mut **tx)
    .await?;
    if pending_children > 0 {
        return Ok(None);
    }

    let coord_id_opt: Option<Uuid> = sqlx::query_scalar(
        "SELECT (metadata->>'coordinatorBotId')::uuid FROM channels WHERE id = $1 AND metadata->>'coordinatorBotId' IS NOT NULL",
    )
    .bind(channel_id)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let creator_id: Option<Uuid> = pr.try_get("creator_bot_id")?;
    let Some(coordinator_bot_id) = coord_id_opt.or(creator_id) else {
        return Ok(None);
    };

    if let Some(obj) = ev.as_object_mut() {
        obj.insert("summaryWokenAt".to_owned(), json!(Utc::now()));
    } else {
        ev = json!({ "summaryWokenAt": Utc::now() });
    }
    sqlx::query("UPDATE group_tasks SET evidence = $2, revision = revision + 1, updated_at = now() WHERE id = $1")
        .bind(parent_task_id)
        .bind(&ev)
        .execute(&mut **tx)
        .await?;

    let parent_num: i32 = pr.try_get("number")?;
    let parent_title: String = pr.try_get("title")?;
    let summary_msg_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            message_status, content, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'system', NULL, 'coordination', 'completed', $3, $4, now(), now())
        "#,
    )
    .bind(summary_msg_id)
    .bind(channel_id)
    .bind(format!(
        "All delegated subtasks for #{parent_num} ({parent_title}) have finished. Coordinator summary requested."
    ))
    .bind(json!({
        "type": "coordination-barrier-summary",
        "parentTaskId": parent_task_id,
        "parentTaskNumber": parent_num,
        "coordinatorBotId": coordinator_bot_id,
    }))
    .execute(&mut **tx)
    .await?;

    let (round, _) = create_round_with_deliveries_in_tx(
        tx,
        channel_id,
        summary_msg_id,
        None,
        None,
        &[coordinator_bot_id],
    )
    .await?;

    Ok(Some(round.id))
}

async fn create_round_with_deliveries_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    trigger_message_id: Uuid,
    root_message_id: Option<Uuid>,
    initiator_bot_id: Option<Uuid>,
    responder_bot_ids: &[Uuid],
) -> Result<(ChannelRound, Vec<ChannelDelivery>), DbError> {
    let next_index: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(round_index), 0) + 1 FROM channel_rounds WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_one(&mut **tx)
    .await?;

    let round_id = new_uuid_v7();
    let round_row = sqlx::query(
        r#"
        INSERT INTO channel_rounds (
            id, channel_id, trigger_message_id, root_message_id, round_index,
            member_turn_offset, initiator_bot_id, status, current_ordinal, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, 0, $6, 'queued', 0, now(), now())
        RETURNING id, channel_id, trigger_message_id, root_message_id, round_index,
                  member_turn_offset, initiator_bot_id, status, current_ordinal,
                  completed_at, created_at, updated_at
        "#,
    )
    .bind(round_id)
    .bind(channel_id)
    .bind(trigger_message_id)
    .bind(root_message_id)
    .bind(next_index)
    .bind(initiator_bot_id)
    .fetch_one(&mut **tx)
    .await?;
    let round = row_to_round(&round_row)?;

    let mut deliveries = Vec::with_capacity(responder_bot_ids.len());
    for (ord, bot_id) in responder_bot_ids.iter().enumerate() {
        let did = new_uuid_v7();
        let drow = sqlx::query(
            r#"
            INSERT INTO channel_deliveries (
                id, round_id, bot_id, ordinal, status, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, 'pending', now(), now())
            RETURNING id, round_id, bot_id, ordinal, status, run_id, error,
                      started_at, completed_at, created_at, updated_at
            "#,
        )
        .bind(did)
        .bind(round_id)
        .bind(bot_id)
        .bind(ord as i32)
        .fetch_one(&mut **tx)
        .await?;
        deliveries.push(row_to_delivery(&drow)?);
    }

    EventLogRepo::append_in_tx(
        tx,
        &NewEvent {
            topic: event_topics::CHANNEL_ROUND_CREATED.to_owned(),
            entity_id: Some(channel_id.to_string()),
            payload: json!({
                "channelId": channel_id,
                "roundId": round_id,
                "responderBotIds": responder_bot_ids,
            }),
        },
    )
    .await?;

    Ok((round, deliveries))
}

async fn verify_owned_bots_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    owner_user_id: &str,
    bot_ids: &[Uuid],
) -> Result<Vec<GroupMemberDescriptor>, DbError> {
    let rows = sqlx::query(
        "SELECT id, name, owner_user_id, status, enterprise_lifecycle FROM bots WHERE id = ANY($1)",
    )
    .bind(bot_ids)
    .fetch_all(&mut **tx)
    .await?;

    let mut by_id = std::collections::HashMap::new();
    for r in rows {
        let id: Uuid = r.try_get("id")?;
        let name: String = r.try_get("name")?;
        let owner: String = r.try_get("owner_user_id")?;
        let status: String = r.try_get("status")?;
        let lifecycle: String = r.try_get("enterprise_lifecycle")?;
        if owner != owner_user_id {
            return Err(DbError::Core(CoreError::forbidden(
                "bot_ownership_forbidden",
                "All group members must belong exclusively to the current owner",
            )));
        }
        if status == "archived" {
            return Err(DbError::Core(CoreError::conflict(
                "bot_archived",
                "Archived bots cannot be added to groups",
            )));
        }
        if lifecycle != "active" {
            return Err(DbError::Core(CoreError::conflict(
                "bot_frozen",
                format!("Bot {id} is not active (lifecycle: {lifecycle})"),
            )));
        }
        by_id.insert(id, name);
    }

    let mut out = Vec::with_capacity(bot_ids.len());
    for (ord, id) in bot_ids.iter().enumerate() {
        let Some(name) = by_id.get(id) else {
            return Err(DbError::Core(CoreError::not_found(
                "bot_not_found",
                format!("Bot {id} not found"),
            )));
        };
        out.push(GroupMemberDescriptor {
            bot_id: *id,
            name: name.clone(),
            ordinal: ord as i32,
        });
    }
    Ok(out)
}

async fn fetch_group_task_by_id_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
) -> Result<GroupTask, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, channel_id, number, parent_id, title, title_key, description, status,
               revision, creator_bot_id, assignee_bot_id, note, evidence, created_at, updated_at
        FROM group_tasks WHERE id = $1
        "#,
    )
    .bind(task_id)
    .fetch_one(&mut **tx)
    .await?;
    row_to_group_task(&row)
}

fn dedup_uuids(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

fn row_to_round(r: &sqlx::postgres::PgRow) -> Result<ChannelRound, DbError> {
    let status: ChannelRoundStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(ChannelRound {
        id: r.try_get("id")?,
        channel_id: r.try_get("channel_id")?,
        trigger_message_id: r.try_get("trigger_message_id")?,
        root_message_id: r.try_get("root_message_id")?,
        round_index: r.try_get("round_index")?,
        member_turn_offset: r.try_get("member_turn_offset")?,
        initiator_bot_id: r.try_get("initiator_bot_id")?,
        status,
        current_ordinal: r.try_get("current_ordinal")?,
        completed_at: r.try_get("completed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_delivery(r: &sqlx::postgres::PgRow) -> Result<ChannelDelivery, DbError> {
    let status: ChannelDeliveryStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(ChannelDelivery {
        id: r.try_get("id")?,
        round_id: r.try_get("round_id")?,
        bot_id: r.try_get("bot_id")?,
        ordinal: r.try_get("ordinal")?,
        status,
        run_id: r.try_get("run_id")?,
        error: r.try_get("error")?,
        started_at: r.try_get("started_at")?,
        completed_at: r.try_get("completed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_group_task(r: &sqlx::postgres::PgRow) -> Result<GroupTask, DbError> {
    let status: GroupTaskStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(GroupTask {
        id: r.try_get("id")?,
        channel_id: r.try_get("channel_id")?,
        number: r.try_get("number")?,
        parent_id: r.try_get("parent_id")?,
        title: r.try_get("title")?,
        title_key: r.try_get("title_key")?,
        description: r.try_get("description")?,
        status,
        revision: r.try_get("revision")?,
        creator_bot_id: r.try_get("creator_bot_id")?,
        assignee_bot_id: r.try_get("assignee_bot_id")?,
        note: r.try_get("note")?,
        evidence: r.try_get("evidence")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_group_goal(r: &sqlx::postgres::PgRow) -> Result<GroupGoal, DbError> {
    Ok(GroupGoal {
        id: r.try_get("id")?,
        channel_id: r.try_get("channel_id")?,
        title: r.try_get("title")?,
        criteria: r.try_get("criteria")?,
        status: r.try_get("status")?,
        stages: r.try_get("stages")?,
        revision: r.try_get("revision")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub(crate) fn row_to_subagent(r: &sqlx::postgres::PgRow) -> Result<Subagent, DbError> {
    Ok(Subagent {
        id: r.try_get("id")?,
        parent_bot_id: r.try_get("parent_bot_id")?,
        child_bot_id: r.try_get("child_bot_id")?,
        parent_run_id: r.try_get("parent_run_id")?,
        request_run_id: r.try_get("request_run_id")?,
        parent_channel_id: r.try_get("parent_channel_id")?,
        current_run_id: r.try_get("current_run_id")?,
        launch_call_id: r.try_get("launch_call_id")?,
        subagent_type: r.try_get("subagent_type")?,
        model: r.try_get("model")?,
        executor_profile: r.try_get("executor_profile").ok().flatten(),
        inference_provider: r.try_get("inference_provider").ok().flatten(),
        inference_reasoning: r.try_get("inference_reasoning").ok().flatten(),
        description: r.try_get("description")?,
        prompt: r.try_get("prompt")?,
        status: r.try_get("status")?,
        task_id: r.try_get("task_id").ok().flatten(),
        task_generation: r.try_get("task_generation").ok().flatten(),
        attempts_json: r.try_get("attempts_json")?,
        result: r.try_get("result")?,
        error: r.try_get("error")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
