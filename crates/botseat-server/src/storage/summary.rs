//! `GET /api/storage/summary` — whole-server categorized storage summary without double-counting.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::extract::State;
use axum::{Extension, Json};
use botseat_os_sandbox::{OsSandboxWorkspaceStats, measure_os_sandbox_workspace_sync};
use chrono::Utc;
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::state::AppState;
use crate::storage::{
    AttachmentsStorageSummary, BotStorageItem, DirStats, LogsStorageSummary, SandboxStorageSummary,
    StorageBreakdownItem, StorageCategoryView, StorageSummaryView, is_sha256_hex, is_sha256_shard,
    measure_dir_excluding_sync, measure_dir_sync,
};

const BOT_MESSAGES_AND_RUNS_TABLES: &[&str] = &[
    "channel_messages",
    "channel_rounds",
    "channel_deliveries",
    "channel_notifications",
    "channel_read_states",
    "context_sessions",
    "runs",
    "run_items",
    "run_side_effects",
    "subagents",
    "automation_results",
    "bot_run_leases",
    "voice_sessions",
    "voice_turns",
];

const BOT_MEMORY_TABLES: &[&str] = &[
    "memory_facts",
    "memory_revisions",
    "memory_snapshots",
    "memory_curations",
];

const LOG_EVENT_AND_JOB_TABLES: &[&str] = &[
    "events",
    "job_queue",
    "outbox_deliveries",
    "idempotency_keys",
    "enterprise_collab_events",
];

const LOG_PLUGIN_AND_ROUTINE_TABLES: &[&str] = &[
    "plugin_invocations",
    "plugin_activities",
    "routine_executions",
];

const OUTCOME_AND_LIBRARY_TABLES: &[&str] = &[
    "outcomes",
    "outcome_threads",
    "outcome_thread_turns",
    "outcome_contract_revisions",
    "outcome_criteria",
    "outcome_work_items",
    "outcome_human_action_cards",
    "outcome_human_receipts",
    "outcome_outputs",
    "outcome_evidence",
    "outcome_reviews",
    "outcome_decisions",
    "outcome_auto_accept_rules",
    "library_entries",
    "search_documents",
];

struct ServerDiskSnapshot {
    temp_upload_stats: DirStats,
    disk_orphan_asset_stats: DirStats,
    plugin_media_stats: DirStats,
    voice_models_stats: DirStats,
    plugin_state_stats: DirStats,
    os_sandbox_stats: OsSandboxWorkspaceStats,
}

/// `GET /api/storage/summary`
pub async fn get_storage_summary(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<StorageSummaryView>> {
    // 1. PostgreSQL total database size and per-table relation sizes (public schema).
    let db_total_raw: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let database_total_bytes = db_total_raw.max(0) as u64;

    let table_size_rows = sqlx::query(
        r#"
        SELECT c.relname AS table_name,
               pg_total_relation_size(c.oid)::bigint AS total_bytes
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'public'
          AND c.relkind = 'r'
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let mut table_sizes: HashMap<String, u64> = HashMap::with_capacity(table_size_rows.len());
    for row in table_size_rows {
        let name: String = row.try_get("table_name")?;
        let bytes: i64 = row.try_get("total_bytes")?;
        table_sizes.insert(name, bytes.max(0) as u64);
    }

    let sum_tables = |names: &[&str]| -> u64 {
        names.iter().fold(0u64, |acc, n| {
            acc.saturating_add(table_sizes.get(*n).copied().unwrap_or(0))
        })
    };

    let bot_msg_runs_bytes = sum_tables(BOT_MESSAGES_AND_RUNS_TABLES);
    let bot_memories_bytes = sum_tables(BOT_MEMORY_TABLES);
    let bot_data_bytes = bot_msg_runs_bytes.saturating_add(bot_memories_bytes);

    let log_event_job_bytes = sum_tables(LOG_EVENT_AND_JOB_TABLES);
    let log_plugin_routine_bytes = sum_tables(LOG_PLUGIN_AND_ROUTINE_TABLES);
    let logs_db_bytes = log_event_job_bytes.saturating_add(log_plugin_routine_bytes);

    let outcome_library_bytes = sum_tables(OUTCOME_AND_LIBRARY_TABLES);
    let db_claimed = bot_data_bytes.saturating_add(logs_db_bytes);
    let database_other_bytes = database_total_bytes.saturating_sub(db_claimed);
    let outcome_library_clamped = outcome_library_bytes.min(database_other_bytes);
    let core_and_indexes_bytes = database_other_bytes.saturating_sub(outcome_library_clamped);

    // 2. Counts for logs & outcome/library items.
    let counts_row = sqlx::query(
        r#"
        SELECT
            (SELECT count(*)::bigint FROM events) AS event_count,
            (SELECT count(*)::bigint FROM job_queue WHERE status IN ('completed', 'dead_letter', 'cancelled')) AS finished_job_count,
            (SELECT count(*)::bigint FROM outbox_deliveries WHERE status IN ('delivered', 'failed')) AS finished_outbox_count,
            (SELECT count(*)::bigint FROM plugin_invocations WHERE status <> 'running') AS plugin_inv_count,
            (SELECT count(*)::bigint FROM plugin_activities) AS plugin_act_count,
            (SELECT count(*)::bigint FROM routine_executions WHERE status NOT IN ('queued', 'running')) AS routine_exec_count,
            (SELECT count(*)::bigint FROM outcomes) AS outcome_count,
            (SELECT count(*)::bigint FROM library_entries WHERE trashed_at IS NULL) AS library_count
        "#,
    )
    .fetch_one(&state.pool)
    .await?;

    let event_count = counts_row.try_get::<i64, _>("event_count")?.max(0) as u64;
    let finished_job_count = counts_row.try_get::<i64, _>("finished_job_count")?.max(0) as u64;
    let finished_outbox_count = counts_row
        .try_get::<i64, _>("finished_outbox_count")?
        .max(0) as u64;
    let plugin_log_count = (counts_row.try_get::<i64, _>("plugin_inv_count")?.max(0)
        + counts_row.try_get::<i64, _>("plugin_act_count")?.max(0))
        as u64;
    let routine_execution_count = counts_row.try_get::<i64, _>("routine_exec_count")?.max(0) as u64;
    let outcome_library_count = (counts_row.try_get::<i64, _>("outcome_count")?.max(0)
        + counts_row.try_get::<i64, _>("library_count")?.max(0))
        as u64;

    // 3. Per-bot storage breakdown for the authenticated user's visible bots,
    //    rolling up hidden subagent / routine-task child session bots into their owning parent bot.
    let bot_rows = sqlx::query(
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
        visible_bots AS (
            SELECT b.id, b.name, b.created_at
            FROM bots b
            WHERE b.owner_user_id = $1
              AND b.archived_at IS NULL
              AND b.status <> 'archived'
              AND b.preferences->'hidden_from_sidebar' IS DISTINCT FROM 'true'::jsonb
              AND NOT EXISTS (SELECT 1 FROM child_parent cp WHERE cp.child_bot_id = b.id)
              AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
        ),
        bot_family (root_bot_id, member_bot_id) AS (
            SELECT vb.id, vb.id
            FROM visible_bots vb
            UNION
            SELECT bf.root_bot_id, cp.child_bot_id
            FROM bot_family bf
            JOIN child_parent cp ON cp.parent_bot_id = bf.member_bot_id
            JOIN bots cb ON cb.id = cp.child_bot_id
            WHERE cb.owner_user_id = $1
              AND (cb.space_type <> 'enterprise' OR cb.enterprise_lifecycle = 'active')
        ),
        dm_channels AS (
            SELECT DISTINCT c.id AS channel_id, cm.bot_id
            FROM channels c
            JOIN channel_members cm ON cm.channel_id = c.id
            WHERE c.kind = 'bot_dm'
            UNION
            SELECT c.id AS channel_id, (c.metadata->>'botId')::uuid AS bot_id
            FROM channels c
            WHERE c.kind = 'bot_dm'
              AND c.metadata->>'botId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        ),
        root_dm_channels AS (
            SELECT DISTINCT bf.root_bot_id, dc.channel_id
            FROM bot_family bf
            JOIN dm_channels dc ON dc.bot_id = bf.member_bot_id
        ),
        msg_stats AS (
            SELECT rdc.root_bot_id AS bot_id,
                   count(m.id)::bigint AS msg_count,
                   COALESCE(sum(octet_length(m.content) + octet_length(m.metadata::text)), 0)::bigint AS msg_bytes
            FROM root_dm_channels rdc
            JOIN channel_messages m ON m.channel_id = rdc.channel_id
            GROUP BY rdc.root_bot_id
        ),
        run_stats AS (
            SELECT bf.root_bot_id AS bot_id,
                   count(DISTINCT r.id)::bigint AS run_count,
                   COALESCE(sum(octet_length(COALESCE(ri.payload::text, ''))), 0)::bigint AS run_bytes
            FROM bot_family bf
            JOIN runs r ON r.bot_id = bf.member_bot_id
            LEFT JOIN run_items ri ON ri.run_id = r.id
            GROUP BY bf.root_bot_id
        ),
        mem_stats AS (
            SELECT bf.root_bot_id AS bot_id,
                   count(mf.id)::bigint AS mem_count,
                   COALESCE(sum(octet_length(mf.fact)), 0)::bigint AS mem_bytes
            FROM bot_family bf
            JOIN memory_facts mf ON mf.bot_id = bf.member_bot_id
            WHERE mf.scope = 'agent'
              AND mf.deleted_at IS NULL
            GROUP BY bf.root_bot_id
        ),
        att_stats AS (
            SELECT rdc.root_bot_id AS bot_id,
                   count(DISTINCT a.sha256)::bigint AS att_count,
                   COALESCE(sum(a.byte_size), 0)::bigint AS att_bytes
            FROM (
                SELECT DISTINCT rdc.root_bot_id,
                       COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$')) AS sha256
                FROM root_dm_channels rdc
                JOIN channel_messages m ON m.channel_id = rdc.channel_id
                CROSS JOIN LATERAL jsonb_array_elements(
                    CASE WHEN jsonb_typeof(m.metadata->'attachments') = 'array'
                         THEN m.metadata->'attachments'
                         ELSE '[]'::jsonb
                    END
                ) AS att
            ) rdc
            JOIN assets a ON a.sha256 = rdc.sha256
            GROUP BY rdc.root_bot_id
        )
        SELECT vb.id AS bot_id,
               vb.name,
               COALESCE(ms.msg_count, 0)::bigint AS message_count,
               COALESCE(ms.msg_bytes, 0)::bigint AS message_bytes,
               COALESCE(rs.run_count, 0)::bigint AS run_count,
               COALESCE(rs.run_bytes, 0)::bigint AS run_bytes,
               COALESCE(mem.mem_count, 0)::bigint AS memory_count,
               COALESCE(mem.mem_bytes, 0)::bigint AS memory_bytes,
               COALESCE(att.att_count, 0)::bigint AS attachment_count,
               COALESCE(att.att_bytes, 0)::bigint AS attachment_bytes
        FROM visible_bots vb
        LEFT JOIN msg_stats ms ON ms.bot_id = vb.id
        LEFT JOIN run_stats rs ON rs.bot_id = vb.id
        LEFT JOIN mem_stats mem ON mem.bot_id = vb.id
        LEFT JOIN att_stats att ON att.bot_id = vb.id
        ORDER BY (COALESCE(ms.msg_bytes, 0) + COALESCE(rs.run_bytes, 0) + COALESCE(mem.mem_bytes, 0)) DESC,
                 vb.created_at ASC
        "#,
    )
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    let mut bots = Vec::with_capacity(bot_rows.len());
    let mut total_bot_msg_and_run_items = 0u64;
    let mut total_bot_memory_items = 0u64;
    for row in bot_rows {
        let message_count = row.try_get::<i64, _>("message_count")?.max(0) as u64;
        let run_count = row.try_get::<i64, _>("run_count")?.max(0) as u64;
        let memory_count = row.try_get::<i64, _>("memory_count")?.max(0) as u64;
        let attachment_count = row.try_get::<i64, _>("attachment_count")?.max(0) as u64;
        let attachment_bytes = row.try_get::<i64, _>("attachment_bytes")?.max(0) as u64;
        let message_bytes = row.try_get::<i64, _>("message_bytes")?.max(0) as u64;
        let run_bytes = row.try_get::<i64, _>("run_bytes")?.max(0) as u64;
        let memory_bytes = row.try_get::<i64, _>("memory_bytes")?.max(0) as u64;

        total_bot_msg_and_run_items = total_bot_msg_and_run_items
            .saturating_add(message_count)
            .saturating_add(run_count);
        total_bot_memory_items = total_bot_memory_items.saturating_add(memory_count);

        bots.push(BotStorageItem {
            bot_id: row.try_get::<Uuid, _>("bot_id")?,
            name: row.try_get("name")?,
            message_count,
            run_count,
            memory_count,
            attachment_count,
            attachment_bytes,
            estimated_bytes: message_bytes
                .saturating_add(run_bytes)
                .saturating_add(memory_bytes),
        });
    }

    // 4. Asset table breakdown: total, referenced, orphan, and chat attachments.
    let asset_summary_row = sqlx::query(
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
        ),
        active_refs AS (
            SELECT asset_sha256 AS sha256 FROM library_entries WHERE asset_sha256 IS NOT NULL AND trashed_at IS NULL
            UNION
            SELECT asset_sha256 AS sha256 FROM outcome_outputs WHERE asset_sha256 IS NOT NULL
            UNION
            SELECT avatar_sha256 AS sha256 FROM users WHERE avatar_sha256 IS NOT NULL
            UNION
            SELECT preferences->>'avatarAssetSha256' AS sha256 FROM bots WHERE preferences->>'avatarAssetSha256' IS NOT NULL
            UNION
            SELECT avatar_path AS sha256 FROM channels WHERE avatar_path IS NOT NULL
            UNION
            SELECT sha256 FROM receipt_shas WHERE sha256 IS NOT NULL
            UNION
            SELECT sha256 FROM msg_shas WHERE sha256 IS NOT NULL
        )
        SELECT
            count(*)::bigint AS total_count,
            COALESCE(sum(a.byte_size), 0)::bigint AS total_bytes,
            count(*) FILTER (WHERE ar.sha256 IS NULL)::bigint AS orphan_count,
            COALESCE(sum(a.byte_size) FILTER (WHERE ar.sha256 IS NULL), 0)::bigint AS orphan_bytes,
            count(*) FILTER (WHERE ms.sha256 IS NOT NULL)::bigint AS chat_count,
            COALESCE(sum(a.byte_size) FILTER (WHERE ms.sha256 IS NOT NULL), 0)::bigint AS chat_bytes
        FROM assets a
        LEFT JOIN active_refs ar ON ar.sha256 = a.sha256
        LEFT JOIN msg_shas ms ON ms.sha256 = a.sha256
        "#,
    )
    .fetch_one(&state.pool)
    .await?;

    let db_total_asset_count = asset_summary_row.try_get::<i64, _>("total_count")?.max(0) as u64;
    let db_total_asset_bytes = asset_summary_row.try_get::<i64, _>("total_bytes")?.max(0) as u64;
    let db_orphan_asset_count = asset_summary_row.try_get::<i64, _>("orphan_count")?.max(0) as u64;
    let db_orphan_asset_bytes = asset_summary_row.try_get::<i64, _>("orphan_bytes")?.max(0) as u64;
    let chat_attachment_count = asset_summary_row.try_get::<i64, _>("chat_count")?.max(0) as u64;
    let chat_attachment_bytes = asset_summary_row.try_get::<i64, _>("chat_bytes")?.max(0) as u64;

    let known_asset_shas: HashSet<String> = sqlx::query_scalar("SELECT sha256 FROM assets")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .collect();

    // 5. Measure server-side disk directories on a blocking thread pool (symlink-safe, deduplicated).
    let asset_root = state.config.asset_root.clone();
    let plugin_media_root = state.config.plugin_media_root.clone();
    let voice_models_dir = state.config.voice_models_dir.clone();
    let voice_runtime_dir = state.config.voice_runtime_dir.clone();
    let plugin_state_root = state.config.plugin_state_root.clone();
    let workspace_root = state.config.workspace_root.clone();

    let disk = tokio::task::spawn_blocking(move || {
        scan_server_disk(
            &asset_root,
            &known_asset_shas,
            &plugin_media_root,
            &voice_models_dir,
            &voice_runtime_dir,
            &plugin_state_root,
            &workspace_root,
        )
    })
    .await
    .unwrap_or_else(|_| ServerDiskSnapshot {
        temp_upload_stats: DirStats::default(),
        disk_orphan_asset_stats: DirStats::default(),
        plugin_media_stats: DirStats::default(),
        voice_models_stats: DirStats::default(),
        plugin_state_stats: DirStats::default(),
        os_sandbox_stats: OsSandboxWorkspaceStats::default(),
    });

    let referenced_asset_count = db_total_asset_count.saturating_sub(db_orphan_asset_count);
    let referenced_asset_bytes = db_total_asset_bytes.saturating_sub(db_orphan_asset_bytes);
    let total_orphan_count =
        db_orphan_asset_count.saturating_add(disk.disk_orphan_asset_stats.files);
    let total_orphan_bytes =
        db_orphan_asset_bytes.saturating_add(disk.disk_orphan_asset_stats.bytes);
    let total_attachments_bytes = referenced_asset_bytes
        .saturating_add(total_orphan_bytes)
        .saturating_add(disk.temp_upload_stats.bytes)
        .saturating_add(disk.plugin_media_stats.bytes);
    let total_attachments_count = referenced_asset_count
        .saturating_add(total_orphan_count)
        .saturating_add(disk.temp_upload_stats.files)
        .saturating_add(disk.plugin_media_stats.files);

    let models_and_plugins_bytes = disk
        .voice_models_stats
        .bytes
        .saturating_add(disk.plugin_state_stats.bytes);
    let models_and_plugins_count = disk
        .voice_models_stats
        .files
        .saturating_add(disk.plugin_state_stats.files);

    let sandbox_runtime_bytes = disk.os_sandbox_stats.runtime.bytes;
    let sandbox_runtime_count = disk.os_sandbox_stats.runtime.files;
    let sandbox_artifact_bytes = disk.os_sandbox_stats.artifacts.bytes;
    let sandbox_artifact_count = disk.os_sandbox_stats.artifacts.files;
    let sandbox_bytes = sandbox_runtime_bytes.saturating_add(sandbox_artifact_bytes);
    let sandbox_count = sandbox_runtime_count.saturating_add(sandbox_artifact_count);

    let categories = vec![
        StorageCategoryView {
            id: "bot_data".to_owned(),
            bytes: bot_data_bytes,
            item_count: total_bot_msg_and_run_items.saturating_add(total_bot_memory_items),
            cleanable: true,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "messages_and_runs".to_owned(),
                    bytes: bot_msg_runs_bytes,
                    item_count: total_bot_msg_and_run_items,
                },
                StorageBreakdownItem {
                    key: "memories".to_owned(),
                    bytes: bot_memories_bytes,
                    item_count: total_bot_memory_items,
                },
            ],
        },
        StorageCategoryView {
            id: "attachments".to_owned(),
            bytes: total_attachments_bytes,
            item_count: total_attachments_count,
            cleanable: true,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "referenced_assets".to_owned(),
                    bytes: referenced_asset_bytes,
                    item_count: referenced_asset_count,
                },
                StorageBreakdownItem {
                    key: "orphan_assets".to_owned(),
                    bytes: total_orphan_bytes,
                    item_count: total_orphan_count,
                },
                StorageBreakdownItem {
                    key: "temp_uploads".to_owned(),
                    bytes: disk.temp_upload_stats.bytes,
                    item_count: disk.temp_upload_stats.files,
                },
                StorageBreakdownItem {
                    key: "plugin_media".to_owned(),
                    bytes: disk.plugin_media_stats.bytes,
                    item_count: disk.plugin_media_stats.files,
                },
            ],
        },
        StorageCategoryView {
            id: "logs".to_owned(),
            bytes: logs_db_bytes,
            item_count: event_count
                .saturating_add(finished_job_count)
                .saturating_add(finished_outbox_count)
                .saturating_add(plugin_log_count)
                .saturating_add(routine_execution_count),
            cleanable: true,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "event_and_job_logs".to_owned(),
                    bytes: log_event_job_bytes,
                    item_count: event_count
                        .saturating_add(finished_job_count)
                        .saturating_add(finished_outbox_count),
                },
                StorageBreakdownItem {
                    key: "plugin_and_routine_logs".to_owned(),
                    bytes: log_plugin_routine_bytes,
                    item_count: plugin_log_count.saturating_add(routine_execution_count),
                },
            ],
        },
        StorageCategoryView {
            id: "database_other".to_owned(),
            bytes: database_other_bytes,
            item_count: outcome_library_count,
            cleanable: false,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "outcomes_and_library".to_owned(),
                    bytes: outcome_library_clamped,
                    item_count: outcome_library_count,
                },
                StorageBreakdownItem {
                    key: "core_and_indexes".to_owned(),
                    bytes: core_and_indexes_bytes,
                    item_count: 0,
                },
            ],
        },
        StorageCategoryView {
            id: "models_and_plugins".to_owned(),
            bytes: models_and_plugins_bytes,
            item_count: models_and_plugins_count,
            cleanable: false,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "voice_models".to_owned(),
                    bytes: disk.voice_models_stats.bytes,
                    item_count: disk.voice_models_stats.files,
                },
                StorageBreakdownItem {
                    key: "plugin_state".to_owned(),
                    bytes: disk.plugin_state_stats.bytes,
                    item_count: disk.plugin_state_stats.files,
                },
            ],
        },
        StorageCategoryView {
            id: "sandbox_workspace".to_owned(),
            bytes: sandbox_bytes,
            item_count: sandbox_count,
            cleanable: true,
            breakdown: vec![
                StorageBreakdownItem {
                    key: "os_sandbox_runtime".to_owned(),
                    bytes: sandbox_runtime_bytes,
                    item_count: sandbox_runtime_count,
                },
                StorageBreakdownItem {
                    key: "os_sandbox_artifacts".to_owned(),
                    bytes: sandbox_artifact_bytes,
                    item_count: sandbox_artifact_count,
                },
            ],
        },
    ];

    let total_bytes = categories
        .iter()
        .fold(0u64, |acc, c| acc.saturating_add(c.bytes));

    Ok(Json(StorageSummaryView {
        generated_at: Utc::now(),
        total_bytes,
        database_total_bytes,
        categories,
        bots,
        attachments_summary: AttachmentsStorageSummary {
            total_asset_count: db_total_asset_count
                .saturating_add(disk.disk_orphan_asset_stats.files),
            total_asset_bytes: db_total_asset_bytes
                .saturating_add(disk.disk_orphan_asset_stats.bytes),
            orphan_asset_count: total_orphan_count,
            orphan_asset_bytes: total_orphan_bytes,
            chat_attachment_count,
            chat_attachment_bytes,
            plugin_media_count: disk.plugin_media_stats.files,
            plugin_media_bytes: disk.plugin_media_stats.bytes,
            temp_upload_bytes: disk.temp_upload_stats.bytes,
        },
        logs_summary: LogsStorageSummary {
            event_count,
            finished_job_count: finished_job_count.saturating_add(finished_outbox_count),
            plugin_log_count,
            routine_execution_count,
            total_bytes: logs_db_bytes,
        },
        sandbox_summary: SandboxStorageSummary {
            runtime_bytes: sandbox_runtime_bytes,
            runtime_file_count: sandbox_runtime_count,
            artifact_bytes: sandbox_artifact_bytes,
            artifact_file_count: sandbox_artifact_count,
        },
    }))
}

fn scan_server_disk(
    asset_root: &Path,
    known_asset_shas: &HashSet<String>,
    plugin_media_root: &Path,
    voice_models_dir: &Path,
    voice_runtime_dir: &Path,
    plugin_state_root: &Path,
    workspace_root: &Path,
) -> ServerDiskSnapshot {
    let temp_upload_stats = measure_dir_sync(&asset_root.join(".tmp"));

    // Detect unindexed orphan blob files under `<asset_root>/<2-hex>/<64-hex>` so disk leftovers
    // are accounted for and cleanable without ever touching system files like `auth-secret`.
    let mut disk_orphan_asset_stats = DirStats::default();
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
                    if !is_sha256_hex(blob_str) || known_asset_shas.contains(blob_str) {
                        continue;
                    }
                    let Ok(bm) = std::fs::symlink_metadata(blob.path()) else {
                        continue;
                    };
                    if bm.is_file() && !bm.file_type().is_symlink() {
                        disk_orphan_asset_stats.bytes =
                            disk_orphan_asset_stats.bytes.saturating_add(bm.len());
                        disk_orphan_asset_stats.files =
                            disk_orphan_asset_stats.files.saturating_add(1);
                    }
                }
            }
        }
    }

    let plugin_media_stats = measure_dir_sync(plugin_media_root);

    let canonical_voice_models =
        std::fs::canonicalize(voice_models_dir).unwrap_or_else(|_| voice_models_dir.to_path_buf());
    let canonical_voice_runtime = std::fs::canonicalize(voice_runtime_dir)
        .unwrap_or_else(|_| voice_runtime_dir.to_path_buf());
    let mut voice_models_stats = measure_dir_sync(voice_models_dir);
    if !canonical_voice_runtime.starts_with(&canonical_voice_models) {
        let rt = measure_dir_sync(voice_runtime_dir);
        voice_models_stats.bytes = voice_models_stats.bytes.saturating_add(rt.bytes);
        voice_models_stats.files = voice_models_stats.files.saturating_add(rt.files);
    }

    // Avoid double-counting if plugin_state_root overlaps with plugin_media_root or asset_root.
    let plugin_state_excludes = vec![plugin_media_root.to_path_buf(), asset_root.to_path_buf()];
    let plugin_state_stats = measure_dir_excluding_sync(plugin_state_root, &plugin_state_excludes);

    let workspace_excludes = vec![
        asset_root.to_path_buf(),
        plugin_media_root.to_path_buf(),
        plugin_state_root.to_path_buf(),
        voice_models_dir.to_path_buf(),
        voice_runtime_dir.to_path_buf(),
    ];
    let os_sandbox_stats = measure_os_sandbox_workspace_sync(workspace_root, &workspace_excludes);

    ServerDiskSnapshot {
        temp_upload_stats,
        disk_orphan_asset_stats,
        plugin_media_stats,
        voice_models_stats,
        plugin_state_stats,
        os_sandbox_stats,
    }
}
