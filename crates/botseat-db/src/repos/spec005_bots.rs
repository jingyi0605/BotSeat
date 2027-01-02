//! Spec 005 Bot lifecycle, ownership/epoch verification, avatar, todos, and retry repository (`FP-026`).

use botseat_core::bot::{bot_avatar_url_from_preferences, default_robot_look};
use botseat_core::enums::{
    BotStatus, BotTodoStatus, EnterpriseLifecycle, JobQueueName, LibraryEntryKind, LibraryOrigin,
    SpaceType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::derive_library_system_tags;
use botseat_core::models::{Bot, BotTodoItem, EnqueueJob, LibraryEntry, NewEvent};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::queue::JobQueueRepo;
use crate::repos::library::LibraryRepo;

#[derive(Debug, Clone)]
pub struct Spec005BotRepo {
    pool: PgPool,
}

#[derive(Debug, Clone)]
pub struct DeleteBotOutcome {
    pub bot_id: Uuid,
    pub archived_library_files: i64,
    pub archive_purge_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateBotParams {
    pub name: Option<String>,
    pub title: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub instructions: Option<String>,
    pub voice: Option<Option<String>>,
    pub icon: Option<Option<String>>,
    pub color: Option<Option<String>>,
    pub environment_mode: Option<String>,
    pub target_computer_id: Option<Option<Uuid>>,
    pub default_working_directory: Option<Option<String>>,
    pub inference_config: Option<Option<Value>>,
    pub notify_level: Option<String>,
    pub preferences: Option<Value>,
}

impl Spec005BotRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get_bot(&self, bot_id: Uuid) -> Result<Option<Bot>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, title, description, instructions, voice, icon, color,
                   named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                   ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                   default_working_directory, inference_config, drafting_policy, template_recipe,
                   notify_level, preferences, created_at, updated_at, archived_at
            FROM bots
            WHERE id = $1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_bot).transpose()
    }

    pub async fn create_bot_with_dm(&self, bot: &Bot) -> Result<(Bot, Uuid), DbError> {
        let mut tx = self.pool.begin().await?;

        // Ensure owner user row exists (for auth_mode=disabled local-owner)
        sqlx::query(
            r#"
            INSERT INTO users (id, username, display_name, account_source, created_at, updated_at)
            VALUES ($1, $1, $1, 'local', now(), now())
            ON CONFLICT (id) DO NOTHING
            "#,
        )
        .bind(&bot.owner_user_id)
        .execute(&mut *tx)
        .await?;

        // Serialize first-bot primary election per owner to prevent races under concurrent creation.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&bot.owner_user_id)
            .execute(&mut *tx)
            .await?;

        let has_primary: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM bots
                WHERE owner_user_id = $1
                  AND is_primary = TRUE
                  AND archived_at IS NULL
            )
            "#,
        )
        .bind(&bot.owner_user_id)
        .fetch_one(&mut *tx)
        .await?;
        let is_primary = !has_primary;

        let row = sqlx::query(
            r#"
            INSERT INTO bots (
                id, owner_user_id, name, title, description, instructions, voice, icon, color,
                named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                default_working_directory, inference_config, drafting_policy, template_recipe,
                notify_level, preferences, created_at, updated_at, archived_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9,
                $10, $11, $12, $13, $14, $15, $16,
                $17, $18, $19, $20,
                $21, $22, $23, $24,
                $25, $26, $27, $28, $29
            )
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot.id)
        .bind(&bot.owner_user_id)
        .bind(&bot.name)
        .bind(&bot.title)
        .bind(&bot.description)
        .bind(&bot.instructions)
        .bind(&bot.voice)
        .bind(&bot.icon)
        .bind(&bot.color)
        .bind(&bot.named_by)
        .bind(is_primary)
        .bind(bot.status.as_str())
        .bind(&bot.onboarding_status)
        .bind(bot.space_type.as_str())
        .bind(bot.enterprise_lifecycle.as_str())
        .bind(&bot.freeze_reason)
        .bind(bot.ownership_epoch)
        .bind(&bot.environment_mode)
        .bind(bot.target_computer_id)
        .bind(bot.required_isolation_rank)
        .bind(&bot.default_working_directory)
        .bind(&bot.inference_config)
        .bind(&bot.drafting_policy)
        .bind(&bot.template_recipe)
        .bind(&bot.notify_level)
        .bind(&bot.preferences)
        .bind(bot.created_at)
        .bind(bot.updated_at)
        .bind(bot.archived_at)
        .fetch_one(&mut *tx)
        .await?;
        let created = row_to_bot(&row)?;

        // Automatically create primary `bot_dm` channel + membership
        let dm_channel_id = new_uuid_v7();
        let direct_key = format!("bot_dm:{}:{}", bot.owner_user_id, bot.id);
        sqlx::query(
            r#"
            INSERT INTO channels (id, kind, name, direct_key, group_mode, metadata, created_at, updated_at)
            VALUES ($1, 'bot_dm', $2, $3, 'relay', $4, now(), now())
            "#,
        )
        .bind(dm_channel_id)
        .bind(&bot.name)
        .bind(&direct_key)
        .bind(json!({ "ownerUserId": bot.owner_user_id, "botId": bot.id }))
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at) VALUES ($1, $2, 0, now())",
        )
        .bind(dm_channel_id)
        .bind(bot.id)
        .execute(&mut *tx)
        .await?;

        // Default memory curation config (03:00 daily, enabled=true)
        sqlx::query(
            r#"
            INSERT INTO memory_curations (bot_id, enabled, schedule_time, created_at, updated_at)
            VALUES ($1, true, '03:00', now(), now())
            ON CONFLICT (bot_id) DO NOTHING
            "#,
        )
        .bind(bot.id)
        .execute(&mut *tx)
        .await?;

        let avatar_url = bot_avatar_url_from_preferences(bot.id, &created.preferences);
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_CREATED.to_owned(),
                entity_id: Some(bot.id.to_string()),
                payload: json!({
                    "botId": bot.id,
                    "channelId": dm_channel_id,
                    "name": created.name,
                    "title": created.title,
                    "description": created.description,
                    "icon": created.icon,
                    "color": created.color,
                    "avatarUrl": avatar_url,
                    "isPrimary": created.is_primary,
                    "spaceType": created.space_type.as_str(),
                    "enterpriseLifecycle": created.enterprise_lifecycle.as_str(),
                    "notifyLevel": created.notify_level,
                    "status": created.status.as_str(),
                    "ownershipEpoch": created.ownership_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok((created, dm_channel_id))
    }

    pub async fn update_bot(
        &self,
        bot_id: Uuid,
        params: &UpdateBotParams,
    ) -> Result<Option<Bot>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(existing) = self.get_bot_in_tx(&mut tx, bot_id).await? else {
            return Ok(None);
        };

        let name = params.name.clone().unwrap_or(existing.name);
        let title = params.title.clone().unwrap_or(existing.title);
        let description = params.description.clone().unwrap_or(existing.description);
        let instructions = params.instructions.clone().unwrap_or(existing.instructions);
        let voice = params.voice.clone().unwrap_or(existing.voice);
        let icon = params.icon.clone().unwrap_or(existing.icon);
        let color = params.color.clone().unwrap_or(existing.color);
        let environment_mode = params
            .environment_mode
            .clone()
            .unwrap_or(existing.environment_mode);
        let target_computer_id = params
            .target_computer_id
            .unwrap_or(existing.target_computer_id);
        let default_working_directory = params
            .default_working_directory
            .clone()
            .unwrap_or(existing.default_working_directory);
        let inference_config = params
            .inference_config
            .clone()
            .unwrap_or(existing.inference_config);
        let notify_level = params.notify_level.clone().unwrap_or(existing.notify_level);
        let preferences = params.preferences.clone().unwrap_or(existing.preferences);

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET name = $2,
                title = $3,
                description = $4,
                instructions = $5,
                voice = $6,
                icon = $7,
                color = $8,
                environment_mode = $9,
                target_computer_id = $10,
                default_working_directory = $11,
                inference_config = $12,
                notify_level = $13,
                preferences = $14,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot_id)
        .bind(&name)
        .bind(&title)
        .bind(&description)
        .bind(&instructions)
        .bind(&voice)
        .bind(&icon)
        .bind(&color)
        .bind(&environment_mode)
        .bind(target_computer_id)
        .bind(&default_working_directory)
        .bind(&inference_config)
        .bind(&notify_level)
        .bind(&preferences)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_bot(&row)?;

        let avatar_url = bot_avatar_url_from_preferences(bot_id, &updated.preferences);
        let image_generation_enabled = updated
            .preferences
            .get("imageGenerationEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "name": updated.name,
                    "title": updated.title,
                    "description": updated.description,
                    "voice": updated.voice,
                    "icon": updated.icon,
                    "color": updated.color,
                    "hasAvatar": avatar_url.is_some(),
                    "avatarUrl": avatar_url,
                    "targetComputerId": updated.target_computer_id,
                    "imageGenerationEnabled": image_generation_enabled,
                    "isPrimary": updated.is_primary,
                    "notifyLevel": updated.notify_level,
                    "status": updated.status.as_str(),
                    "ownershipEpoch": updated.ownership_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(updated))
    }

    /// Archive a bot: cancels active runs, clears run leases, releases all open/in_progress/blocked
    /// group tasks assigned to this bot, and removes identity revisions/snapshots/curation config
    /// per Spec 005 §1.5.
    pub async fn archive_bot(&self, bot_id: Uuid) -> Result<Option<Bot>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(bot) = self.get_bot_in_tx(&mut tx, bot_id).await? else {
            return Ok(None);
        };

        // Cancel active runs, tasks, subagents, queued jobs, and leases
        sqlx::query(
            "UPDATE runs SET status = 'cancelled', completed_at = now(), updated_at = now() WHERE bot_id = $1 AND status IN ('queued', 'running')",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE bot_tasks
            SET status = 'cancelled',
                generation = generation + 1,
                last_error = COALESCE(last_error, 'bot_archived'),
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE bot_id = $1 AND status IN ('queued', 'running', 'waiting_approval')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE subagents
            SET status = 'stopped',
                error = COALESCE(error, 'bot_archived'),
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
        sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        // Release unclosed group tasks assigned to this bot and emit events per channel
        let released_channels = release_bot_group_tasks_in_tx(&mut tx, bot_id).await?;

        // Cascade clean identity revisions, memory snapshots, and curation config
        sqlx::query("DELETE FROM bot_identity_revisions WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM memory_snapshots WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM memory_curations WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        let dm_direct_key = format!("bot_dm:{}:{}", bot.owner_user_id, bot_id);
        sqlx::query(
            r#"
            UPDATE channels
            SET archived_at = COALESCE(archived_at, now()),
                updated_at = now()
            WHERE archived_at IS NULL
              AND (
                  (kind = 'bot_dm' AND (direct_key = $1 OR metadata->>'botId' = $2))
                  OR (
                      kind = 'bot_side_chat'
                      AND (
                          metadata->>'botId' = $2
                          OR metadata->'sideChat'->>'botId' = $2
                          OR id IN (SELECT channel_id FROM channel_members WHERE bot_id = $3)
                      )
                  )
                  OR (
                      kind = 'agent_dm'
                      AND (
                          id IN (SELECT channel_id FROM channel_members WHERE bot_id = $3)
                          OR direct_key LIKE '%' || $2 || '%'
                      )
                  )
              )
            "#,
        )
        .bind(&dm_direct_key)
        .bind(bot_id.to_string())
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET status = 'archived', archived_at = now(), updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot_id)
        .fetch_one(&mut *tx)
        .await?;
        let archived = row_to_bot(&row)?;

        for ch_id in released_channels {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "channelId": ch_id,
                        "reason": "bot_archived",
                        "botId": bot_id,
                    }),
                },
            )
            .await?;
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_ARCHIVED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "status": archived.status.as_str(),
                    "ownershipEpoch": archived.ownership_epoch,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(archived))
    }

    /// Permanently delete a bot after stopping runs, releasing unclosed group tasks,
    /// and synchronously moving the bot's library files into the archived bucket with the
    /// configured auto-purge retention deadline.
    pub async fn delete_bot(&self, bot_id: Uuid) -> Result<Option<DeleteBotOutcome>, DbError> {
        let (policy, _) = crate::repos::IdentityRepo::new(self.pool.clone())
            .load_storage_policy()
            .await
            .unwrap_or_default();
        let mut tx = self.pool.begin().await?;
        let Some(bot) = self.get_bot_in_tx(&mut tx, bot_id).await? else {
            return Ok(None);
        };

        let now = Utc::now();
        let purge_at = policy
            .archived_bot_files_retention_days
            .map(|days| now + Duration::days(i64::from(days)));

        // Stop active runs and leases
        sqlx::query(
            "UPDATE runs SET status = 'cancelled', completed_at = $2, updated_at = $2 WHERE bot_id = $1 AND status IN ('queued', 'running')",
        )
        .bind(bot_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        let released_channels = release_bot_group_tasks_in_tx(&mut tx, bot_id).await?;

        // Find the bot's dedicated `bot_dm` channel(s) and backfill any unindexed chat attachments
        // into `library_entries` before moving the bot's files into the trash.
        let dm_direct_key = format!("bot_dm:{}:{}", bot.owner_user_id, bot_id);
        let dm_channel_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM channels
            WHERE kind = 'bot_dm'
              AND (direct_key = $1 OR metadata->>'botId' = $2)
            "#,
        )
        .bind(&dm_direct_key)
        .bind(bot_id.to_string())
        .fetch_all(&mut *tx)
        .await?;

        if !dm_channel_ids.is_empty() {
            let msg_rows = sqlx::query(
                r#"
                SELECT sender_kind, metadata->'attachments' AS attachments
                FROM channel_messages
                WHERE channel_id = ANY($1)
                  AND metadata ? 'attachments'
                "#,
            )
            .bind(&dm_channel_ids)
            .fetch_all(&mut *tx)
            .await?;

            for row in msg_rows {
                let sender_kind: String = row.try_get("sender_kind")?;
                let origin = if sender_kind == "agent" {
                    LibraryOrigin::Bot
                } else {
                    LibraryOrigin::User
                };
                let Some(atts_val) = row.try_get::<Option<Value>, _>("attachments")? else {
                    continue;
                };
                let Some(atts) = atts_val.as_array() else {
                    continue;
                };
                for att in atts {
                    let sha = att.get("sha256").and_then(Value::as_str).or_else(|| {
                        att.get("assetRef")
                            .and_then(Value::as_str)
                            .and_then(|r| r.strip_prefix("asset:"))
                    });
                    let Some(sha256) = sha else {
                        continue;
                    };
                    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                        continue;
                    }
                    // If a non-direct_upload entry already exists for this owner & sha256,
                    // never overwrite its trashed_at/trash_purge_at; only backfill bot_id if NULL.
                    let existing_entry = sqlx::query(
                        r#"
                        SELECT id, bot_id
                        FROM library_entries
                        WHERE owner_id = $1
                          AND asset_sha256 = $2
                          AND group_channel_id IS NULL
                          AND source_kind <> 'direct_upload'
                        ORDER BY created_at ASC
                        LIMIT 1
                        FOR UPDATE
                        "#,
                    )
                    .bind(&bot.owner_user_id)
                    .bind(sha256)
                    .fetch_optional(&mut *tx)
                    .await?;
                    if let Some(existing) = existing_entry {
                        let existing_id: Uuid = existing.try_get("id")?;
                        let existing_bot_id: Option<Uuid> = existing.try_get("bot_id")?;
                        if existing_bot_id.is_none() {
                            sqlx::query(
                                "UPDATE library_entries SET bot_id = $2 WHERE id = $1 AND bot_id IS NULL",
                            )
                            .bind(existing_id)
                            .bind(bot_id)
                            .execute(&mut *tx)
                            .await?;
                        }
                        continue;
                    }

                    let asset_row = sqlx::query(
                        "SELECT original_name, mime_type FROM assets WHERE sha256 = $1",
                    )
                    .bind(sha256)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let Some(asset_row) = asset_row else {
                        continue;
                    };
                    let orig_name: Option<String> = asset_row.try_get("original_name")?;
                    let db_mime: String = asset_row.try_get("mime_type")?;
                    let file_name = att
                        .get("fileName")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or(orig_name);
                    let mime_type = att
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or(db_mime);
                    let title = file_name
                        .clone()
                        .unwrap_or_else(|| format!("File {}", &sha256[..8]));
                    let sys_tags = derive_library_system_tags(
                        Some(&mime_type),
                        file_name.as_deref(),
                        "chat_attachment",
                        false,
                    );
                    let _ = LibraryRepo::upsert_or_merge_in_tx(
                        &mut tx,
                        &LibraryEntry {
                            id: new_uuid_v7(),
                            owner_id: bot.owner_user_id.clone(),
                            bot_id: Some(bot_id),
                            kind: LibraryEntryKind::File,
                            source_kind: "chat_attachment".to_owned(),
                            origin,
                            dedupe_key: None,
                            title,
                            search_snippet: None,
                            asset_sha256: Some(sha256.to_owned()),
                            file_name,
                            mime_type: Some(mime_type),
                            pinned: false,
                            last_opened_at: None,
                            system_tags: sys_tags,
                            custom_tags: Vec::new(),
                            outcome_links: json!([]),
                            trashed_at: None,
                            trash_purge_at: None,
                            archived_at: Some(now),
                            archive_purge_at: purge_at,
                            created_at: now,
                            updated_at: now,
                        },
                    )
                    .await?;
                }
            }
        }

        // Synchronously move all library files belonging to this bot into "Archived" (7-day auto-purge)
        let archived_library_files = LibraryRepo::archive_bot_files_in_tx(
            &mut tx,
            &bot.owner_user_id,
            bot_id,
            now,
            purge_at,
        )
        .await?;

        // Collect orphaned `agent_dm` and all `bot_side_chat` channels (including previously archived ones)
        let extra_channel_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT DISTINCT c.id
            FROM channels c
            LEFT JOIN channel_members cm ON cm.channel_id = c.id
            WHERE (
                c.kind = 'agent_dm'
                AND (cm.bot_id = $1 OR c.direct_key LIKE '%' || $2 || '%')
            ) OR (
                c.kind = 'bot_side_chat'
                AND (
                    cm.bot_id = $1
                    OR c.metadata->>'botId' = $2
                    OR c.metadata->'sideChat'->>'botId' = $2
                )
            )
            "#,
        )
        .bind(bot_id)
        .bind(bot_id.to_string())
        .fetch_all(&mut *tx)
        .await?;

        let mut channels_to_delete = dm_channel_ids.clone();
        for cid in extra_channel_ids {
            if !channels_to_delete.contains(&cid) {
                channels_to_delete.push(cid);
            }
        }

        // Cancel queued/running jobs and expire pending approvals for this bot
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = $2
            WHERE status IN ('queued', 'running')
              AND (payload->>'botId' = $1 OR payload->>'parentBotId' = $1)
            "#,
        )
        .bind(bot_id.to_string())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'expired', updated_at = $2
            WHERE bot_id = $1
              AND status IN ('verification_pending', 'approval_pending', 'pending', 'approved')
              AND consumed_at IS NULL
            "#,
        )
        .bind(bot_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;

        // Clean dependent FK rows referencing bots & dedicated DM / side chat / A2A channels without ON DELETE CASCADE
        sqlx::query("DELETE FROM channel_deliveries WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"
            DELETE FROM subagent_messages
            WHERE subagent_id IN (SELECT id FROM subagents WHERE parent_bot_id = $1)
               OR task_id IN (SELECT id FROM bot_tasks WHERE bot_id = $1)
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM subagents WHERE parent_bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM bot_tasks WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"
            DELETE FROM routine_executions
            WHERE routine_id IN (
                SELECT id FROM routines WHERE bot_id = $1 OR channel_id = ANY($2)
            )
            "#,
        )
        .bind(bot_id)
        .bind(&channels_to_delete)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM runs WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM routines WHERE bot_id = $1 OR channel_id = ANY($2)")
            .bind(bot_id)
            .bind(&channels_to_delete)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM external_channel_mappings WHERE bot_id = $1 OR channel_id = ANY($2)",
        )
        .bind(bot_id)
        .bind(&channels_to_delete)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE outcome_threads SET bot_id = NULL WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        if !channels_to_delete.is_empty() {
            sqlx::query("DELETE FROM voice_sessions WHERE channel_id = ANY($1)")
                .bind(&channels_to_delete)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM channel_rounds WHERE channel_id = ANY($1)")
                .bind(&channels_to_delete)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE runs SET channel_id = NULL, group_task_id = NULL WHERE channel_id = ANY($1)",
            )
            .bind(&channels_to_delete)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM channels WHERE id = ANY($1)")
                .bind(&channels_to_delete)
                .execute(&mut *tx)
                .await?;
        }

        let deleted = sqlx::query("DELETE FROM bots WHERE id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;

        for ch_id in released_channels {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_GROUP_TASKS_CHANGED.to_owned(),
                    entity_id: Some(ch_id.to_string()),
                    payload: json!({
                        "channelId": ch_id,
                        "reason": "bot_deleted",
                        "botId": bot_id,
                    }),
                },
            )
            .await?;
        }

        for dm_id in &dm_channel_ids {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_DELETED.to_owned(),
                    entity_id: Some(dm_id.to_string()),
                    payload: json!({
                        "channelId": dm_id,
                        "botId": bot_id,
                        "reason": "bot_deleted",
                    }),
                },
            )
            .await?;
        }

        if deleted {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::BOT_ARCHIVED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "deleted": true,
                        "archivedLibraryFiles": archived_library_files,
                        "archivePurgeAt": purge_at,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        Ok(deleted.then_some(DeleteBotOutcome {
            bot_id,
            archived_library_files,
            archive_purge_at: purge_at,
        }))
    }

    /// Retry provisioning for a failed (or provisioning) bot, returning `202` async job ID.
    pub async fn retry_bot_provisioning(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<(Bot, Uuid)>, DbError> {
        let mut tx = self.pool.begin().await?;
        let Some(bot) = self.get_bot_in_tx(&mut tx, bot_id).await? else {
            return Ok(None);
        };
        if bot.status == BotStatus::Archived {
            return Err(DbError::Core(botseat_core::CoreError::conflict(
                "bot_archived",
                "Archived bot cannot be retried",
            )));
        }

        let row = sqlx::query(
            r#"
            UPDATE bots
            SET status = 'provisioning', updated_at = now()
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
                topic: event_topics::BOT_PROVISIONING_RETRY.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({ "botId": bot_id, "status": "provisioning" }),
            },
        )
        .await?;

        let mut job = EnqueueJob::new(
            JobQueueName::BotProvision,
            json!({ "kind": "bot_provision_retry", "botId": bot_id }),
        );
        job.dedupe_key = Some(format!("bot-provision:{bot_id}"));
        let job_id = match JobQueueRepo::enqueue_in_tx(&mut tx, &job).await? {
            Some(rec) => rec.id,
            None => new_uuid_v7(),
        };

        tx.commit().await?;

        Ok(Some((updated, job_id)))
    }

    /// Replace all `bot_todo_items` for `bot_id` (Bot `TodoWrite` tool) and emit `todo.updated`.
    pub async fn replace_bot_todos(
        &self,
        bot_id: Uuid,
        items: &[(String, String, BotTodoStatus)],
    ) -> Result<Vec<BotTodoItem>, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM bot_todo_items WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        let now = Utc::now();
        let mut saved = Vec::with_capacity(items.len());
        for (pos, (id, content, status)) in items.iter().enumerate() {
            sqlx::query(
                r#"
                INSERT INTO bot_todo_items (bot_id, id, content, status, position, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, $6)
                "#,
            )
            .bind(bot_id)
            .bind(id)
            .bind(content)
            .bind(status.as_str())
            .bind(pos as i32)
            .bind(now)
            .execute(&mut *tx)
            .await?;

            saved.push(BotTodoItem {
                bot_id,
                id: id.clone(),
                content: content.clone(),
                status: *status,
                position: pos as i32,
                created_at: now,
                updated_at: now,
            });
        }

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::TODO_UPDATED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({
                    "botId": bot_id,
                    "count": saved.len(),
                    "items": saved,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(saved)
    }

    pub async fn list_bot_todos(&self, bot_id: Uuid) -> Result<Vec<BotTodoItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT bot_id, id, content, status, position, created_at, updated_at
            FROM bot_todo_items
            WHERE bot_id = $1
            ORDER BY position ASC, id ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<BotTodoItem, DbError> {
                Ok(BotTodoItem {
                    bot_id: r.try_get("bot_id")?,
                    id: r.try_get("id")?,
                    content: r.try_get("content")?,
                    status: r.try_get::<String, _>("status")?.parse()?,
                    position: r.try_get("position")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    pub async fn get_bot_transcript(
        &self,
        bot_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Value>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT r.id AS run_id, r.origin, r.status, r.created_at,
                   ri.id AS item_id, ri.sequence, ri.kind, ri.payload
            FROM runs r
            LEFT JOIN run_items ri ON ri.run_id = r.id
            WHERE r.bot_id = $1
            ORDER BY r.created_at DESC, ri.sequence ASC
            LIMIT $2
            "#,
        )
        .bind(bot_id)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(json!({
                "runId": r.try_get::<Uuid, _>("run_id")?,
                "origin": r.try_get::<String, _>("origin")?,
                "status": r.try_get::<String, _>("status")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
                "itemId": r.try_get::<Option<Uuid>, _>("item_id")?,
                "sequence": r.try_get::<Option<i32>, _>("sequence")?,
                "kind": r.try_get::<Option<String>, _>("kind")?,
                "payload": r.try_get::<Option<Value>, _>("payload")?,
            }));
        }
        Ok(out)
    }

    /// Idempotently lock deterministic `robot-v1-*` icons on any legacy active bots that have
    /// `icon IS NULL` or blank `icon`, preventing future visual drift if those bots are renamed.
    /// Never overwrites any bot that already has a stored `icon` or uploaded custom avatar.
    pub async fn backfill_missing_bot_icons(&self) -> Result<usize, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, name, color
            FROM bots
            WHERE archived_at IS NULL
              AND (icon IS NULL OR btrim(icon) = '')
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut updated = 0usize;
        for row in rows {
            let id: Uuid = row.try_get("id")?;
            let name: String = row.try_get("name")?;
            let existing_color: Option<String> = row.try_get("color")?;
            let (default_icon, default_color) = default_robot_look(&name);
            let final_color = existing_color
                .filter(|c| !c.trim().is_empty())
                .unwrap_or(default_color);
            let res = sqlx::query(
                r#"
                UPDATE bots
                SET icon = $2,
                    color = $3,
                    updated_at = now()
                WHERE id = $1
                  AND (icon IS NULL OR btrim(icon) = '')
                "#,
            )
            .bind(id)
            .bind(&default_icon)
            .bind(&final_color)
            .execute(&self.pool)
            .await?;
            updated += res.rows_affected() as usize;
        }
        Ok(updated)
    }

    pub async fn find_primary_dm_channel(&self, bot_id: Uuid) -> Result<Option<Uuid>, DbError> {
        let id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT c.id
            FROM channels c
            INNER JOIN channel_members cm ON cm.channel_id = c.id
            WHERE c.kind = 'bot_dm' AND cm.bot_id = $1
            ORDER BY c.created_at ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(id)
    }

    async fn get_bot_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        bot_id: Uuid,
    ) -> Result<Option<Bot>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, title, description, instructions, voice, icon, color,
                   named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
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
}

/// Release all unclosed `group_tasks` assigned to `bot_id` inside an active transaction,
/// returning distinct affected `channel_id`s.
pub async fn release_bot_group_tasks_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    bot_id: Uuid,
) -> Result<Vec<Uuid>, DbError> {
    let mut channels: Vec<Uuid> = sqlx::query_scalar(
        r#"
        UPDATE group_tasks
        SET status = 'open',
            assignee_bot_id = NULL,
            revision = revision + 1,
            updated_at = now()
        WHERE assignee_bot_id = $1
          AND status IN ('open', 'in_progress', 'blocked')
        RETURNING channel_id
        "#,
    )
    .bind(bot_id)
    .fetch_all(&mut **tx)
    .await?;
    channels.sort();
    channels.dedup();
    Ok(channels)
}

pub(crate) fn row_to_bot(row: &sqlx::postgres::PgRow) -> Result<Bot, DbError> {
    let status: BotStatus = row.try_get::<String, _>("status")?.parse()?;
    let space_type: SpaceType = row.try_get::<String, _>("space_type")?.parse()?;
    let enterprise_lifecycle: EnterpriseLifecycle =
        row.try_get::<String, _>("enterprise_lifecycle")?.parse()?;
    Ok(Bot {
        id: row.try_get("id")?,
        owner_user_id: row.try_get("owner_user_id")?,
        name: row.try_get("name")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        instructions: row.try_get("instructions")?,
        voice: row.try_get("voice")?,
        icon: row.try_get("icon")?,
        color: row.try_get("color")?,
        named_by: row.try_get("named_by")?,
        is_primary: row.try_get("is_primary").unwrap_or(false),
        status,
        onboarding_status: row.try_get("onboarding_status")?,
        space_type,
        enterprise_lifecycle,
        freeze_reason: row.try_get("freeze_reason")?,
        ownership_epoch: row.try_get("ownership_epoch")?,
        environment_mode: row.try_get("environment_mode")?,
        target_computer_id: row.try_get("target_computer_id")?,
        required_isolation_rank: row.try_get("required_isolation_rank")?,
        default_working_directory: row.try_get("default_working_directory")?,
        inference_config: row.try_get("inference_config")?,
        drafting_policy: row.try_get("drafting_policy")?,
        template_recipe: row.try_get("template_recipe")?,
        notify_level: row.try_get("notify_level")?,
        preferences: row.try_get("preferences")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        archived_at: row.try_get("archived_at")?,
    })
}
