//! Shared PostgreSQL storage cleanup primitives used by both `botseat-server` manual cleanup
//! routes (`Spec 022`) and `botseat-worker` periodic auto-cleanup (`Spec 022.1`).

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};

use crate::error::DbError;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneServerLogsReport {
    pub deleted_events: u64,
    pub deleted_jobs: u64,
    pub deleted_outbox_deliveries: u64,
    pub deleted_idempotency_keys: u64,
    pub deleted_plugin_logs: u64,
    pub deleted_routine_executions: u64,
    pub deleted_collab_events: u64,
    pub total_deleted_rows: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StripChatAttachmentsReport {
    pub cleared_message_count: u64,
    pub deleted_library_entries: u64,
}

/// Safely prune historical server logs older than `cutoff` (or all historical logs when `cutoff`
/// is `None`), strictly preserving active queued/running jobs, the highest event sequence
/// watermark, and active unaccepted outcome events.
pub async fn prune_server_logs(
    pool: &PgPool,
    cutoff: Option<DateTime<Utc>>,
) -> Result<PruneServerLogsReport, DbError> {
    let mut tx = pool.begin().await?;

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

    Ok(PruneServerLogsReport {
        deleted_events,
        deleted_jobs,
        deleted_outbox_deliveries,
        deleted_idempotency_keys,
        deleted_plugin_logs,
        deleted_routine_executions,
        deleted_collab_events,
        total_deleted_rows,
    })
}

/// Strip attachment references from chat messages older than `cutoff` (scoped to `owner_user_id`
/// if provided, or all active channels when `None`) and remove matching unpinned chat-indexed
/// library entries while strictly preserving pinned items, direct uploads, outcome outputs, and text.
pub async fn strip_chat_attachments(
    pool: &PgPool,
    owner_user_id: Option<&str>,
    cutoff: Option<DateTime<Utc>>,
) -> Result<StripChatAttachmentsReport, DbError> {
    let mut tx = pool.begin().await?;

    let candidate_shas: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
        r#"
        WITH target_channels AS (
            SELECT c.id
            FROM channels c
            JOIN bots b ON c.kind = 'bot_dm'
                AND c.metadata->>'botId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                AND (c.metadata->>'botId')::uuid = b.id
            WHERE ($1::text IS NULL OR b.owner_user_id = $1)
              AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
            UNION
            SELECT cm.channel_id AS id
            FROM channel_members cm
            JOIN bots b ON b.id = cm.bot_id
            WHERE ($1::text IS NULL OR b.owner_user_id = $1)
              AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
        )
        SELECT DISTINCT COALESCE(att->>'sha256', substring(att->>'assetRef' FROM '^asset:(.+)$')) AS sha256
        FROM channel_messages m
        JOIN target_channels tc ON tc.id = m.channel_id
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
    .bind(owner_user_id)
    .bind(cutoff)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();

    let cleared_at = Utc::now().to_rfc3339();
    let cleared_message_count = sqlx::query(
        r#"
        WITH target_channels AS (
            SELECT c.id
            FROM channels c
            JOIN bots b ON c.kind = 'bot_dm'
                AND c.metadata->>'botId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                AND (c.metadata->>'botId')::uuid = b.id
            WHERE ($1::text IS NULL OR b.owner_user_id = $1)
              AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
            UNION
            SELECT cm.channel_id AS id
            FROM channel_members cm
            JOIN bots b ON b.id = cm.bot_id
            WHERE ($1::text IS NULL OR b.owner_user_id = $1)
              AND (b.space_type <> 'enterprise' OR b.enterprise_lifecycle = 'active')
        )
        UPDATE channel_messages m
        SET metadata = jsonb_set(m.metadata - 'attachments', '{attachmentsClearedAt}', to_jsonb($3::text)),
            updated_at = now()
        WHERE m.channel_id IN (SELECT id FROM target_channels)
          AND jsonb_typeof(m.metadata->'attachments') = 'array'
          AND jsonb_array_length(m.metadata->'attachments') > 0
          AND ($2::timestamptz IS NULL OR m.created_at < $2)
        "#,
    )
    .bind(owner_user_id)
    .bind(cutoff)
    .bind(&cleared_at)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let deleted_library_entries = if !candidate_shas.is_empty() {
        sqlx::query(
            r#"
            DELETE FROM library_entries
            WHERE ($1::text IS NULL OR owner_id = $1)
              AND kind = 'file'
              AND source_kind = 'chat_attachment'
              AND pinned = false
              AND archived_at IS NULL
              AND asset_sha256 = ANY($2)
              AND ($3::timestamptz IS NULL OR created_at < $3)
            "#,
        )
        .bind(owner_user_id)
        .bind(&candidate_shas)
        .bind(cutoff)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    } else {
        0
    };

    tx.commit().await?;

    Ok(StripChatAttachmentsReport {
        cleared_message_count,
        deleted_library_entries,
    })
}

/// Delete all `assets` rows that have no remaining active references anywhere in PostgreSQL
/// (library entries, outcome outputs, avatars, outcome human receipts, or channel messages),
/// optionally restricting deletion to assets older than `older_than` (using `GREATEST(created_at,
/// last_accessed_at)`) so in-flight uploads are protected during background GC.
pub async fn delete_unreferenced_asset_rows(
    pool: &PgPool,
    older_than: Option<DateTime<Utc>>,
) -> Result<Vec<String>, DbError> {
    let rows = sqlx::query(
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
        WHERE ($1::timestamptz IS NULL OR GREATEST(a.created_at, a.last_accessed_at) < $1)
          AND NOT EXISTS (SELECT 1 FROM library_entries le WHERE le.asset_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM outcome_outputs oo WHERE oo.asset_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM users u WHERE u.avatar_sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM bots b WHERE b.preferences->>'avatarAssetSha256' = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM channels ch WHERE ch.avatar_path = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM receipt_shas rs WHERE rs.sha256 = a.sha256)
          AND NOT EXISTS (SELECT 1 FROM msg_shas ms WHERE ms.sha256 = a.sha256)
        RETURNING a.sha256
        "#,
    )
    .bind(older_than)
    .fetch_all(pool)
    .await?;

    let mut shas = Vec::with_capacity(rows.len());
    for row in rows {
        shas.push(row.try_get("sha256")?);
    }
    Ok(shas)
}
