//! HTTP REST routes for Unified Outcome CRUD, Intake, Conversion, Actions (`FP-038`),
//! Planning/Review Threads, Contract Revisions & Approval, and Orthogonal Schedule (`FP-039`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    ContractRevisionStatus, JobQueueName, OutcomeKind, OutcomeThreadRole, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::OutcomeListCursor;
use botseat_core::models::{
    EnqueueJob, Outcome, OutcomeContractRevision, OutcomeCriterion, OutcomeWorkItem,
};
use botseat_core::outcome::{
    ContractDraft, CreateOutcomeValidation, OutcomeAction, OutcomeErrors, PlanTask,
    compute_contract_hash, detect_contract_conflicts, evaluate_outcome_action,
    initial_status_for_kind, validate_convert_outcome, validate_create_outcome, validate_plan_dag,
    validate_work_item_schedule_edit,
};
use botseat_db::{JobQueueRepo, OutcomeEventMeta, OutcomeListFilter, OutcomeRepo};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::memory_sync::{
    retire_note_in_tx, sync_note_library_in_tx, sync_note_memory_in_tx,
    sync_outcome_attachments_library_in_tx,
};
use crate::outcome::owner::{
    assert_model_override_allowed, assert_outcome_acceptance_authority,
    assert_outcome_dispatch_enabled, build_outcome_detail, fetch_outcome_or_not_found,
    insert_contract_facts, outcome_summary_json, outcome_write_idempotent, require_outcome_owner,
};
use crate::state::AppState;

// ============================================================================
// Request / Query DTOs
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListOutcomesQuery {
    pub kinds: Option<String>,
    pub statuses: Option<String>,
    pub view: Option<String>,
    pub tag: Option<String>,
    pub tags: Option<String>,
    pub bot_id: Option<Uuid>,
    pub query: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub include_archived: Option<bool>,
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOutcomeRequest {
    pub kind: OutcomeKind,
    pub title: String,
    pub bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub attachments: Option<Vec<Value>>,
    pub tags: Option<Vec<String>>,
    pub urgency: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub prepare_at: Option<DateTime<Utc>>,
    pub prepare_instruction: Option<String>,
    pub follow_up_at: Option<DateTime<Utc>>,
    pub sync_to_memory: Option<bool>,
    pub budget: Option<Value>,
    pub parent_outcome_id: Option<Uuid>,
    pub auto_plan: Option<bool>,
    pub model_override: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeIntakeRequest {
    pub text: Option<String>,
    pub attachments: Option<Vec<Value>>,
    pub bot_id: Option<Uuid>,
    /// True when the owner named the Bot (an `@mention` or an explicit pick) instead of the
    /// default one; triage then hands the work to that Bot.
    #[serde(default)]
    pub bot_specified: bool,
    pub model_override: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOutcomeRequest {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub urgency: Option<String>,
    pub bot_id: Option<Uuid>,
    pub due_at: Option<Option<DateTime<Utc>>>,
    pub scheduled_at: Option<Option<DateTime<Utc>>>,
    pub prepare_at: Option<Option<DateTime<Utc>>>,
    pub follow_up_at: Option<Option<DateTime<Utc>>>,
    pub tags: Option<Vec<String>>,
    pub attachments: Option<Vec<Value>>,
    pub sync_to_memory: Option<bool>,
    pub expected_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertOutcomeRequest {
    pub target_kind: OutcomeKind,
    pub expected_revision: i32,
    pub bot_id: Option<Uuid>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
    pub auto_plan: Option<bool>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActOnOutcomeRequest {
    pub action: OutcomeAction,
    pub expected_revision: Option<i32>,
    pub bot_id: Option<Uuid>,
    pub snooze_until: Option<DateTime<Utc>>,
    pub close_summary: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelOutcomeRequest {
    pub reason: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPlanRequest {
    pub mode: Option<String>,
    pub prompt: Option<String>,
    pub expected_revision: Option<i32>,
    pub work_item_id: Option<Uuid>,
    pub model_override: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendThreadMessageRequest {
    pub text: String,
    pub mode: Option<String>,
    pub attachments: Option<Vec<Value>>,
    pub model_override: Option<String>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContractRevisionRequest {
    pub base_revision: Option<i32>,
    pub plan_mode: Option<String>,
    pub contract: ContractDraft,
    pub plan: Option<Vec<PlanTask>>,
    pub change_summary: Option<String>,
    pub source_decision_id: Option<Uuid>,
    pub waived_criterion_ordinals: Option<Vec<i32>>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveContractRevisionRequest {
    pub expected_revision: i32,
    pub confirmation_text: String,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOutcomeRunRequest {
    pub expected_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetOutcomeDueRequest {
    pub due_at: Option<DateTime<Utc>>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkItemScheduleRequest {
    pub scheduled_at: Option<DateTime<Utc>>,
    pub due_at: Option<DateTime<Utc>>,
    pub estimate_minutes: Option<i32>,
    pub client_request_id: String,
}

// ============================================================================
// Handlers — FP-038
// ============================================================================

/// `GET /api/v0/outcomes`
pub async fn list_outcomes_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListOutcomesQuery>,
) -> ApiResult<Response> {
    let from = match q.from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            DateTime::parse_from_rfc3339(raw)
                .map_err(|_| {
                    OutcomeErrors::invalid_outcome_query("Invalid 'from' RFC3339 timestamp")
                })?
                .with_timezone(&Utc),
        ),
        None => None,
    };
    let to = match q.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            DateTime::parse_from_rfc3339(raw)
                .map_err(|_| {
                    OutcomeErrors::invalid_outcome_query("Invalid 'to' RFC3339 timestamp")
                })?
                .with_timezone(&Utc),
        ),
        None => None,
    };
    if let (Some(f), Some(t)) = (from, to)
        && f >= t
    {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_query(
            "'from' must be strictly earlier than 'to'",
        )));
    }
    if let Some(lim) = q.limit
        && !(1..=100).contains(&lim)
    {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_query(
            "limit must be between 1 and 100",
        )));
    }
    if let Some(v) = q.view.as_deref()
        && !matches!(v, "all" | "needs_me" | "suggestions" | "history")
    {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_query(
            "view must be one of all, needs_me, suggestions, history",
        )));
    }

    let mut kinds = Vec::new();
    if let Some(ks) = q.kinds.as_deref() {
        for part in ks.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let parsed: OutcomeKind = part.parse().map_err(|_| {
                OutcomeErrors::invalid_outcome_query(format!("Invalid kind '{part}'"))
            })?;
            kinds.push(parsed);
        }
    }

    let statuses: Vec<String> = q
        .statuses
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut tags = Vec::new();
    if let Some(t) = q.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(t.to_owned());
    }
    if let Some(ts) = q.tags.as_deref() {
        for t in ts.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            tags.push(t.to_owned());
        }
    }

    let cursor = match q.cursor.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(OutcomeListCursor::decode(raw.trim())?),
        _ => None,
    };

    let repo = OutcomeRepo::new(state.pool.clone());
    let page = repo
        .list_outcomes_filtered(&OutcomeListFilter {
            owner_id: auth.user_id.clone(),
            kinds,
            statuses,
            view: q.view,
            tags,
            bot_id: q.bot_id,
            query: q.query,
            from,
            to,
            include_archived: q.include_archived.unwrap_or(false),
            cursor,
            limit: q.limit.unwrap_or(30),
        })
        .await?;

    let ids: Vec<_> = page.items.iter().map(|o| o.id).collect();
    let facts = repo.list_contract_facts(&ids).await?;
    let items: Vec<Value> = page
        .items
        .iter()
        .map(|o| {
            let mut summary = outcome_summary_json(o);
            if let Some(count) = o.metadata.get("actionableHumanCount") {
                summary["actionableHumanCount"] = count.clone();
            }
            if let Some(fact) = facts.get(&o.id) {
                insert_contract_facts(
                    &mut summary,
                    o,
                    fact.pending_revision,
                    fact.latest_planner_status.as_deref(),
                );
            }
            summary
        })
        .collect();
    Ok((
        StatusCode::OK,
        Json(json!({
            "items": items,
            "nextCursor": page.next_cursor,
        })),
    )
        .into_response())
}

/// `POST /api/v0/outcomes`
pub async fn create_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateOutcomeRequest>,
) -> ApiResult<Response> {
    assert_model_override_allowed(&auth, req.model_override.as_deref())?;
    validate_create_outcome(&CreateOutcomeValidation {
        kind: req.kind,
        title: &req.title,
        description: req.description.as_deref(),
        bot_id: req.bot_id,
        due_at: req.due_at,
        scheduled_at: req.scheduled_at,
        prepare_at: req.prepare_at,
        sync_to_memory: req.sync_to_memory,
        budget: req.budget.as_ref(),
        urgency: req.urgency.as_deref(),
    })?;

    let trigger_plan = req.kind == OutcomeKind::Standard && req.auto_plan != Some(false);
    if trigger_plan {
        assert_outcome_dispatch_enabled(&state.pool).await?;
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:create:{}", auth.user_id);

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let now = Utc::now();
            let outcome_id = new_uuid_v7();
            let initial_status = if trigger_plan {
                "planning"
            } else {
                initial_status_for_kind(req.kind, false)
            };

            let mut meta = serde_json::Map::new();
            if let Some(d) = &req.description {
                meta.insert("description".to_owned(), json!(d));
            }
            if let Some(atts) = &req.attachments {
                meta.insert("attachments".to_owned(), json!(atts));
            }
            if let Some(tags) = &req.tags {
                meta.insert("tags".to_owned(), json!(tags));
            }
            if let Some(sched) = req.scheduled_at {
                meta.insert("scheduledAt".to_owned(), json!(sched));
            }
            if let Some(prep) = req.prepare_at {
                meta.insert("prepareAt".to_owned(), json!(prep));
            }
            if let Some(pi) = &req.prepare_instruction {
                meta.insert("prepareInstruction".to_owned(), json!(pi));
            }
            if let Some(fu) = req.follow_up_at {
                meta.insert("followUpAt".to_owned(), json!(fu));
            }
            if let Some(sync) = req.sync_to_memory {
                meta.insert("syncToMemory".to_owned(), json!(sync));
            }
            if let Some(budget) = &req.budget {
                meta.insert("budget".to_owned(), budget.clone());
            }
            if let Some(parent) = req.parent_outcome_id {
                meta.insert("parentOutcomeId".to_owned(), json!(parent));
            }

            let outcome = Outcome {
                id: outcome_id,
                owner_id: auth.user_id.clone(),
                owner_user_id: Some(auth.user_id.clone()),
                enterprise_id: auth.enterprise_id.clone(),
                kind: req.kind,
                status: initial_status.to_owned(),
                urgency: req.urgency.clone().unwrap_or_else(|| "normal".to_owned()),
                executor: if req.bot_id.is_some() {
                    "bot".to_owned()
                } else {
                    "human".to_owned()
                },
                lead_bot_id: req.bot_id,
                channel_id: req.channel_id,
                title: req.title.trim().to_owned(),
                summary: req.summary.clone(),
                revision: 1,
                current_contract_revision: 0,
                due_at: req.due_at,
                accepted_at: None,
                brief_cache: None,
                metadata: Value::Object(meta),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };

            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            sync_note_memory_in_tx(&mut tx, &outcome).await?;
            sync_note_library_in_tx(&mut tx, &outcome).await?;
            sync_outcome_attachments_library_in_tx(&mut tx, &outcome).await?;
            if outcome.kind == OutcomeKind::ScheduledOnce {
                sync_scheduled_once_work_items_in_tx(&mut tx, &outcome, &auth.user_id).await?;
            }

            let mut turn_json = Value::Null;
            if trigger_plan {
                let thread = OutcomeRepo::get_or_create_thread_in_tx(
                    &mut tx,
                    outcome_id,
                    OutcomeThreadRole::Planner,
                    req.bot_id,
                )
                .await?;
                let turn = OutcomeRepo::append_turn_in_tx(
                    &mut tx,
                    thread.id,
                    None,
                    Some(&req.client_request_id),
                    "plan",
                    "queued",
                    &json!({
                        "planMode": "contract_plan",
                        "trigger": "create",
                        "modelOverride": req.model_override,
                    }),
                )
                .await?;
                turn_json = serde_json::to_value(&turn).unwrap_or(Value::Null);
            }

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CREATED,
                    outcome_id,
                    contract_revision: Some(0),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "kind": outcome.kind.as_str(),
                        "status": outcome.status,
                        "title": outcome.title,
                    }),
                },
            )
            .await?;
            if trigger_plan {
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "plan_turn",
                        "outcomeId": outcome_id,
                        "planMode": "contract_plan",
                        "turnId": turn_json.get("id"),
                        "actorId": auth.user_id,
                    }),
                );
                job.dedupe_key = Some(format!(
                    "outcome-plan:{outcome_id}:{}",
                    req.client_request_id
                ));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
            }

            tx.commit().await?;
            state.wakeup.notify();

            let mut detail = build_outcome_detail(&state.pool, &outcome).await?;
            if trigger_plan && let Some(obj) = detail.as_object_mut() {
                obj.insert("turn".to_owned(), turn_json);
            }
            let status = if trigger_plan {
                StatusCode::ACCEPTED
            } else {
                StatusCode::CREATED
            };
            Ok((status, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/intake` — immediately persists source note & dispatches async `triage` (202).
pub async fn intake_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<OutcomeIntakeRequest>,
) -> ApiResult<Response> {
    assert_model_override_allowed(&auth, req.model_override.as_deref())?;
    let has_text = req
        .text
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_atts = req.attachments.as_ref().is_some_and(|a| !a.is_empty());
    if !has_text && !has_atts {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Intake requires non-empty text or at least one attachment",
        )));
    }
    if req.text.as_deref().is_some_and(|t| t.len() > 128 * 1024) {
        return Err(ApiError::from(OutcomeErrors::planning_input_too_large(
            "Intake text exceeds 128 KiB limit",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:intake:{}", auth.user_id);

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let now = Utc::now();
            let outcome_id = new_uuid_v7();
            let raw_text = req.text.as_deref().unwrap_or("").trim();
            let title = if raw_text.is_empty() {
                "Untitled intake".to_owned()
            } else {
                botseat_core::outcome::truncate_chars(
                    raw_text.lines().next().unwrap_or(raw_text),
                    80,
                )
            };

            let outcome = Outcome {
                id: outcome_id,
                owner_id: auth.user_id.clone(),
                owner_user_id: Some(auth.user_id.clone()),
                enterprise_id: auth.enterprise_id.clone(),
                kind: OutcomeKind::Note,
                status: "active".to_owned(),
                urgency: "normal".to_owned(),
                executor: "human".to_owned(),
                lead_bot_id: req.bot_id,
                channel_id: None,
                title,
                summary: if raw_text.is_empty() {
                    None
                } else {
                    Some(botseat_core::outcome::truncate_chars(raw_text, 240))
                },
                revision: 1,
                current_contract_revision: 0,
                due_at: None,
                accepted_at: None,
                brief_cache: None,
                metadata: json!({
                    "description": raw_text,
                    "attachments": req.attachments.clone().unwrap_or_default(),
                    "triageStatus": "pending",
                    "intakeRawText": raw_text,
                    "intakeBotSpecified": req.bot_specified,
                }),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };

            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            sync_note_library_in_tx(&mut tx, &outcome).await?;
            sync_outcome_attachments_library_in_tx(&mut tx, &outcome).await?;

            let thread = OutcomeRepo::get_or_create_thread_in_tx(
                &mut tx,
                outcome_id,
                OutcomeThreadRole::Planner,
                req.bot_id,
            )
            .await?;
            let turn = OutcomeRepo::append_turn_in_tx(
                &mut tx,
                thread.id,
                None,
                Some(&req.client_request_id),
                "triage",
                "queued",
                &json!({
                    "planMode": "triage",
                    "trigger": "intake",
                    "text": raw_text,
                    "attachments": req.attachments.clone().unwrap_or_default(),
                    "modelOverride": req.model_override,
                }),
            )
            .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CREATED,
                    outcome_id,
                    contract_revision: Some(0),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "intake": true, "triageStatus": "pending" }),
                },
            )
            .await?;
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "triage",
                    "outcomeId": outcome_id,
                    "turnId": turn.id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-triage:{outcome_id}"));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;

            tx.commit().await?;
            state.wakeup.notify();

            let mut detail = build_outcome_detail(&state.pool, &outcome).await?;
            if let Some(obj) = detail.as_object_mut() {
                obj.insert(
                    "turn".to_owned(),
                    serde_json::to_value(&turn).unwrap_or(Value::Null),
                );
            }
            Ok((StatusCode::ACCEPTED, detail))
        },
    )
    .await
}

/// `GET /api/v0/outcomes/:id`
pub async fn get_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, id).await?;
    let detail = build_outcome_detail(&state.pool, &outcome).await?;
    Ok((StatusCode::OK, Json(detail)).into_response())
}

/// `GET /api/v0/outcomes/:id/attachments`
pub async fn get_outcome_attachments_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, id).await?;
    let atts = outcome
        .metadata
        .get("attachments")
        .cloned()
        .unwrap_or_else(|| json!([]));
    Ok((StatusCode::OK, Json(json!({ "attachments": atts }))).into_response())
}

/// `PATCH /api/v0/outcomes/:id`
pub async fn update_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateOutcomeRequest>,
) -> ApiResult<Response> {
    let existing = require_outcome_owner(&state, &auth, id).await?;
    let has_any = req.title.is_some()
        || req.summary.is_some()
        || req.description.is_some()
        || req.urgency.is_some()
        || req.bot_id.is_some()
        || req.due_at.is_some()
        || req.scheduled_at.is_some()
        || req.prepare_at.is_some()
        || req.follow_up_at.is_some()
        || req.tags.is_some()
        || req.attachments.is_some()
        || req.sync_to_memory.is_some();
    if !has_any {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "At least one editable field must be provided",
        )));
    }
    if req.sync_to_memory.is_some() && existing.kind != OutcomeKind::Note {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_kind(
            "syncToMemory is only permitted for kind 'note'",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:patch:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            if let Some(title) = &req.title {
                if title.trim().is_empty() {
                    return Err(ApiError::from(OutcomeErrors::invalid_request(
                        "title must not be empty",
                    )));
                }
                current.title = title.trim().to_owned();
            }
            if let Some(summary) = &req.summary {
                current.summary = Some(summary.clone());
            }
            if let Some(urg) = &req.urgency {
                if !matches!(urg.as_str(), "low" | "normal" | "high") {
                    return Err(ApiError::from(OutcomeErrors::invalid_request(
                        "urgency must be low, normal, or high",
                    )));
                }
                current.urgency = urg.clone();
            }
            if let Some(bid) = req.bot_id {
                current.lead_bot_id = Some(bid);
            }
            if let Some(due_opt) = req.due_at {
                current.due_at = due_opt;
            }
            let meta = current
                .metadata
                .as_object_mut()
                .expect("outcome metadata is JSON object");
            if let Some(desc) = &req.description {
                meta.insert("description".to_owned(), json!(desc));
            }
            if let Some(sched) = req.scheduled_at {
                meta.insert("scheduledAt".to_owned(), json!(sched));
            }
            if let Some(prep) = req.prepare_at {
                meta.insert("prepareAt".to_owned(), json!(prep));
            }
            if let Some(fu) = req.follow_up_at {
                meta.insert("followUpAt".to_owned(), json!(fu));
            }
            let normalized_note_tags = if current.kind == OutcomeKind::Note
                && let Some(raw_tags) = &req.tags
            {
                Some(botseat_core::library::validate_and_normalize_custom_tags(
                    raw_tags,
                )?)
            } else {
                None
            };
            if let Some(clean_tags) = &normalized_note_tags {
                meta.insert("tags".to_owned(), json!(clean_tags));
            } else if let Some(tags) = &req.tags {
                meta.insert("tags".to_owned(), json!(tags));
            }
            if let Some(atts) = &req.attachments {
                meta.insert("attachments".to_owned(), json!(atts));
            }
            if let Some(sync) = req.sync_to_memory {
                meta.insert("syncToMemory".to_owned(), json!(sync));
            }

            let updated =
                OutcomeRepo::save_outcome_in_tx(&mut tx, &current, Some(req.expected_revision))
                    .await?;
            sync_note_memory_in_tx(&mut tx, &updated).await?;
            sync_note_library_in_tx(&mut tx, &updated).await?;
            if let Some(clean_tags) = &normalized_note_tags {
                sqlx::query(
                    "UPDATE library_entries SET custom_tags = $2, updated_at = now() WHERE dedupe_key = $1",
                )
                .bind(format!("note:{}", updated.id))
                .bind(clean_tags)
                .execute(&mut *tx)
                .await?;
            } else if updated.kind != OutcomeKind::Note {
                // Keep any legacy `note:<id>` library card in sync if this outcome was previously converted.
                let snippet = updated
                    .metadata
                    .get("description")
                    .and_then(Value::as_str)
                    .or(updated.summary.as_deref())
                    .map(|s| botseat_core::outcome::truncate_chars(s.trim(), 240));
                let legacy_tags = req
                    .tags
                    .as_ref()
                    .map(|raw| botseat_core::library::validate_and_normalize_custom_tags(raw))
                    .transpose()?;
                sqlx::query(
                    r#"
                    UPDATE library_entries
                    SET title = $2,
                        search_snippet = $3,
                        custom_tags = COALESCE($4, custom_tags),
                        updated_at = now()
                    WHERE owner_id = $1 AND dedupe_key = $5
                    "#,
                )
                .bind(&updated.owner_id)
                .bind(&updated.title)
                .bind(&snippet)
                .bind(legacy_tags)
                .bind(format!("note:{}", updated.id))
                .execute(&mut *tx)
                .await?;
            }
            sync_outcome_attachments_library_in_tx(&mut tx, &updated).await?;
            if updated.kind == OutcomeKind::ScheduledOnce
                && (req.scheduled_at.is_some()
                    || req.prepare_at.is_some()
                    || req.bot_id.is_some()
                    || req.description.is_some()
                    || req.title.is_some())
            {
                sync_scheduled_once_work_items_in_tx(&mut tx, &updated, &auth.user_id).await?;
            }

            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/convert`
pub async fn convert_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ConvertOutcomeRequest>,
) -> ApiResult<Response> {
    let existing = require_outcome_owner(&state, &auth, id).await?;
    let eff_bot = req.bot_id.or(existing.lead_bot_id);
    let eff_desc = req
        .description
        .as_deref()
        .or_else(|| existing.metadata.get("description").and_then(Value::as_str))
        .or(existing.summary.as_deref());
    let next_status = validate_convert_outcome(
        existing.kind,
        &existing.status,
        req.target_kind,
        eff_bot,
        req.scheduled_at,
        eff_desc,
    )?;

    let trigger_plan = req.target_kind == OutcomeKind::Standard && req.auto_plan != Some(false);
    if trigger_plan {
        assert_outcome_dispatch_enabled(&state.pool).await?;
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:convert:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            let prev_kind = current.kind;
            current.kind = req.target_kind;
            current.status = if trigger_plan {
                "planning".to_owned()
            } else {
                next_status.to_owned()
            };
            current.lead_bot_id = eff_bot;
            if let Some(obj) = current.metadata.as_object_mut() {
                if let Some(sched) = req.scheduled_at {
                    obj.insert("scheduledAt".to_owned(), json!(sched));
                }
                if let Some(desc) = &req.description {
                    obj.insert("description".to_owned(), json!(desc));
                }
                obj.insert("convertedFromKind".to_owned(), json!(prev_kind.as_str()));
            }

            let updated =
                OutcomeRepo::save_outcome_in_tx(&mut tx, &current, Some(req.expected_revision))
                    .await?;
            if prev_kind == OutcomeKind::Note && updated.kind != OutcomeKind::Note {
                retire_note_in_tx(&mut tx, &updated).await?;
            }

            let mut turn_json = Value::Null;
            if trigger_plan {
                let thread = OutcomeRepo::get_or_create_thread_in_tx(
                    &mut tx,
                    id,
                    OutcomeThreadRole::Planner,
                    updated.lead_bot_id,
                )
                .await?;
                let turn = OutcomeRepo::append_turn_in_tx(
                    &mut tx,
                    thread.id,
                    None,
                    Some(&req.client_request_id),
                    "plan",
                    "queued",
                    &json!({ "planMode": "contract_plan", "trigger": "convert" }),
                )
                .await?;
                turn_json = serde_json::to_value(&turn).unwrap_or(Value::Null);
            }

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "previousKind": prev_kind.as_str(),
                        "kind": updated.kind.as_str(),
                        "status": updated.status,
                    }),
                },
            )
            .await?;
            if trigger_plan {
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "plan_turn",
                        "outcomeId": id,
                        "planMode": "contract_plan",
                        "turnId": turn_json.get("id"),
                        "actorId": auth.user_id,
                    }),
                );
                job.dedupe_key = Some(format!("outcome-plan:{id}:{}", req.client_request_id));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
            }

            tx.commit().await?;
            state.wakeup.notify();

            let mut detail = build_outcome_detail(&state.pool, &updated).await?;
            if trigger_plan && let Some(obj) = detail.as_object_mut() {
                obj.insert("turn".to_owned(), turn_json);
            }
            let status = if trigger_plan {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            Ok((status, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/actions`
pub async fn act_on_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ActOnOutcomeRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:action:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            let resume_status = current
                .metadata
                .get("resumeStatus")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let eff_bot = req.bot_id.or(current.lead_bot_id);
            let transition = evaluate_outcome_action(
                current.kind,
                &current.status,
                resume_status.as_deref(),
                req.action,
                eff_bot.is_some(),
                req.snooze_until,
            )?;

            let prev_status = current.status.clone();
            if req.action == OutcomeAction::Pause
                && let Some(obj) = current.metadata.as_object_mut()
            {
                obj.insert("resumeStatus".to_owned(), json!(prev_status));
            }
            if let Some(snooze) = req.snooze_until
                && let Some(obj) = current.metadata.as_object_mut()
            {
                obj.insert("snoozeUntil".to_owned(), json!(snooze));
            }
            if transition.clear_snooze
                && let Some(obj) = current.metadata.as_object_mut()
            {
                obj.remove("snoozeUntil");
            }
            if let Some(cs) = &req.close_summary
                && let Some(obj) = current.metadata.as_object_mut()
            {
                obj.insert("closeSummary".to_owned(), json!(cs));
            }

            current.kind = transition.next_kind;
            current.status = transition.next_status;
            if req.bot_id.is_some() {
                current.lead_bot_id = req.bot_id;
            }
            if let Some(arch) = transition.set_archived {
                current.archived_at = if arch { Some(Utc::now()) } else { None };
            }
            if transition.set_accepted {
                current.accepted_at = Some(Utc::now());
            }
            if transition.set_cancelled {
                if let Some(obj) = current.metadata.as_object_mut() {
                    obj.insert("cancelledAt".to_owned(), json!(Utc::now()));
                }
                sqlx::query(
                    r#"
                UPDATE outcome_work_items
                SET status = 'cancelled', updated_at = now()
                WHERE outcome_id = $1
                  AND status NOT IN ('completed', 'accepted', 'cancelled', 'failed')
                "#,
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
            }

            let updated =
                OutcomeRepo::save_outcome_in_tx(&mut tx, &current, req.expected_revision).await?;
            sync_note_memory_in_tx(&mut tx, &updated).await?;
            sync_note_library_in_tx(&mut tx, &updated).await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_STATUS_CHANGED,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "action": req.action,
                        "previousStatus": prev_status,
                        "status": updated.status,
                    }),
                },
            )
            .await?;

            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/cancel`
pub async fn cancel_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<CancelOutcomeRequest>,
) -> ApiResult<Response> {
    let act_req = ActOnOutcomeRequest {
        action: OutcomeAction::Cancel,
        expected_revision: None,
        bot_id: None,
        snooze_until: None,
        close_summary: req.reason,
        client_request_id: req.client_request_id,
    };
    act_on_outcome_handler(State(state), Extension(auth), Path(id), Json(act_req)).await
}

// ============================================================================
// Handlers — FP-039 (Threads, Contracts, Approval, Orthogonal Schedule)
// ============================================================================

/// `POST /api/v0/outcomes/:id/plan`
pub async fn request_outcome_plan_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<RequestPlanRequest>,
) -> ApiResult<Response> {
    let existing = require_outcome_owner(&state, &auth, id).await?;
    assert_outcome_dispatch_enabled(&state.pool).await?;
    assert_model_override_allowed(&auth, req.model_override.as_deref())?;

    let mode = req.mode.as_deref().unwrap_or("contract_plan");
    if !matches!(mode, "triage" | "advice" | "contract_plan") {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "mode must be one of triage, advice, contract_plan",
        )));
    }
    if let Some(exp) = req.expected_revision
        && exp != existing.revision
    {
        return Err(ApiError::from(OutcomeErrors::outcome_revision_conflict(
            exp,
            existing.revision,
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:plan:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            let thread = OutcomeRepo::get_or_create_thread_in_tx(
                &mut tx,
                id,
                OutcomeThreadRole::Planner,
                current.lead_bot_id,
            )
            .await?;
            let purpose = if current.current_contract_revision > 0 {
                "replan"
            } else {
                "plan"
            };
            let turn = OutcomeRepo::append_turn_in_tx(
                &mut tx,
                thread.id,
                None,
                Some(&req.client_request_id),
                purpose,
                "queued",
                &json!({
                    "planMode": mode,
                    "prompt": req.prompt,
                    "workItemId": req.work_item_id,
                    "modelOverride": req.model_override,
                }),
            )
            .await?;

            let updated =
                OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
                    .await?;

            if purpose == "replan" {
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_REPLAN_REQUESTED,
                        outcome_id: id,
                        contract_revision: Some(updated.current_contract_revision),
                        work_item_id: req.work_item_id,
                        run_id: None,
                        actor_id: &auth.user_id,
                        correlation_id: None,
                        idempotency_key: Some(&req.client_request_id),
                        payload: json!({ "turnId": turn.id, "mode": mode }),
                    },
                )
                .await?;
            }
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "plan_turn",
                    "outcomeId": id,
                    "planMode": mode,
                    "turnId": turn.id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-turn:{}", turn.id));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;

            tx.commit().await?;
            state.wakeup.notify();

            Ok((
                StatusCode::ACCEPTED,
                json!({
                    "outcome": outcome_summary_json(&updated),
                    "turn": turn,
                }),
            ))
        },
    )
    .await
}

/// `GET /api/v0/outcomes/:id/thread`
pub async fn get_outcome_thread_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let threads = repo.list_threads_for_outcome(id).await?;

    let mut planner_turns = Vec::new();
    let mut reviewer_turns = Vec::new();
    let mut planner_thread = Value::Null;
    let mut reviewer_thread = Value::Null;

    for th in threads {
        let turns = repo.list_turns_for_thread(th.id).await?;
        match th.role {
            OutcomeThreadRole::Planner => {
                planner_thread = serde_json::to_value(&th).unwrap_or(Value::Null);
                planner_turns = turns;
            }
            OutcomeThreadRole::Reviewer => {
                reviewer_thread = serde_json::to_value(&th).unwrap_or(Value::Null);
                reviewer_turns = turns;
            }
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "outcomeId": id,
            "plannerThread": planner_thread,
            "plannerTurns": planner_turns,
            "reviewerThread": reviewer_thread,
            "reviewerTurns": reviewer_turns,
        })),
    )
        .into_response())
}

/// `POST /api/v0/outcomes/:id/thread/messages`
pub async fn post_outcome_thread_message_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<SendThreadMessageRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    assert_model_override_allowed(&auth, req.model_override.as_deref())?;
    if req.text.trim().is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Thread message text must not be empty",
        )));
    }
    if req.text.len() > 128 * 1024 {
        return Err(ApiError::from(OutcomeErrors::planning_input_too_large(
            "Thread message exceeds 128 KiB limit",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:thread-msg:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            let thread = OutcomeRepo::get_or_create_thread_in_tx(
                &mut tx,
                id,
                OutcomeThreadRole::Planner,
                current.lead_bot_id,
            )
            .await?;
            let turn = OutcomeRepo::append_turn_in_tx(
                &mut tx,
                thread.id,
                None,
                Some(&req.client_request_id),
                "owner_message",
                "queued",
                &json!({
                    "planMode": req.mode.clone().unwrap_or_else(|| "contract_plan".to_owned()),
                    "text": req.text,
                    "attachments": req.attachments.clone().unwrap_or_default(),
                    "modelOverride": req.model_override,
                    "outcomeRevision": current.revision,
                }),
            )
            .await?;
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "plan_turn",
                    "outcomeId": id,
                    "planMode": req.mode.clone().unwrap_or_else(|| "contract_plan".to_owned()),
                    "turnId": turn.id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-turn:{}", turn.id));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;

            tx.commit().await?;
            state.wakeup.notify();

            Ok((StatusCode::ACCEPTED, json!({ "turn": turn })))
        },
    )
    .await
}

/// `GET /api/v0/outcomes/:id/revisions`
pub async fn list_contract_revisions_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let revs = repo.list_contract_revisions(id).await?;
    Ok((StatusCode::OK, Json(json!({ "revisions": revs }))).into_response())
}

/// `GET /api/v0/outcomes/:id/revisions/:n`
pub async fn get_contract_revision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, rev_num)): Path<(Uuid, i32)>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let rev = repo
        .get_contract_revision_by_number(id, rev_num)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::contract_revision_not_found()))?;
    let criteria = repo.list_criteria_for_revision(rev.id).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "revision": rev,
            "criteria": criteria,
        })),
    )
        .into_response())
}

/// `POST /api/v0/outcomes/:id/revisions`
pub async fn create_contract_revision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateContractRevisionRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let conflicts = detect_contract_conflicts(&req.contract)?;
    let content_hash = compute_contract_hash(&req.contract);

    if let Some(plan_tasks) = &req.plan {
        let req_ordinals: Vec<i32> = req
            .contract
            .criteria
            .iter()
            .filter(|c| c.required)
            .map(|c| c.ordinal)
            .collect();
        let _ = validate_plan_dag(plan_tasks, &req_ordinals)?;
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:create-rev:{id}");

    outcome_write_idempotent(&state.pool, &scope, &req.client_request_id, &canonical, || async {
        let mut tx = state.pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
        let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

        let latest = OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, id).await?;
        if let Some(ref prev) = latest {
            if let Some(base) = req.base_revision
                && base != prev.revision
            {
                return Err(ApiError::from(OutcomeErrors::contract_revision_conflict(
                    format!(
                        "Expected baseRevision {base}, but latest revision is {}",
                        prev.revision
                    ),
                )));
            }
            if prev.deliverables.get("contentHash").and_then(Value::as_str)
                == Some(content_hash.as_str())
            {
                return Err(ApiError::from(OutcomeErrors::contract_unchanged()));
            }
            if prev.status == ContractRevisionStatus::PendingApproval {
                sqlx::query(
                    "UPDATE outcome_contract_revisions SET status = 'superseded' WHERE id = $1",
                )
                .bind(prev.id)
                .execute(&mut *tx)
                .await?;
            }
        }

        let next_rev_num = latest.as_ref().map(|r| r.revision + 1).unwrap_or(1);
        let rev_id = new_uuid_v7();
        let now = Utc::now();

        let deliverables = json!({
            "title": req.contract.title,
            "goal": req.contract.goal,
            "boundaries": req.contract.boundaries,
            "budget": req.contract.budget,
            "executionBotId": req.contract.execution_bot_id.or(current.lead_bot_id),
            "changeSummary": req.change_summary,
            "baseRevisionId": latest.as_ref().map(|r| r.id),
            "sourceDecisionId": req.source_decision_id,
            "waivedCriterionOrdinals": req.waived_criterion_ordinals.clone().unwrap_or_default(),
            "createdBy": auth.user_id,
            "contentHash": content_hash,
            "conflicts": conflicts,
            "plan": req.plan,
        });

        let rev = OutcomeContractRevision {
            id: rev_id,
            outcome_id: id,
            revision: next_rev_num,
            status: ContractRevisionStatus::PendingApproval,
            plan_mode: req
                .plan_mode
                .clone()
                .unwrap_or_else(|| "contract_plan".to_owned()),
            goal_statement: req.contract.goal_statement.clone(),
            deliverables,
            approved_by: None,
            approved_at: None,
            created_at: now,
        };
        OutcomeRepo::insert_contract_revision_in_tx(&mut tx, &rev).await?;

        let mut criteria = Vec::with_capacity(req.contract.criteria.len());
        for c_in in &req.contract.criteria {
            let crit = OutcomeCriterion {
                id: new_uuid_v7(),
                contract_revision_id: rev_id,
                ordinal: c_in.ordinal,
                statement: c_in.statement.trim().to_owned(),
                required: c_in.required,
                verification_method: c_in.verification_method,
                evidence_required: c_in.evidence_required,
                created_at: now,
            };
            OutcomeRepo::insert_criterion_in_tx(&mut tx, &crit).await?;
            criteria.push(crit);
        }

        let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
            .await?;

        OutcomeRepo::emit_outcome_event_in_tx(
            &mut tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_CONTRACT_REVISION_CREATED,
                outcome_id: id,
                contract_revision: Some(next_rev_num),
                work_item_id: None,
                run_id: None,
                actor_id: &auth.user_id,
                correlation_id: None,
                idempotency_key: Some(&req.client_request_id),
                payload: json!({
                    "revision": next_rev_num,
                    "revisionId": rev_id,
                    "contentHash": content_hash,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        state.wakeup.notify();
        state.outcome_briefs.warm(&state.pool, id);

        Ok((
            StatusCode::CREATED,
            json!({
                "revision": rev,
                "criteria": criteria,
                "conflicts": conflicts,
            }),
        ))
    })
    .await
}

/// `POST /api/v0/outcomes/:id/revisions/:n/approve`
pub async fn approve_contract_revision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((id, rev_num)): Path<(Uuid, i32)>,
    Json(req): Json<ApproveContractRevisionRequest>,
) -> ApiResult<Response> {
    let outcome = fetch_outcome_or_not_found(&state, id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;
    if req.confirmation_text.trim().is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "confirmationText must not be empty",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:approve-rev:{id}:{rev_num}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.revision != req.expected_revision {
                return Err(ApiError::from(OutcomeErrors::outcome_revision_conflict(
                    req.expected_revision,
                    current.revision,
                )));
            }

            let rev = OutcomeRepo::get_contract_revision_by_number_in_tx(&mut tx, id, rev_num)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::contract_revision_not_found()))?;

            if OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, id)
                .await?
                .is_some_and(|latest| latest.revision > rev_num)
            {
                return Err(ApiError::from(OutcomeErrors::superseded_revision(
                    "A newer contract revision is available",
                )));
            }

            match rev.status {
                ContractRevisionStatus::Approved => {
                    // Already approved
                    let detail = build_outcome_detail(&state.pool, &current).await?;
                    return Ok((StatusCode::OK, detail));
                }
                ContractRevisionStatus::Superseded | ContractRevisionStatus::Closed => {
                    return Err(ApiError::from(OutcomeErrors::superseded_revision(
                        "Cannot approve a superseded or closed contract revision",
                    )));
                }
                ContractRevisionStatus::Draft | ContractRevisionStatus::PendingApproval => {}
            }

            // Reject if blocking conflicts exist
            if let Some(conflicts) = rev.deliverables.get("conflicts").and_then(Value::as_array) {
                let blocking: Vec<&Value> = conflicts
                    .iter()
                    .filter(|c| c.get("blocking").and_then(Value::as_bool).unwrap_or(false))
                    .collect();
                if !blocking.is_empty() {
                    return Err(ApiError::from(OutcomeErrors::planning_conflict(
                        "Contract revision contains blocking conflicts and cannot be approved",
                        json!({ "conflicts": blocking }),
                    )));
                }
            }

            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let req_ordinals: Vec<i32> = criteria
                .iter()
                .filter(|c| c.required)
                .map(|c| c.ordinal)
                .collect();
            if req_ordinals.is_empty() {
                return Err(ApiError::from(OutcomeErrors::planning_conflict(
                    "Contract revision has no required acceptance criteria",
                    json!({ "code": "missing_acceptance" }),
                )));
            }

            let approved_rev = OutcomeRepo::approve_contract_revision_in_tx(
                &mut tx,
                id,
                rev.id,
                rev_num,
                &auth.user_id,
            )
            .await?;

            // Materialize saved plan tasks (validated DAG) or default initial work item
            let now = Utc::now();
            let default_bot = rev
                .deliverables
                .get("executionBotId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .or(current.lead_bot_id);

            let existing_items =
                OutcomeRepo::list_work_items_for_revision_in_tx(&mut tx, rev.id).await?;
            if existing_items.is_empty() {
                let plan_tasks: Option<Vec<PlanTask>> = rev
                    .deliverables
                    .get("plan")
                    .and_then(|p| serde_json::from_value(p.clone()).ok());

                if let Some(tasks) = plan_tasks
                    && !tasks.is_empty()
                {
                    let _ = validate_plan_dag(&tasks, &req_ordinals)?;
                    for (idx, t) in tasks.iter().enumerate() {
                        let wi_id = new_uuid_v7();
                        let kind = match t.executor_type {
                            WorkItemExecutorType::Human => "human_action".to_owned(),
                            _ => serde_json::to_value(t.nature)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_owned))
                                .unwrap_or_else(|| "deliverable".to_owned()),
                        };
                        let wi = OutcomeWorkItem {
                            id: wi_id,
                            outcome_id: id,
                            contract_revision_id: rev.id,
                            ordinal: (idx + 1) as i32,
                            plan_key: t.key.trim().to_owned(),
                            bot_id: t.bot_id.or(default_bot),
                            executor_type: t.executor_type,
                            kind,
                            title: t.title.trim().to_owned(),
                            instructions: t.instructions.clone(),
                            status: if t.executor_type == WorkItemExecutorType::Human {
                                "ready".to_owned()
                            } else {
                                "queued".to_owned()
                            },
                            status_reason: None,
                            progress: 0,
                            retry_count: 0,
                            depends_on: json!(t.depends_on),
                            required_isolation_rank: 0,
                            target_computer_id: None,
                            desktop_required: false,
                            working_directory: None,
                            scheduled_at: t.start_at,
                            started_at: None,
                            completed_at: None,
                            created_at: now,
                            updated_at: now,
                        };
                        OutcomeRepo::insert_work_item_in_tx(&mut tx, &wi).await?;
                        OutcomeRepo::emit_outcome_event_in_tx(
                            &mut tx,
                            &OutcomeEventMeta {
                                internal_topic: event_topics::OUTCOME_WORK_ITEM_CREATED,
                                outcome_id: id,
                                contract_revision: Some(rev_num),
                                work_item_id: Some(wi_id),
                                run_id: None,
                                actor_id: &auth.user_id,
                                correlation_id: None,
                                idempotency_key: Some(&req.client_request_id),
                                payload: json!({ "planKey": wi.plan_key, "title": wi.title }),
                            },
                        )
                        .await?;
                    }
                } else {
                    let wi_id = new_uuid_v7();
                    let wi = OutcomeWorkItem {
                        id: wi_id,
                        outcome_id: id,
                        contract_revision_id: rev.id,
                        ordinal: 1,
                        plan_key: "default_execution".to_owned(),
                        bot_id: default_bot,
                        executor_type: WorkItemExecutorType::Agent,
                        kind: "deliverable".to_owned(),
                        title: current.title.clone(),
                        instructions: Some(approved_rev.goal_statement.clone()),
                        status: "queued".to_owned(),
                        status_reason: None,
                        progress: 0,
                        retry_count: 0,
                        depends_on: json!([]),
                        required_isolation_rank: 0,
                        target_computer_id: None,
                        desktop_required: false,
                        working_directory: None,
                        scheduled_at: None,
                        started_at: None,
                        completed_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    OutcomeRepo::insert_work_item_in_tx(&mut tx, &wi).await?;
                    OutcomeRepo::emit_outcome_event_in_tx(
                        &mut tx,
                        &OutcomeEventMeta {
                            internal_topic: event_topics::OUTCOME_WORK_ITEM_CREATED,
                            outcome_id: id,
                            contract_revision: Some(rev_num),
                            work_item_id: Some(wi_id),
                            run_id: None,
                            actor_id: &auth.user_id,
                            correlation_id: None,
                            idempotency_key: Some(&req.client_request_id),
                            payload: json!({ "planKey": wi.plan_key, "title": wi.title }),
                        },
                    )
                    .await?;
                }
            }

            let updated =
                OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
                    .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CONTRACT_REVISION_APPROVED,
                    outcome_id: id,
                    contract_revision: Some(rev_num),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "revision": rev_num,
                        "revisionId": rev.id,
                        "confirmationText": req.confirmation_text,
                    }),
                },
            )
            .await?;
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "dispatch_work_items",
                    "outcomeId": id,
                    "contractRevisionId": rev.id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-dispatch:{id}:rev-{rev_num}"));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;

            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/runs`
pub async fn start_outcome_run_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<StartOutcomeRunRequest>,
) -> ApiResult<Response> {
    let existing = require_outcome_owner(&state, &auth, id).await?;
    assert_outcome_dispatch_enabled(&state.pool).await?;
    if existing.revision != req.expected_revision {
        return Err(ApiError::from(OutcomeErrors::outcome_revision_conflict(
            req.expected_revision,
            existing.revision,
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:runs:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let approved = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "Outcome requires an approved contract revision before starting execution",
                    ))
                })?;
            tx.commit().await?;

            let queue = JobQueueRepo::new(state.pool.clone());
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "dispatch_work_items",
                    "outcomeId": id,
                    "contractRevisionId": approved.id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-run:{id}:{}", req.client_request_id));
            let job_rec = queue.enqueue(&job).await?;

            Ok((
                StatusCode::ACCEPTED,
                json!({
                    "outcomeId": id,
                    "contractRevision": approved.revision,
                    "jobId": job_rec.id,
                }),
            ))
        },
    )
    .await
}

/// `PUT /api/v0/outcomes/:id/due` — strictly orthogonal to approved contract (ZERO contract mutation).
pub async fn set_outcome_due_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<SetOutcomeDueRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:due:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            current.due_at = req.due_at;
            let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &current, None).await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_SCHEDULE_CHANGED,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "dueAt": updated.due_at }),
                },
            )
            .await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CALENDAR_SYNC_WRITE,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "dueAt": updated.due_at }),
                },
            )
            .await?;

            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `PUT /api/v0/outcomes/:id/work-items/:wid/schedule` — strictly orthogonal to approved contract.
pub async fn set_work_item_schedule_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, wid)): Path<(Uuid, Uuid)>,
    Json(req): Json<SetWorkItemScheduleRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:wi-schedule:{id}:{wid}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wid)
                .await?
                .filter(|w| w.outcome_id == id)
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;

            let receipt_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint FROM outcome_human_receipts WHERE work_item_id = $1",
            )
            .bind(wid)
            .fetch_one(&mut *tx)
            .await?;

            validate_work_item_schedule_edit(
                wi.executor_type,
                &wi.status,
                receipt_count > 0,
                req.scheduled_at,
                req.due_at,
                req.estimate_minutes,
            )?;

            let updated_wi =
                OutcomeRepo::update_work_item_schedule_in_tx(&mut tx, wid, req.scheduled_at, true)
                    .await?;

            // Close any open `missed_schedule` decision on this work item automatically
            let closed_decisions =
                OutcomeRepo::close_missed_schedule_decisions_in_tx(&mut tx, wid).await?;
            for dec_id in closed_decisions {
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_DECISION_CLOSED,
                        outcome_id: id,
                        contract_revision: Some(current.current_contract_revision),
                        work_item_id: Some(wid),
                        run_id: None,
                        actor_id: &auth.user_id,
                        correlation_id: None,
                        idempotency_key: Some(&req.client_request_id),
                        payload: json!({ "decisionId": dec_id, "reason": "rescheduled" }),
                    },
                )
                .await?;
            }

            // Store optional work-item estimate/due overrides in outcome metadata & increment revision (never touching contract revisions!)
            if let Some(obj) = current.metadata.as_object_mut() {
                let schedules = obj
                    .entry("workItemSchedules".to_owned())
                    .or_insert_with(|| json!({}));
                if let Some(map) = schedules.as_object_mut() {
                    map.insert(
                        wid.to_string(),
                        json!({
                            "scheduledAt": req.scheduled_at,
                            "dueAt": req.due_at,
                            "estimateMinutes": req.estimate_minutes,
                        }),
                    );
                }
            }
            let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &current, None).await?;
            let updated =
                OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
                    .await
                    .unwrap_or(updated);

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_SCHEDULE_CHANGED,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: Some(wid),
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "workItemId": wid,
                        "scheduledAt": updated_wi.scheduled_at,
                        "dueAt": req.due_at,
                        "estimateMinutes": req.estimate_minutes,
                    }),
                },
            )
            .await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CALENDAR_SYNC_WRITE,
                    outcome_id: id,
                    contract_revision: Some(updated.current_contract_revision),
                    work_item_id: Some(wid),
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "workItemId": wid,
                        "scheduledAt": updated_wi.scheduled_at,
                        "dueAt": req.due_at,
                    }),
                },
            )
            .await?;
            // If rescheduled to now or earlier, enqueue dispatch atomically so `wait_for_reschedule` recovers cleanly
            if updated_wi.scheduled_at.is_none_or(|s| s <= Utc::now()) {
                let mut job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "dispatch_work_items",
                        "outcomeId": id,
                        "workItemId": wid,
                        "actorId": auth.user_id,
                    }),
                );
                job.dedupe_key = Some(format!("outcome-resched:{wid}:{}", req.client_request_id));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
            }

            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// Bridge a `kind = scheduled_once` Outcome to executable `outcome_work_items` rows in the same
/// transaction so `outcome/scheduler.rs::run_outcome_periodic_tick` fires at `scheduled_at`
/// exactly once and rescheduling/cancelling invalidates all prior pending slots.
pub async fn sync_scheduled_once_work_items_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    outcome: &Outcome,
    actor_id: &str,
) -> ApiResult<()> {
    let cancel_reason = if matches!(
        outcome.status.as_str(),
        "cancelled" | "archived" | "completed" | "accepted" | "paused"
    ) {
        outcome.status.as_str()
    } else {
        "rescheduled"
    };

    sqlx::query(
        r#"
        UPDATE outcome_work_items
        SET status = 'cancelled', status_reason = $2, updated_at = now()
        WHERE outcome_id = $1
          AND status IN ('queued', 'waiting_decision', 'waiting_human')
        "#,
    )
    .bind(outcome.id)
    .bind(cancel_reason)
    .execute(&mut **tx)
    .await?;

    if outcome.kind != OutcomeKind::ScheduledOnce
        || matches!(
            outcome.status.as_str(),
            "cancelled" | "archived" | "completed" | "accepted" | "paused" | "failed"
        )
    {
        return Ok(());
    }

    let scheduled_at = outcome
        .metadata
        .get("scheduledAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let Some(scheduled_at) = scheduled_at else {
        return Ok(());
    };
    let prepare_at = outcome
        .metadata
        .get("prepareAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let prepare_instruction = outcome
        .metadata
        .get("prepareInstruction")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let description = outcome
        .metadata
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(outcome.title.as_str())
        .to_owned();

    let now = Utc::now();
    let rev = match OutcomeRepo::get_approved_contract_revision_in_tx(tx, outcome.id).await? {
        Some(existing) => existing,
        None => {
            let new_rev = OutcomeContractRevision {
                id: new_uuid_v7(),
                outcome_id: outcome.id,
                revision: 1,
                status: ContractRevisionStatus::Approved,
                plan_mode: "scheduled_once".to_owned(),
                goal_statement: description.clone(),
                deliverables: json!({ "scheduledOnce": true }),
                approved_by: Some(actor_id.to_owned()),
                approved_at: Some(now),
                created_at: now,
            };
            OutcomeRepo::insert_contract_revision_in_tx(tx, &new_rev).await?;
            sqlx::query("UPDATE outcomes SET current_contract_revision = 1 WHERE id = $1")
                .bind(outcome.id)
                .execute(&mut **tx)
                .await?;
            new_rev
        }
    };

    let mut next_ordinal: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(ordinal), 0) FROM outcome_work_items WHERE contract_revision_id = $1",
    )
    .bind(rev.id)
    .fetch_one(&mut **tx)
    .await?;

    let version_tag = format!(
        "v{}_{}",
        outcome.revision,
        &new_uuid_v7().simple().to_string()[..6]
    );
    let mut depends_on = Vec::new();

    if let Some(prep_at) = prepare_at
        && prep_at < scheduled_at
    {
        next_ordinal += 1;
        let prep_key = format!("prepare_{version_tag}");
        let prep_item = OutcomeWorkItem {
            id: new_uuid_v7(),
            outcome_id: outcome.id,
            contract_revision_id: rev.id,
            ordinal: next_ordinal,
            plan_key: prep_key.clone(),
            bot_id: outcome.lead_bot_id,
            executor_type: WorkItemExecutorType::Agent,
            kind: "prepare".to_owned(),
            title: format!("Prepare: {}", outcome.title),
            instructions: Some(prepare_instruction.unwrap_or_else(|| description.clone())),
            status: "queued".to_owned(),
            status_reason: None,
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: Some(prep_at),
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        };
        OutcomeRepo::insert_work_item_in_tx(tx, &prep_item).await?;
        depends_on.push(prep_key);
    }

    next_ordinal += 1;
    let deliver_item = OutcomeWorkItem {
        id: new_uuid_v7(),
        outcome_id: outcome.id,
        contract_revision_id: rev.id,
        ordinal: next_ordinal,
        plan_key: format!("deliver_{version_tag}"),
        bot_id: outcome.lead_bot_id,
        executor_type: WorkItemExecutorType::Agent,
        kind: "deliverable".to_owned(),
        title: outcome.title.clone(),
        instructions: Some(description),
        status: "queued".to_owned(),
        status_reason: None,
        progress: 0,
        retry_count: 0,
        depends_on: json!(depends_on),
        required_isolation_rank: 0,
        target_computer_id: None,
        desktop_required: false,
        working_directory: None,
        scheduled_at: Some(scheduled_at),
        started_at: None,
        completed_at: None,
        created_at: now,
        updated_at: now,
    };
    OutcomeRepo::insert_work_item_in_tx(tx, &deliver_item).await?;
    Ok(())
}
