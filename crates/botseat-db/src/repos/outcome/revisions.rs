//! Repository operations for `outcome_contract_revisions` and `outcome_criteria`.

use std::collections::HashMap;

use botseat_core::models::{OutcomeContractRevision, OutcomeCriterion};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

/// List-level contract facts for one Outcome (see `OutcomeRepo::list_contract_facts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutcomeContractFacts {
    /// Latest revision number when that revision is `pending_approval`.
    pub pending_revision: Option<i32>,
    /// Status of the most recent planner turn, if any.
    pub latest_planner_status: Option<String>,
}

impl OutcomeRepo {
    pub async fn insert_contract_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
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
        .execute(&mut **tx)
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

    pub async fn insert_criterion_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        c: &OutcomeCriterion,
    ) -> Result<(), DbError> {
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
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn list_contract_revisions(
        &self,
        outcome_id: Uuid,
    ) -> Result<Vec<OutcomeContractRevision>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, revision, status, plan_mode, goal_statement,
                   deliverables, approved_by, approved_at, created_at
            FROM outcome_contract_revisions
            WHERE outcome_id = $1
            ORDER BY revision ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_revision).collect()
    }

    pub async fn get_contract_revision_by_number(
        &self,
        outcome_id: Uuid,
        revision: i32,
    ) -> Result<Option<OutcomeContractRevision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, revision, status, plan_mode, goal_statement,
                   deliverables, approved_by, approved_at, created_at
            FROM outcome_contract_revisions
            WHERE outcome_id = $1 AND revision = $2
            "#,
        )
        .bind(outcome_id)
        .bind(revision)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_revision).transpose()
    }

    pub async fn get_contract_revision_by_number_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        revision: i32,
    ) -> Result<Option<OutcomeContractRevision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, revision, status, plan_mode, goal_statement,
                   deliverables, approved_by, approved_at, created_at
            FROM outcome_contract_revisions
            WHERE outcome_id = $1 AND revision = $2
            "#,
        )
        .bind(outcome_id)
        .bind(revision)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_revision).transpose()
    }

    pub async fn get_latest_contract_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
    ) -> Result<Option<OutcomeContractRevision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, revision, status, plan_mode, goal_statement,
                   deliverables, approved_by, approved_at, created_at
            FROM outcome_contract_revisions
            WHERE outcome_id = $1
            ORDER BY revision DESC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_revision).transpose()
    }

    pub async fn get_approved_contract_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
    ) -> Result<Option<OutcomeContractRevision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, revision, status, plan_mode, goal_statement,
                   deliverables, approved_by, approved_at, created_at
            FROM outcome_contract_revisions
            WHERE outcome_id = $1 AND status = 'approved'
            ORDER BY revision DESC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_revision).transpose()
    }

    pub async fn list_criteria_for_revision(
        &self,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeCriterion>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, contract_revision_id, ordinal, statement, required,
                   verification_method, evidence_required, created_at
            FROM outcome_criteria
            WHERE contract_revision_id = $1
            ORDER BY ordinal ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_criterion).collect()
    }

    pub async fn list_criteria_for_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeCriterion>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, contract_revision_id, ordinal, statement, required,
                   verification_method, evidence_required, created_at
            FROM outcome_criteria
            WHERE contract_revision_id = $1
            ORDER BY ordinal ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&mut **tx)
        .await?;
        rows.iter().map(row_to_criterion).collect()
    }

    /// Supersede prior pending/approved revisions and mark `revision_id` as `approved`.
    pub async fn approve_contract_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        revision_id: Uuid,
        revision_number: i32,
        approved_by: &str,
    ) -> Result<OutcomeContractRevision, DbError> {
        sqlx::query(
            r#"
            UPDATE outcome_contract_revisions
            SET status = 'superseded'
            WHERE outcome_id = $1
              AND id <> $2
              AND status IN ('approved', 'pending_approval')
            "#,
        )
        .bind(outcome_id)
        .bind(revision_id)
        .execute(&mut **tx)
        .await?;

        let row = sqlx::query(
            r#"
            UPDATE outcome_contract_revisions
            SET status = 'approved',
                approved_by = $2,
                approved_at = now()
            WHERE id = $1
            RETURNING id, outcome_id, revision, status, plan_mode, goal_statement,
                      deliverables, approved_by, approved_at, created_at
            "#,
        )
        .bind(revision_id)
        .bind(approved_by)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE outcomes
            SET current_contract_revision = $2,
                revision = revision + 1,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(outcome_id)
        .bind(revision_number)
        .execute(&mut **tx)
        .await?;

        row_to_revision(&row)
    }

    /// Batch-load list-level contract facts for many Outcomes in one round trip:
    /// the latest revision number when it still awaits owner approval, and the status of the
    /// latest planner turn. Keeps list summaries free of per-row detail requests.
    pub async fn list_contract_facts(
        &self,
        outcome_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, OutcomeContractFacts>, DbError> {
        if outcome_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"
            SELECT ids.id AS outcome_id,
                   (
                       SELECT CASE WHEN r.status = 'pending_approval' THEN r.revision END
                       FROM outcome_contract_revisions r
                       WHERE r.outcome_id = ids.id
                       ORDER BY r.revision DESC
                       LIMIT 1
                   ) AS pending_revision,
                   (
                       SELECT t.status
                       FROM outcome_thread_turns t
                       INNER JOIN outcome_threads th ON th.id = t.thread_id
                       WHERE th.outcome_id = ids.id AND th.role = 'planner'
                       ORDER BY th.created_at DESC, t.sequence DESC
                       LIMIT 1
                   ) AS planner_status
            FROM unnest($1::uuid[]) AS ids(id)
            "#,
        )
        .bind(outcome_ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("outcome_id")?,
                    OutcomeContractFacts {
                        pending_revision: r.try_get("pending_revision")?,
                        latest_planner_status: r.try_get("planner_status")?,
                    },
                ))
            })
            .collect()
    }

    /// Latest planner turn status and the latest reviewer `review` turn bound to
    /// `contract_revision_id` (the AI prereview the owner may adopt during acceptance).
    pub async fn get_thread_flags(
        &self,
        outcome_id: Uuid,
        contract_revision_id: Option<Uuid>,
    ) -> Result<(Option<String>, Option<Uuid>), DbError> {
        let planner_status: Option<String> = sqlx::query_scalar(
            r#"
            SELECT t.status
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.outcome_id = $1 AND th.role = 'planner'
            ORDER BY th.created_at DESC, t.sequence DESC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&self.pool)
        .await?;
        let prereview: Option<Uuid> = match contract_revision_id {
            Some(rev_id) => {
                sqlx::query_scalar(
                    r#"
                    SELECT t.id
                    FROM outcome_thread_turns t
                    INNER JOIN outcome_threads th ON th.id = t.thread_id
                    WHERE th.outcome_id = $1
                      AND th.role = 'reviewer'
                      AND t.purpose = 'review'
                      AND t.payload->>'contractRevisionId' = $2::text
                    ORDER BY th.created_at DESC, t.sequence DESC
                    LIMIT 1
                    "#,
                )
                .bind(outcome_id)
                .bind(rev_id.to_string())
                .fetch_optional(&self.pool)
                .await?
            }
            None => None,
        };
        Ok((planner_status, prereview))
    }

    /// Update deliverables JSONB (e.g. saving/updating plan metadata on a revision).
    pub async fn update_revision_deliverables_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        revision_id: Uuid,
        deliverables: &serde_json::Value,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE outcome_contract_revisions SET deliverables = $2 WHERE id = $1")
            .bind(revision_id)
            .bind(deliverables)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }
}

fn row_to_revision(r: &sqlx::postgres::PgRow) -> Result<OutcomeContractRevision, DbError> {
    Ok(OutcomeContractRevision {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        revision: r.try_get("revision")?,
        status: r.try_get::<String, _>("status")?.parse()?,
        plan_mode: r.try_get("plan_mode")?,
        goal_statement: r.try_get("goal_statement")?,
        deliverables: r.try_get("deliverables")?,
        approved_by: r.try_get("approved_by")?,
        approved_at: r.try_get("approved_at")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_criterion(r: &sqlx::postgres::PgRow) -> Result<OutcomeCriterion, DbError> {
    Ok(OutcomeCriterion {
        id: r.try_get("id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        ordinal: r.try_get("ordinal")?,
        statement: r.try_get("statement")?,
        required: r.try_get("required")?,
        verification_method: r.try_get::<String, _>("verification_method")?.parse()?,
        evidence_required: r.try_get("evidence_required")?,
        created_at: r.try_get("created_at")?,
    })
}
