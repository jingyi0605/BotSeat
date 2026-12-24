//! Spec 005.2 dreaming: transcript material, eligibility, dream journals stored in
//! `runs.result_summary.dream`, and owner review of dream proposals.

use std::collections::{HashMap, HashSet};

use botseat_core::enums::{MemoryScope, MemoryTier, MemoryVisibility};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::memory::{
    DREAM_MAX_MESSAGE_CHARS, DREAM_MAX_MESSAGES, DREAM_MAX_TOTAL_CHARS, DreamApplyMode,
    DreamMaterial, DreamMessage, DreamRecord, DreamSession, PRE_CURATION_SNAPSHOT_RETENTION_DAYS,
    truncate_chars,
};
use botseat_core::models::NewEvent;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::repos::spec005_memory::{AddMemoryInput, Spec005MemoryRepo};

/// Whether a bot has anything worth dreaming about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamEligibility {
    pub active_count: i64,
    /// New owner-authored messages since the dream cursor.
    pub new_owner_messages: i64,
    /// Highest eligible message sequence since the cursor (0 when none).
    pub latest_sequence: i64,
    /// Memory changed outside dreaming since the last completed dream.
    pub memory_changed: bool,
    pub pending_review_run_id: Option<Uuid>,
    pub apply_mode: DreamApplyMode,
    pub message_cursor: i64,
}

impl DreamEligibility {
    /// Skip reason, or `None` when the bot should dream.
    pub fn skip_reason(&self) -> Option<&'static str> {
        if self.pending_review_run_id.is_some() {
            return Some(botseat_core::memory::DREAM_SKIP_AWAITING_REVIEW);
        }
        if self.new_owner_messages == 0 && !self.memory_changed {
            return Some(botseat_core::memory::DREAM_SKIP_NO_NEW_MATERIAL);
        }
        None
    }
}

/// A dream run row joined with its pre-dream snapshot.
#[derive(Debug, Clone)]
pub struct DreamRunRow {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub status: String,
    pub result_summary: Option<Value>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub pre_snapshot_id: Option<Uuid>,
    pub pre_snapshot_created_at: Option<DateTime<Utc>>,
}

impl DreamRunRow {
    pub fn record(&self) -> Option<DreamRecord> {
        DreamRecord::from_result_summary(self.result_summary.as_ref())
    }

    /// Camel-case journal view returned by the HTTP API.
    pub fn to_view(&self) -> Value {
        let record = self.record();
        let status = match (&self.status[..], record.as_ref()) {
            ("completed", Some(r)) if r.partial => "partial",
            (s, _) => s,
        };
        let summary = record.as_ref().and_then(|r| r.summary.clone()).or_else(|| {
            self.result_summary
                .as_ref()
                .and_then(|s| s.get("summary"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let expires_at = self
            .pre_snapshot_created_at
            .map(|ts| ts + Duration::days(PRE_CURATION_SNAPSHOT_RETENTION_DAYS));
        json!({
            "id": self.id,
            "botId": self.bot_id,
            "status": status,
            "trigger": record.as_ref().map(|r| r.trigger.clone()).unwrap_or_else(|| "scheduled".to_owned()),
            "applyMode": record.as_ref().map(|r| r.apply_mode.as_str()).unwrap_or("auto"),
            "review": record.as_ref().and_then(|r| r.review.clone()),
            "reviewedAt": record.as_ref().and_then(|r| r.reviewed_at),
            "startedAt": self.started_at.unwrap_or(self.created_at),
            "finishedAt": self.completed_at,
            "sessionsReviewed": record.as_ref().map(|r| r.sessions_reviewed).unwrap_or(0),
            "messagesReviewed": record.as_ref().map(|r| r.messages_reviewed).unwrap_or(0),
            "factsBefore": record.as_ref().map(|r| r.facts_before).unwrap_or(0),
            "summary": summary,
            "operations": record.as_ref().map(|r| json!(r.operations)).unwrap_or_else(|| json!([])),
            "preSnapshotId": self.pre_snapshot_id,
            "preSnapshotExpiresAt": expires_at,
            "error": self.error,
        })
    }
}

/// Owner decision on a review-mode dream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DreamReviewDecision {
    Apply,
    Discard,
}

pub struct Spec005DreamRepo {
    pool: PgPool,
}

const ELIGIBLE_MESSAGES_SQL: &str = r#"
    FROM channel_messages m
    JOIN channel_members cm ON cm.channel_id = m.channel_id AND cm.bot_id = $1
    JOIN channels c ON c.id = m.channel_id
    WHERE m.sequence > $2
      AND m.sender_kind IN ('user', 'agent')
      AND m.message_status = 'completed'
      AND c.archived_at IS NULL
      AND btrim(m.content) <> ''
"#;

const DREAM_RUN_SELECT: &str = r#"
    SELECT r.id, r.bot_id, r.status, r.result_summary, r.error, r.started_at, r.completed_at,
           r.created_at, s.id AS pre_snapshot_id, s.created_at AS pre_snapshot_created_at
    FROM runs r
    LEFT JOIN LATERAL (
        SELECT ms.id, ms.created_at FROM memory_snapshots ms
        WHERE ms.bot_id = r.bot_id AND ms.kind = 'pre_curation' AND ms.run_id = r.id
          AND ms.created_at >= now() - make_interval(days => $3)
        ORDER BY ms.seq ASC LIMIT 1
    ) s ON true
    WHERE r.bot_id = $1 AND r.origin = 'curation'
"#;

fn row_to_dream_run(r: &sqlx::postgres::PgRow) -> Result<DreamRunRow, DbError> {
    Ok(DreamRunRow {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        status: r.try_get("status")?,
        result_summary: r.try_get("result_summary")?,
        error: r.try_get("error")?,
        started_at: r.try_get("started_at")?,
        completed_at: r.try_get("completed_at")?,
        created_at: r.try_get("created_at")?,
        pre_snapshot_id: r.try_get("pre_snapshot_id")?,
        pre_snapshot_created_at: r.try_get("pre_snapshot_created_at")?,
    })
}

impl Spec005DreamRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn emit_changed(&self, bot_id: Uuid, payload: Value) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::MEMORY_CURATION_CHANGED.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Count memory, new owner messages and pending reviews to decide whether to dream.
    pub async fn check_dream_eligibility(&self, bot_id: Uuid) -> Result<DreamEligibility, DbError> {
        let mem = Spec005MemoryRepo::new(self.pool.clone());
        let cfg = mem.get_or_default_curation(bot_id).await?;
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM memory_facts \
             WHERE bot_id = $1 AND scope = 'agent' AND deleted_at IS NULL",
        )
        .bind(bot_id)
        .fetch_one(&self.pool)
        .await?;
        // Baseline = start of the last successful dream (skips and failures never reset it).
        let last_dream_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT MAX(COALESCE(started_at, created_at)) FROM runs \
             WHERE bot_id = $1 AND origin = 'curation' AND status = 'completed'",
        )
        .bind(bot_id)
        .fetch_one(&self.pool)
        .await?;
        let memory_changed = match last_dream_at {
            None => active_count > 0,
            Some(ts) => {
                sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM memory_snapshots \
                 WHERE bot_id = $1 AND source <> 'curation' AND created_at > $2)",
                )
                .bind(bot_id)
                .bind(ts)
                .fetch_one(&self.pool)
                .await?
            }
        };
        let row = sqlx::query(&format!(
            "SELECT COUNT(*) FILTER (WHERE m.sender_kind = 'user')::bigint AS owner_count, \
                    COALESCE(MAX(m.sequence), 0)::bigint AS latest {ELIGIBLE_MESSAGES_SQL}"
        ))
        .bind(bot_id)
        .bind(cfg.dream_message_cursor)
        .fetch_one(&self.pool)
        .await?;
        Ok(DreamEligibility {
            active_count,
            new_owner_messages: row.try_get("owner_count")?,
            latest_sequence: row.try_get("latest")?,
            memory_changed,
            pending_review_run_id: cfg.pending_review_run_id,
            apply_mode: DreamApplyMode::parse(&cfg.apply_mode).unwrap_or(DreamApplyMode::Auto),
            message_cursor: cfg.dream_message_cursor,
        })
    }

    /// Gather the newest transcript messages after `cursor`, grouped per channel and truncated.
    pub async fn load_dream_material(
        &self,
        bot_id: Uuid,
        cursor: i64,
    ) -> Result<DreamMaterial, DbError> {
        let rows = sqlx::query(&format!(
            "SELECT m.sequence, m.channel_id, c.kind, c.name, m.sender_kind, m.sender_bot_id, \
                    sb.name AS sender_bot_name, m.content, m.created_at \
             FROM (SELECT m.id {ELIGIBLE_MESSAGES_SQL} ORDER BY m.sequence DESC LIMIT $3) m0 \
             JOIN channel_messages m ON m.id = m0.id \
             JOIN channels c ON c.id = m.channel_id \
             LEFT JOIN bots sb ON sb.id = m.sender_bot_id \
             ORDER BY m.sequence DESC"
        ))
        .bind(bot_id)
        .bind(cursor)
        .bind(DREAM_MAX_MESSAGES)
        .fetch_all(&self.pool)
        .await?;

        let mut material = DreamMaterial::default();
        let mut budget = DREAM_MAX_TOTAL_CHARS;
        let mut order: Vec<Uuid> = Vec::new();
        let mut sessions: HashMap<Uuid, DreamSession> = HashMap::new();
        for r in &rows {
            let sequence: i64 = r.try_get("sequence")?;
            material.max_sequence = material.max_sequence.max(sequence);
            let content: String = r.try_get("content")?;
            let content = truncate_chars(&content, DREAM_MAX_MESSAGE_CHARS);
            let cost = content.chars().count();
            if cost > budget {
                break;
            }
            budget -= cost;
            let sender_kind: String = r.try_get("sender_kind")?;
            let sender_bot_id: Option<Uuid> = r.try_get("sender_bot_id")?;
            let sender = if sender_kind == "user" {
                "Owner".to_owned()
            } else if sender_bot_id == Some(bot_id) {
                "You".to_owned()
            } else {
                r.try_get::<Option<String>, _>("sender_bot_name")?
                    .unwrap_or_else(|| "Another bot".to_owned())
            };
            let channel_id: Uuid = r.try_get("channel_id")?;
            let session = sessions.entry(channel_id).or_insert_with(|| {
                order.push(channel_id);
                let kind: String = r.try_get("kind").unwrap_or_default();
                let name: Option<String> = r.try_get("name").unwrap_or(None);
                let title = match (kind.as_str(), name) {
                    (_, Some(n)) if !n.trim().is_empty() => n,
                    ("bot_dm", _) => "Direct chat with owner".to_owned(),
                    ("group", _) => "Group chat".to_owned(),
                    _ => "Conversation".to_owned(),
                };
                DreamSession {
                    channel_id,
                    kind,
                    title,
                    messages: Vec::new(),
                }
            });
            session.messages.push(DreamMessage {
                sequence,
                sender,
                content,
                created_at: r.try_get("created_at")?,
            });
            material.message_count += 1;
        }
        // Rows were newest-first; present sessions and messages oldest-first.
        order.reverse();
        for id in order {
            if let Some(mut s) = sessions.remove(&id) {
                s.messages.reverse();
                material.sessions.push(s);
            }
        }
        material
            .sessions
            .sort_by_key(|s| s.messages.first().map(|m| m.sequence).unwrap_or(0));
        Ok(material)
    }

    /// Advance the transcript cursor and (optionally) mark a dream as awaiting review.
    pub async fn record_dream_outcome(
        &self,
        bot_id: Uuid,
        message_cursor: i64,
        pending_review_run_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE memory_curations
            SET dream_message_cursor = GREATEST(dream_message_cursor, $2),
                pending_review_run_id = COALESCE($3, pending_review_run_id),
                updated_at = now()
            WHERE bot_id = $1
            "#,
        )
        .bind(bot_id)
        .bind(message_cursor)
        .bind(pending_review_run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_apply_mode(&self, bot_id: Uuid, mode: DreamApplyMode) -> Result<(), DbError> {
        Spec005MemoryRepo::new(self.pool.clone())
            .get_or_default_curation(bot_id)
            .await?;
        sqlx::query(
            "UPDATE memory_curations SET apply_mode = $2, updated_at = now() WHERE bot_id = $1",
        )
        .bind(bot_id)
        .bind(mode.as_str())
        .execute(&self.pool)
        .await?;
        self.emit_changed(
            bot_id,
            json!({ "botId": bot_id, "applyMode": mode.as_str() }),
        )
        .await
    }

    pub async fn list_dreams(&self, bot_id: Uuid, limit: i64) -> Result<Vec<DreamRunRow>, DbError> {
        let rows = sqlx::query(&format!(
            "{DREAM_RUN_SELECT} ORDER BY r.created_at DESC LIMIT $2"
        ))
        .bind(bot_id)
        .bind(limit.clamp(1, 100))
        .bind(PRE_CURATION_SNAPSHOT_RETENTION_DAYS as i32)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_dream_run).collect()
    }

    pub async fn get_dream(
        &self,
        bot_id: Uuid,
        run_id: Uuid,
    ) -> Result<Option<DreamRunRow>, DbError> {
        let row = sqlx::query(&format!("{DREAM_RUN_SELECT} AND r.id = $2"))
            .bind(bot_id)
            .bind(run_id)
            .bind(PRE_CURATION_SNAPSHOT_RETENTION_DAYS as i32)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_dream_run).transpose()
    }

    /// Apply the selected proposals in order, updating each operation's status in place.
    async fn apply_proposals(
        &self,
        bot_id: Uuid,
        run_id: Uuid,
        operations: &mut [botseat_core::memory::DreamOperation],
        selected: Option<&HashSet<&str>>,
        actor_user_id: &str,
    ) -> Result<(), DbError> {
        let bot = sqlx::query("SELECT owner_user_id, ownership_epoch FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_one(&self.pool)
            .await?;
        let owner_user_id: String = bot.try_get("owner_user_id")?;
        let ownership_epoch: i32 = bot.try_get("ownership_epoch")?;
        let mem = Spec005MemoryRepo::new(self.pool.clone());
        for op in operations.iter_mut() {
            if op.status != "proposed" {
                continue;
            }
            if selected.is_some_and(|s| !s.contains(op.id.as_str())) {
                op.status = "discarded".to_owned();
                continue;
            }
            op.status = match op.action.as_str() {
                "add" => {
                    let tier = op
                        .tier
                        .as_deref()
                        .and_then(|t| t.parse::<MemoryTier>().ok())
                        .unwrap_or(MemoryTier::Note);
                    let (saved, duplicate, _) = mem
                        .add_memory_fact(&AddMemoryInput {
                            bot_id: Some(bot_id),
                            owner_user_id: owner_user_id.clone(),
                            scope: MemoryScope::Agent,
                            tier,
                            visibility_class: MemoryVisibility::PersonalPrivate,
                            fact: op.fact.clone(),
                            logical_id: None,
                            importance: 0.5,
                            origin: "curation".to_owned(),
                            source: "curation".to_owned(),
                            run_id: Some(run_id),
                            actor_user_id: Some(actor_user_id.to_owned()),
                            ownership_epoch,
                            reason: op.reason.clone(),
                        })
                        .await?;
                    op.logical_id = Some(saved.logical_id);
                    if duplicate { "skipped" } else { "applied" }.to_owned()
                }
                "retire" => {
                    let target = op.logical_id.clone().unwrap_or_default();
                    match mem.get_active_fact_origin(bot_id, &target).await? {
                        Some(origin) if !origin.eq_ignore_ascii_case("owner") => {
                            match mem
                                .retire_memory_fact(
                                    bot_id,
                                    &target,
                                    op.reason.as_deref().unwrap_or("dream"),
                                    "curation",
                                    Some(run_id),
                                    Some(actor_user_id),
                                )
                                .await
                            {
                                Ok(_) => "applied".to_owned(),
                                Err(DbError::Core(CoreError::NotFound { .. })) => {
                                    "skipped".to_owned()
                                }
                                Err(err) => return Err(err),
                            }
                        }
                        _ => "skipped".to_owned(),
                    }
                }
                _ => "skipped".to_owned(),
            };
        }
        Ok(())
    }

    /// Apply (all or selected) or discard the proposals of a review-mode dream.
    pub async fn resolve_dream_review(
        &self,
        bot_id: Uuid,
        run_id: Uuid,
        decision: DreamReviewDecision,
        operation_ids: Option<&[String]>,
        actor_user_id: &str,
    ) -> Result<DreamRunRow, DbError> {
        let not_pending = || {
            DbError::Core(CoreError::conflict(
                "dream_not_pending",
                "This dream is not waiting for review",
            ))
        };
        let run = self.get_dream(bot_id, run_id).await?.ok_or_else(|| {
            DbError::Core(CoreError::not_found("dream_not_found", "Dream not found"))
        })?;
        let mut record = run.record().ok_or_else(not_pending)?;
        if record.review.as_deref() != Some("pending") {
            return Err(not_pending());
        }
        // Atomically claim the review so concurrent requests cannot apply twice.
        let claimed = sqlx::query(
            "UPDATE memory_curations SET pending_review_run_id = NULL, updated_at = now() \
             WHERE bot_id = $1 AND pending_review_run_id = $2",
        )
        .bind(bot_id)
        .bind(run_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if claimed != 1 {
            return Err(not_pending());
        }

        let selected: Option<HashSet<&str>> =
            operation_ids.map(|ids| ids.iter().map(String::as_str).collect());
        if decision == DreamReviewDecision::Apply {
            if let Err(err) = self
                .apply_proposals(
                    bot_id,
                    run_id,
                    &mut record.operations,
                    selected.as_ref(),
                    actor_user_id,
                )
                .await
            {
                // Keep the dream reviewable: persist progress so far and restore the claim.
                let mut summary = run.result_summary.clone().unwrap_or_else(|| json!({}));
                if let Some(obj) = summary.as_object_mut() {
                    obj.insert("dream".to_owned(), json!(record));
                }
                let _ = sqlx::query(
                    "UPDATE runs SET result_summary = $2, updated_at = now() WHERE id = $1",
                )
                .bind(run_id)
                .bind(&summary)
                .execute(&self.pool)
                .await;
                let _ = sqlx::query(
                    "UPDATE memory_curations SET pending_review_run_id = $2 WHERE bot_id = $1",
                )
                .bind(bot_id)
                .bind(run_id)
                .execute(&self.pool)
                .await;
                return Err(err);
            }
        } else {
            for op in record.operations.iter_mut() {
                if op.status == "proposed" {
                    op.status = "discarded".to_owned();
                }
            }
        }
        let review = if decision == DreamReviewDecision::Apply
            && record
                .operations
                .iter()
                .any(|op| op.status == "applied" || op.status == "skipped")
        {
            "applied"
        } else {
            "discarded"
        };
        record.review = Some(review.to_owned());
        record.reviewed_at = Some(Utc::now());

        let mut summary = run.result_summary.clone().unwrap_or_else(|| json!({}));
        if let Some(obj) = summary.as_object_mut() {
            obj.insert("dream".to_owned(), json!(record));
        }
        sqlx::query("UPDATE runs SET result_summary = $2, updated_at = now() WHERE id = $1")
            .bind(run_id)
            .bind(&summary)
            .execute(&self.pool)
            .await?;
        self.emit_changed(
            bot_id,
            json!({ "botId": bot_id, "dreamId": run_id, "review": review }),
        )
        .await?;
        self.get_dream(bot_id, run_id).await?.ok_or_else(|| {
            DbError::Core(CoreError::not_found("dream_not_found", "Dream not found"))
        })
    }
}
