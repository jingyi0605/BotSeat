//! Repository operations for `outcome_work_items`, `outcome_human_action_cards`,
//! `outcome_human_receipts`, `outcome_outputs`, work-threads listing, and transcripts.

use botseat_core::enums::{HumanReceiptStatus, WorkItemExecutorType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::OutcomeContractRevision;
use botseat_core::models::{
    OutcomeHumanActionCard, OutcomeHumanReceipt, OutcomeOutput, OutcomeWorkItem,
};
use botseat_core::outcome::{PlanTask, WorkItemNature};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

/// Summary returned by `GET /api/v0/outcomes/work-threads/:botId`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkThreadSummary {
    pub work_item_id: Uuid,
    pub outcome_id: Uuid,
    pub outcome_title: String,
    pub title: String,
    pub plan_key: String,
    pub status: String,
    pub status_reason: Option<String>,
    pub progress: i32,
    pub waiting_on_dependency: bool,
    pub archived: bool,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// Read-only transcript item returned by `GET /api/v0/outcomes/:id/work-items/:wid/transcript`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkTranscriptItem {
    pub id: Uuid,
    pub run_id: Uuid,
    pub sequence: i32,
    pub kind: String,
    pub status: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

impl OutcomeRepo {
    /// Materialize the same initial task state for planner, chat, and owner-approved plans.
    pub fn planned_work_item(
        task: &PlanTask,
        rev: &OutcomeContractRevision,
        ordinal: i32,
        default_bot: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> OutcomeWorkItem {
        OutcomeWorkItem {
            id: new_uuid_v7(),
            outcome_id: rev.outcome_id,
            contract_revision_id: rev.id,
            ordinal,
            plan_key: task.key.trim().to_owned(),
            bot_id: task.bot_id.or(default_bot),
            executor_type: task.executor_type,
            kind: match (task.executor_type, task.nature) {
                (WorkItemExecutorType::Human, _) => "human_action",
                (_, WorkItemNature::Action) => "action",
                (_, WorkItemNature::Deliverable) => "deliverable",
            }
            .to_owned(),
            title: task.title.trim().to_owned(),
            instructions: task.instructions.clone(),
            status: if task.executor_type == WorkItemExecutorType::Human {
                "ready"
            } else {
                "queued"
            }
            .to_owned(),
            status_reason: None,
            progress: 0,
            retry_count: 0,
            depends_on: json!(task.depends_on),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: task.start_at,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        }
    }
    pub async fn validate_work_item_bot_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        bot_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        // Both chat tools and the planner can supply a task-specific Bot.
        if let Some(bot_id) = bot_id {
            let owned = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM outcomes o JOIN bots b ON b.owner_user_id = o.owner_id
                 WHERE o.id = $1 AND b.id = $2 AND b.status = 'active')",
            )
            .bind(outcome_id)
            .bind(bot_id)
            .fetch_one(&mut **tx)
            .await?;
            if !owned {
                return Err(botseat_core::outcome::OutcomeErrors::outcome_bot_required(
                    "Work item requires an active Bot owned by the Outcome owner",
                )
                .into());
            }
        }
        Ok(())
    }
    pub async fn insert_work_item_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        item: &OutcomeWorkItem,
    ) -> Result<(), DbError> {
        Self::validate_work_item_bot_in_tx(tx, item.outcome_id, item.bot_id).await?;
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
        .execute(&mut **tx)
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

    pub async fn get_work_item(
        &self,
        work_item_id: Uuid,
    ) -> Result<Option<OutcomeWorkItem>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                   kind, title, instructions, status, status_reason, progress, retry_count,
                   depends_on, required_isolation_rank, target_computer_id, desktop_required,
                   working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            FROM outcome_work_items
            WHERE id = $1
            "#,
        )
        .bind(work_item_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_work_item).transpose()
    }

    pub async fn get_work_item_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
    ) -> Result<Option<OutcomeWorkItem>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                   kind, title, instructions, status, status_reason, progress, retry_count,
                   depends_on, required_isolation_rank, target_computer_id, desktop_required,
                   working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            FROM outcome_work_items
            WHERE id = $1
            "#,
        )
        .bind(work_item_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_work_item).transpose()
    }

    pub async fn list_work_items_for_outcome(
        &self,
        outcome_id: Uuid,
        status: Option<&str>,
        executor_type: Option<&str>,
    ) -> Result<Vec<OutcomeWorkItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                   kind, title, instructions, status, status_reason, progress, retry_count,
                   depends_on, required_isolation_rank, target_computer_id, desktop_required,
                   working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            FROM outcome_work_items
            WHERE outcome_id = $1
              AND ($2::text IS NULL OR status = $2)
              AND ($3::text IS NULL OR executor_type = $3)
            ORDER BY ordinal ASC, created_at ASC
            "#,
        )
        .bind(outcome_id)
        .bind(status)
        .bind(executor_type)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_work_item).collect()
    }

    pub async fn list_work_items_for_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeWorkItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                   kind, title, instructions, status, status_reason, progress, retry_count,
                   depends_on, required_isolation_rank, target_computer_id, desktop_required,
                   working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            FROM outcome_work_items
            WHERE contract_revision_id = $1
            ORDER BY ordinal ASC, created_at ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&mut **tx)
        .await?;
        rows.iter().map(row_to_work_item).collect()
    }

    pub async fn update_work_item_status_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
        status: &str,
        status_reason: Option<&str>,
        set_started: bool,
        set_completed: bool,
    ) -> Result<OutcomeWorkItem, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_work_items
            SET status = $2,
                status_reason = $3,
                started_at = CASE WHEN $4 THEN COALESCE(started_at, now()) ELSE started_at END,
                completed_at = CASE WHEN $5 THEN COALESCE(completed_at, now()) ELSE completed_at END,
                updated_at = now()
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                      kind, title, instructions, status, status_reason, progress, retry_count,
                      depends_on, required_isolation_rank, target_computer_id, desktop_required,
                      working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            "#,
        )
        .bind(work_item_id)
        .bind(status)
        .bind(status_reason)
        .bind(set_started)
        .bind(set_completed)
        .fetch_one(&mut **tx)
        .await?;
        row_to_work_item(&row)
    }

    pub async fn update_work_item_schedule_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
        scheduled_at: Option<DateTime<Utc>>,
        clear_missed_reason: bool,
    ) -> Result<OutcomeWorkItem, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_work_items
            SET scheduled_at = $2,
                status_reason = CASE
                    WHEN $3 AND status_reason IN ('missed_schedule', 'awaiting_reschedule') THEN NULL
                    ELSE status_reason
                END,
                updated_at = now()
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                      kind, title, instructions, status, status_reason, progress, retry_count,
                      depends_on, required_isolation_rank, target_computer_id, desktop_required,
                      working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            "#,
        )
        .bind(work_item_id)
        .bind(scheduled_at)
        .bind(clear_missed_reason)
        .fetch_one(&mut **tx)
        .await?;
        row_to_work_item(&row)
    }

    pub async fn update_work_item_progress_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
        progress: i32,
        status_reason: Option<&str>,
    ) -> Result<OutcomeWorkItem, DbError> {
        let clamped = progress.clamp(0, 100);
        let row = sqlx::query(
            r#"
            UPDATE outcome_work_items
            SET progress = $2,
                status_reason = COALESCE($3, status_reason),
                updated_at = now()
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, ordinal, plan_key, bot_id, executor_type,
                      kind, title, instructions, status, status_reason, progress, retry_count,
                      depends_on, required_isolation_rank, target_computer_id, desktop_required,
                      working_directory, scheduled_at, started_at, completed_at, created_at, updated_at
            "#,
        )
        .bind(work_item_id)
        .bind(clamped)
        .bind(status_reason)
        .fetch_one(&mut **tx)
        .await?;
        row_to_work_item(&row)
    }

    // ------------------------------------------------------------------------
    // Human Action Cards & Receipts (`FP-041`)
    // ------------------------------------------------------------------------

    pub async fn insert_human_action_card_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        card: &OutcomeHumanActionCard,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_human_action_cards (
                work_item_id, purpose, prerequisites, steps, input_fields,
                evidence_requirements, references_json, requested_by_work_item_id,
                source_decision_id, draft, started_by, started_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
        )
        .bind(card.work_item_id)
        .bind(&card.purpose)
        .bind(&card.prerequisites)
        .bind(&card.steps)
        .bind(&card.input_fields)
        .bind(&card.evidence_requirements)
        .bind(&card.references_json)
        .bind(card.requested_by_work_item_id)
        .bind(card.source_decision_id)
        .bind(&card.draft)
        .bind(&card.started_by)
        .bind(card.started_at)
        .bind(card.updated_at)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn get_human_action_card(
        &self,
        work_item_id: Uuid,
    ) -> Result<Option<OutcomeHumanActionCard>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT work_item_id, purpose, prerequisites, steps, input_fields,
                   evidence_requirements, references_json, requested_by_work_item_id,
                   source_decision_id, draft, started_by, started_at, updated_at
            FROM outcome_human_action_cards
            WHERE work_item_id = $1
            "#,
        )
        .bind(work_item_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_human_card).transpose()
    }

    pub async fn get_human_action_card_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
    ) -> Result<Option<OutcomeHumanActionCard>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT work_item_id, purpose, prerequisites, steps, input_fields,
                   evidence_requirements, references_json, requested_by_work_item_id,
                   source_decision_id, draft, started_by, started_at, updated_at
            FROM outcome_human_action_cards
            WHERE work_item_id = $1
            "#,
        )
        .bind(work_item_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_human_card).transpose()
    }

    pub async fn mark_human_card_started_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
        started_by: &str,
    ) -> Result<OutcomeHumanActionCard, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO outcome_human_action_cards AS card (work_item_id, purpose, started_by, started_at)
            SELECT id, COALESCE(NULLIF(instructions, ''), title), $2, now()
            FROM outcome_work_items WHERE id = $1 AND executor_type = 'human'
            ON CONFLICT (work_item_id) DO UPDATE
            SET started_by = COALESCE(card.started_by, EXCLUDED.started_by),
                started_at = COALESCE(card.started_at, EXCLUDED.started_at),
                updated_at = now()
            RETURNING work_item_id, purpose, prerequisites, steps, input_fields,
                      evidence_requirements, references_json, requested_by_work_item_id,
                      source_decision_id, draft, started_by, started_at, updated_at
            "#,
        )
        .bind(work_item_id)
        .bind(started_by)
        .fetch_one(&mut **tx)
        .await?;
        row_to_human_card(&row)
    }

    pub async fn save_human_card_draft_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
        draft: &Value,
    ) -> Result<OutcomeHumanActionCard, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_human_action_cards
            SET draft = $2,
                updated_at = now()
            WHERE work_item_id = $1
            RETURNING work_item_id, purpose, prerequisites, steps, input_fields,
                      evidence_requirements, references_json, requested_by_work_item_id,
                      source_decision_id, draft, started_by, started_at, updated_at
            "#,
        )
        .bind(work_item_id)
        .bind(draft)
        .fetch_one(&mut **tx)
        .await?;
        row_to_human_card(&row)
    }

    pub async fn insert_human_receipt_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        receipt: &OutcomeHumanReceipt,
    ) -> Result<OutcomeHumanReceipt, DbError> {
        let next_seq: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM outcome_human_receipts WHERE work_item_id = $1",
        )
        .bind(receipt.work_item_id)
        .fetch_one(&mut **tx)
        .await?;

        let row = sqlx::query(
            r#"
            INSERT INTO outcome_human_receipts (
                id, work_item_id, outcome_id, sequence, submitted_by, payload,
                asset_refs, source_refs, observations, status, review_comment, submitted_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id, work_item_id, outcome_id, sequence, submitted_by, payload,
                      asset_refs, source_refs, observations, status, review_comment, submitted_at
            "#,
        )
        .bind(receipt.id)
        .bind(receipt.work_item_id)
        .bind(receipt.outcome_id)
        .bind(next_seq)
        .bind(&receipt.submitted_by)
        .bind(&receipt.payload)
        .bind(&receipt.asset_refs)
        .bind(&receipt.source_refs)
        .bind(&receipt.observations)
        .bind(receipt.status.as_str())
        .bind(&receipt.review_comment)
        .bind(receipt.submitted_at)
        .fetch_one(&mut **tx)
        .await?;
        row_to_human_receipt(&row)
    }

    pub async fn list_human_receipts(
        &self,
        work_item_id: Uuid,
    ) -> Result<Vec<OutcomeHumanReceipt>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, work_item_id, outcome_id, sequence, submitted_by, payload,
                   asset_refs, source_refs, observations, status, review_comment, submitted_at
            FROM outcome_human_receipts
            WHERE work_item_id = $1
            ORDER BY sequence ASC
            "#,
        )
        .bind(work_item_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_human_receipt).collect()
    }

    pub async fn update_human_receipt_status_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        receipt_id: Uuid,
        work_item_id: Uuid,
        status: HumanReceiptStatus,
        review_comment: Option<&str>,
    ) -> Result<OutcomeHumanReceipt, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_human_receipts
            SET status = $2,
                review_comment = $3
            WHERE id = $1 AND work_item_id = $4 AND status = 'submitted'
            RETURNING id, work_item_id, outcome_id, sequence, submitted_by, payload,
                      asset_refs, source_refs, observations, status, review_comment, submitted_at
            "#,
        )
        .bind(receipt_id)
        .bind(status.as_str())
        .bind(review_comment)
        .bind(work_item_id)
        .fetch_one(&mut **tx)
        .await?;
        row_to_human_receipt(&row)
    }

    // ------------------------------------------------------------------------
    // Outcome Outputs (`FP-042`, `FP-045`)
    // ------------------------------------------------------------------------

    pub async fn insert_output_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        out: &OutcomeOutput,
    ) -> Result<OutcomeOutput, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO outcome_outputs (
                id, outcome_id, work_item_id, run_id, kind, title, content,
                content_ref, asset_sha256, file_meta, dedupe_key, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id, outcome_id, work_item_id, run_id, kind, title, content,
                      content_ref, asset_sha256, file_meta, dedupe_key, created_at
            "#,
        )
        .bind(out.id)
        .bind(out.outcome_id)
        .bind(out.work_item_id)
        .bind(out.run_id)
        .bind(out.kind.as_str())
        .bind(&out.title)
        .bind(&out.content)
        .bind(&out.content_ref)
        .bind(&out.asset_sha256)
        .bind(&out.file_meta)
        .bind(&out.dedupe_key)
        .bind(out.created_at)
        .fetch_one(&mut **tx)
        .await?;
        row_to_output(&row)
    }

    pub async fn get_output(&self, output_id: Uuid) -> Result<Option<OutcomeOutput>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, work_item_id, run_id, kind, title, content,
                   content_ref, asset_sha256, file_meta, dedupe_key, created_at
            FROM outcome_outputs
            WHERE id = $1
            "#,
        )
        .bind(output_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_output).transpose()
    }

    pub async fn list_outputs_for_outcome(
        &self,
        outcome_id: Uuid,
    ) -> Result<Vec<OutcomeOutput>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, work_item_id, run_id, kind, title, content,
                   content_ref, asset_sha256, file_meta, dedupe_key, created_at
            FROM outcome_outputs
            WHERE outcome_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_output).collect()
    }

    pub async fn set_output_asset_sha256(
        &self,
        output_id: Uuid,
        asset_sha256: &str,
    ) -> Result<OutcomeOutput, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_outputs
            SET asset_sha256 = $2
            WHERE id = $1
            RETURNING id, outcome_id, work_item_id, run_id, kind, title, content,
                      content_ref, asset_sha256, file_meta, dedupe_key, created_at
            "#,
        )
        .bind(output_id)
        .bind(asset_sha256)
        .fetch_one(&self.pool)
        .await?;
        row_to_output(&row)
    }

    // ------------------------------------------------------------------------
    // Work Threads & Transcripts (`FP-043`)
    // ------------------------------------------------------------------------

    /// List execution work threads for a Bot, partitioning active vs archived (> 3h after completion).
    pub async fn list_work_threads_for_bot(
        &self,
        owner_id: &str,
        bot_id: Uuid,
        archived: bool,
        limit: i64,
    ) -> Result<Vec<WorkThreadSummary>, DbError> {
        let clamped = limit.clamp(1, 100);
        let rows = sqlx::query(
            r#"
            SELECT wi.id AS work_item_id,
                   wi.outcome_id,
                   o.title AS outcome_title,
                   wi.title,
                   wi.plan_key,
                   wi.status,
                   wi.status_reason,
                   wi.progress,
                   wi.depends_on,
                   wi.contract_revision_id,
                   wi.scheduled_at,
                   wi.started_at,
                   wi.completed_at,
                   wi.updated_at,
                   (wi.completed_at IS NOT NULL AND wi.completed_at < now() - interval '3 hours') AS is_archived,
                   EXISTS (
                       SELECT 1
                       FROM jsonb_array_elements_text(COALESCE(wi.depends_on, '[]'::jsonb)) AS dep(key)
                       INNER JOIN outcome_work_items dep_wi
                           ON dep_wi.contract_revision_id = wi.contract_revision_id
                          AND dep_wi.plan_key = dep.key
                       WHERE dep_wi.status NOT IN ('completed', 'accepted')
                   ) AS waiting_on_dependency
            FROM outcome_work_items wi
            INNER JOIN outcomes o ON o.id = wi.outcome_id
            WHERE o.owner_id = $1
              AND wi.bot_id = $2
              AND wi.executor_type = 'agent'
              AND (
                  ($3 = true AND wi.completed_at IS NOT NULL AND wi.completed_at < now() - interval '3 hours')
                  OR ($3 = false AND (wi.completed_at IS NULL OR wi.completed_at >= now() - interval '3 hours'))
              )
            ORDER BY wi.updated_at DESC, wi.id DESC
            LIMIT $4
            "#,
        )
        .bind(owner_id)
        .bind(bot_id)
        .bind(archived)
        .bind(clamped)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<WorkThreadSummary, DbError> {
                Ok(WorkThreadSummary {
                    work_item_id: r.try_get("work_item_id")?,
                    outcome_id: r.try_get("outcome_id")?,
                    outcome_title: r.try_get("outcome_title")?,
                    title: r.try_get("title")?,
                    plan_key: r.try_get("plan_key")?,
                    status: r.try_get("status")?,
                    status_reason: r.try_get("status_reason")?,
                    progress: r.try_get("progress")?,
                    waiting_on_dependency: r.try_get("waiting_on_dependency")?,
                    archived: r.try_get("is_archived")?,
                    scheduled_at: r.try_get("scheduled_at")?,
                    started_at: r.try_get("started_at")?,
                    completed_at: r.try_get("completed_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    /// Paginated read-only transcript from `runs` + `run_items` for a work item.
    pub async fn list_work_item_transcript(
        &self,
        work_item_id: Uuid,
        before_sequence: Option<i32>,
        limit: i64,
    ) -> Result<Vec<WorkTranscriptItem>, DbError> {
        let clamped = limit.clamp(1, 200);
        let rows = sqlx::query(
            r#"
            SELECT ri.id, ri.run_id, ri.sequence, ri.kind, ri.status, ri.payload, ri.created_at
            FROM run_items ri
            INNER JOIN runs r ON r.id = ri.run_id
            WHERE r.outcome_work_item_id = $1
              AND ($2::int IS NULL OR ri.sequence < $2)
            ORDER BY ri.created_at ASC, ri.sequence ASC
            LIMIT $3
            "#,
        )
        .bind(work_item_id)
        .bind(before_sequence)
        .bind(clamped)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<WorkTranscriptItem, DbError> {
                Ok(WorkTranscriptItem {
                    id: r.try_get("id")?,
                    run_id: r.try_get("run_id")?,
                    sequence: r.try_get("sequence")?,
                    kind: r.try_get("kind")?,
                    status: r.try_get("status")?,
                    payload: r.try_get("payload")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect()
    }
}

fn row_to_work_item(r: &sqlx::postgres::PgRow) -> Result<OutcomeWorkItem, DbError> {
    Ok(OutcomeWorkItem {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        ordinal: r.try_get("ordinal")?,
        plan_key: r.try_get("plan_key")?,
        bot_id: r.try_get("bot_id")?,
        executor_type: r.try_get::<String, _>("executor_type")?.parse()?,
        kind: r.try_get("kind")?,
        title: r.try_get("title")?,
        instructions: r.try_get("instructions")?,
        status: r.try_get("status")?,
        status_reason: r.try_get("status_reason")?,
        progress: r.try_get("progress")?,
        retry_count: r.try_get("retry_count")?,
        depends_on: r.try_get("depends_on")?,
        required_isolation_rank: r.try_get("required_isolation_rank")?,
        target_computer_id: r.try_get("target_computer_id")?,
        desktop_required: r.try_get("desktop_required")?,
        working_directory: r.try_get("working_directory")?,
        scheduled_at: r.try_get("scheduled_at")?,
        started_at: r.try_get("started_at")?,
        completed_at: r.try_get("completed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_human_card(r: &sqlx::postgres::PgRow) -> Result<OutcomeHumanActionCard, DbError> {
    Ok(OutcomeHumanActionCard {
        work_item_id: r.try_get("work_item_id")?,
        purpose: r.try_get("purpose")?,
        prerequisites: r.try_get("prerequisites")?,
        steps: r.try_get("steps")?,
        input_fields: r.try_get("input_fields")?,
        evidence_requirements: r.try_get("evidence_requirements")?,
        references_json: r.try_get("references_json")?,
        requested_by_work_item_id: r.try_get("requested_by_work_item_id")?,
        source_decision_id: r.try_get("source_decision_id")?,
        draft: r.try_get("draft")?,
        started_by: r.try_get("started_by")?,
        started_at: r.try_get("started_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_human_receipt(r: &sqlx::postgres::PgRow) -> Result<OutcomeHumanReceipt, DbError> {
    Ok(OutcomeHumanReceipt {
        id: r.try_get("id")?,
        work_item_id: r.try_get("work_item_id")?,
        outcome_id: r.try_get("outcome_id")?,
        sequence: r.try_get("sequence")?,
        submitted_by: r.try_get("submitted_by")?,
        payload: r.try_get("payload")?,
        asset_refs: r.try_get("asset_refs")?,
        source_refs: r.try_get("source_refs")?,
        observations: r.try_get("observations")?,
        status: r.try_get::<String, _>("status")?.parse()?,
        review_comment: r.try_get("review_comment")?,
        submitted_at: r.try_get("submitted_at")?,
    })
}

fn row_to_output(r: &sqlx::postgres::PgRow) -> Result<OutcomeOutput, DbError> {
    Ok(OutcomeOutput {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        work_item_id: r.try_get("work_item_id")?,
        run_id: r.try_get("run_id")?,
        kind: r.try_get::<String, _>("kind")?.parse()?,
        title: r.try_get("title")?,
        content: r.try_get("content")?,
        content_ref: r.try_get("content_ref")?,
        asset_sha256: r.try_get("asset_sha256")?,
        file_meta: r.try_get("file_meta")?,
        dedupe_key: r.try_get("dedupe_key")?,
        created_at: r.try_get("created_at")?,
    })
}
