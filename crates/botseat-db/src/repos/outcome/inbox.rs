//! Zero-copy single bounded SQL `UNION ALL` projection for Outcome Inbox (`FP-040`).
//!
//! Strictly omits the `enterprise_delegations` branch when `enterprise_id IS NULL` (personal space).

use botseat_core::library::OutcomeInboxCursor;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::{HUMAN_WAIT_REASON, OutcomeRepo};

/// Query parameters for `GET /api/v0/outcome-inbox` and `GET /api/v0/outcomes/:id/inbox`.
#[derive(Debug, Clone)]
pub struct OutcomeInboxQuery {
    pub owner_id: String,
    pub enterprise_id: Option<String>,
    pub outcome_id: Option<Uuid>,
    /// `pending` | `completed` | `all`
    pub status: String,
    pub category: Option<String>,
    pub cursor: Option<OutcomeInboxCursor>,
    pub limit: i64,
}

/// Projected inbox item matching `OutcomeInboxItemView` (`design.md` §3.2.2).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeInboxItem {
    pub id: String,
    pub outcome_id: Uuid,
    pub contract_revision: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub criterion_ids: Option<Vec<Uuid>>,
    pub category: String,
    pub priority: i32,
    pub completed: String,
    pub problem: String,
    pub next: String,
    pub requires_action: bool,
    pub available_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub read: bool,
}

/// Paginated inbox response.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeInboxPage {
    pub items: Vec<OutcomeInboxItem>,
    pub next_cursor: Option<String>,
    pub snapshot_at: DateTime<Utc>,
}

impl OutcomeRepo {
    /// Execute the single bounded SQL `UNION ALL` projection over live fact tables with stable
    /// snapshot cursor pagination (`priority DESC, available_at DESC, id DESC`).
    pub async fn query_outcome_inbox(
        &self,
        query: &OutcomeInboxQuery,
    ) -> Result<OutcomeInboxPage, DbError> {
        let limit = query.limit.clamp(1, 100);
        let snapshot_at = query
            .cursor
            .as_ref()
            .map(|c| c.snapshot_at)
            .unwrap_or_else(Utc::now);

        let include_pending = query.status == "pending" || query.status == "all";
        let include_completed = query.status == "completed" || query.status == "all";

        // Assemble single SQL query; completely omit enterprise_delegations branch in personal space
        // per design.md §8.2 so personal queries do zero extra table scans.
        let enterprise_union = if query.enterprise_id.is_some() {
            r#"
            UNION ALL
            SELECT
                (CASE WHEN ed.status IN ('delivered', 'delivery_pending')
                      THEN 'delegation_delivery_pending:'
                      ELSE 'delegation_pending:' END || ed.id::text) AS item_id,
                COALESCE(ed.outcome_id, ed.id) AS outcome_id,
                0::int AS contract_revision,
                NULL::uuid AS decision_id,
                ed.work_item_id AS work_item_id,
                CASE WHEN ed.status IN ('delivered', 'delivery_pending')
                     THEN 'delegation_delivery_pending'
                     ELSE 'delegation_pending' END AS category,
                CASE WHEN ed.status = 'verification_required' THEN 4
                     WHEN ed.status IN ('delivered', 'delivery_pending') THEN 2
                     ELSE 3 END AS priority,
                COALESCE(ed.payload->>'completedSummary', 'Enterprise delegation received') AS completed_text,
                COALESCE(ed.payload->>'problemSummary', 'Requires employee response') AS problem_text,
                COALESCE(ed.payload->>'nextStepSummary', 'Review delegation details') AS next_text,
                true AS requires_action,
                ed.updated_at AS available_at,
                ed.created_at AS created_at,
                false AS is_read
            FROM enterprise_delegations ed
            WHERE $6::boolean = true
              AND ed.enterprise_id = $11
              AND (ed.recipient_user_id = $1 OR ed.sender_user_id = $1)
              AND ed.status IN ('pending', 'delivered', 'delivery_pending', 'verification_required')
              AND ($2::uuid IS NULL OR ed.outcome_id = $2)
              AND ed.updated_at <= $3
            "#
        } else {
            ""
        };

        let sql = format!(
            r#"
            WITH inbox_union AS (
                -- 1. Open / presented decisions (priority 4 for external_result_unknown, else 3)
                SELECT
                    ('decision_pending:' || d.id::text) AS item_id,
                    d.outcome_id,
                    o.current_contract_revision AS contract_revision,
                    d.id AS decision_id,
                    d.work_item_id,
                    'decision_pending'::text AS category,
                    CASE WHEN d.reason_code = 'external_result_unknown' THEN 4 ELSE 3 END AS priority,
                    COALESCE(d.completed_summary, o.title) AS completed_text,
                    COALESCE(d.problem_summary, d.reason_code) AS problem_text,
                    COALESCE(d.next_step_summary, 'Choose an option to continue') AS next_text,
                    true AS requires_action,
                    d.created_at AS available_at,
                    d.created_at AS created_at,
                    (d.status = 'presented') AS is_read
                FROM outcome_decisions d
                INNER JOIN outcomes o ON o.id = d.outcome_id
                WHERE $6::boolean = true
                  AND o.owner_id = $1
                  AND o.archived_at IS NULL
                  AND d.status IN ('open', 'presented')
                  AND (d.expires_at IS NULL OR d.expires_at > $3)
                  AND ($2::uuid IS NULL OR d.outcome_id = $2)
                  AND d.created_at <= $3

                UNION ALL

                -- 2. Pending human action cards (priority 2)
                SELECT
                    ('human_action_pending:' || wi.id::text) AS item_id,
                    wi.outcome_id,
                    o.current_contract_revision AS contract_revision,
                    NULL::uuid AS decision_id,
                    wi.id AS work_item_id,
                    'human_action_pending'::text AS category,
                    2 AS priority,
                    o.title AS completed_text,
                    COALESCE(hc.purpose, wi.title) AS problem_text,
                    'Complete human action and submit receipt'::text AS next_text,
                    true AS requires_action,
                    wi.updated_at AS available_at,
                    wi.created_at AS created_at,
                    (wi.status IN ('in_progress', 'paused', 'submitted')) AS is_read
                FROM outcome_work_items wi
                INNER JOIN outcomes o ON o.id = wi.outcome_id
                LEFT JOIN outcome_human_action_cards hc ON hc.work_item_id = wi.id
                WHERE $6::boolean = true
                  AND o.owner_id = $1
                  AND o.archived_at IS NULL
                  AND wi.executor_type = 'human'
                  AND wi.status NOT IN ('accepted', 'cancelled')
                  AND ({HUMAN_WAIT_REASON}) IS NULL
                  AND EXISTS (
                      SELECT 1 FROM outcome_contract_revisions r
                      WHERE r.id = wi.contract_revision_id AND r.status = 'approved'
                        AND r.revision = o.current_contract_revision
                  )
                  AND ($2::uuid IS NULL OR wi.outcome_id = $2)
                  AND wi.updated_at <= $3

                UNION ALL

                -- 3. Outcomes awaiting final owner acceptance (priority 1)
                SELECT
                    ('acceptance_pending:' || o.id::text) AS item_id,
                    o.id AS outcome_id,
                    o.current_contract_revision AS contract_revision,
                    NULL::uuid AS decision_id,
                    NULL::uuid AS work_item_id,
                    'acceptance_pending'::text AS category,
                    1 AS priority,
                    o.title AS completed_text,
                    COALESCE(o.summary, 'All deliverables finished and ready for review') AS problem_text,
                    'Review evidence and accept or request rework'::text AS next_text,
                    true AS requires_action,
                    o.updated_at AS available_at,
                    o.created_at AS created_at,
                    false AS is_read
                FROM outcomes o
                WHERE $6::boolean = true
                  AND o.owner_id = $1
                  AND o.archived_at IS NULL
                  AND o.status = 'review_pending'
                  AND ($2::uuid IS NULL OR o.id = $2)
                  AND o.updated_at <= $3

                UNION ALL

                -- 4. Completed / accepted outcomes (priority 0)
                SELECT
                    ('completed:' || o.id::text) AS item_id,
                    o.id AS outcome_id,
                    o.current_contract_revision AS contract_revision,
                    NULL::uuid AS decision_id,
                    NULL::uuid AS work_item_id,
                    'completed'::text AS category,
                    0 AS priority,
                    o.title AS completed_text,
                    COALESCE(o.summary, 'Accepted') AS problem_text,
                    'Archived in delivery history'::text AS next_text,
                    false AS requires_action,
                    o.accepted_at AS available_at,
                    o.created_at AS created_at,
                    true AS is_read
                FROM outcomes o
                WHERE $7::boolean = true
                  AND o.owner_id = $1
                  AND o.accepted_at IS NOT NULL
                  AND ($2::uuid IS NULL OR o.id = $2)
                  AND o.accepted_at <= $3
                {enterprise_union}
            )
            SELECT item_id, outcome_id, contract_revision, decision_id, work_item_id,
                   category, priority, completed_text, problem_text, next_text,
                   requires_action, available_at, created_at, is_read
            FROM inbox_union
            WHERE ($4::text IS NULL OR category = $4)
              AND (
                  $8::int IS NULL
                  OR priority < $8
                  OR (priority = $8 AND available_at < $9)
                  OR (priority = $8 AND available_at = $9 AND item_id < $10)
              )
            ORDER BY priority DESC, available_at DESC, item_id DESC
            LIMIT $5
            "#
        );

        let cur_prio = query.cursor.as_ref().map(|c| c.priority);
        let cur_avail = query.cursor.as_ref().map(|c| c.available_at);
        let cur_id = query.cursor.as_ref().map(|c| c.id.clone());

        let mut q = sqlx::query(&sql)
            .bind(&query.owner_id)
            .bind(query.outcome_id)
            .bind(snapshot_at)
            .bind(&query.category)
            .bind(limit + 1)
            .bind(include_pending)
            .bind(include_completed)
            .bind(cur_prio)
            .bind(cur_avail)
            .bind(&cur_id);

        if let Some(ent_id) = &query.enterprise_id {
            q = q.bind(ent_id);
        }

        let rows = q.fetch_all(&self.pool).await?;

        let mut items: Vec<OutcomeInboxItem> = rows
            .iter()
            .map(|r| -> Result<OutcomeInboxItem, DbError> {
                Ok(OutcomeInboxItem {
                    id: r.try_get("item_id")?,
                    outcome_id: r.try_get("outcome_id")?,
                    contract_revision: r.try_get("contract_revision")?,
                    decision_id: r.try_get("decision_id")?,
                    work_item_id: r.try_get("work_item_id")?,
                    criterion_ids: None,
                    category: r.try_get("category")?,
                    priority: r.try_get("priority")?,
                    completed: r.try_get("completed_text")?,
                    problem: r.try_get("problem_text")?,
                    next: r.try_get("next_text")?,
                    requires_action: r.try_get("requires_action")?,
                    available_at: r.try_get("available_at")?,
                    created_at: r.try_get("created_at")?,
                    read: r.try_get("is_read")?,
                })
            })
            .collect::<Result<_, _>>()?;

        let next_cursor = if items.len() as i64 > limit {
            items.truncate(limit as usize);
            match items.last() {
                Some(last) => Some(
                    OutcomeInboxCursor {
                        priority: last.priority,
                        available_at: last.available_at,
                        id: last.id.clone(),
                        snapshot_at,
                    }
                    .encode()
                    .map_err(DbError::Core)?,
                ),
                None => None,
            }
        } else {
            None
        };

        // Enrich `acceptance_pending` entries with their current revision criterion IDs
        for item in &mut items {
            if item.category == "acceptance_pending" {
                let cids: Vec<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT c.id
                    FROM outcome_criteria c
                    INNER JOIN outcome_contract_revisions cr ON cr.id = c.contract_revision_id
                    WHERE cr.outcome_id = $1 AND cr.revision = $2
                    ORDER BY c.ordinal ASC
                    "#,
                )
                .bind(item.outcome_id)
                .bind(item.contract_revision)
                .fetch_all(&self.pool)
                .await?;
                item.criterion_ids = Some(cids);
            }
        }

        Ok(OutcomeInboxPage {
            items,
            next_cursor,
            snapshot_at,
        })
    }
}
