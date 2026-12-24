//! Domain 5 repository: 15 PG17 tables for Outcomes, threads, contracts, criteria, work items,
//! human cards/receipts, outputs, evidence, reviews, decisions, auto-accept rules, and assets.

pub mod auto_accept;
pub mod decisions;
pub mod inbox;
pub mod memory_sync;
pub mod recovery;
pub mod reviews;
pub mod revisions;
pub mod threads;
pub mod triage;
pub mod work_items;

use botseat_core::enums::{ContractRevisionStatus, OutcomeKind, WorkItemExecutorType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::OutcomeListCursor;
use botseat_core::models::{
    Asset, LibraryEntry, NewEvent, Outcome, OutcomeContractRevision, OutcomeCriterion,
    OutcomeDecision, OutcomeEvidence, OutcomeWorkItem,
};
use botseat_core::outcome::{
    OutcomeErrors, StandardOutcomeFacts, derive_standard_outcome_status,
    map_internal_outcome_to_public_goal_topic,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;

pub use inbox::{OutcomeInboxItem, OutcomeInboxPage, OutcomeInboxQuery};
pub use recovery::{
    OutcomeMetricsView, OutcomeRecoveryPage, PushFailureView, WorkItemRecoveryView,
};
pub use revisions::OutcomeContractFacts;
pub use work_items::{WorkThreadSummary, WorkTranscriptItem};

// Keep eligibility in sync with derive_work_item_display_state. Missing dependency keys
// also block work, and a completed task from an older revision cannot satisfy a new one.
const HUMAN_WAIT_REASON: &str = r#"
    CASE WHEN wi.status IN ('queued', 'ready', 'pending') THEN
        CASE WHEN wi.scheduled_at > now() THEN 'scheduled'
             WHEN EXISTS (
                 SELECT 1 FROM jsonb_array_elements_text(wi.depends_on) dep(key)
                 WHERE NOT EXISTS (
                     SELECT 1 FROM outcome_work_items prerequisite
                     WHERE prerequisite.contract_revision_id = wi.contract_revision_id
                       AND prerequisite.plan_key = dep.key
                       AND prerequisite.status IN ('completed', 'accepted')
                 )
             ) THEN 'waiting_dependency'
        END
        WHEN wi.status IN ('in_progress', 'paused') THEN NULL
        WHEN wi.status IN ('submitted', 'review_pending') AND EXISTS (
            SELECT 1 FROM outcome_human_receipts receipt
            WHERE receipt.work_item_id = wi.id AND receipt.status = 'submitted'
        ) THEN NULL
        -- Returned work must be restarted before it can take another receipt.
        ELSE 'inactive'
    END
"#;

// Evaluate readiness before filtering and pagination. A scheduled start can pass without
// a write, and existing records can still have the old unconditional pending status.
fn visible_outcomes_sql() -> String {
    format!(
        r#"
        SELECT o.id, o.owner_id, o.owner_user_id, o.enterprise_id, o.kind,
               CASE WHEN work.actionable_human_count > 0 THEN 'human_action_pending'
                    WHEN work.actionable_human_count = 0 THEN 'running'
                    ELSE o.status END AS status,
               o.urgency, o.executor, o.lead_bot_id, o.channel_id, o.title, o.summary,
               o.revision, o.current_contract_revision, o.due_at, o.accepted_at,
               o.brief_cache, o.metadata, o.created_at, o.updated_at, o.archived_at,
               work.next_start, work.actionable_human_count
        FROM outcomes o
        LEFT JOIN LATERAL (
            SELECT CASE WHEN count(*) > 0 THEN count(*) FILTER (
                       WHERE w.executor_type = 'human' AND w.wait_reason IS NULL
                   ) END AS actionable_human_count,
                   CASE WHEN bool_and(w.wait_reason IS NOT DISTINCT FROM 'scheduled')
                        THEN min(w.scheduled_at) END AS next_start
            FROM (
                SELECT wi.executor_type, wi.scheduled_at,
                       CASE WHEN wi.executor_type = 'human' THEN {HUMAN_WAIT_REASON} END AS wait_reason
                FROM outcome_work_items wi
                JOIN outcome_contract_revisions r ON r.id = wi.contract_revision_id
                WHERE o.kind = 'standard' AND o.status IN ('running', 'human_action_pending')
                  AND wi.outcome_id = o.id AND r.revision = o.current_contract_revision
                  AND r.status = 'approved'
                  AND wi.status NOT IN ('completed', 'accepted', 'cancelled')
            ) w
        ) work ON true
    "#
    )
}

/// Filter parameters for `GET /api/v0/outcomes`.
#[derive(Debug, Clone, Default)]
pub struct OutcomeListFilter {
    pub owner_id: String,
    pub kinds: Vec<OutcomeKind>,
    pub statuses: Vec<String>,
    pub view: Option<String>,
    pub tags: Vec<String>,
    pub bot_id: Option<Uuid>,
    pub query: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub include_archived: bool,
    pub cursor: Option<OutcomeListCursor>,
    pub limit: i64,
}

/// Paginated list result for Outcomes.
#[derive(Debug, Clone)]
pub struct OutcomeListPage {
    pub items: Vec<Outcome>,
    pub next_cursor: Option<String>,
}

/// Event emission context for structured internal `outcome.*` + public `goal.*` projection.
#[derive(Debug, Clone)]
pub struct OutcomeEventMeta<'a> {
    pub internal_topic: &'a str,
    pub outcome_id: Uuid,
    pub contract_revision: Option<i32>,
    pub work_item_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub actor_id: &'a str,
    pub correlation_id: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct OutcomeRepo {
    pool: PgPool,
}

impl OutcomeRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Acquire transaction-scoped advisory lock on an Outcome (`design.md` §2.3.1).
    /// Always acquire outcome lock BEFORE work-item locks to guarantee deadlock freedom.
    pub async fn lock_outcome_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
    ) -> Result<(), DbError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('outcome:' || $1::text))")
            .bind(outcome_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Acquire transaction-scoped advisory locks on execution Bots in strictly ascending UUID order
    /// to serialize cross-Outcome per-Bot execution capacity checks (`MAX_CONCURRENT_WORK_ITEMS_PER_BOT = 2`).
    pub async fn lock_bots_for_execution_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        bot_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut sorted: Vec<Uuid> = bot_ids.to_vec();
        sorted.sort();
        sorted.dedup();
        for bid in sorted {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext('outcome-bot-exec:' || $1::text))")
                .bind(bid)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    /// Acquire transaction-scoped advisory locks on work items in strictly ascending UUID order.
    pub async fn lock_work_items_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut sorted: Vec<Uuid> = work_item_ids.to_vec();
        sorted.sort();
        sorted.dedup();
        for wid in sorted {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext('outcome-work-item:' || $1::text))")
                .bind(wid)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    /// Lock and verify existence of referenced `assets` rows in ascending SHA-256 order,
    /// preventing concurrent GC while incrementing `ref_count`.
    pub async fn lock_and_retain_assets_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        sha256s: &[String],
    ) -> Result<(), DbError> {
        let mut sorted: Vec<String> = sha256s.to_vec();
        sorted.sort();
        sorted.dedup();
        for sha in sorted {
            let found: Option<String> = sqlx::query_scalar(
                r#"
                UPDATE assets
                SET ref_count = ref_count + 1,
                    last_accessed_at = now()
                WHERE sha256 = $1
                RETURNING sha256
                "#,
            )
            .bind(&sha)
            .fetch_optional(&mut **tx)
            .await?;
            if found.is_none() {
                return Err(DbError::Core(OutcomeErrors::receipt_asset_not_found(&sha)));
            }
        }
        Ok(())
    }

    /// Emit a canonical internal `outcome.*` domain event AND its projected public `goal.*` event
    /// at the tail of an existing transaction (commit-ordered via `EventLogRepo::append_in_tx`).
    pub async fn emit_outcome_event_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        meta: &OutcomeEventMeta<'_>,
    ) -> Result<(), DbError> {
        let event_id = new_uuid_v7();
        let occurred_at = Utc::now().to_rfc3339();
        let envelope = json!({
            "eventId": event_id,
            "eventType": meta.internal_topic,
            "schemaVersion": 1,
            "occurredAt": occurred_at,
            "outcomeId": meta.outcome_id,
            "contractRevision": meta.contract_revision,
            "workItemId": meta.work_item_id,
            "runId": meta.run_id,
            "actorId": meta.actor_id,
            "correlationId": meta.correlation_id.unwrap_or(&event_id.to_string()),
            "idempotencyKey": meta.idempotency_key,
            "payload": meta.payload,
        });

        EventLogRepo::append_in_tx(
            tx,
            &NewEvent {
                topic: meta.internal_topic.to_owned(),
                entity_id: Some(meta.outcome_id.to_string()),
                payload: envelope,
            },
        )
        .await?;

        if let Some(public_topic) = map_internal_outcome_to_public_goal_topic(meta.internal_topic) {
            let public_summary = project_public_goal_payload(&meta.payload);
            let public_payload = json!({
                "outcomeId": meta.outcome_id,
                "goalId": meta.outcome_id,
                "contractRevision": meta.contract_revision,
                "workItemId": meta.work_item_id,
                "occurredAt": occurred_at,
                "summary": public_summary,
            });
            EventLogRepo::append_in_tx(
                tx,
                &NewEvent {
                    topic: public_topic.to_owned(),
                    entity_id: Some(meta.outcome_id.to_string()),
                    payload: public_payload,
                },
            )
            .await?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Existing baseline methods (kept 100% compatible with Spec 002 tests)
    // ------------------------------------------------------------------------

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
        let mut tx = self.pool.begin().await?;
        Self::insert_outcome_in_tx(&mut tx, o).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_outcome_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        o: &Outcome,
    ) -> Result<(), DbError> {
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
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn get_outcome(&self, outcome_id: Uuid) -> Result<Option<Outcome>, DbError> {
        let sql = format!(
            "SELECT * FROM ({}) visible WHERE id = $1",
            visible_outcomes_sql()
        );
        let row = sqlx::query(&sql)
            .bind(outcome_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_outcome).transpose()
    }

    pub async fn get_outcome_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
    ) -> Result<Option<Outcome>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                   lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                   due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
            FROM outcomes
            WHERE id = $1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_outcome).transpose()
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

        rows.iter().map(row_to_outcome).collect()
    }

    /// Filtered cursor-paginated listing for `GET /api/v0/outcomes` (`FP-038` Req 1.5).
    pub async fn list_outcomes_filtered(
        &self,
        filter: &OutcomeListFilter,
    ) -> Result<OutcomeListPage, DbError> {
        let limit = filter.limit.clamp(1, 100);
        let kinds: Vec<String> = filter.kinds.iter().map(|k| k.as_str().to_owned()).collect();

        let (view_statuses, view_archived_only) = match filter.view.as_deref() {
            Some("needs_me") => (
                vec![
                    "pending_approval".to_owned(),
                    "decision_pending".to_owned(),
                    "human_action_pending".to_owned(),
                    "review_pending".to_owned(),
                    "failed".to_owned(),
                ],
                false,
            ),
            Some("suggestions") => (vec!["suggested".to_owned()], false),
            Some("history") => (
                vec![
                    "accepted".to_owned(),
                    "cancelled".to_owned(),
                    "archived".to_owned(),
                ],
                true,
            ),
            _ => (Vec::new(), false),
        };

        let cursor_ts = filter.cursor.as_ref().map(|c| c.updated_at);
        let cursor_id = filter.cursor.as_ref().map(|c| c.id);
        let query_pattern = filter
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|q| format!("%{}%", q.to_lowercase()));

        let sql = format!(
            r#"
            SELECT * FROM ({}) outcomes
            WHERE owner_id = $1
              AND (cardinality($2::text[]) = 0 OR kind = ANY($2))
              AND (cardinality($3::text[]) = 0 OR status = ANY($3))
              AND (
                  cardinality($4::text[]) = 0
                  OR status = ANY($4)
                  -- A newer proposal awaiting approval also needs the owner, even while
                  -- work from the previously approved revision is still running.
                  OR (
                      $15::boolean = true
                      AND status NOT IN ('cancelled', 'accepted', 'archived')
                      AND EXISTS (
                          SELECT 1
                          FROM outcome_contract_revisions r
                          WHERE r.outcome_id = outcomes.id
                            AND r.status = 'pending_approval'
                            AND NOT EXISTS (
                                SELECT 1
                                FROM outcome_contract_revisions newer
                                WHERE newer.outcome_id = outcomes.id
                                  AND newer.revision > r.revision
                            )
                      )
                  )
              )
              AND ($5::boolean = true OR $6::boolean = true OR archived_at IS NULL)
              AND ($7::uuid IS NULL OR lead_bot_id = $7)
              AND ($8::text IS NULL OR LOWER(title) LIKE $8 OR LOWER(COALESCE(summary, '')) LIKE $8)
              AND ($9::timestamptz IS NULL OR updated_at >= $9)
              AND ($10::timestamptz IS NULL OR updated_at <= $10)
              AND (
                  cardinality($11::text[]) = 0
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements_text(COALESCE(metadata->'tags', '[]'::jsonb)) AS t(tag)
                      WHERE t.tag = ANY($11)
                  )
              )
              AND (
                  $12::timestamptz IS NULL
                  OR (updated_at < $12 OR (updated_at = $12 AND id < $13))
              )
            ORDER BY updated_at DESC, id DESC
            LIMIT $14
            "#,
            visible_outcomes_sql(),
        );
        let rows = sqlx::query(&sql)
            .bind(&filter.owner_id)
            .bind(&kinds)
            .bind(&filter.statuses)
            .bind(&view_statuses)
            .bind(filter.include_archived)
            .bind(view_archived_only)
            .bind(filter.bot_id)
            .bind(&query_pattern)
            .bind(filter.from)
            .bind(filter.to)
            .bind(&filter.tags)
            .bind(cursor_ts)
            .bind(cursor_id)
            .bind(limit + 1)
            .bind(filter.view.as_deref() == Some("needs_me"))
            .fetch_all(&self.pool)
            .await?;

        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut item = row_to_outcome(row)?;
            if let Some(count) = row.try_get::<Option<i64>, _>("actionable_human_count")? {
                item.metadata["actionableHumanCount"] = json!(count);
            }
            // Only list summaries need the upcoming human start. Never persist it as a due date.
            if item.status == "running"
                && let Some(start) = row.try_get::<Option<DateTime<Utc>>, _>("next_start")?
            {
                item.metadata["scheduledAt"] = json!(start);
            }
            items.push(item);
        }
        let next_cursor = if items.len() as i64 > limit {
            items.truncate(limit as usize);
            items.last().map(|last| {
                OutcomeListCursor {
                    updated_at: last.updated_at,
                    id: last.id,
                }
                .encode()
            })
        } else {
            None
        };

        Ok(OutcomeListPage { items, next_cursor })
    }

    /// Update an Outcome row in-place inside a transaction with optimistic revision check.
    pub async fn save_outcome_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        o: &Outcome,
        expected_revision: Option<i32>,
    ) -> Result<Outcome, DbError> {
        if let Some(expected) = expected_revision {
            let current_rev: i32 =
                sqlx::query_scalar("SELECT revision FROM outcomes WHERE id = $1")
                    .bind(o.id)
                    .fetch_optional(&mut **tx)
                    .await?
                    .ok_or_else(|| DbError::Core(OutcomeErrors::outcome_not_found()))?;
            if current_rev != expected {
                return Err(DbError::Core(OutcomeErrors::outcome_revision_conflict(
                    expected,
                    current_rev,
                )));
            }
        }

        let row = sqlx::query(
            r#"
            UPDATE outcomes
            SET kind = $2,
                status = $3,
                urgency = $4,
                executor = $5,
                lead_bot_id = $6,
                channel_id = $7,
                title = $8,
                summary = $9,
                revision = revision + 1,
                current_contract_revision = $10,
                due_at = $11,
                accepted_at = $12,
                brief_cache = $13,
                metadata = $14,
                archived_at = $15,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                      lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                      due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(o.id)
        .bind(o.kind.as_str())
        .bind(&o.status)
        .bind(&o.urgency)
        .bind(&o.executor)
        .bind(o.lead_bot_id)
        .bind(o.channel_id)
        .bind(&o.title)
        .bind(&o.summary)
        .bind(o.current_contract_revision)
        .bind(o.due_at)
        .bind(o.accepted_at)
        .bind(&o.brief_cache)
        .bind(&o.metadata)
        .bind(o.archived_at)
        .fetch_one(&mut **tx)
        .await?;

        row_to_outcome(&row)
    }

    /// Recompute and persist the authoritative derived status of a `standard` Outcome
    /// inside an already-locked transaction (`design.md` §4.2.1).
    pub async fn recompute_standard_outcome_status_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        actor_id: &str,
    ) -> Result<Outcome, DbError> {
        let Some(outcome) = Self::get_outcome_in_tx(tx, outcome_id).await? else {
            return Err(DbError::Core(OutcomeErrors::outcome_not_found()));
        };
        if outcome.kind == OutcomeKind::ScheduledOnce {
            if matches!(
                outcome.status.as_str(),
                "cancelled" | "completed" | "failed"
            ) {
                return Ok(outcome);
            }
            let approved_rev_id: Option<Uuid> = sqlx::query_scalar(
                r#"
                SELECT id
                FROM outcome_contract_revisions
                WHERE outcome_id = $1 AND status = 'approved'
                ORDER BY revision DESC
                LIMIT 1
                "#,
            )
            .bind(outcome_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(rev_id) = approved_rev_id else {
                return Ok(outcome);
            };
            let statuses: Vec<String> = sqlx::query_scalar(
                "SELECT status FROM outcome_work_items WHERE contract_revision_id = $1",
            )
            .bind(rev_id)
            .fetch_all(&mut **tx)
            .await?;
            let active: Vec<&str> = statuses
                .iter()
                .map(String::as_str)
                .filter(|s| *s != "cancelled")
                .collect();
            if active.is_empty() {
                return Ok(outcome);
            }
            let next_status = if active.iter().all(|s| *s == "completed") {
                "completed"
            } else if active.contains(&"failed")
                && !active.iter().any(|s| matches!(*s, "queued" | "running"))
            {
                "failed"
            } else {
                return Ok(outcome);
            };
            if next_status == outcome.status {
                return Ok(outcome);
            }
            let prev_status = outcome.status.clone();
            let row = sqlx::query(
                r#"
                UPDATE outcomes
                SET status = $2, updated_at = now()
                WHERE id = $1
                RETURNING id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                          lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                          due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
                "#,
            )
            .bind(outcome_id)
            .bind(next_status)
            .fetch_one(&mut **tx)
            .await?;
            let updated = row_to_outcome(&row)?;
            Self::emit_outcome_event_in_tx(
                tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                    outcome_id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "previousStatus": prev_status,
                        "status": next_status,
                    }),
                },
            )
            .await?;
            return Ok(updated);
        }
        if outcome.kind != OutcomeKind::Standard {
            return Ok(outcome);
        }

        let active_decisions: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_decisions
            WHERE outcome_id = $1
              AND status IN ('open', 'presented')
              AND (expires_at IS NULL OR expires_at > now())
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&mut **tx)
        .await?;

        let latest_contract_row = sqlx::query(
            r#"
            SELECT id, status
            FROM outcome_contract_revisions
            WHERE outcome_id = $1
            ORDER BY revision DESC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&mut **tx)
        .await?;

        let latest_contract_status: Option<ContractRevisionStatus> = match &latest_contract_row {
            Some(r) => Some(r.try_get::<String, _>("status")?.parse()?),
            None => None,
        };

        let approved_rev_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT id
            FROM outcome_contract_revisions
            WHERE outcome_id = $1 AND status = 'approved'
            ORDER BY revision DESC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .fetch_optional(&mut **tx)
        .await?;

        let work_items = if let Some(rev_id) = approved_rev_id {
            sqlx::query(&format!(
                "SELECT wi.executor_type, wi.status,
                        (wi.executor_type = 'human' AND ({HUMAN_WAIT_REASON}) IS NOT NULL) AS waiting
                 FROM outcome_work_items wi WHERE wi.contract_revision_id = $1",
            ))
            .bind(rev_id)
            .fetch_all(&mut **tx)
            .await?
        } else {
            Vec::new()
        };

        let mut actionable_human = 0u32;
        let mut total_items = 0u32;
        let mut completed_items = 0u32;
        let mut failed_items = 0u32;
        let mut active_items = 0u32;

        for row in work_items {
            let exec_type: WorkItemExecutorType =
                row.try_get::<String, _>("executor_type")?.parse()?;
            let st: String = row.try_get("status")?;
            total_items += 1;
            if exec_type == WorkItemExecutorType::Human {
                match st.as_str() {
                    "accepted" => completed_items += 1,
                    "cancelled" => {}
                    // Waiting work still prevents final acceptance.
                    _ if row.try_get::<bool, _>("waiting")? => active_items += 1,
                    _ => actionable_human += 1,
                }
            } else {
                match st.as_str() {
                    "completed" => completed_items += 1,
                    "failed" => failed_items += 1,
                    "cancelled" => {}
                    _ => active_items += 1,
                }
            }
        }

        let active_planning_turns: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.outcome_id = $1
              AND th.role = 'planner'
              AND t.status IN ('queued', 'running')
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&mut **tx)
        .await?;

        let active_replan_turns: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.outcome_id = $1
              AND th.role = 'planner'
              AND t.purpose = 'replan'
              AND t.status IN ('queued', 'running')
            "#,
        )
        .bind(outcome_id)
        .fetch_one(&mut **tx)
        .await?;

        let facts = StandardOutcomeFacts {
            is_cancelled: outcome.status == "cancelled",
            is_accepted: outcome.accepted_at.is_some() || outcome.status == "accepted",
            is_paused: outcome.status == "paused",
            active_decisions: active_decisions as u32,
            unfinished_human_items: actionable_human,
            total_work_items: total_items,
            completed_work_items: completed_items,
            failed_work_items: failed_items,
            active_work_items: active_items,
            has_active_replan: active_replan_turns > 0,
            has_active_planning_turn: active_planning_turns > 0,
            latest_contract_status,
        };

        let next_status = derive_standard_outcome_status(&facts);
        if next_status == outcome.status {
            return Ok(outcome);
        }

        let prev_status = outcome.status.clone();
        let row = sqlx::query(
            r#"
            UPDATE outcomes
            SET status = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, owner_user_id, enterprise_id, kind, status, urgency, executor,
                      lead_bot_id, channel_id, title, summary, revision, current_contract_revision,
                      due_at, accepted_at, brief_cache, metadata, created_at, updated_at, archived_at
            "#,
        )
        .bind(outcome_id)
        .bind(next_status)
        .fetch_one(&mut **tx)
        .await?;
        let updated = row_to_outcome(&row)?;

        Self::emit_outcome_event_in_tx(
            tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                outcome_id,
                contract_revision: Some(updated.current_contract_revision),
                work_item_id: None,
                run_id: None,
                actor_id,
                correlation_id: None,
                idempotency_key: None,
                payload: json!({
                    "previousStatus": prev_status,
                    "status": next_status,
                }),
            },
        )
        .await?;

        if next_status == "review_pending" && prev_status != "review_pending" {
            Self::emit_outcome_event_in_tx(
                tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_REVIEW_REQUIRED,
                    outcome_id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({ "status": "review_pending" }),
                },
            )
            .await?;
        }

        Ok(updated)
    }

    pub async fn insert_contract_revision(
        &self,
        rev: &OutcomeContractRevision,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        Self::insert_contract_revision_in_tx(&mut tx, rev).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_criterion(&self, c: &OutcomeCriterion) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        Self::insert_criterion_in_tx(&mut tx, c).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_work_item(&self, item: &OutcomeWorkItem) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        Self::insert_work_item_in_tx(&mut tx, item).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_evidence(&self, ev: &OutcomeEvidence) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        Self::insert_evidence_in_tx(&mut tx, ev).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_decision(&self, d: &OutcomeDecision) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        Self::insert_decision_in_tx(&mut tx, d).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_library_entry(&self, entry: &LibraryEntry) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO library_entries (
                id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                asset_sha256, file_name, mime_type, pinned, last_opened_at,
                system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                archived_at, archive_purge_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9,
                $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19,
                $20, $21, $22, $23
            )
            "#,
        )
        .bind(entry.id)
        .bind(&entry.owner_id)
        .bind(entry.bot_id)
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
        .bind(entry.trash_purge_at)
        .bind(entry.archived_at)
        .bind(entry.archive_purge_at)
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
        decisions::list_decisions_for_outcome(&self.pool, outcome_id).await
    }
}

/// Strict allowlist projection for public `goal.*` event payloads (P2-7):
/// never forwards raw internal `outcome.*` payloads (such as internal notes, secrets, or actor details).
fn project_public_goal_payload(internal_payload: &Value) -> Value {
    const PUBLIC_ALLOWLIST_KEYS: &[&str] = &[
        "kind",
        "status",
        "previousStatus",
        "progress",
        "stage",
        "revision",
        "decisionId",
        "reasonCode",
        "resolutionEffect",
        "humanWorkItemId",
        "dueAt",
        "scheduledAt",
        "acceptedAt",
        "triageCompleted",
        "deferred",
        "resumeAt",
        "recoveryCount",
        "verdict",
        "closedTracked",
        "statusReason",
    ];
    let mut out = serde_json::Map::new();
    if let Some(obj) = internal_payload.as_object() {
        for &key in PUBLIC_ALLOWLIST_KEYS {
            if let Some(val) = obj.get(key) {
                out.insert(key.to_owned(), val.clone());
            }
        }
    }
    Value::Object(out)
}

pub(crate) fn row_to_outcome(r: &sqlx::postgres::PgRow) -> Result<Outcome, DbError> {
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
}
