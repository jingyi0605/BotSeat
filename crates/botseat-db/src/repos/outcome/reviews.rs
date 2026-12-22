//! Repository operations for 5-tier `outcome_evidence` and `outcome_reviews` (`FP-042`).

use std::collections::HashMap;

use botseat_core::models::{OutcomeEvidence, OutcomeReview};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

impl OutcomeRepo {
    pub async fn insert_evidence_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        ev: &OutcomeEvidence,
    ) -> Result<(), DbError> {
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
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn list_evidence_for_revision(
        &self,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeEvidence>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, criterion_id, work_item_id, output_id,
                   run_id, source_type, source_ref, content_summary, content_hash, credibility, created_at
            FROM outcome_evidence
            WHERE contract_revision_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_evidence).collect()
    }

    pub async fn list_evidence_for_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeEvidence>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, criterion_id, work_item_id, output_id,
                   run_id, source_type, source_ref, content_summary, content_hash, credibility, created_at
            FROM outcome_evidence
            WHERE contract_revision_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&mut **tx)
        .await?;
        rows.iter().map(row_to_evidence).collect()
    }

    pub async fn insert_review_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        rev: &OutcomeReview,
    ) -> Result<OutcomeReview, DbError> {
        let next_seq: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM outcome_reviews WHERE criterion_id = $1",
        )
        .bind(rev.criterion_id)
        .fetch_one(&mut **tx)
        .await?;

        let row = sqlx::query(
            r#"
            INSERT INTO outcome_reviews (
                id, outcome_id, contract_revision_id, criterion_id, sequence, result,
                evidence_ids, user_confirmed, comment, reviewed_by, reviewed_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING id, outcome_id, contract_revision_id, criterion_id, sequence, result,
                      evidence_ids, user_confirmed, comment, reviewed_by, reviewed_at
            "#,
        )
        .bind(rev.id)
        .bind(rev.outcome_id)
        .bind(rev.contract_revision_id)
        .bind(rev.criterion_id)
        .bind(next_seq)
        .bind(rev.result.as_str())
        .bind(&rev.evidence_ids)
        .bind(rev.user_confirmed)
        .bind(&rev.comment)
        .bind(&rev.reviewed_by)
        .bind(rev.reviewed_at)
        .fetch_one(&mut **tx)
        .await?;
        row_to_review(&row)
    }

    pub async fn list_reviews_for_revision(
        &self,
        contract_revision_id: Uuid,
    ) -> Result<Vec<OutcomeReview>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, criterion_id, sequence, result,
                   evidence_ids, user_confirmed, comment, reviewed_by, reviewed_at
            FROM outcome_reviews
            WHERE contract_revision_id = $1
            ORDER BY criterion_id ASC, sequence ASC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_review).collect()
    }

    pub async fn latest_reviews_for_revision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        contract_revision_id: Uuid,
    ) -> Result<HashMap<Uuid, OutcomeReview>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT ON (criterion_id)
                   id, outcome_id, contract_revision_id, criterion_id, sequence, result,
                   evidence_ids, user_confirmed, comment, reviewed_by, reviewed_at
            FROM outcome_reviews
            WHERE contract_revision_id = $1
            ORDER BY criterion_id ASC, sequence DESC
            "#,
        )
        .bind(contract_revision_id)
        .fetch_all(&mut **tx)
        .await?;

        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            let rev = row_to_review(&row)?;
            map.insert(rev.criterion_id, rev);
        }
        Ok(map)
    }

    /// Check whether an approved successor contract revision exists whose `changeSummary`
    /// explicitly waives the criterion (`ordinal` or `statement`).
    pub async fn has_approved_waiver_in_successor_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        base_revision_number: i32,
        criterion_ordinal: i32,
        criterion_statement: &str,
    ) -> Result<bool, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT r.id, r.deliverables,
                   EXISTS (
                       SELECT 1
                       FROM outcome_criteria c
                       WHERE c.contract_revision_id = r.id
                         AND c.ordinal = $3
                         AND c.required = false
                   ) AS downgraded_optional
            FROM outcome_contract_revisions r
            WHERE r.outcome_id = $1
              AND r.revision > $2
              AND r.status = 'approved'
            ORDER BY r.revision DESC
            "#,
        )
        .bind(outcome_id)
        .bind(base_revision_number)
        .bind(criterion_ordinal)
        .fetch_all(&mut **tx)
        .await?;

        let needle_ord = format!("#{criterion_ordinal}");
        let needle_stmt = criterion_statement.trim().to_ascii_lowercase();

        for row in rows {
            let downgraded: bool = row.try_get("downgraded_optional")?;
            let deliv: serde_json::Value = row.try_get("deliverables")?;
            let summary = deliv
                .get("changeSummary")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mentions_item = (!summary.is_empty()
                && (summary.contains(&needle_ord)
                    || (!needle_stmt.is_empty() && summary.contains(&needle_stmt))))
                || deliv
                    .get("waivedCriterionOrdinals")
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|x| x.as_i64() == Some(criterion_ordinal as i64))
                    });
            if downgraded && mentions_item {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn row_to_evidence(r: &sqlx::postgres::PgRow) -> Result<OutcomeEvidence, DbError> {
    Ok(OutcomeEvidence {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        criterion_id: r.try_get("criterion_id")?,
        work_item_id: r.try_get("work_item_id")?,
        output_id: r.try_get("output_id")?,
        run_id: r.try_get("run_id")?,
        source_type: r.try_get("source_type")?,
        source_ref: r.try_get("source_ref")?,
        content_summary: r.try_get("content_summary")?,
        content_hash: r.try_get("content_hash")?,
        credibility: r.try_get::<String, _>("credibility")?.parse()?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_review(r: &sqlx::postgres::PgRow) -> Result<OutcomeReview, DbError> {
    Ok(OutcomeReview {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        criterion_id: r.try_get("criterion_id")?,
        sequence: r.try_get("sequence")?,
        result: r.try_get::<String, _>("result")?.parse()?,
        evidence_ids: r.try_get("evidence_ids")?,
        user_confirmed: r.try_get("user_confirmed")?,
        comment: r.try_get("comment")?,
        reviewed_by: r.try_get("reviewed_by")?,
        reviewed_at: r.try_get("reviewed_at")?,
    })
}
