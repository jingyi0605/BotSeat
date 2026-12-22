//! Domain 6 repository: routines, routine revisions/executions, webhooks, calendar sync, full-text search.

use botseat_core::models::{
    AutomationWebhook, CalendarFeed, CalendarSyncAccount, Routine, RoutineExecution,
    RoutineRevision, SearchDocument,
};
use sqlx::{PgPool, Row};

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct AutomationRepo {
    pool: PgPool,
}

impl AutomationRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_routine(&self, r: &Routine) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO routines (
                id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                required_isolation_rank, target_computer_id, desktop_required, enabled,
                current_revision, next_run_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13,
                $14, $15, $16, $17,
                $18, $19, $20, $21
            )
            "#,
        )
        .bind(r.id)
        .bind(r.bot_id)
        .bind(r.channel_id)
        .bind(r.executor_bot_id)
        .bind(&r.slug)
        .bind(&r.name)
        .bind(&r.prompt)
        .bind(r.schedule_kind.as_str())
        .bind(&r.cron_expression)
        .bind(r.interval_seconds)
        .bind(&r.timezone_mode)
        .bind(&r.timezone)
        .bind(&r.trigger_config)
        .bind(r.required_isolation_rank)
        .bind(r.target_computer_id)
        .bind(r.desktop_required)
        .bind(r.enabled)
        .bind(r.current_revision)
        .bind(r.next_run_at)
        .bind(r.created_at)
        .bind(r.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_routine_revision(&self, rev: &RoutineRevision) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO routine_revisions (id, routine_id, revision, snapshot, created_at)
            VALUES ($1, $2, $3, $4, $5)
            "#,
        )
        .bind(rev.id)
        .bind(rev.routine_id)
        .bind(rev.revision)
        .bind(&rev.snapshot)
        .bind(rev.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_routine_execution(&self, exec: &RoutineExecution) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO routine_executions (
                id, routine_id, routine_revision_id, run_id, channel_message_id, kind,
                status, dedupe_key, scheduled_for, started_at, completed_at, error, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
        )
        .bind(exec.id)
        .bind(exec.routine_id)
        .bind(exec.routine_revision_id)
        .bind(exec.run_id)
        .bind(exec.channel_message_id)
        .bind(exec.kind.as_str())
        .bind(&exec.status)
        .bind(&exec.dedupe_key)
        .bind(exec.scheduled_for)
        .bind(exec.started_at)
        .bind(exec.completed_at)
        .bind(&exec.error)
        .bind(exec.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_webhook(&self, w: &AutomationWebhook) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO automation_webhooks (
                id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                callback_url, remote_webhook_id, enabled, last_triggered_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
        )
        .bind(w.id)
        .bind(&w.owner_user_id)
        .bind(&w.source_kind)
        .bind(&w.name)
        .bind(w.routine_id)
        .bind(&w.token_hash)
        .bind(&w.secret_enc)
        .bind(&w.callback_url)
        .bind(&w.remote_webhook_id)
        .bind(w.enabled)
        .bind(w.last_triggered_at)
        .bind(w.created_at)
        .bind(w.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_calendar_feed(&self, feed: &CalendarFeed) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO calendar_feeds (id, owner_id, token_hash, name, scope, revoked_at, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(feed.id)
        .bind(&feed.owner_id)
        .bind(&feed.token_hash)
        .bind(&feed.name)
        .bind(&feed.scope)
        .bind(feed.revoked_at)
        .bind(feed.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_calendar_sync_account(
        &self,
        acc: &CalendarSyncAccount,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO calendar_sync_accounts (
                id, owner_id, username, secret_hash, label, resources, client_props,
                revoked_at, last_used_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
        )
        .bind(acc.id)
        .bind(&acc.owner_id)
        .bind(&acc.username)
        .bind(&acc.secret_hash)
        .bind(&acc.label)
        .bind(&acc.resources)
        .bind(&acc.client_props)
        .bind(acc.revoked_at)
        .bind(acc.last_used_at)
        .bind(acc.created_at)
        .bind(acc.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn upsert_search_document(&self, doc: &SearchDocument) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO search_documents (id, entity_type, entity_id, owner_id, bot_id, title, body, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (entity_type, entity_id) DO UPDATE SET
                title = EXCLUDED.title,
                body = EXCLUDED.body,
                updated_at = EXCLUDED.updated_at
            "#,
        )
        .bind(doc.id)
        .bind(&doc.entity_type)
        .bind(&doc.entity_id)
        .bind(&doc.owner_id)
        .bind(doc.bot_id)
        .bind(&doc.title)
        .bind(&doc.body)
        .bind(doc.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn search_full_text(
        &self,
        owner_id: &str,
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchDocument>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, entity_type, entity_id, owner_id, bot_id, title, body, updated_at
            FROM search_documents
            WHERE owner_id = $1
              AND tsv @@ plainto_tsquery('simple', $2)
            ORDER BY updated_at DESC
            LIMIT $3
            "#,
        )
        .bind(owner_id)
        .bind(query)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<SearchDocument, DbError> {
                Ok(SearchDocument {
                    id: r.try_get("id")?,
                    entity_type: r.try_get("entity_type")?,
                    entity_id: r.try_get("entity_id")?,
                    owner_id: r.try_get("owner_id")?,
                    bot_id: r.try_get("bot_id")?,
                    title: r.try_get("title")?,
                    body: r.try_get("body")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }
}
