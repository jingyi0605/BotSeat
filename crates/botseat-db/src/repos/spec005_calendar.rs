//! Spec 005 Unified Schedule Aggregation, ICS Feeds (`calendar_feeds`),
//! CalDAV Sync Accounts (`calendar_sync_accounts`), PG17 IANA Timezone Conversion,
//! and Transactional CalDAV Bidirectional Write-Back (`FP-037`).

use std::collections::BTreeSet;

use botseat_core::calendar::{
    CalDavWriteBackCommand, TimeItem, TimeItemKind, compute_resource_etag,
    render_single_component_ics, stable_ical_uid,
};
use botseat_core::enums::SettingsNamespace;
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{CalendarFeed, CalendarSyncAccount, NewEvent};
use botseat_core::routine::CronSchedule;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tracing::warn;
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::repos::IdentityRepo;

pub const MAX_CALDAV_SYNC_ACCOUNTS_PER_OWNER: i64 = 20;

/// Transactional precondition parameters verified AFTER acquiring `FOR UPDATE` row locks (`P1-4`).
#[derive(Debug, Clone)]
pub struct CalDavWriteBackPrecondition {
    pub if_match: Option<String>,
    pub is_tasks: bool,
    pub include_links: bool,
    pub target_item_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScheduleFilter {
    pub owner_id: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub kinds: Option<BTreeSet<TimeItemKind>>,
    pub bot_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub mine_only: bool,
    pub include_overdue: bool,
    pub for_external_export: bool,
}

#[derive(Debug, Clone)]
pub struct Spec005CalendarRepo {
    pool: PgPool,
}

impl Spec005CalendarRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ------------------------------------------------------------------------
    // PG17 Native IANA Timezone Helpers (exact DST without external tzdata crate)
    // ------------------------------------------------------------------------

    pub async fn effective_owner_time_zone(&self) -> Result<String, DbError> {
        let repo = IdentityRepo::new(self.pool.clone());
        let setting = repo.get_setting(SettingsNamespace::UserTimeZone).await?;
        let val = setting.as_ref().map(|s| &s.value);
        let tz = val
            .and_then(|v| v.get("overrideTimeZone").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                val.and_then(|v| v.get("detectedTimeZone").and_then(Value::as_str))
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or("UTC");
        Ok(tz.to_owned())
    }

    pub async fn validate_iana_timezone(&self, tz: &str) -> Result<bool, DbError> {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name = $1)")
                .bind(tz.trim())
                .fetch_one(&self.pool)
                .await?;
        Ok(exists)
    }

    /// Convert a wall-clock `NaiveDateTime` in IANA `tz` to UTC `DateTime<Utc>` using PG17 `AT TIME ZONE`.
    pub async fn local_naive_to_utc(
        &self,
        local: NaiveDateTime,
        tz: &str,
    ) -> Result<DateTime<Utc>, DbError> {
        if !self.validate_iana_timezone(tz).await? {
            return Err(DbError::Core(CoreError::forbidden(
                "invalid_time_zone",
                format!("Unrecognized IANA TZID '{tz}'"),
            )));
        }
        let utc: DateTime<Utc> = sqlx::query_scalar("SELECT ($1::timestamp AT TIME ZONE $2)")
            .bind(local)
            .bind(tz)
            .fetch_one(&self.pool)
            .await?;
        Ok(utc)
    }

    /// Convert a UTC `DateTime<Utc>` to wall-clock `NaiveDateTime` in IANA `tz`.
    pub async fn utc_to_local_naive(
        &self,
        utc: DateTime<Utc>,
        tz: &str,
    ) -> Result<NaiveDateTime, DbError> {
        let local: NaiveDateTime = sqlx::query_scalar("SELECT ($1::timestamptz AT TIME ZONE $2)")
            .bind(utc)
            .bind(tz)
            .fetch_one(&self.pool)
            .await?;
        Ok(local)
    }

    /// Map an all-day `NaiveDate` (`VALUE=DATE`) reversibly to owner-local midnight UTC (`Spec 005` §12.5).
    pub async fn all_day_date_to_utc_midnight(
        &self,
        date: NaiveDate,
        owner_tz: &str,
    ) -> Result<DateTime<Utc>, DbError> {
        let local_midnight = NaiveDateTime::new(date, NaiveTime::from_hms_opt(0, 0, 0).unwrap());
        self.local_naive_to_utc(local_midnight, owner_tz).await
    }

    // ------------------------------------------------------------------------
    // Fault-Isolated Schedule Aggregation (`GET /api/v0/schedule`)
    // ------------------------------------------------------------------------

    pub async fn aggregate_schedule(&self, filter: &ScheduleFilter) -> Vec<TimeItem> {
        let mut items = Vec::new();

        // Source 1: Outcomes (`goal_due`, `todo`, `scheduled_once`, `note`)
        match self.load_outcome_items(filter).await {
            Ok(mut out_items) => items.append(&mut out_items),
            Err(err) => {
                warn!(error = %err, "Schedule aggregation degraded: outcomes source failed")
            }
        }

        // Source 2: Outcome Work Items (`work_item`, `human_task`)
        match self.load_work_item_items(filter).await {
            Ok(mut wi_items) => items.append(&mut wi_items),
            Err(err) => {
                warn!(error = %err, "Schedule aggregation degraded: outcome_work_items source failed")
            }
        }

        // Source 3: Routines (`routine_run` window expansion)
        match self.load_routine_run_items(filter).await {
            Ok(mut r_items) => items.append(&mut r_items),
            Err(err) => {
                warn!(error = %err, "Schedule aggregation degraded: routines source failed")
            }
        }

        // Source 4: Group Tasks (`group_task`, internal view ONLY — never ICS/CalDAV)
        if !filter.for_external_export {
            match self.load_group_task_items(filter).await {
                Ok(mut gt_items) => items.append(&mut gt_items),
                Err(err) => {
                    warn!(error = %err, "Schedule aggregation degraded: group_tasks source failed")
                }
            }
        }

        // Apply kind filter, bot_id, outcome_id, and external export guard
        items.retain(|it| {
            if filter.for_external_export && !it.kind.is_exposed_to_ics_or_caldav() {
                return false;
            }
            if let Some(ref kinds) = filter.kinds
                && !kinds.contains(&it.kind)
            {
                return false;
            }
            if let Some(bid) = filter.bot_id
                && it.bot_id != Some(bid)
            {
                return false;
            }
            if let Some(oid) = filter.outcome_id
                && it.outcome_id != Some(oid)
            {
                return false;
            }
            true
        });

        items.sort_by(|a, b| a.start_at.cmp(&b.start_at).then_with(|| a.id.cmp(&b.id)));
        items
    }

    async fn load_outcome_items(&self, filter: &ScheduleFilter) -> Result<Vec<TimeItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, kind, status, lead_bot_id, title, summary, revision, due_at, metadata, updated_at
            FROM outcomes
            WHERE owner_id = $1
              AND archived_at IS NULL
              AND status <> 'cancelled'
            "#,
        )
        .bind(&filter.owner_id)
        .fetch_all(&self.pool)
        .await?;

        let now = Utc::now();
        let mut out = Vec::new();
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let kind_str: String = r.try_get("kind")?;
            let status: String = r.try_get("status")?;
            let lead_bot_id: Option<Uuid> = r.try_get("lead_bot_id")?;
            let title: String = r.try_get("title")?;
            let summary: Option<String> = r.try_get("summary")?;
            let revision: i32 = r.try_get("revision")?;
            let due_at: Option<DateTime<Utc>> = r.try_get("due_at")?;
            let metadata: Value = r.try_get("metadata")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;

            let scheduled_at = metadata
                .get("scheduledAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));

            match kind_str.as_str() {
                "todo" => {
                    if let Some(ts) = scheduled_at
                        && in_window_or_overdue(ts, filter, &status, now)
                    {
                        out.push(TimeItem {
                            id: format!("todo:{id}"),
                            kind: TimeItemKind::Todo,
                            title: title.clone(),
                            description: summary.clone(),
                            start_at: ts,
                            end_at: Some(ts + Duration::minutes(30)),
                            all_day: false,
                            editable: true,
                            status: status.clone(),
                            bot_id: lead_bot_id,
                            outcome_id: Some(id),
                            source_revision: Some(revision),
                            deep_link: Some(format!("botseat://outcomes/{id}")),
                            updated_at,
                        });
                    }
                    if let Some(due) = due_at
                        && in_window_or_overdue(due, filter, &status, now)
                    {
                        let item_id = if scheduled_at.is_some() {
                            format!("todo:{id}:due")
                        } else {
                            format!("todo:{id}")
                        };
                        out.push(TimeItem {
                            id: item_id,
                            kind: TimeItemKind::Todo,
                            title: title.clone(),
                            description: summary.clone(),
                            start_at: due,
                            end_at: None,
                            all_day: scheduled_at.is_none(),
                            editable: true,
                            status: status.clone(),
                            bot_id: lead_bot_id,
                            outcome_id: Some(id),
                            source_revision: Some(revision),
                            deep_link: Some(format!("botseat://outcomes/{id}")),
                            updated_at,
                        });
                    }
                }
                "scheduled_once" => {
                    if let Some(ts) = scheduled_at.or(due_at)
                        && in_window_or_overdue(ts, filter, &status, now)
                    {
                        out.push(TimeItem {
                            id: format!("scheduled_once:{id}"),
                            kind: TimeItemKind::ScheduledOnce,
                            title,
                            description: summary,
                            start_at: ts,
                            end_at: Some(ts + Duration::minutes(30)),
                            all_day: false,
                            editable: !matches!(
                                status.as_str(),
                                "running" | "completed" | "accepted"
                            ),
                            status,
                            bot_id: lead_bot_id,
                            outcome_id: Some(id),
                            source_revision: Some(revision),
                            deep_link: Some(format!("botseat://outcomes/{id}")),
                            updated_at,
                        });
                    }
                }
                "note" => {
                    if let Some(ts) = due_at.or(scheduled_at)
                        && in_window_or_overdue(ts, filter, &status, now)
                    {
                        out.push(TimeItem {
                            id: format!("note:{id}"),
                            kind: TimeItemKind::Note,
                            title,
                            description: summary,
                            start_at: ts,
                            end_at: None,
                            all_day: true,
                            editable: false,
                            status,
                            bot_id: lead_bot_id,
                            outcome_id: Some(id),
                            source_revision: Some(revision),
                            deep_link: Some(format!("botseat://outcomes/{id}")),
                            updated_at,
                        });
                    }
                }
                _ => {
                    if let Some(due) = due_at
                        && in_window_or_overdue(due, filter, &status, now)
                    {
                        out.push(TimeItem {
                            id: format!("goal_due:{id}"),
                            kind: TimeItemKind::GoalDue,
                            title,
                            description: summary,
                            start_at: due,
                            end_at: None,
                            all_day: true,
                            editable: true,
                            status,
                            bot_id: lead_bot_id,
                            outcome_id: Some(id),
                            source_revision: Some(revision),
                            deep_link: Some(format!("botseat://outcomes/{id}")),
                            updated_at,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    async fn load_work_item_items(
        &self,
        filter: &ScheduleFilter,
    ) -> Result<Vec<TimeItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT wi.id, wi.outcome_id, wi.bot_id, wi.executor_type, wi.title, wi.instructions,
                   wi.status, wi.scheduled_at, wi.updated_at
            FROM outcome_work_items wi
            INNER JOIN outcomes o ON o.id = wi.outcome_id
            WHERE o.owner_id = $1
              AND o.archived_at IS NULL
              AND wi.scheduled_at IS NOT NULL
            "#,
        )
        .bind(&filter.owner_id)
        .fetch_all(&self.pool)
        .await?;

        let now = Utc::now();
        let mut out = Vec::new();
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let outcome_id: Uuid = r.try_get("outcome_id")?;
            let bot_id: Option<Uuid> = r.try_get("bot_id")?;
            let executor_type: String = r.try_get("executor_type")?;
            let title: String = r.try_get("title")?;
            let instructions: Option<String> = r.try_get("instructions")?;
            let status: String = r.try_get("status")?;
            let Some(scheduled_at): Option<DateTime<Utc>> = r.try_get("scheduled_at")? else {
                continue;
            };
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;

            if !in_window_or_overdue(scheduled_at, filter, &status, now) {
                continue;
            }
            let is_human = executor_type == "human";
            if filter.mine_only && !is_human {
                continue;
            }
            let (item_id, kind, editable) = if is_human {
                (
                    format!("human_task:{id}"),
                    TimeItemKind::HumanTask,
                    !matches!(status.as_str(), "completed" | "submitted" | "cancelled"),
                )
            } else {
                (
                    format!("work_item:{id}"),
                    TimeItemKind::WorkItem,
                    status == "queued",
                )
            };
            out.push(TimeItem {
                id: item_id,
                kind,
                title,
                description: instructions,
                start_at: scheduled_at,
                end_at: Some(scheduled_at + Duration::minutes(60)),
                all_day: false,
                editable,
                status,
                bot_id,
                outcome_id: Some(outcome_id),
                source_revision: None,
                deep_link: Some(format!("botseat://outcomes/{outcome_id}/work-items/{id}")),
                updated_at,
            });
        }
        Ok(out)
    }

    async fn load_routine_run_items(
        &self,
        filter: &ScheduleFilter,
    ) -> Result<Vec<TimeItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT r.id, r.bot_id, r.name, r.schedule_kind, r.cron_expression, r.interval_seconds,
                   r.next_run_at, r.updated_at
            FROM routines r
            LEFT JOIN bots b ON b.id = r.bot_id
            LEFT JOIN channels c ON c.id = r.channel_id
            WHERE r.enabled = true
              AND (b.owner_user_id = $1 OR c.metadata->>'ownerUserId' = $1)
            "#,
        )
        .bind(&filter.owner_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::new();
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let bot_id: Option<Uuid> = r.try_get("bot_id")?;
            let name: String = r.try_get("name")?;
            let schedule_kind: String = r.try_get("schedule_kind")?;
            let cron_expr: Option<String> = r.try_get("cron_expression")?;
            let interval_secs: Option<i32> = r.try_get("interval_seconds")?;
            let next_run_at: Option<DateTime<Utc>> = r.try_get("next_run_at")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;

            // Expand up to 16 occurrences inside [from, to]
            let mut cursor = next_run_at.unwrap_or(filter.from);
            if schedule_kind == "cron"
                && let Some(expr) = cron_expr
                && let Ok(sched) = CronSchedule::parse(&expr)
            {
                let mut naive_cur = filter.from.naive_utc() - Duration::minutes(1);
                for _ in 0..16 {
                    let Some(next_naive) = sched.next_after(naive_cur) else {
                        break;
                    };
                    let dt = DateTime::from_naive_utc_and_offset(next_naive, Utc);
                    if dt > filter.to {
                        break;
                    }
                    out.push(TimeItem {
                        id: format!("routine_run:{id}:{}", dt.timestamp()),
                        kind: TimeItemKind::RoutineRun,
                        title: name.clone(),
                        description: None,
                        start_at: dt,
                        end_at: Some(dt + Duration::minutes(15)),
                        all_day: false,
                        editable: false,
                        status: "scheduled".to_owned(),
                        bot_id,
                        outcome_id: None,
                        source_revision: None,
                        deep_link: Some(format!("botseat://routines/{id}")),
                        updated_at,
                    });
                    naive_cur = next_naive;
                }
            } else if schedule_kind == "interval"
                && let Some(secs) = interval_secs
                && secs >= 300
            {
                let step = Duration::seconds(i64::from(secs));
                let mut count = 0usize;
                while cursor <= filter.to && count < 16 {
                    if cursor >= filter.from {
                        out.push(TimeItem {
                            id: format!("routine_run:{id}:{}", cursor.timestamp()),
                            kind: TimeItemKind::RoutineRun,
                            title: name.clone(),
                            description: None,
                            start_at: cursor,
                            end_at: Some(cursor + Duration::minutes(15)),
                            all_day: false,
                            editable: false,
                            status: "scheduled".to_owned(),
                            bot_id,
                            outcome_id: None,
                            source_revision: None,
                            deep_link: Some(format!("botseat://routines/{id}")),
                            updated_at,
                        });
                        count += 1;
                    }
                    cursor += step;
                }
            }
        }
        Ok(out)
    }

    async fn load_group_task_items(
        &self,
        filter: &ScheduleFilter,
    ) -> Result<Vec<TimeItem>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT gt.id, gt.title, gt.description, gt.status, gt.assignee_bot_id, gt.updated_at
            FROM group_tasks gt
            INNER JOIN channels c ON c.id = gt.channel_id
            WHERE c.metadata->>'ownerUserId' = $1
              AND gt.status IN ('open', 'in_progress', 'blocked')
              AND gt.updated_at BETWEEN $2 AND $3
            LIMIT 100
            "#,
        )
        .bind(&filter.owner_id)
        .bind(filter.from)
        .bind(filter.to)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
            out.push(TimeItem {
                id: format!("group_task:{id}"),
                kind: TimeItemKind::GroupTask,
                title: r.try_get("title")?,
                description: r.try_get("description")?,
                start_at: updated_at,
                end_at: None,
                all_day: false,
                editable: false,
                status: r.try_get("status")?,
                bot_id: r.try_get("assignee_bot_id")?,
                outcome_id: None,
                source_revision: None,
                deep_link: None,
                updated_at,
            });
        }
        Ok(out)
    }

    // ------------------------------------------------------------------------
    // Read-only ICS Feeds (`56 calendar_feeds`)
    // ------------------------------------------------------------------------

    pub async fn create_calendar_feed(
        &self,
        owner_id: &str,
        name: &str,
        token_hash: &str,
        scope: &Value,
    ) -> Result<CalendarFeed, DbError> {
        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO calendar_feeds (id, owner_id, token_hash, name, scope, revoked_at, created_at)
            VALUES ($1, $2, $3, $4, $5, NULL, now())
            RETURNING id, owner_id, token_hash, name, scope, revoked_at, created_at
            "#,
        )
        .bind(id)
        .bind(owner_id)
        .bind(token_hash)
        .bind(name.trim())
        .bind(scope)
        .fetch_one(&self.pool)
        .await?;
        row_to_feed(&row)
    }

    pub async fn list_calendar_feeds(&self, owner_id: &str) -> Result<Vec<CalendarFeed>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_id, token_hash, name, scope, revoked_at, created_at
            FROM calendar_feeds
            WHERE owner_id = $1 AND revoked_at IS NULL
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_feed).collect()
    }

    pub async fn find_active_feed_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<CalendarFeed>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, token_hash, name, scope, revoked_at, created_at
            FROM calendar_feeds
            WHERE token_hash = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_feed).transpose()
    }

    pub async fn rotate_calendar_feed(
        &self,
        owner_id: &str,
        feed_id: Uuid,
        new_token_hash: &str,
    ) -> Result<Option<CalendarFeed>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE calendar_feeds
            SET token_hash = $3
            WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL
            RETURNING id, owner_id, token_hash, name, scope, revoked_at, created_at
            "#,
        )
        .bind(feed_id)
        .bind(owner_id)
        .bind(new_token_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_feed).transpose()
    }

    pub async fn revoke_calendar_feed(
        &self,
        owner_id: &str,
        feed_id: Uuid,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query(
            "UPDATE calendar_feeds SET revoked_at = now() WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL",
        )
        .bind(feed_id)
        .bind(owner_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected == 1)
    }

    // ------------------------------------------------------------------------
    // CalDAV Sync Accounts (`57 calendar_sync_accounts`, max 20 per owner)
    // ------------------------------------------------------------------------

    pub async fn create_sync_account(
        &self,
        owner_id: &str,
        username: &str,
        secret_hash: &str,
        label: Option<&str>,
        client_props: &Value,
    ) -> Result<CalendarSyncAccount, DbError> {
        let mut tx = self.pool.begin().await?;
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM calendar_sync_accounts WHERE owner_id = $1 AND revoked_at IS NULL",
        )
        .bind(owner_id)
        .fetch_one(&mut *tx)
        .await?;
        if active_count >= MAX_CALDAV_SYNC_ACCOUNTS_PER_OWNER {
            return Err(DbError::Core(CoreError::conflict(
                "calendar_sync_account_limit",
                format!(
                    "Maximum of {MAX_CALDAV_SYNC_ACCOUNTS_PER_OWNER} CalDAV sync accounts reached"
                ),
            )));
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO calendar_sync_accounts (
                id, owner_id, username, secret_hash, label, resources, client_props,
                revoked_at, last_used_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, '[]'::jsonb, $6, NULL, NULL, now(), now())
            RETURNING id, owner_id, username, secret_hash, label, resources, client_props,
                      revoked_at, last_used_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(owner_id)
        .bind(username)
        .bind(secret_hash)
        .bind(label)
        .bind(client_props)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_sync_account(&row)
    }

    pub async fn list_sync_accounts(
        &self,
        owner_id: &str,
    ) -> Result<Vec<CalendarSyncAccount>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_id, username, secret_hash, label, resources, client_props,
                   revoked_at, last_used_at, created_at, updated_at
            FROM calendar_sync_accounts
            WHERE owner_id = $1 AND revoked_at IS NULL
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_sync_account).collect()
    }

    pub async fn find_sync_account_by_username(
        &self,
        username: &str,
    ) -> Result<Option<CalendarSyncAccount>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, username, secret_hash, label, resources, client_props,
                   revoked_at, last_used_at, created_at, updated_at
            FROM calendar_sync_accounts
            WHERE username = $1
            "#,
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_sync_account).transpose()
    }

    pub async fn update_sync_account(
        &self,
        owner_id: &str,
        account_id: Uuid,
        label: Option<&str>,
        client_props: Option<&Value>,
    ) -> Result<Option<CalendarSyncAccount>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE calendar_sync_accounts
            SET label = COALESCE($3, label),
                client_props = COALESCE($4, client_props),
                updated_at = now()
            WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL
            RETURNING id, owner_id, username, secret_hash, label, resources, client_props,
                      revoked_at, last_used_at, created_at, updated_at
            "#,
        )
        .bind(account_id)
        .bind(owner_id)
        .bind(label)
        .bind(client_props)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_sync_account).transpose()
    }

    pub async fn rotate_sync_account_secret(
        &self,
        owner_id: &str,
        account_id: Uuid,
        new_secret_hash: &str,
    ) -> Result<Option<CalendarSyncAccount>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE calendar_sync_accounts
            SET secret_hash = $3, updated_at = now()
            WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL
            RETURNING id, owner_id, username, secret_hash, label, resources, client_props,
                      revoked_at, last_used_at, created_at, updated_at
            "#,
        )
        .bind(account_id)
        .bind(owner_id)
        .bind(new_secret_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_sync_account).transpose()
    }

    pub async fn revoke_sync_account(
        &self,
        owner_id: &str,
        account_id: Uuid,
    ) -> Result<bool, DbError> {
        let affected = sqlx::query(
            "UPDATE calendar_sync_accounts SET revoked_at = now(), updated_at = now() WHERE id = $1 AND owner_id = $2 AND revoked_at IS NULL",
        )
        .bind(account_id)
        .bind(owner_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected == 1)
    }

    pub async fn touch_sync_account_used(&self, account_id: Uuid) -> Result<(), DbError> {
        sqlx::query("UPDATE calendar_sync_accounts SET last_used_at = now() WHERE id = $1")
            .bind(account_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Persist per-account client extras (`VALARM`/`LOCATION`/`DESCRIPTION`/`CATEGORIES`/`TRANSP`/`X-APPLE-*`)
    /// and optional `client_uid -> item_id` mapping strictly inside `calendar_sync_accounts.resources`.
    pub async fn upsert_sync_account_resource(
        &self,
        account_id: Uuid,
        item_id: &str,
        client_uid: Option<&str>,
        client_extras: &Value,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        let current: Value = sqlx::query_scalar(
            "SELECT resources FROM calendar_sync_accounts WHERE id = $1 FOR UPDATE",
        )
        .bind(account_id)
        .fetch_one(&mut *tx)
        .await?;

        let mut list = current.as_array().cloned().unwrap_or_default();
        let preserved_client_uid = client_uid.map(str::to_owned).or_else(|| {
            list.iter().find_map(|entry| {
                if entry.get("itemId").and_then(Value::as_str) == Some(item_id) {
                    entry
                        .get("clientUid")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                } else {
                    None
                }
            })
        });
        list.retain(|entry| {
            entry.get("itemId").and_then(Value::as_str) != Some(item_id)
                && (preserved_client_uid.is_none()
                    || entry.get("clientUid").and_then(Value::as_str)
                        != preserved_client_uid.as_deref())
        });
        list.push(json!({
            "itemId": item_id,
            "clientUid": preserved_client_uid,
            "clientExtras": client_extras,
            "updatedAt": Utc::now(),
        }));

        sqlx::query(
            "UPDATE calendar_sync_accounts SET resources = $2, updated_at = now() WHERE id = $1",
        )
        .bind(account_id)
        .bind(Value::Array(list))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Execute a validated CalDAV write-back command inside a row-locked transaction (`P1-4`):
    /// - Acquires `FOR UPDATE` lock on the target `outcomes` / `outcome_work_items` row FIRST,
    /// - Recomputes the authoritative live `TimeItem`, canonical ICS, and live `ETag` inside the
    ///   locked transaction and enforces `If-Match` (`caldav_precondition_failed` -> `412`),
    /// - Re-checks live status invariants (preventing concurrent cancellation/editing races),
    /// - Updates `calendar_sync_accounts.resources` atomically in the SAME transaction,
    /// - Emits internal `outcome.schedule.changed` (`source = "calendar_sync"`) and public
    ///   `goal.schedule.changed` projection.
    pub async fn execute_caldav_writeback(
        &self,
        account: &CalendarSyncAccount,
        command: &CalDavWriteBackCommand,
        client_extras: &Value,
        precondition: Option<&CalDavWriteBackPrecondition>,
    ) -> Result<(Option<String>, bool), DbError> {
        let mut tx = self.pool.begin().await?;
        let account_label = account
            .label
            .clone()
            .unwrap_or_else(|| account.username.clone());

        let (affected_item_id, created_new, audit_payload) = match command {
            CalDavWriteBackCommand::SetOutcomeDue { outcome_id, due_at } => {
                let row = sqlx::query(
                    r#"
                    SELECT id, kind, status, lead_bot_id, title, summary, revision, due_at, metadata, updated_at
                    FROM outcomes
                    WHERE id = $1 AND owner_id = $2 AND archived_at IS NULL
                    FOR UPDATE
                    "#,
                )
                .bind(outcome_id)
                .bind(&account.owner_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    DbError::Core(CoreError::not_found(
                        "outcome_not_found",
                        "Outcome not found",
                    ))
                })?;

                let status: String = row.try_get("status")?;
                if status == "cancelled" {
                    return Err(DbError::Core(CoreError::not_found(
                        "outcome_not_found",
                        "Outcome has been cancelled",
                    )));
                }
                let item_id = format!("goal_due:{outcome_id}");
                verify_live_etag_in_tx(
                    &mut tx,
                    account.id,
                    &item_id,
                    build_live_outcome_time_item(&row, &item_id)?,
                    precondition,
                )
                .await?;

                let old_due: Option<DateTime<Utc>> = row.try_get("due_at")?;
                sqlx::query(
                    "UPDATE outcomes SET due_at = $2, revision = revision + 1, updated_at = now() WHERE id = $1 AND owner_id = $3",
                )
                .bind(outcome_id)
                .bind(due_at)
                .bind(&account.owner_id)
                .execute(&mut *tx)
                .await?;

                (
                    Some(item_id.clone()),
                    false,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": item_id,
                        "oldDueAt": old_due,
                        "newDueAt": due_at,
                    }),
                )
            }
            CalDavWriteBackCommand::SetWorkItemSchedule {
                work_item_id,
                scheduled_at,
                estimate_minutes,
                due_at,
            } => {
                let row = sqlx::query(
                    r#"
                    SELECT wi.id, wi.outcome_id, wi.bot_id, wi.executor_type, wi.title, wi.instructions,
                           wi.status, wi.scheduled_at, wi.updated_at
                    FROM outcome_work_items wi
                    INNER JOIN outcomes o ON o.id = wi.outcome_id
                    WHERE wi.id = $1 AND o.owner_id = $2 AND o.archived_at IS NULL
                    FOR UPDATE OF wi
                    "#,
                )
                .bind(work_item_id)
                .bind(&account.owner_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    DbError::Core(CoreError::not_found(
                        "work_item_not_found",
                        "Work item not found",
                    ))
                })?;

                let old_sched: Option<DateTime<Utc>> = row.try_get("scheduled_at")?;
                let exec_type: String = row.try_get("executor_type")?;
                let wi_status: String = row.try_get("status")?;
                let is_human = exec_type == "human";
                let editable = if is_human {
                    !matches!(wi_status.as_str(), "completed" | "submitted" | "cancelled")
                } else {
                    wi_status == "queued"
                };
                if !editable {
                    return Err(DbError::Core(CoreError::forbidden(
                        "caldav_not_editable",
                        format!("Work item in status '{wi_status}' cannot be rescheduled"),
                    )));
                }

                let prefix = if is_human { "human_task" } else { "work_item" };
                let item_id = format!("{prefix}:{work_item_id}");
                if let Some(live_item) = build_live_work_item_time_item(&row, &item_id)? {
                    verify_live_etag_in_tx(&mut tx, account.id, &item_id, live_item, precondition)
                        .await?;
                }

                let target_ts = scheduled_at.or(*due_at);
                sqlx::query(
                    "UPDATE outcome_work_items SET scheduled_at = COALESCE($2, scheduled_at), updated_at = now() WHERE id = $1",
                )
                .bind(work_item_id)
                .bind(target_ts)
                .execute(&mut *tx)
                .await?;

                (
                    Some(item_id.clone()),
                    false,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": item_id,
                        "oldScheduledAt": old_sched,
                        "newScheduledAt": target_ts,
                        "estimateMinutes": estimate_minutes,
                    }),
                )
            }
            CalDavWriteBackCommand::UpdateTodo {
                outcome_id,
                title,
                scheduled_at,
                due_at,
                complete,
            } => {
                let row = sqlx::query(
                    r#"
                    SELECT id, kind, status, lead_bot_id, title, summary, revision, due_at, metadata, updated_at
                    FROM outcomes
                    WHERE id = $1 AND owner_id = $2 AND archived_at IS NULL
                    FOR UPDATE
                    "#,
                )
                .bind(outcome_id)
                .bind(&account.owner_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    DbError::Core(CoreError::not_found("todo_not_found", "Todo not found"))
                })?;

                let old_status: String = row.try_get("status")?;
                if old_status == "cancelled" {
                    return Err(DbError::Core(CoreError::not_found(
                        "todo_not_found",
                        "Todo has been cancelled",
                    )));
                }
                let target_item_id = precondition
                    .and_then(|p| p.target_item_id.clone())
                    .unwrap_or_else(|| format!("todo:{outcome_id}"));
                verify_live_etag_in_tx(
                    &mut tx,
                    account.id,
                    &target_item_id,
                    build_live_outcome_time_item(&row, &target_item_id)?,
                    precondition,
                )
                .await?;

                let old_title: String = row.try_get("title")?;
                let old_due: Option<DateTime<Utc>> = row.try_get("due_at")?;
                let mut meta: Value = row.try_get("metadata")?;

                let next_title = title.clone().unwrap_or(old_title.clone());
                let next_status = if *complete {
                    "completed".to_owned()
                } else {
                    old_status.clone()
                };
                if let Some(sched) = scheduled_at
                    && let Some(obj) = meta.as_object_mut()
                {
                    obj.insert("scheduledAt".to_owned(), json!(sched.to_rfc3339()));
                }

                sqlx::query(
                    r#"
                    UPDATE outcomes
                    SET title = $2,
                        status = $3,
                        due_at = COALESCE($4, due_at),
                        metadata = $5,
                        accepted_at = CASE WHEN $6 THEN COALESCE(accepted_at, now()) ELSE accepted_at END,
                        revision = revision + 1,
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(outcome_id)
                .bind(&next_title)
                .bind(&next_status)
                .bind(due_at)
                .bind(&meta)
                .bind(*complete)
                .execute(&mut *tx)
                .await?;

                (
                    Some(target_item_id.clone()),
                    false,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": target_item_id,
                        "oldTitle": old_title,
                        "newTitle": next_title,
                        "oldDueAt": old_due,
                        "newDueAt": due_at,
                        "completed": complete,
                    }),
                )
            }
            CalDavWriteBackCommand::CancelTodo { outcome_id }
            | CalDavWriteBackCommand::CancelScheduledOnce { outcome_id } => {
                let row = sqlx::query(
                    r#"
                    SELECT id, kind, status, lead_bot_id, title, summary, revision, due_at, metadata, updated_at
                    FROM outcomes
                    WHERE id = $1 AND owner_id = $2 AND archived_at IS NULL
                    FOR UPDATE
                    "#,
                )
                .bind(outcome_id)
                .bind(&account.owner_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    DbError::Core(CoreError::not_found(
                        "outcome_not_found",
                        "Item not found",
                    ))
                })?;

                let cur_status: String = row.try_get("status")?;
                let cur_kind: String = row.try_get("kind")?;
                if cur_status == "cancelled" {
                    return Err(DbError::Core(CoreError::not_found(
                        "outcome_not_found",
                        "Item has already been cancelled",
                    )));
                }
                if cur_kind == "scheduled_once"
                    && matches!(cur_status.as_str(), "running" | "completed" | "accepted")
                {
                    return Err(DbError::Core(CoreError::forbidden(
                        "caldav_not_deletable",
                        "Running or completed scheduled_once items cannot be cancelled",
                    )));
                }
                let default_id = if cur_kind == "scheduled_once" {
                    format!("scheduled_once:{outcome_id}")
                } else {
                    format!("todo:{outcome_id}")
                };
                let target_item_id = precondition
                    .and_then(|p| p.target_item_id.clone())
                    .unwrap_or(default_id);
                verify_live_etag_in_tx(
                    &mut tx,
                    account.id,
                    &target_item_id,
                    build_live_outcome_time_item(&row, &target_item_id)?,
                    precondition,
                )
                .await?;

                sqlx::query(
                    "UPDATE outcomes SET status = 'cancelled', revision = revision + 1, updated_at = now() WHERE id = $1 AND owner_id = $2",
                )
                .bind(outcome_id)
                .bind(&account.owner_id)
                .execute(&mut *tx)
                .await?;
                (
                    Some(target_item_id.clone()),
                    false,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": target_item_id,
                        "action": "cancelled",
                    }),
                )
            }
            CalDavWriteBackCommand::UpdateScheduledOnce {
                outcome_id,
                title,
                scheduled_at,
            } => {
                let row = sqlx::query(
                    r#"
                    SELECT id, kind, status, lead_bot_id, title, summary, revision, due_at, metadata, updated_at
                    FROM outcomes
                    WHERE id = $1 AND owner_id = $2 AND archived_at IS NULL
                    FOR UPDATE
                    "#,
                )
                .bind(outcome_id)
                .bind(&account.owner_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    DbError::Core(CoreError::not_found(
                        "outcome_not_found",
                        "Scheduled item not found",
                    ))
                })?;
                let cur_status: String = row.try_get("status")?;
                if matches!(
                    cur_status.as_str(),
                    "running" | "completed" | "accepted" | "cancelled"
                ) {
                    return Err(DbError::Core(CoreError::forbidden(
                        "caldav_not_editable",
                        format!("Scheduled item in status '{cur_status}' cannot be edited"),
                    )));
                }
                let item_id = format!("scheduled_once:{outcome_id}");
                verify_live_etag_in_tx(
                    &mut tx,
                    account.id,
                    &item_id,
                    build_live_outcome_time_item(&row, &item_id)?,
                    precondition,
                )
                .await?;

                let old_title: String = row.try_get("title")?;
                let mut meta: Value = row.try_get("metadata")?;
                let next_title = title.clone().unwrap_or(old_title.clone());
                if let Some(sched) = scheduled_at
                    && let Some(obj) = meta.as_object_mut()
                {
                    obj.insert("scheduledAt".to_owned(), json!(sched.to_rfc3339()));
                }
                sqlx::query(
                    "UPDATE outcomes SET title = $2, metadata = $3, revision = revision + 1, updated_at = now() WHERE id = $1",
                )
                .bind(outcome_id)
                .bind(&next_title)
                .bind(&meta)
                .execute(&mut *tx)
                .await?;
                (
                    Some(item_id.clone()),
                    false,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": item_id,
                        "oldTitle": old_title,
                        "newTitle": next_title,
                        "newScheduledAt": scheduled_at,
                    }),
                )
            }
            CalDavWriteBackCommand::CreateOwnerTodo {
                client_uid,
                title,
                scheduled_at,
                due_at,
            } => {
                // Lock `calendar_sync_accounts` FIRST to check `client_uid` idempotency atomically
                let current_resources: Value = sqlx::query_scalar(
                    "SELECT resources FROM calendar_sync_accounts WHERE id = $1 FOR UPDATE",
                )
                .bind(account.id)
                .fetch_one(&mut *tx)
                .await?;

                let existing_item_id: Option<String> =
                    current_resources.as_array().and_then(|arr| {
                        arr.iter().find_map(|entry| {
                            if entry.get("clientUid").and_then(Value::as_str)
                                == Some(client_uid.as_str())
                            {
                                entry
                                    .get("itemId")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            } else {
                                None
                            }
                        })
                    });

                if let Some(existing_id) = existing_item_id {
                    upsert_sync_account_resource_in_tx(
                        &mut tx,
                        account.id,
                        &existing_id,
                        Some(client_uid),
                        client_extras,
                    )
                    .await?;
                    tx.commit().await?;
                    return Ok((Some(existing_id), false));
                }

                // If client explicitly required `If-Match: *` on a nonexistent resource, fail 412!
                if let Some(pre) = precondition
                    && pre.if_match.is_some()
                {
                    return Err(DbError::Core(CoreError::conflict(
                        "caldav_precondition_failed",
                        "If-Match precondition failed: target resource does not exist",
                    )));
                }

                let new_id = new_uuid_v7();
                let mut meta = json!({
                    "createdVia": "calendar_sync",
                    "caldavClientUid": client_uid,
                });
                if let Some(sched) = scheduled_at {
                    meta["scheduledAt"] = json!(sched.to_rfc3339());
                }

                // Strictly creates ONLY an owner `todo` (executor='human') — NEVER triggers any Bot!
                sqlx::query(
                    r#"
                    INSERT INTO outcomes (
                        id, owner_id, owner_user_id, kind, status, urgency, executor,
                        title, revision, current_contract_revision, due_at, metadata,
                        created_at, updated_at
                    )
                    VALUES ($1, $2, $2, 'todo', 'active', 'normal', 'human', $3, 1, 0, $4, $5, now(), now())
                    "#,
                )
                .bind(new_id)
                .bind(&account.owner_id)
                .bind(title)
                .bind(due_at)
                .bind(&meta)
                .execute(&mut *tx)
                .await?;

                let item_id = format!("todo:{new_id}");
                (
                    Some(item_id.clone()),
                    true,
                    json!({
                        "source": "calendar_sync",
                        "accountName": account_label,
                        "itemId": item_id,
                        "action": "created_todo",
                        "title": title,
                    }),
                )
            }
            CalDavWriteBackCommand::NoOp => {
                tx.commit().await?;
                return Ok((None, false));
            }
        };

        // Persist per-account client extras in the SAME transaction
        if let Some(ref item_id) = affected_item_id {
            let client_uid = match command {
                CalDavWriteBackCommand::CreateOwnerTodo { client_uid, .. } => {
                    Some(client_uid.as_str())
                }
                _ => None,
            };
            upsert_sync_account_resource_in_tx(
                &mut tx,
                account.id,
                item_id,
                client_uid,
                client_extras,
            )
            .await?;
        }

        // Emit internal audit event `outcome.schedule.changed` AND public projection `goal.schedule.changed`
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::OUTCOME_SCHEDULE_CHANGED.to_owned(),
                entity_id: affected_item_id.clone(),
                payload: audit_payload.clone(),
            },
        )
        .await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::GOAL_SCHEDULE_CHANGED.to_owned(),
                entity_id: affected_item_id.clone(),
                payload: audit_payload,
            },
        )
        .await?;

        tx.commit().await?;

        Ok((affected_item_id, created_new))
    }
}

async fn upsert_sync_account_resource_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
    item_id: &str,
    client_uid: Option<&str>,
    client_extras: &Value,
) -> Result<(), DbError> {
    let current: Value =
        sqlx::query_scalar("SELECT resources FROM calendar_sync_accounts WHERE id = $1 FOR UPDATE")
            .bind(account_id)
            .fetch_one(&mut **tx)
            .await?;

    let mut list = current.as_array().cloned().unwrap_or_default();
    let preserved_client_uid = client_uid.map(str::to_owned).or_else(|| {
        list.iter().find_map(|entry| {
            if entry.get("itemId").and_then(Value::as_str) == Some(item_id) {
                entry
                    .get("clientUid")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            } else {
                None
            }
        })
    });
    list.retain(|entry| {
        entry.get("itemId").and_then(Value::as_str) != Some(item_id)
            && (preserved_client_uid.is_none()
                || entry.get("clientUid").and_then(Value::as_str)
                    != preserved_client_uid.as_deref())
    });
    list.push(json!({
        "itemId": item_id,
        "clientUid": preserved_client_uid,
        "clientExtras": client_extras,
        "updatedAt": Utc::now(),
    }));

    sqlx::query(
        "UPDATE calendar_sync_accounts SET resources = $2, updated_at = now() WHERE id = $1",
    )
    .bind(account_id)
    .bind(Value::Array(list))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn verify_live_etag_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    account_id: Uuid,
    item_id: &str,
    live_item: TimeItem,
    precondition: Option<&CalDavWriteBackPrecondition>,
) -> Result<(), DbError> {
    let Some(pre) = precondition else {
        return Ok(());
    };
    let Some(if_match) = pre.if_match.as_deref() else {
        return Ok(());
    };
    let trimmed = if_match.trim();
    if trimmed == "*" {
        return Ok(());
    }

    let resources: Value =
        sqlx::query_scalar("SELECT resources FROM calendar_sync_accounts WHERE id = $1 FOR UPDATE")
            .bind(account_id)
            .fetch_one(&mut **tx)
            .await?;

    let (cuid_opt, extras_val) = resources
        .as_array()
        .and_then(|arr| {
            arr.iter().find_map(|entry| {
                if entry.get("itemId").and_then(Value::as_str) == Some(item_id) {
                    let cuid = entry
                        .get("clientUid")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let extras = entry.get("clientExtras").cloned().unwrap_or(Value::Null);
                    Some((cuid, extras))
                } else {
                    None
                }
            })
        })
        .unwrap_or((None, Value::Null));

    let uid = cuid_opt.unwrap_or_else(|| stable_ical_uid(&live_item.id));
    let extras_ref = if extras_val.is_object() {
        Some(&extras_val)
    } else {
        None
    };
    let live_ics = render_single_component_ics(
        &live_item,
        pre.is_tasks,
        Some(&uid),
        pre.include_links,
        extras_ref,
    );
    let live_etag = compute_resource_etag(&live_ics);

    if live_etag != trimmed {
        return Err(DbError::Core(CoreError::conflict(
            "caldav_precondition_failed",
            format!("If-Match ETag '{trimmed}' does not match live resource ETag '{live_etag}'"),
        )));
    }
    Ok(())
}

fn build_live_outcome_time_item(
    r: &sqlx::postgres::PgRow,
    target_item_id: &str,
) -> Result<TimeItem, DbError> {
    let id: Uuid = r.try_get("id")?;
    let kind_str: String = r.try_get("kind")?;
    let status: String = r.try_get("status")?;
    let lead_bot_id: Option<Uuid> = r.try_get("lead_bot_id")?;
    let title: String = r.try_get("title")?;
    let summary: Option<String> = r.try_get("summary")?;
    let revision: i32 = r.try_get("revision")?;
    let due_at: Option<DateTime<Utc>> = r.try_get("due_at")?;
    let metadata: Value = r.try_get("metadata")?;
    let updated_at: DateTime<Utc> = r.try_get("updated_at")?;

    let scheduled_at = metadata
        .get("scheduledAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));

    let item = match kind_str.as_str() {
        "todo" => {
            if target_item_id.ends_with(":due") {
                let due = due_at.unwrap_or(updated_at);
                TimeItem {
                    id: target_item_id.to_owned(),
                    kind: TimeItemKind::Todo,
                    title,
                    description: summary,
                    start_at: due,
                    end_at: None,
                    all_day: scheduled_at.is_none(),
                    editable: true,
                    status,
                    bot_id: lead_bot_id,
                    outcome_id: Some(id),
                    source_revision: Some(revision),
                    deep_link: Some(format!("botseat://outcomes/{id}")),
                    updated_at,
                }
            } else if let Some(ts) = scheduled_at {
                TimeItem {
                    id: format!("todo:{id}"),
                    kind: TimeItemKind::Todo,
                    title,
                    description: summary,
                    start_at: ts,
                    end_at: Some(ts + Duration::minutes(30)),
                    all_day: false,
                    editable: true,
                    status,
                    bot_id: lead_bot_id,
                    outcome_id: Some(id),
                    source_revision: Some(revision),
                    deep_link: Some(format!("botseat://outcomes/{id}")),
                    updated_at,
                }
            } else {
                let due = due_at.unwrap_or(updated_at);
                TimeItem {
                    id: format!("todo:{id}"),
                    kind: TimeItemKind::Todo,
                    title,
                    description: summary,
                    start_at: due,
                    end_at: None,
                    all_day: true,
                    editable: true,
                    status,
                    bot_id: lead_bot_id,
                    outcome_id: Some(id),
                    source_revision: Some(revision),
                    deep_link: Some(format!("botseat://outcomes/{id}")),
                    updated_at,
                }
            }
        }
        "scheduled_once" => {
            let ts = scheduled_at.or(due_at).unwrap_or(updated_at);
            TimeItem {
                id: format!("scheduled_once:{id}"),
                kind: TimeItemKind::ScheduledOnce,
                title,
                description: summary,
                start_at: ts,
                end_at: Some(ts + Duration::minutes(30)),
                all_day: false,
                editable: !matches!(status.as_str(), "running" | "completed" | "accepted"),
                status,
                bot_id: lead_bot_id,
                outcome_id: Some(id),
                source_revision: Some(revision),
                deep_link: Some(format!("botseat://outcomes/{id}")),
                updated_at,
            }
        }
        _ => {
            let due = due_at.unwrap_or(updated_at);
            TimeItem {
                id: format!("goal_due:{id}"),
                kind: TimeItemKind::GoalDue,
                title,
                description: summary,
                start_at: due,
                end_at: None,
                all_day: true,
                editable: true,
                status,
                bot_id: lead_bot_id,
                outcome_id: Some(id),
                source_revision: Some(revision),
                deep_link: Some(format!("botseat://outcomes/{id}")),
                updated_at,
            }
        }
    };
    Ok(item)
}

fn build_live_work_item_time_item(
    r: &sqlx::postgres::PgRow,
    item_id: &str,
) -> Result<Option<TimeItem>, DbError> {
    let id: Uuid = r.try_get("id")?;
    let outcome_id: Uuid = r.try_get("outcome_id")?;
    let bot_id: Option<Uuid> = r.try_get("bot_id")?;
    let executor_type: String = r.try_get("executor_type")?;
    let title: String = r.try_get("title")?;
    let instructions: Option<String> = r.try_get("instructions")?;
    let status: String = r.try_get("status")?;
    let Some(scheduled_at): Option<DateTime<Utc>> = r.try_get("scheduled_at")? else {
        return Ok(None);
    };
    let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
    let is_human = executor_type == "human";
    let (kind, editable) = if is_human {
        (
            TimeItemKind::HumanTask,
            !matches!(status.as_str(), "completed" | "submitted" | "cancelled"),
        )
    } else {
        (TimeItemKind::WorkItem, status == "queued")
    };
    Ok(Some(TimeItem {
        id: item_id.to_owned(),
        kind,
        title,
        description: instructions,
        start_at: scheduled_at,
        end_at: Some(scheduled_at + Duration::minutes(60)),
        all_day: false,
        editable,
        status,
        bot_id,
        outcome_id: Some(outcome_id),
        source_revision: None,
        deep_link: Some(format!("botseat://outcomes/{outcome_id}/work-items/{id}")),
        updated_at,
    }))
}

fn in_window_or_overdue(
    ts: DateTime<Utc>,
    filter: &ScheduleFilter,
    status: &str,
    now: DateTime<Utc>,
) -> bool {
    if ts >= filter.from && ts <= filter.to {
        return true;
    }
    if filter.include_overdue
        && ts < now
        && !matches!(status, "completed" | "accepted" | "done" | "cancelled")
    {
        return true;
    }
    false
}

fn row_to_feed(r: &sqlx::postgres::PgRow) -> Result<CalendarFeed, DbError> {
    Ok(CalendarFeed {
        id: r.try_get("id")?,
        owner_id: r.try_get("owner_id")?,
        token_hash: r.try_get("token_hash")?,
        name: r.try_get("name")?,
        scope: r.try_get("scope")?,
        revoked_at: r.try_get("revoked_at")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_sync_account(r: &sqlx::postgres::PgRow) -> Result<CalendarSyncAccount, DbError> {
    Ok(CalendarSyncAccount {
        id: r.try_get("id")?,
        owner_id: r.try_get("owner_id")?,
        username: r.try_get("username")?,
        secret_hash: r.try_get("secret_hash")?,
        label: r.try_get("label")?,
        resources: r.try_get("resources")?,
        client_props: r.try_get("client_props")?,
        revoked_at: r.try_get("revoked_at")?,
        last_used_at: r.try_get("last_used_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
