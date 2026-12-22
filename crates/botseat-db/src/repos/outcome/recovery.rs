//! Zero-checkpoint-table recovery projection and Outcome metrics aggregation (`FP-043`).

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

/// Recovery routing verdict for an Agent work item (`FP-043` Req 6.1).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemRecoveryView {
    pub work_item_id: Uuid,
    pub plan_key: String,
    pub title: String,
    pub status: String,
    pub latest_run_id: Option<Uuid>,
    pub latest_run_status: Option<String>,
    pub output_count: i64,
    pub evidence_count: i64,
    pub has_open_decision: bool,
    /// `ALLOW` | `NEEDS_USER_DECISION` | `MANUAL_ACTION` | `UNSUPPORTED`
    pub route: String,
    pub reason: String,
}

/// Sanitized mobile push failure entry surfaced on `/recovery` (no raw upstream body).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushFailureView {
    pub delivery_id: Uuid,
    pub topic: String,
    pub error_code: String,
    pub attempts: i32,
    pub created_at: DateTime<Utc>,
}

/// Response model for `GET /api/v0/outcomes/:id/recovery` and `POST /api/v0/outcomes/:id/reconcile`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeRecoveryPage {
    pub outcome_id: Uuid,
    pub status: String,
    pub recovery_count: i64,
    pub reconciled_work_item_ids: Vec<Uuid>,
    pub work_items: Vec<WorkItemRecoveryView>,
    pub push_failures: Vec<PushFailureView>,
}

/// Aggregated delivery efficiency metrics (`GET /api/v0/outcomes/:id/metrics`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeMetricsView {
    pub outcome_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub planning_started_at: Option<DateTime<Utc>>,
    pub approved_at: Option<DateTime<Utc>>,
    pub first_run_at: Option<DateTime<Utc>>,
    pub accepted_at: Option<DateTime<Utc>>,
    pub human_intervention_count: i64,
    pub decision_count: i64,
    pub review_count: i64,
    pub rework_count: i64,
    pub retry_count: i64,
    pub recovery_count: i64,
    pub attention_seconds: Value,
    pub ineffective_notification_ratio: f64,
    pub contract_traceability_rate: f64,
}

impl OutcomeRepo {
    /// Compute live recovery state directly from `outcome_work_items`, `runs`, `outcome_outputs`,
    /// `outcome_evidence`, `outcome_decisions`, and mobile `outbox_deliveries` (zero checkpoint tables).
    pub async fn get_recovery_page(
        &self,
        outcome_id: Uuid,
        reconciled_ids: Vec<Uuid>,
    ) -> Result<OutcomeRecoveryPage, DbError> {
        let outcome_row = sqlx::query("SELECT status, metadata FROM outcomes WHERE id = $1")
            .bind(outcome_id)
            .fetch_one(&self.pool)
            .await?;
        let status: String = outcome_row.try_get("status")?;
        let metadata: Value = outcome_row.try_get("metadata")?;
        let recovery_count = metadata
            .get("recoveryCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        let wi_rows = sqlx::query(
            r#"
            SELECT wi.id, wi.plan_key, wi.title, wi.status, wi.executor_type,
                   (SELECT r.id FROM runs r WHERE r.outcome_work_item_id = wi.id ORDER BY r.created_at DESC LIMIT 1) AS latest_run_id,
                   (SELECT r.status FROM runs r WHERE r.outcome_work_item_id = wi.id ORDER BY r.created_at DESC LIMIT 1) AS latest_run_status,
                   (SELECT r.external_side_effect_state FROM runs r WHERE r.outcome_work_item_id = wi.id ORDER BY r.created_at DESC LIMIT 1) AS side_effect_state,
                   (SELECT COUNT(*)::bigint FROM outcome_outputs oo WHERE oo.work_item_id = wi.id) AS output_count,
                   (SELECT COUNT(*)::bigint FROM outcome_evidence oe WHERE oe.work_item_id = wi.id) AS evidence_count,
                   EXISTS (
                       SELECT 1 FROM outcome_decisions od
                       WHERE od.work_item_id = wi.id AND od.status IN ('open', 'presented')
                   ) AS has_open_decision
            FROM outcome_work_items wi
            WHERE wi.outcome_id = $1
            ORDER BY wi.ordinal ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&self.pool)
        .await?;

        let mut work_items = Vec::with_capacity(wi_rows.len());
        for r in wi_rows {
            let wid: Uuid = r.try_get("id")?;
            let exec_type: String = r.try_get("executor_type")?;
            let wi_status: String = r.try_get("status")?;
            let latest_run_id: Option<Uuid> = r.try_get("latest_run_id")?;
            let latest_run_status: Option<String> = r.try_get("latest_run_status")?;
            let side_effect_state: Option<String> = r.try_get("side_effect_state")?;
            let output_count: i64 = r.try_get("output_count")?;
            let evidence_count: i64 = r.try_get("evidence_count")?;
            let has_open_decision: bool = r.try_get("has_open_decision")?;

            let (route, reason) = if exec_type == "human" {
                (
                    "MANUAL_ACTION".to_owned(),
                    "Requires owner human action receipt".to_owned(),
                )
            } else if exec_type == "remote_delegation" {
                (
                    "UNSUPPORTED".to_owned(),
                    "Remote enterprise delegation is reconciled via Hub events".to_owned(),
                )
            } else if has_open_decision || side_effect_state.as_deref() == Some("pending_verify") {
                (
                    "NEEDS_USER_DECISION".to_owned(),
                    "Open decision or unverified external side effect requires owner input"
                        .to_owned(),
                )
            } else {
                (
                    "ALLOW".to_owned(),
                    format!("Safe to continue/requeue from status '{wi_status}'"),
                )
            };

            work_items.push(WorkItemRecoveryView {
                work_item_id: wid,
                plan_key: r.try_get("plan_key")?,
                title: r.try_get("title")?,
                status: wi_status,
                latest_run_id,
                latest_run_status,
                output_count,
                evidence_count,
                has_open_decision,
                route,
                reason,
            });
        }

        // Only surface mobile push delivery failures with sanitized fixed error codes
        let push_rows = sqlx::query(
            r#"
            SELECT id, topic, attempts, last_error, created_at
            FROM outbox_deliveries
            WHERE entity_id = $1
              AND status = 'failed'
              AND (channel_key LIKE 'push:%' OR channel_key LIKE 'apns:%' OR channel_key LIKE 'fcm:%')
            ORDER BY created_at DESC
            LIMIT 25
            "#,
        )
        .bind(outcome_id.to_string())
        .fetch_all(&self.pool)
        .await?;

        let push_failures: Vec<PushFailureView> = push_rows
            .iter()
            .map(|r| -> Result<PushFailureView, DbError> {
                let raw_err: Option<String> = r.try_get("last_error")?;
                let code = sanitize_push_error_code(raw_err.as_deref());
                Ok(PushFailureView {
                    delivery_id: r.try_get("id")?,
                    topic: r.try_get("topic")?,
                    error_code: code.to_owned(),
                    attempts: r.try_get("attempts")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect::<Result<_, _>>()?;

        Ok(OutcomeRecoveryPage {
            outcome_id,
            status,
            recovery_count,
            reconciled_work_item_ids: reconciled_ids,
            work_items,
            push_failures,
        })
    }

    /// Aggregate delivery efficiency metrics for `GET /api/v0/outcomes/:id/metrics`.
    pub async fn get_outcome_metrics(
        &self,
        outcome_id: Uuid,
    ) -> Result<OutcomeMetricsView, DbError> {
        let o_row =
            sqlx::query("SELECT created_at, accepted_at, metadata FROM outcomes WHERE id = $1")
                .bind(outcome_id)
                .fetch_one(&self.pool)
                .await?;
        let created_at: DateTime<Utc> = o_row.try_get("created_at")?;
        let accepted_at: Option<DateTime<Utc>> = o_row.try_get("accepted_at")?;
        let metadata: Value = o_row.try_get("metadata")?;

        let planning_started_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"
            SELECT MIN(t.created_at)
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.outcome_id = $1 AND th.role = 'planner'
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let approved_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT MIN(approved_at) FROM outcome_contract_revisions WHERE outcome_id = $1 AND approved_at IS NOT NULL",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let first_run_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT MIN(started_at) FROM outcome_work_items WHERE outcome_id = $1 AND started_at IS NOT NULL",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let decision_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_decisions WHERE outcome_id = $1",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let human_receipt_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_human_receipts WHERE outcome_id = $1",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let review_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_reviews WHERE outcome_id = $1",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let rework_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outcome_work_items WHERE outcome_id = $1 AND kind = 'rework'",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let retry_count: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(retry_count), 0)::bigint FROM outcome_work_items WHERE outcome_id = $1",
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        // Traceability: fraction of required criteria in latest approved revision that have >= 1 evidence row
        let req_total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_criteria c
            INNER JOIN outcome_contract_revisions r ON r.id = c.contract_revision_id
            WHERE r.outcome_id = $1 AND r.status = 'approved' AND c.required = true
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let req_traced: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(DISTINCT c.id)::bigint
            FROM outcome_criteria c
            INNER JOIN outcome_contract_revisions r ON r.id = c.contract_revision_id
            INNER JOIN outcome_evidence e ON e.criterion_id = c.id
            WHERE r.outcome_id = $1 AND r.status = 'approved' AND c.required = true
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&self.pool)
        .await?;

        let total_notifs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outbox_deliveries WHERE entity_id = $1",
        )
        .bind(outcome_id.to_string())
        .fetch_one(&self.pool)
        .await?;

        let failed_notifs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM outbox_deliveries WHERE entity_id = $1 AND status = 'failed'",
        )
        .bind(outcome_id.to_string())
        .fetch_one(&self.pool)
        .await?;

        let recovery_count = metadata
            .get("recoveryCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let attention_seconds = metadata
            .get("attentionSeconds")
            .cloned()
            .unwrap_or_else(|| {
                serde_json::json!({
                    "planning": 0,
                    "decision": 0,
                    "review": 0,
                })
            });

        let contract_traceability_rate = if req_total > 0 {
            (req_traced as f64) / (req_total as f64)
        } else {
            1.0
        };
        let ineffective_notification_ratio = if total_notifs > 0 {
            (failed_notifs as f64) / (total_notifs as f64)
        } else {
            0.0
        };

        Ok(OutcomeMetricsView {
            outcome_id,
            created_at,
            planning_started_at,
            approved_at,
            first_run_at,
            accepted_at,
            human_intervention_count: decision_count + human_receipt_count + review_count,
            decision_count,
            review_count,
            rework_count,
            retry_count,
            recovery_count,
            attention_seconds,
            ineffective_notification_ratio,
            contract_traceability_rate,
        })
    }
}

fn sanitize_push_error_code(raw: Option<&str>) -> &'static str {
    let lower = raw.unwrap_or("").to_ascii_lowercase();
    if lower.contains("token") || lower.contains("unregistered") || lower.contains("410") {
        "push_device_token_invalid"
    } else if lower.contains("timeout") {
        "push_provider_timeout"
    } else if lower.contains("auth") || lower.contains("403") || lower.contains("401") {
        "push_provider_auth_failed"
    } else {
        "push_delivery_failed"
    }
}
