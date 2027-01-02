//! Targeted storage cleanup endpoints:
//! - `POST /api/storage/cleanup/bots`
//! - `POST /api/storage/cleanup/attachments`
//! - `POST /api/storage/cleanup/logs`
//! - `POST /api/storage/cleanup/sandbox`

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration as StdDuration, SystemTime};

use axum::extract::State;
use axum::{Extension, Json};
use botseat_db::repos::{Spec005BotRepo, Spec005ChatRepo, Spec005MemoryRepo};
use botseat_os_sandbox::cleanup_os_sandbox_artifacts_sync;
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::storage::{is_sha256_hex, is_sha256_shard};

/// Grace window (10 minutes) before removing unindexed disk blobs or `.tmp` staging files,
/// protecting concurrent uploads that have not yet committed their `assets` DB row.
const ORPHAN_DISK_GRACE_SECS: u64 = 600;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupBotsRequest {
    #[serde(default)]
    pub bot_ids: Vec<Uuid>,
    #[serde(default)]
    pub all_bots: bool,
    #[serde(default)]
    pub include_memories: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupBotsResponse {
    pub ok: bool,
    pub cleaned_bot_count: u64,
    pub deleted_messages: u64,
    pub deleted_runs: u64,
    pub cancelled_runs: u64,
    pub deleted_memories: u64,
    pub reset_context_sessions: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupAttachmentsRequest {
    #[serde(default = "default_attachment_scope")]
    pub scope: String,
    pub older_than_days: Option<u32>,
}

fn default_attachment_scope() -> String {
    "orphans_only".to_owned()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupAttachmentsResponse {
    pub ok: bool,
    pub scope: String,
    pub cleared_message_count: u64,
    pub deleted_library_entries: u64,
    pub deleted_assets: u64,
    pub deleted_temp_files: u64,
    pub deleted_plugin_media_files: u64,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupLogsRequest {
    /// Days of logs to retain. `None` or `Some(0)` clears all historical logs.
    pub retain_days: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupLogsResponse {
    pub ok: bool,
    pub retain_days: Option<u32>,
    pub deleted_events: u64,
    pub deleted_jobs: u64,
    pub deleted_outbox_deliveries: u64,
    pub deleted_idempotency_keys: u64,
    pub deleted_plugin_logs: u64,
    pub deleted_routine_executions: u64,
    pub deleted_collab_events: u64,
    pub total_deleted_rows: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSandboxRequest {
    /// Optional age threshold in days (`None` or `Some(0)` clears all cleanable workspace artifacts).
    pub older_than_days: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSandboxResponse {
    pub ok: bool,
    pub older_than_days: Option<u32>,
    pub deleted_files: u64,
    pub freed_bytes: u64,
}

/// `POST /api/storage/cleanup/bots`
/// Clears conversation history, resets context sessions, deletes finished runs & voice sessions,
/// and optionally clears long-term memories for selected bots or all owned bots while preserving
/// each bot's identity, persona, skills, and configuration.
pub async fn cleanup_bots(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CleanupBotsRequest>,
) -> ApiResult<Json<CleanupBotsResponse>> {
    if !req.all_bots && req.bot_ids.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Specify botIds or set allBots = true",
        ));
    }

    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let chat_repo = Spec005ChatRepo::new(state.pool.clone());
    let memory_repo = Spec005MemoryRepo::new(state.pool.clone());

    let target_bot_ids: Vec<Uuid> = if req.all_bots {
        sqlx::query_scalar(
            r#"
            SELECT id FROM bots
            WHERE owner_user_id = $1
              AND archived_at IS NULL
              AND status <> 'archived'
              AND preferences->'hidden_from_sidebar' IS DISTINCT FROM 'true'::jsonb
              AND NOT EXISTS (
                  SELECT 1 FROM subagents s
                  WHERE s.child_bot_id = bots.id
                    AND s.child_bot_id <> s.parent_bot_id
              )
              AND (space_type <> 'enterprise' OR enterprise_lifecycle = 'active')
            ORDER BY created_at ASC
            "#,
        )
        .bind(&auth.user_id)
        .fetch_all(&state.pool)
        .await?
    } else {
        // Deduplicate and verify ownership + enterprise lifecycle/epoch for every requested bot.
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for id in req.bot_ids {
            if seen.insert(id) {
                unique.push(id);
            }
        }
        let mut verified = Vec::with_capacity(unique.len());
        for bot_id in unique {
            let bot = bot_repo
                .get_bot(bot_id)
                .await?
                .filter(|b| {
                    b.archived_at.is_none() && b.status != botseat_core::BotStatus::Archived
                })
                .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
            crate::enterprise::enforce_bot_ownership_with_audit(
                &state.pool,
                &auth,
                &bot,
                "storage.cleanup_bots",
            )
            .await?;
            verified.push(bot.id);
        }
        verified
    };

    if req.all_bots {
        // Enforce ownership & enterprise lifecycle audit uniformly on every targeted bot.
        let mut audited = Vec::with_capacity(target_bot_ids.len());
        for &bot_id in &target_bot_ids {
            if let Some(bot) = bot_repo.get_bot(bot_id).await?
                && crate::enterprise::enforce_bot_ownership_with_audit(
                    &state.pool,
                    &auth,
                    &bot,
                    "storage.cleanup_bots",
                )
                .await
                .is_ok()
            {
                audited.push(bot.id);
            }
        }
        return execute_bots_cleanup(
            &state,
            &auth,
            &bot_repo,
            &chat_repo,
            &memory_repo,
            &audited,
            req.include_memories,
        )
        .await;
    }

    execute_bots_cleanup(
        &state,
        &auth,
        &bot_repo,
        &chat_repo,
        &memory_repo,
        &target_bot_ids,
        req.include_memories,
    )
    .await
}

async fn execute_bots_cleanup(
    state: &AppState,
    auth: &AuthContext,
    bot_repo: &Spec005BotRepo,
    chat_repo: &Spec005ChatRepo,
    memory_repo: &Spec005MemoryRepo,
    target_bot_ids: &[Uuid],
    include_memories: bool,
) -> ApiResult<Json<CleanupBotsResponse>> {
    let mut total_deleted_messages = 0u64;
    let mut total_deleted_runs = 0u64;
    let mut total_cancelled_runs = 0u64;
    let mut total_deleted_memories = 0u64;
    let mut total_reset_context_sessions = 0u64;

    // Expand each targeted top-level bot to include all descendant child session bots linked via
    // `subagents.child_bot_id` (while deduplicating across requests and keeping `cleaned_bot_count`
    // equal to the number of requested top-level bots).
    let mut seen_member_bots = HashSet::new();
    let mut member_bot_ids = Vec::new();
    for &root_bot_id in target_bot_ids {
        let family_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            WITH RECURSIVE child_parent AS (
                SELECT DISTINCT ON (s.child_bot_id)
                       s.child_bot_id,
                       s.parent_bot_id
                FROM subagents s
                WHERE s.child_bot_id IS NOT NULL
                  AND s.child_bot_id <> s.parent_bot_id
                ORDER BY s.child_bot_id, s.created_at ASC, s.id ASC
            ),
            bot_family (member_bot_id) AS (
                SELECT $1::uuid
                UNION
                SELECT cp.child_bot_id
                FROM bot_family bf
                JOIN child_parent cp ON cp.parent_bot_id = bf.member_bot_id
                JOIN bots cb ON cb.id = cp.child_bot_id
                WHERE cb.owner_user_id = $2
                  AND (cb.space_type <> 'enterprise' OR cb.enterprise_lifecycle = 'active')
            )
            SELECT member_bot_id FROM bot_family
            "#,
        )
        .bind(root_bot_id)
        .bind(&auth.user_id)
        .fetch_all(&state.pool)
        .await?;

        for id in family_ids {
            if !seen_member_bots.insert(id) {
                continue;
            }
            if id != root_bot_id {
                let Ok(Some(child_bot)) = bot_repo.get_bot(id).await else {
                    continue;
                };
                if crate::enterprise::enforce_bot_ownership_with_audit(
                    &state.pool,
                    auth,
                    &child_bot,
                    "storage.cleanup_bots",
                )
                .await
                .is_err()
                {
                    continue;
                }
            }
            member_bot_ids.push(id);
        }
    }

    for &bot_id in &member_bot_ids {
        // 1. Clear DM channel history (cancels active runs, deletes rounds/messages/notifications,
        //    resets context_sessions, emits `channel_cleared`).
        if let Some(channel_id) = bot_repo.find_primary_dm_channel(bot_id).await?
            && let Some(outcome) = chat_repo
                .clear_channel_history(channel_id, Some(bot_id))
                .await?
        {
            total_deleted_messages =
                total_deleted_messages.saturating_add(outcome.deleted_messages);
            total_reset_context_sessions =
                total_reset_context_sessions.saturating_add(outcome.reset_context_sessions);
            total_cancelled_runs =
                total_cancelled_runs.saturating_add(outcome.cancelled_runs.len() as u64);

            let _ = state.spec005.reply_preview.retract(
                channel_id,
                bot_id,
                None,
                Some("channel_cleared"),
            );

            let cancelled_run_ids: Vec<Uuid> =
                outcome.cancelled_runs.iter().map(|r| r.run_id).collect();
            for cancelled in &outcome.cancelled_runs {
                if !cancelled.was_running {
                    continue;
                }
                if let Some(url) = crate::stop::resolve_computer_base_url(
                    state,
                    cancelled.target_computer_id,
                    cancelled.bot_id,
                )
                .await
                {
                    let cancel_outcome = state.computer.cancel_turn(&url, cancelled.run_id).await;
                    let _ = state
                        .computer
                        .stop_background_shells(&url, cancelled.bot_id, &[cancelled.run_id])
                        .await;
                    if !matches!(
                        cancel_outcome,
                        crate::computer_client::TurnCancelOutcome::TransportError(_)
                    ) {
                        let _ =
                            crate::stop::clear_run_cancel_pending(&state.pool, cancelled.run_id)
                                .await;
                    }
                } else {
                    let _ =
                        crate::stop::clear_run_cancel_pending(&state.pool, cancelled.run_id).await;
                }
            }
            if !cancelled_run_ids.is_empty() {
                let _ = crate::stop::stop_subagents_recursive(state, &cancelled_run_ids).await;
            }
        }

        // 2. Delete finished historical runs (cascades run_items, run_side_effects,
        //    automation_results), finished subagents, and finished voice sessions.
        let mut tx = state.pool.begin().await?;

        sqlx::query(
            r#"
            UPDATE memory_curations
            SET active_run_id = NULL,
                pending_review_run_id = NULL,
                updated_at = now()
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        // Delete finished subagents without child_bot_id; for subagents that link a child session
        // bot, preserve the lightweight lineage edge while clearing bulky prompt/result payloads
        // so subsequent cleanups (e.g. includeMemories: true) can still reach the child bot.
        sqlx::query(
            "DELETE FROM subagents WHERE parent_bot_id = $1 AND child_bot_id IS NULL AND status NOT IN ('queued', 'running')",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE subagents
            SET prompt = '',
                description = NULL,
                attempts_json = '[]'::jsonb,
                result = NULL,
                error = NULL,
                updated_at = now()
            WHERE parent_bot_id = $1
              AND child_bot_id IS NOT NULL
              AND status NOT IN ('queued', 'running')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        let deleted_runs = sqlx::query(
            "DELETE FROM runs WHERE bot_id = $1 AND status NOT IN ('queued', 'running')",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        total_deleted_runs = total_deleted_runs.saturating_add(deleted_runs);

        sqlx::query(
            "DELETE FROM voice_sessions WHERE bot_id = $1 AND status IN ('ended', 'failed')",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        // 3. Optionally clear bot memories (`clear_all_bot_memories` also clears snapshots).
        if include_memories {
            let (deleted_facts, _rev) = memory_repo
                .clear_all_bot_memories(bot_id, &auth.user_id)
                .await?;
            total_deleted_memories = total_deleted_memories.saturating_add(deleted_facts);
        }
    }

    state.wakeup.notify();

    Ok(Json(CleanupBotsResponse {
        ok: true,
        cleaned_bot_count: target_bot_ids.len() as u64,
        deleted_messages: total_deleted_messages,
        deleted_runs: total_deleted_runs,
        cancelled_runs: total_cancelled_runs,
        deleted_memories: total_deleted_memories,
        reset_context_sessions: total_reset_context_sessions,
    }))
}

/// `POST /api/storage/cleanup/attachments`
/// Supports:
/// - `scope = "orphans_only"`: purge unreferenced `assets`, unindexed orphan disk blobs, and `.tmp` files.
/// - `scope = "chat_attachments"`: strip attachment references from matching messages (preserving
///   message text), remove unpinned chat-indexed `library_entries`, clean `plugin_media_root`,
///   then run full orphan GC while strictly preserving pinned library items, outcome outputs, and avatars.
pub async fn cleanup_attachments(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CleanupAttachmentsRequest>,
) -> ApiResult<Json<CleanupAttachmentsResponse>> {
    let scope = req.scope.trim().to_ascii_lowercase();
    if scope != "orphans_only" && scope != "chat_attachments" {
        return Err(ApiError::bad_request(
            "invalid_scope",
            "scope must be 'orphans_only' or 'chat_attachments'",
        ));
    }

    let cutoff = req
        .older_than_days
        .filter(|&d| d > 0)
        .map(|d| Utc::now() - Duration::days(i64::from(d)));

    let mut cleared_message_count = 0u64;
    let mut deleted_library_entries = 0u64;
    let mut deleted_plugin_media_files = 0u64;
    let mut freed_bytes = 0u64;

    if scope == "chat_attachments" {
        let mut tx = state.pool.begin().await?;

        // Identify channels belonging to the current user (owned bots' DMs + groups containing owned bots).
        let candidate_shas: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
            r#"
            WITH user_channels AS (
                SELECT c.id
                FROM channels c
                JOIN bots b ON c.kind = 'bot_dm'
                    AND c.metadata->>'botId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                    AND (c.metadata->>'botId')::uuid = b.id
                WHERE b.owner_user_id = $1
                  AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
                UNION
                SELECT cm.channel_id AS id
                FROM channel_members cm
                JOIN bots b ON b.id = cm.bot_id
                WHERE b.owner_user_id = $1
                  AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
            )
            SELECT DISTINCT COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$')) AS sha256
            FROM channel_messages m
            JOIN user_channels uc ON uc.id = m.channel_id
            CROSS JOIN LATERAL jsonb_array_elements(
                CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                     THEN m.metadata->'attachments'
                     ELSE '[]'::jsonb
                END
            ) AS att
            WHERE ($2::timestamptz IS NULL OR m.created_at < $2)
              AND COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$')) IS NOT NULL
            "#,
        )
        .bind(&auth.user_id)
        .bind(cutoff)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();

        let cleared_at = Utc::now().to_rfc3339();
        cleared_message_count = sqlx::query(
            r#"
            WITH user_channels AS (
                SELECT c.id
                FROM channels c
                JOIN bots b ON c.kind = 'bot_dm'
                    AND c.metadata->>'botId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                    AND (c.metadata->>'botId')::uuid = b.id
                WHERE b.owner_user_id = $1
                  AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
                UNION
                SELECT cm.channel_id AS id
                FROM channel_members cm
                JOIN bots b ON b.id = cm.bot_id
                WHERE b.owner_user_id = $1
                  AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
            )
            UPDATE channel_messages m
            SET metadata = jsonb_set(m.metadata - 'attachments', '{attachmentsClearedAt}', to_jsonb($3::text)),
                updated_at = now()
            WHERE m.channel_id IN (SELECT id FROM user_channels)
              AND jsonb_typeof(m.metadata->'attachments') = 'array'
              AND jsonb_array_length(m.metadata->'attachments') > 0
              AND ($2::timestamptz IS NULL OR m.created_at < $2)
            "#,
        )
        .bind(&auth.user_id)
        .bind(cutoff)
        .bind(&cleared_at)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if !candidate_shas.is_empty() {
            // Remove ONLY unpinned, non-archived chat-indexed library file entries for those
            // stripped attachments (preserving direct uploads, outcome outputs, pinned items, and notes).
            deleted_library_entries = sqlx::query(
                r#"
                DELETE FROM library_entries
                WHERE owner_id = $1
                  AND kind = 'file'
                  AND source_kind = 'chat_attachment'
                  AND pinned = false
                  AND archived_at IS NULL
                  AND asset_sha256 = ANY($2)
                  AND ($3::timestamptz IS NULL OR created_at < $3)
                "#,
            )
            .bind(&auth.user_id)
            .bind(&candidate_shas)
            .bind(cutoff)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }

        tx.commit().await?;

        // Clean matching files in `plugin_media_root`.
        let plugin_media_root = state.config.plugin_media_root.clone();
        let older_than_days = req.older_than_days;
        let (pm_files, pm_bytes) = tokio::task::spawn_blocking(move || {
            purge_directory_files_sync(&plugin_media_root, older_than_days)
        })
        .await
        .unwrap_or((0, 0));
        deleted_plugin_media_files = pm_files;
        freed_bytes = freed_bytes.saturating_add(pm_bytes);
    }

    // Purge only trashed FILE entries with attached assets (never touch trashed text notes).
    let purged_trashed = sqlx::query(
        r#"
        DELETE FROM library_entries
        WHERE owner_id = $1
          AND kind = 'file'
          AND asset_sha256 IS NOT NULL
          AND trashed_at IS NOT NULL
        "#,
    )
    .bind(&auth.user_id)
    .execute(&state.pool)
    .await?
    .rows_affected();
    deleted_library_entries = deleted_library_entries.saturating_add(purged_trashed);

    // Reclaim all truly unreferenced assets from PostgreSQL (protecting library entries,
    // outcome outputs, outcome human receipts, user/bot/channel avatars, and active messages).
    let orphan_rows = sqlx::query(
        r#"
        WITH msg_shas AS (
            SELECT DISTINCT COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$')) AS sha256
            FROM channel_messages m
            CROSS JOIN LATERAL jsonb_array_elements(
                CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                     THEN m.metadata->'attachments'
                     ELSE '[]'::jsonb
                END
            ) AS att
        ),
        receipt_shas AS (
            SELECT DISTINCT COALESCE(substring(elem FROM '^asset:(.+)$'), elem) AS sha256
            FROM outcome_human_receipts ohr
            CROSS JOIN LATERAL jsonb_array_elements_text(
                CASE WHEN jsonb_typeof(ohr.asset_refs) = 'array'
                     THEN ohr.asset_refs
                     ELSE '[]'::jsonb
                END
            ) AS elem
        )
        DELETE FROM assets a
        WHERE NOT EXISTS (SELECT 1 FROM library_entries le WHERE le.asset_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM outcome_outputs oo WHERE oo.asset_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM users u WHERE u.avatar_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM bots b WHERE b.preferences->>'avatarAssetSha256' = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM channels ch WHERE ch.avatar_path = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM receipt_shas rs WHERE rs.sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM msg_shas ms WHERE ms.sha256 = a.sha256)
        RETURNING a.sha256
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let mut deleted_assets = 0u64;
    for row in orphan_rows {
        let sha: String = row.try_get("sha256")?;
        let path = state.assets.blob_path(&sha);
        let disk_len = tokio::fs::metadata(&path).await.ok().map(|m| m.len());
        let removed = tokio::fs::remove_file(&path).await.is_ok();
        deleted_assets = deleted_assets.saturating_add(1);
        if removed && let Some(actual_len) = disk_len {
            freed_bytes = freed_bytes.saturating_add(actual_len);
        }
    }

    // Reclaim unindexed orphan blob files on disk and stale `.tmp` staging files.
    let remaining_shas: HashSet<String> = sqlx::query_scalar("SELECT sha256 FROM assets")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .collect();
    let asset_root = state.config.asset_root.clone();
    let (disk_orphans, disk_orphan_bytes, deleted_temp_files, temp_bytes) =
        tokio::task::spawn_blocking(move || {
            purge_asset_disk_leftovers_sync(&asset_root, &remaining_shas)
        })
        .await
        .unwrap_or((0, 0, 0, 0));

    deleted_assets = deleted_assets.saturating_add(disk_orphans);
    freed_bytes = freed_bytes
        .saturating_add(disk_orphan_bytes)
        .saturating_add(temp_bytes);

    state.wakeup.notify();

    Ok(Json(CleanupAttachmentsResponse {
        ok: true,
        scope,
        cleared_message_count,
        deleted_library_entries,
        deleted_assets,
        deleted_temp_files,
        deleted_plugin_media_files,
        freed_bytes,
    }))
}

/// `POST /api/storage/cleanup/logs`
/// Cleans historical operational/event/job/plugin/routine logs while preserving active
/// queued/running records and keeping the latest event sequence watermark intact.
pub async fn cleanup_logs(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Json(req): Json<CleanupLogsRequest>,
) -> ApiResult<Json<CleanupLogsResponse>> {
    let retain_days = req.retain_days.filter(|&d| d > 0);
    let cutoff = retain_days.map(|d| Utc::now() - Duration::days(i64::from(d)));

    let mut tx = state.pool.begin().await?;

    // Preserve the single highest-sequence event row so monotonic event sequence numbering
    // never resets or goes backwards for connected SSE clients, and exempt active outcome.*
    // evidence source events until their outcome is accepted or archived.
    let deleted_events = sqlx::query(
        r#"
        DELETE FROM events
        WHERE sequence < COALESCE((SELECT max(sequence) FROM events), 0)
          AND ($1::timestamptz IS NULL OR created_at < $1)
          AND NOT (
              topic LIKE 'outcome.%'
              AND EXISTS (
                  SELECT 1 FROM outcomes o
                  WHERE o.id::text = entity_id
                    AND o.accepted_at IS NULL
                    AND o.archived_at IS NULL
              )
          )
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_jobs = sqlx::query(
        r#"
        DELETE FROM job_queue
        WHERE status IN ('completed', 'dead_letter', 'cancelled')
          AND ($1::timestamptz IS NULL OR updated_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_outbox_deliveries = sqlx::query(
        r#"
        DELETE FROM outbox_deliveries
        WHERE status IN ('delivered', 'failed')
          AND ($1::timestamptz IS NULL OR created_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_idempotency_keys = sqlx::query(
        r#"
        DELETE FROM idempotency_keys
        WHERE status <> 'processing'
          AND expires_at < now()
        "#,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_plugin_invocations = sqlx::query(
        r#"
        DELETE FROM plugin_invocations
        WHERE status <> 'running'
          AND ($1::timestamptz IS NULL OR created_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_plugin_activities = sqlx::query(
        r#"
        DELETE FROM plugin_activities
        WHERE ($1::timestamptz IS NULL OR created_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_routine_executions = sqlx::query(
        r#"
        DELETE FROM routine_executions
        WHERE status NOT IN ('queued', 'running')
          AND ($1::timestamptz IS NULL OR created_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_collab_events = sqlx::query(
        r#"
        DELETE FROM enterprise_collab_events
        WHERE status NOT IN ('pending', 'processing')
          AND ($1::timestamptz IS NULL OR created_at < $1)
        "#,
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    tx.commit().await?;

    let deleted_plugin_logs = deleted_plugin_invocations.saturating_add(deleted_plugin_activities);
    let total_deleted_rows = deleted_events
        .saturating_add(deleted_jobs)
        .saturating_add(deleted_outbox_deliveries)
        .saturating_add(deleted_idempotency_keys)
        .saturating_add(deleted_plugin_logs)
        .saturating_add(deleted_routine_executions)
        .saturating_add(deleted_collab_events);

    Ok(Json(CleanupLogsResponse {
        ok: true,
        retain_days,
        deleted_events,
        deleted_jobs,
        deleted_outbox_deliveries,
        deleted_idempotency_keys,
        deleted_plugin_logs,
        deleted_routine_executions,
        deleted_collab_events,
        total_deleted_rows,
    }))
}

/// `POST /api/storage/cleanup/sandbox`
/// Cleans ONLY generated workspace artifacts under `workspace_root` while strictly preserving
/// non-cleanable OS sandbox runtime/component directories and per-bot directory skeletons.
pub async fn cleanup_sandbox(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Json(req): Json<CleanupSandboxRequest>,
) -> ApiResult<Json<CleanupSandboxResponse>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_storage_readonly",
            "Server sandbox workspace cleanup is disabled in enterprise spaces",
        ));
    }

    let older_than_days = req.older_than_days.filter(|&d| d > 0);
    let workspace_root = state.config.workspace_root.clone();
    let excludes = vec![
        state.config.asset_root.clone(),
        state.config.plugin_media_root.clone(),
        state.config.plugin_state_root.clone(),
        state.config.voice_models_dir.clone(),
        state.config.voice_runtime_dir.clone(),
    ];

    let report = tokio::task::spawn_blocking(move || {
        cleanup_os_sandbox_artifacts_sync(&workspace_root, &excludes, older_than_days)
    })
    .await
    .unwrap_or_default();

    Ok(Json(CleanupSandboxResponse {
        ok: true,
        older_than_days,
        deleted_files: report.deleted_files,
        freed_bytes: report.freed_bytes,
    }))
}

fn purge_directory_files_before_sync(root: &Path, cutoff_sys: Option<SystemTime>) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }

    let mut deleted_files = 0u64;
    let mut freed_bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(path);
                continue;
            }
            if !m.is_file() {
                continue;
            }
            if let Some(cutoff) = cutoff_sys
                && let Ok(modified) = m.modified()
                && modified >= cutoff
            {
                continue;
            }
            let len = m.len();
            if std::fs::remove_file(&path).is_ok() {
                deleted_files = deleted_files.saturating_add(1);
                freed_bytes = freed_bytes.saturating_add(len);
            }
        }
    }

    (deleted_files, freed_bytes)
}

fn purge_directory_files_sync(root: &Path, older_than_days: Option<u32>) -> (u64, u64) {
    let cutoff_sys = older_than_days
        .filter(|&d| d > 0)
        .and_then(|d| SystemTime::now().checked_sub(StdDuration::from_secs(u64::from(d) * 86_400)));
    purge_directory_files_before_sync(root, cutoff_sys)
}

fn purge_asset_disk_leftovers_sync(
    asset_root: &Path,
    remaining_shas: &HashSet<String>,
) -> (u64, u64, u64, u64) {
    let grace_cutoff =
        SystemTime::now().checked_sub(StdDuration::from_secs(ORPHAN_DISK_GRACE_SECS));
    let mut disk_orphans = 0u64;
    let mut disk_orphan_bytes = 0u64;

    if let Ok(entries) = std::fs::read_dir(asset_root) {
        for shard in entries.flatten() {
            let shard_name = shard.file_name();
            let Some(shard_str) = shard_name.to_str() else {
                continue;
            };
            if !is_sha256_shard(shard_str) {
                continue;
            }
            let shard_path = shard.path();
            let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else {
                continue;
            };
            if shard_meta.file_type().is_symlink() || !shard_meta.is_dir() {
                continue;
            }
            if let Ok(blobs) = std::fs::read_dir(&shard_path) {
                for blob in blobs.flatten() {
                    let blob_name = blob.file_name();
                    let Some(blob_str) = blob_name.to_str() else {
                        continue;
                    };
                    if !is_sha256_hex(blob_str) || remaining_shas.contains(blob_str) {
                        continue;
                    }
                    let path = blob.path();
                    let Ok(bm) = std::fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if !bm.is_file() || bm.file_type().is_symlink() {
                        continue;
                    }
                    if let Some(cutoff) = grace_cutoff
                        && let Ok(modified) = bm.modified()
                        && modified >= cutoff
                    {
                        continue;
                    }
                    if std::fs::remove_file(&path).is_ok() {
                        disk_orphans = disk_orphans.saturating_add(1);
                        disk_orphan_bytes = disk_orphan_bytes.saturating_add(bm.len());
                    }
                }
            }
        }
    }

    let tmp_dir = asset_root.join(".tmp");
    let (deleted_temp_files, temp_bytes) =
        purge_directory_files_before_sync(&tmp_dir, grace_cutoff);

    (
        disk_orphans,
        disk_orphan_bytes,
        deleted_temp_files,
        temp_bytes,
    )
}
