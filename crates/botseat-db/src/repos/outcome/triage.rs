//! Apply a planner classification once, including child creation and follow-up planning.
use super::memory_sync::{sync_note_library_in_tx, sync_note_memory_in_tx};
use crate::{DbError, JobQueueRepo, OutcomeEventMeta, OutcomeRepo};
use botseat_core::{
    enums::{JobQueueName, OutcomeKind, OutcomeThreadRole},
    event_topics,
    ids::new_uuid_v7,
    models::{EnqueueJob, Outcome},
    outcome::{
        CreateOutcomeValidation, OutcomeErrors, initial_status_for_kind, validate_create_outcome,
    },
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    #[serde(alias = "targetKind", alias = "target_kind")]
    pub kind: OutcomeKind,
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub scheduled_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub bot_id: Option<Uuid>,
    #[serde(skip)]
    pub sync_to_memory: Option<bool>,
}

pub fn can_classify(source: &Outcome) -> bool {
    source.kind == OutcomeKind::Note
        && source.status == "active"
        && matches!(
            source.metadata["triageStatus"].as_str(),
            Some("pending" | "failed")
        )
}

async fn publish(
    tx: &mut Transaction<'_, Postgres>,
    item: &Outcome,
    created: bool,
) -> Result<(), DbError> {
    OutcomeRepo::emit_outcome_event_in_tx(tx, &OutcomeEventMeta {
        internal_topic: if created { event_topics::OUTCOME_CREATED } else { event_topics::OUTCOME_STATUS_CHANGED },
        outcome_id: item.id, contract_revision: Some(item.current_contract_revision), work_item_id: None,
        run_id: None, actor_id: &item.owner_id, correlation_id: None, idempotency_key: None,
        payload: json!({"kind":item.kind,"status":item.status,"triageStatus":item.metadata["triageStatus"]}),
    }).await?;
    Ok(())
}

async fn enqueue_plan(tx: &mut Transaction<'_, Postgres>, item: &Outcome) -> Result<(), DbError> {
    let thread = OutcomeRepo::get_or_create_thread_in_tx(
        tx,
        item.id,
        OutcomeThreadRole::Planner,
        item.lead_bot_id,
    )
    .await?;
    let key = format!("triage-plan:{}", item.id);
    let turn = OutcomeRepo::append_turn_in_tx(
        tx,
        thread.id,
        None,
        Some(&key),
        "plan",
        "queued",
        &json!({"planMode":"contract_plan","trigger":"triage"}),
    )
    .await?;
    let mut job = EnqueueJob::new(
        JobQueueName::Outcome,
        json!({
            "kind":"plan_turn","planMode":"contract_plan","outcomeId":item.id,"turnId":turn.id,"actorId":item.owner_id
        }),
    );
    job.dedupe_key = Some(key);
    JobQueueRepo::enqueue_deduped_in_tx(tx, &job).await?;
    Ok(())
}

/// Keep the user-selected Bot. A model response cannot change the owner or assign a different Bot.
fn project(item: &mut Outcome, target: Target, child: bool) -> Result<(), DbError> {
    if let Some(bot_id) = target.bot_id {
        item.lead_bot_id = Some(bot_id);
    }
    if let Some(sync) = target.sync_to_memory {
        item.metadata["syncToMemory"] = json!(sync);
    }
    if let Some(title) = target.title {
        item.title = title.trim().to_owned();
    } else if child {
        return Err(OutcomeErrors::invalid_request("Split item requires title").into());
    }
    if let Some(description) = target.description {
        item.metadata["description"] = json!(description);
    }
    item.due_at = target.due_at.or(item.due_at);
    item.metadata["scheduledAt"] = json!(target.scheduled_at);
    item.kind = target.kind;
    validate_create_outcome(&CreateOutcomeValidation {
        kind: item.kind,
        title: &item.title,
        description: item.metadata["description"].as_str(),
        bot_id: item.lead_bot_id,
        due_at: item.due_at,
        scheduled_at: target.scheduled_at,
        prepare_at: None,
        sync_to_memory: None,
        budget: None,
        urgency: None,
    })?;
    item.status = if item.kind == OutcomeKind::Standard {
        "planning"
    } else {
        initial_status_for_kind(item.kind, false)
    }
    .to_owned();
    if matches!(
        item.kind,
        OutcomeKind::Standard | OutcomeKind::Tracked | OutcomeKind::ScheduledOnce
    ) {
        item.executor = "bot".to_owned();
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum Classification {
    SingleConvert {
        #[serde(flatten)]
        target: Target,
    },
    SplitFromNote {
        #[serde(rename = "splitItems", alias = "split_items")]
        items: Vec<Target>,
    },
}

impl Classification {
    pub fn todo() -> Self {
        Self::SingleConvert {
            target: Target {
                kind: OutcomeKind::Todo,
                title: None,
                description: None,
                due_at: None,
                scheduled_at: None,
                bot_id: None,
                sync_to_memory: None,
            },
        }
    }
}

pub async fn classify(
    pool: &PgPool,
    id: Uuid,
    revision: i32,
    input: Classification,
) -> Result<(Outcome, Vec<Outcome>), DbError> {
    let mut tx = pool.begin().await?;
    OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
    let mut source = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
        .await?
        .ok_or_else(OutcomeErrors::outcome_not_found)?;
    if !can_classify(&source) || source.revision != revision {
        return Err(OutcomeErrors::outcome_revision_conflict(revision, source.revision).into());
    }
    let mut children = Vec::new();
    match input {
        Classification::SingleConvert { target } => {
            project(&mut source, target, false)?;
            source.metadata["triageStatus"] = json!("classified");
        }
        Classification::SplitFromNote { items } => {
            if items.is_empty() {
                return Err(OutcomeErrors::invalid_request("Missing splitItems").into());
            }
            for target in items {
                let now = Utc::now();
                let mut item = Outcome {
                    id: new_uuid_v7(),
                    revision: 1,
                    created_at: now,
                    updated_at: now,
                    summary: target.description.clone(),
                    metadata: json!({"parentOutcomeId":id}),
                    ..source.clone()
                };
                project(&mut item, target, true)?;
                OutcomeRepo::insert_outcome_in_tx(&mut tx, &item).await?;
                children.push(item);
            }
            source.metadata["triageStatus"] = json!("split");
        }
    }
    let source = OutcomeRepo::save_outcome_in_tx(&mut tx, &source, Some(revision)).await?;
    if source.kind != OutcomeKind::Note {
        super::memory_sync::retire_note_in_tx(&mut tx, &source).await?;
    }
    for item in std::iter::once(&source).chain(&children) {
        if let Some(bot_id) = item.lead_bot_id {
            let owned:bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM bots WHERE id = $1 AND owner_user_id = $2 AND status = 'active')")
                .bind(bot_id).bind(&item.owner_id).fetch_one(&mut *tx).await?;
            if !owned {
                return Err(
                    OutcomeErrors::outcome_bot_required("Select an active Bot you own").into(),
                );
            }
        }
        if item.kind == OutcomeKind::Standard {
            enqueue_plan(&mut tx, item).await?;
        }
        sync_note_memory_in_tx(&mut tx, item).await?;
        sync_note_library_in_tx(&mut tx, item).await?;
        publish(&mut tx, item, item.id != id).await?;
    }
    tx.commit().await?;
    Ok((source, children))
}

pub async fn record_failure(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), DbError> {
    if let Some(mut source) = OutcomeRepo::get_outcome_in_tx(tx, id).await?
        && can_classify(&source)
        && source.metadata["triageStatus"] == "pending"
    {
        source.metadata["triageStatus"] = json!("failed");
        OutcomeRepo::save_outcome_in_tx(tx, &source, None).await?;
        publish(tx, &source, false).await?;
    }
    Ok(())
}
