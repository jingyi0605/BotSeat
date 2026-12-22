//! Domain 5 repository: assets, outcomes, contracts, criteria, work items, evidence, decisions, library.

use botseat_core::models::{
    Asset, LibraryEntry, Outcome, OutcomeContractRevision, OutcomeCriterion, OutcomeDecision,
    OutcomeEvidence, OutcomeWorkItem,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct OutcomeRepo {
    pool: PgPool,
}

impl OutcomeRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn upsert_asset(&self, asset: &Asset) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO assets (
                sha256, byte_size, mime_type, original_name, storage_path, ref_count, created_at, last_accessed_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (sha256) DO UPDATE SET
                ref_count = assets.ref_count + 1,
                last_accessed_at = now()
            "#,
        )
        .bind(&asset.sha256)
        .bind(asset.byte_size)
        .bind(&asset.mime_type)
        .bind(&asset.original_name)
        .bind(&asset.storage_path)
        .bind(asset.ref_count)
        .bind(asset.created_at)
        .bind(asset.last_accessed_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_outcome(&self, o: &Outcome) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcomes (
                id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19, $20, $21
            )
            "#,
        )
        .bind(o.id)
        .bind(&o.owner_id)
        .bind(&o.owner_user_id)
        .bind(&o.enterprise_id)
        .bind(o.kind.as_str())
        .bind(&o.status)
        .bind(&o.urgency)
        .bind(&o.executor)
        .bind(o.lead_bot_id)
        .bind(o.channel_id)
        .bind(&o.title)
        .bind(&o.summary)
        .bind(o.revision)
        .bind(o.current_contract_revision)
        .bind(o.due_at)
        .bind(o.accepted_at)
        .bind(&o.brief_cache)
        .bind(&o.metadata)
        .bind(o.created_at)
        .bind(o.updated_at)
        .bind(o.archived_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_outcomes_by_owner(&self, owner_id: &str) -> Result<Vec<Outcome>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                   lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                   due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
            FROM outcomes
            WHERE owner_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<Outcome, DbError> {
                Ok(Outcome {
                    id: r.try_get("id")?,
                    owner_id: r.try_get("owner_id")?,
                    owner_user_id: r.try_get("owner_user_id")?,
                    enterprise_id: r.try_get("enterprise_id")?,
                    kind: r.try_get::<String, _>("kind")?.parse()?,
                    status: r.try_get("status")?,
                    urgency: r.try_get("urgency")?,
                    executor: r.try_get("executor")?,
                    lead_bot_id: r.try_get("lead_bot_id")?,
                    channel_id: r.try_get("channel_id")?,
                    title: r.try_get("title")?,
                    summary: r.try_get("summary")?,
                    revision: r.try_get("revision")?,
                    current_contract_revision: r.try_get("current_contract_revision")?,
                    due_at: r.try_get("due_at")?,
                    accepted_at: r.try_get("accepted_at")?,
                    brief_cache: r.try_get("brief_cache")?,
                    metadata: r.try_get("metadata")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                    archived_at: r.try_get("archived_at")?,
                })
            })
            .collect()
    }

    pub async fn insert_contract_revision(
        &self,
        rev: &OutcomeContractRevision,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_contract_revisions (
                id, outcome_id, revision, status, plan_mode, goal_statement,
                deliverables, approved_by, approved_at, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(rev.id)
        .bind(rev.outcome_id)
        .bind(rev.revision)
        .bind(rev.status.as_str())
        .bind(&rev.plan_mode)
        .bind(&rev.goal_statement)
        .bind(&rev.deliverables)
        .bind(&rev.approved_by)
        .bind(rev.approved_at)
        .bind(rev.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "contract_revision_conflict",
                "Contract revision already exists",
            )
        })?;
        Ok(())
    }

    pub async fn insert_criterion(&self, c: &OutcomeCriterion) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_criteria (
                id, contract_revision_id, ordinal, statement, required,
                verification_method, evidence_required, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(c.id)
        .bind(c.contract_revision_id)
        .bind(c.ordinal)
        .bind(&c.statement)
        .bind(c.required)
        .bind(c.verification_method.as_str())
        .bind(c.evidence_required)
        .bind(c.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_work_item(&self, item: &OutcomeWorkItem) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_work_items (
                id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                kind, title, instructions, status, status_reason, progress, retry_count,
                depends_on, required_isolation_rank, target_computer_id, desktop_required,
                working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18,
                $19, $20, $21, $22, $23, $24
            )
            "#,
        )
        .bind(item.id)
        .bind(item.outcome_id)
        .bind(item.contract_revision_id)
        .bind(item.ordinal)
        .bind(&item.plan_key)
        .bind(item.bot_id)
        .bind(item.executor_type.as_str())
        .bind(&item.kind)
        .bind(&item.title)
        .bind(&item.instructions)
        .bind(&item.status)
        .bind(&item.status_reason)
        .bind(item.progress)
        .bind(item.retry_count)
        .bind(&item.depends_on)
        .bind(item.required_isolation_rank)
        .bind(item.target_computer_id)
        .bind(item.desktop_required)
        .bind(&item.working_directory)
        .bind(item.scheduled_at)
        .bind(item.started_at)
        .bind(item.completed_at)
        .bind(item.created_at)
        .bind(item.updated_at)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "plan_key_conflict",
                "Duplicate plan_key in contract revision",
            )
        })?;
        Ok(())
    }

    pub async fn insert_evidence(&self, ev: &OutcomeEvidence) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_evidence (
                id, outcome_id, contract_revision_id, criterion_id, work_item_id, output_id,
                run_id, source_type, source_ref, content_summary, content_hash, credibility, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
        )
        .bind(ev.id)
        .bind(ev.outcome_id)
        .bind(ev.contract_revision_id)
        .bind(ev.criterion_id)
        .bind(ev.work_item_id)
        .bind(ev.output_id)
        .bind(ev.run_id)
        .bind(&ev.source_type)
        .bind(&ev.source_ref)
        .bind(&ev.content_summary)
        .bind(&ev.content_hash)
        .bind(ev.credibility.as_str())
        .bind(ev.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_decision(&self, d: &OutcomeDecision) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_decisions (
                id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                status, reason_code, completed_summary, problem_summary, next_step_summary,
                recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10, $11,
                $12, $13, $14, $15, $16, $17, $18
            )
            "#,
        )
        .bind(d.id)
        .bind(d.outcome_id)
        .bind(d.contract_revision_id)
        .bind(d.run_id)
        .bind(d.work_item_id)
        .bind(&d.idempotency_key)
        .bind(d.status.as_str())
        .bind(&d.reason_code)
        .bind(&d.completed_summary)
        .bind(&d.problem_summary)
        .bind(&d.next_step_summary)
        .bind(&d.recommendation)
        .bind(&d.options)
        .bind(&d.resolution)
        .bind(&d.resolved_by)
        .bind(d.resolved_at)
        .bind(d.expires_at)
        .bind(d.created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "active_decision_conflict",
                "Work item already has an active open/presented decision or duplicate idempotency_key",
            )
        })?;
        Ok(())
    }

    pub async fn insert_library_entry(&self, entry: &LibraryEntry) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO library_entries (
                id, owner_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                asset_sha256, file_name, mime_type, pinned, last_opened_at,
                system_tags, custom_tags, outcome_links, trashed_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18, $19
            )
            "#,
        )
        .bind(entry.id)
        .bind(&entry.owner_id)
        .bind(entry.kind.as_str())
        .bind(&entry.source_kind)
        .bind(entry.origin.as_str())
        .bind(&entry.dedupe_key)
        .bind(&entry.title)
        .bind(&entry.search_snippet)
        .bind(&entry.asset_sha256)
        .bind(&entry.file_name)
        .bind(&entry.mime_type)
        .bind(entry.pinned)
        .bind(entry.last_opened_at)
        .bind(&entry.system_tags)
        .bind(&entry.custom_tags)
        .bind(&entry.outcome_links)
        .bind(entry.trashed_at)
        .bind(entry.created_at)
        .bind(entry.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_decisions_for_outcome(
        &self,
        outcome_id: Uuid,
    ) -> Result<Vec<OutcomeDecision>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                   status, reason_code, completed_summary, problem_summary, next_step_summary,
                   recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            FROM outcome_decisions
            WHERE outcome_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<OutcomeDecision, DbError> {
                Ok(OutcomeDecision {
                    id: r.try_get("id")?,
                    outcome_id: r.try_get("outcome_id")?,
                    contract_revision_id: r.try_get("contract_revision_id")?,
                    run_id: r.try_get("run_id")?,
                    work_item_id: r.try_get("work_item_id")?,
                    idempotency_key: r.try_get("idempotency_key")?,
                    status: r.try_get::<String, _>("status")?.parse()?,
                    reason_code: r.try_get("reason_code")?,
                    completed_summary: r.try_get("completed_summary")?,
                    problem_summary: r.try_get("problem_summary")?,
                    next_step_summary: r.try_get("next_step_summary")?,
                    recommendation: r.try_get("recommendation")?,
                    options: r.try_get("options")?,
                    resolution: r.try_get("resolution")?,
                    resolved_by: r.try_get("resolved_by")?,
                    resolved_at: r.try_get("resolved_at")?,
                    expires_at: r.try_get("expires_at")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect()
    }
}
