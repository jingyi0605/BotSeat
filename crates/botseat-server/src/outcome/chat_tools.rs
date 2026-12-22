//! Server-side Outcome Agent & Chat Tool executors (`docs/api-and-state-machines.md` §2.1–§2.3):
//! - Planning/Review thread tools: `ClassifyOutcome`, `SavePlanAdvice`, `SaveOutcomeContract`,
//!   `SavePlan`, `ReviewTaskResult`, `SubmitPrereview`
//! - Work-item execution tools: `RequestOutcomeDecision`, `RequestHumanAction`,
//!   `ReportOutcomeProgress`, `DeferWorkItem`
//! - Regular chat tools: `TrackOutcome`, `CloseOutcome`, `CreateTodo`, `SuggestTodo`
//!   (with owner-message reference authorization guard -> `403 todo_authorization_required`
//!   and `outcome_auto_accept_rules` matching!)

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    ContractRevisionStatus, DecisionStatus, EvidenceCredibility, JobQueueName, OutcomeKind,
    OutcomeThreadRole, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    EnqueueJob, Outcome, OutcomeDecision, OutcomeEvidence, OutcomeHumanActionCard, OutcomeWorkItem,
};
use botseat_core::outcome::{
    DeferPolicy, ExistingWorkItemLockInfo, FrozenDecisionOption, OutcomeErrors,
    OutcomeThreadTurnMode, PlanTask, PrereviewReport, TurnAccessGuard, WorkItemNature,
    sanitize_and_freeze_decision_options, validate_defer_work_item, validate_plan_dag,
    validate_post_approval_plan_update, validate_prereview_report, validate_task_review_rejection,
};
use botseat_db::{JobQueueRepo, OutcomeEventMeta, OutcomeRepo};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::memory_sync::{sync_note_library_in_tx, sync_note_memory_in_tx};
use crate::outcome::owner::{load_task_policy, outcome_summary_json, require_outcome_owner};
use crate::state::AppState;

// ============================================================================
// Tool Request Envelope (`POST /api/v0/outcomes/tools` & internal worker calls)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(tag = "tool", rename_all = "PascalCase")]
pub enum OutcomeToolCall {
    /// Check `research_readonly` tool gate explicitly (`TurnAccessGuard`).
    CheckThreadToolAccess {
        role: OutcomeThreadRole,
        mode: OutcomeThreadTurnMode,
        outcome_status: String,
        tool_name: String,
        #[serde(default)]
        is_readonly_mcp_or_knowledge: bool,
        #[serde(default)]
        is_external_side_effect: bool,
    },
    /// `ClassifyOutcome` (`single_convert` | `split_from_note`).
    ClassifyOutcome {
        outcome_id: Uuid,
        strategy: String,
        target_kind: Option<OutcomeKind>,
        title: Option<String>,
        bot_id: Option<Uuid>,
        scheduled_at: Option<DateTime<Utc>>,
        description: Option<String>,
        #[serde(default)]
        split_items: Vec<ClassifySplitItem>,
    },
    /// `SavePlan` — saves DAG tasks on current revision (locked after approval for non-queued tasks).
    SavePlan {
        outcome_id: Uuid,
        contract_revision: i32,
        tasks: Vec<PlanTask>,
    },
    /// `RequestOutcomeDecision` — server freezes 1..=4 options, strips `credentialGrant`, suspends work item.
    RequestOutcomeDecision {
        outcome_id: Uuid,
        work_item_id: Option<Uuid>,
        reason_code: String,
        completed_summary: Option<String>,
        problem_summary: Option<String>,
        next_step_summary: Option<String>,
        recommendation: Option<String>,
        options: Vec<FrozenDecisionOption>,
        expires_in_hours: Option<i64>,
        idempotency_key: Option<String>,
    },
    /// `RequestHumanAction` — creates human work item + card and suspends requesting work item to `waiting_human`.
    RequestHumanAction {
        outcome_id: Uuid,
        requested_by_work_item_id: Option<Uuid>,
        title: String,
        purpose: String,
        #[serde(default)]
        prerequisites: Vec<Value>,
        #[serde(default)]
        steps: Vec<Value>,
        #[serde(default)]
        input_fields: Vec<Value>,
        #[serde(default)]
        evidence_requirements: Vec<Value>,
        #[serde(default)]
        references: Vec<Value>,
        scheduled_at: Option<DateTime<Utc>>,
    },
    /// `ReportOutcomeProgress` — updates progress without spamming inbox notifications.
    ReportOutcomeProgress {
        outcome_id: Uuid,
        work_item_id: Uuid,
        progress: i32,
        stage: Option<String>,
    },
    /// `DeferWorkItem` — defers work item without touching approved contract.
    DeferWorkItem {
        outcome_id: Uuid,
        work_item_id: Uuid,
        resume_at: DateTime<Utc>,
        resume_note: Option<String>,
    },
    /// `ReviewTaskResult` — reviewer verdict (`pass` | `reject`, max 1 reject on `deliverable`, `note` never leaked to bot).
    ReviewTaskResult {
        outcome_id: Uuid,
        work_item_id: Uuid,
        verdict: String,
        #[serde(default)]
        findings: Vec<String>,
        note: Option<String>,
    },
    /// `SubmitPrereview` — reviewer progressive disclosure report (`ai_prereview` evidence + reviewer turn).
    SubmitPrereview {
        outcome_id: Uuid,
        report: PrereviewReport,
    },
    /// `TrackOutcome` — chat tool registering a `kind = tracked` outcome.
    TrackOutcome {
        bot_id: Uuid,
        channel_id: Option<Uuid>,
        title: String,
        summary: Option<String>,
    },
    /// `CloseOutcome` — chat tool closing a `kind = tracked` outcome.
    CloseOutcome {
        outcome_id: Uuid,
        close_summary: Option<String>,
    },
    /// `CreateTodo` — requires verifiable owner message reference in same channel within policy window.
    CreateTodo {
        title: String,
        description: Option<String>,
        bot_id: Option<Uuid>,
        channel_id: Uuid,
        owner_message_id: Option<Uuid>,
        due_at: Option<DateTime<Utc>>,
        urgency: Option<String>,
        #[serde(default)]
        fallback_to_suggested: bool,
    },
    /// `SuggestTodo` — creates `suggested` todo, automatically promoted to `open` if matching an enabled `outcome_auto_accept_rules`.
    SuggestTodo {
        title: String,
        description: Option<String>,
        bot_id: Option<Uuid>,
        routine_id: Option<Uuid>,
        source_kind: Option<String>,
        due_at: Option<DateTime<Utc>>,
        urgency: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifySplitItem {
    pub kind: OutcomeKind,
    pub title: String,
    pub description: Option<String>,
    pub bot_id: Option<Uuid>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub sync_to_memory: Option<bool>,
}

/// Optional thread turn context carried alongside a tool invocation so real write tools
/// enforce `TurnAccessGuard` (`research_readonly` dichotomy, `P1-4`).
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeToolTurnContext {
    pub turn_id: Option<Uuid>,
    pub thread_role: Option<OutcomeThreadRole>,
    pub turn_mode: Option<OutcomeThreadTurnMode>,
}

/// Wire request accepted by `POST /api/v0/outcomes/tools` (backwards-compatible via `flatten`).
#[derive(Debug, Deserialize)]
pub struct OutcomeToolEnvelope {
    #[serde(flatten)]
    pub turn_ctx: OutcomeToolTurnContext,
    #[serde(flatten)]
    pub call: OutcomeToolCall,
}

impl OutcomeToolCall {
    /// Return the target `outcome_id` for all tool variants that operate on an existing Outcome.
    pub fn target_outcome_id(&self) -> Option<Uuid> {
        match self {
            Self::ClassifyOutcome { outcome_id, .. }
            | Self::SavePlan { outcome_id, .. }
            | Self::RequestOutcomeDecision { outcome_id, .. }
            | Self::RequestHumanAction { outcome_id, .. }
            | Self::ReportOutcomeProgress { outcome_id, .. }
            | Self::DeferWorkItem { outcome_id, .. }
            | Self::ReviewTaskResult { outcome_id, .. }
            | Self::SubmitPrereview { outcome_id, .. }
            | Self::CloseOutcome { outcome_id, .. } => Some(*outcome_id),
            Self::CheckThreadToolAccess { .. }
            | Self::TrackOutcome { .. }
            | Self::CreateTodo { .. }
            | Self::SuggestTodo { .. } => None,
        }
    }

    /// Canonical tool name used by `TurnAccessGuard`.
    pub fn tool_name(&self) -> &'static str {
        match self {
            Self::CheckThreadToolAccess { .. } => "CheckThreadToolAccess",
            Self::ClassifyOutcome { .. } => "ClassifyOutcome",
            Self::SavePlan { .. } => "SavePlan",
            Self::RequestOutcomeDecision { .. } => "RequestOutcomeDecision",
            Self::RequestHumanAction { .. } => "RequestHumanAction",
            Self::ReportOutcomeProgress { .. } => "ReportOutcomeProgress",
            Self::DeferWorkItem { .. } => "DeferWorkItem",
            Self::ReviewTaskResult { .. } => "ReviewTaskResult",
            Self::SubmitPrereview { .. } => "SubmitPrereview",
            Self::TrackOutcome { .. } => "TrackOutcome",
            Self::CloseOutcome { .. } => "CloseOutcome",
            Self::CreateTodo { .. } => "CreateTodo",
            Self::SuggestTodo { .. } => "SuggestTodo",
        }
    }
}

/// `POST /api/v0/outcomes/tools` — authenticated execution of Outcome agent & chat tools.
pub async fn invoke_outcome_tool_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(env): Json<OutcomeToolEnvelope>,
) -> ApiResult<Response> {
    let val = execute_outcome_tool_with_context(
        &state,
        &auth.user_id,
        auth.enterprise_id.as_deref(),
        &env.turn_ctx,
        env.call,
    )
    .await?;
    Ok((StatusCode::OK, Json(val)).into_response())
}

/// Execute any Outcome agent or chat tool directly inside server/worker logic (default context).
pub async fn execute_outcome_tool(
    state: &AppState,
    actor_user_id: &str,
    enterprise_id: Option<&str>,
    call: OutcomeToolCall,
) -> ApiResult<Value> {
    execute_outcome_tool_with_context(
        state,
        actor_user_id,
        enterprise_id,
        &OutcomeToolTurnContext::default(),
        call,
    )
    .await
}

/// Execute any Outcome agent or chat tool with mandatory unified ownership check (`P0-1`)
/// and `TurnAccessGuard` enforcement (`P1-4`).
pub async fn execute_outcome_tool_with_context(
    state: &AppState,
    actor_user_id: &str,
    enterprise_id: Option<&str>,
    turn_ctx: &OutcomeToolTurnContext,
    call: OutcomeToolCall,
) -> ApiResult<Value> {
    // P0-1: Uniformly enforce Outcome ownership BEFORE executing ANY branch touching an Outcome.
    let target_outcome = if let Some(oid) = call.target_outcome_id() {
        Some(ensure_tool_owner_by_user(state, actor_user_id, oid).await?)
    } else {
        None
    };

    // P1-4: Enforce `TurnAccessGuard` (`research_readonly`) whenever invoked in a thread turn context
    // or for planning/review thread tools (`ClassifyOutcome`, `SavePlan`, `ReviewTaskResult`, `SubmitPrereview`).
    if let Some(ref outcome) = target_outcome {
        let resolved_turn = resolve_turn_access_context(state, outcome.id, turn_ctx).await?;
        let is_thread_write_tool = matches!(
            call,
            OutcomeToolCall::ClassifyOutcome { .. }
                | OutcomeToolCall::SavePlan { .. }
                | OutcomeToolCall::ReviewTaskResult { .. }
                | OutcomeToolCall::SubmitPrereview { .. }
        );
        if let Some((role, mode)) = resolved_turn {
            TurnAccessGuard::check_tool_invocation(
                role,
                mode,
                &outcome.status,
                call.tool_name(),
                false,
                false,
            )?;
        } else if is_thread_write_tool {
            // Default role/mode derived from tool when no explicit turn context is passed;
            // still runs through `TurnAccessGuard` so no forbidden tool or invalid mode can bypass it.
            let (default_role, default_mode) = match &call {
                OutcomeToolCall::ClassifyOutcome { .. } => {
                    (OutcomeThreadRole::Planner, OutcomeThreadTurnMode::Triage)
                }
                OutcomeToolCall::SavePlan { .. } => (
                    OutcomeThreadRole::Planner,
                    OutcomeThreadTurnMode::ContractPlan,
                ),
                OutcomeToolCall::ReviewTaskResult { .. } => (
                    OutcomeThreadRole::Reviewer,
                    OutcomeThreadTurnMode::ReviewTask,
                ),
                OutcomeToolCall::SubmitPrereview { .. } => {
                    (OutcomeThreadRole::Reviewer, OutcomeThreadTurnMode::Review)
                }
                _ => (
                    OutcomeThreadRole::Planner,
                    OutcomeThreadTurnMode::ContractPlan,
                ),
            };
            TurnAccessGuard::check_tool_invocation(
                default_role,
                default_mode,
                &outcome.status,
                call.tool_name(),
                false,
                false,
            )?;
        }
    }

    match call {
        OutcomeToolCall::CheckThreadToolAccess {
            role,
            mode,
            outcome_status,
            tool_name,
            is_readonly_mcp_or_knowledge,
            is_external_side_effect,
        } => {
            TurnAccessGuard::check_tool_invocation(
                role,
                mode,
                &outcome_status,
                &tool_name,
                is_readonly_mcp_or_knowledge,
                is_external_side_effect,
            )?;
            Ok(json!({ "allowed": true, "toolName": tool_name }))
        }

        OutcomeToolCall::ClassifyOutcome {
            outcome_id,
            strategy,
            target_kind,
            title,
            bot_id,
            scheduled_at,
            description,
            split_items,
        } => {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            let mut source = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if source.owner_id != actor_user_id {
                return Err(ApiError::from(OutcomeErrors::outcome_acceptance_forbidden(
                    "Owner mismatch",
                )));
            }

            if strategy == "single_convert" {
                let tk = target_kind.ok_or_else(|| {
                    ApiError::from(OutcomeErrors::invalid_request(
                        "single_convert requires targetKind",
                    ))
                })?;
                source.kind = tk;
                // Req 1.2: intake-recognized `todo` MUST enter `open` directly, not `suggested`!
                source.status = match tk {
                    OutcomeKind::Todo => "open".to_owned(),
                    OutcomeKind::Standard => "draft".to_owned(),
                    OutcomeKind::Tracked => "running".to_owned(),
                    OutcomeKind::ScheduledOnce => "scheduled".to_owned(),
                    OutcomeKind::ExploreIdea => "draft".to_owned(),
                    OutcomeKind::Note => "active".to_owned(),
                };
                if let Some(t) = title {
                    source.title = t;
                }
                if bot_id.is_some() {
                    source.lead_bot_id = bot_id;
                }
                if let Some(obj) = source.metadata.as_object_mut() {
                    obj.insert("triageStatus".to_owned(), json!("classified"));
                    if let Some(s) = scheduled_at {
                        obj.insert("scheduledAt".to_owned(), json!(s));
                    }
                    if let Some(d) = description {
                        obj.insert("description".to_owned(), json!(d));
                    }
                }
                let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &source, None).await?;
                sync_note_memory_in_tx(&mut tx, &updated).await?;
                sync_note_library_in_tx(&mut tx, &updated).await?;
                tx.commit().await?;
                state.wakeup.notify();
                return Ok(json!({
                    "strategy": "single_convert",
                    "outcome": outcome_summary_json(&updated),
                }));
            }

            if strategy == "split_from_note" {
                if split_items.is_empty() {
                    return Err(ApiError::from(OutcomeErrors::invalid_request(
                        "split_from_note requires at least one split item",
                    )));
                }
                let now = Utc::now();
                let mut children = Vec::with_capacity(split_items.len());
                for item in split_items {
                    let cid = new_uuid_v7();
                    let status = match item.kind {
                        OutcomeKind::Todo => "open",
                        OutcomeKind::Standard => "draft",
                        OutcomeKind::Tracked => "running",
                        OutcomeKind::ScheduledOnce => "scheduled",
                        OutcomeKind::ExploreIdea => "draft",
                        OutcomeKind::Note => "active",
                    };
                    let child = Outcome {
                        id: cid,
                        owner_id: source.owner_id.clone(),
                        owner_user_id: source.owner_user_id.clone(),
                        enterprise_id: source.enterprise_id.clone(),
                        kind: item.kind,
                        status: status.to_owned(),
                        urgency: "normal".to_owned(),
                        executor: if item.bot_id.is_some() {
                            "bot"
                        } else {
                            "human"
                        }
                        .to_owned(),
                        lead_bot_id: item.bot_id.or(source.lead_bot_id),
                        channel_id: source.channel_id,
                        title: item.title.trim().to_owned(),
                        summary: item.description.clone(),
                        revision: 1,
                        current_contract_revision: 0,
                        due_at: None,
                        accepted_at: None,
                        brief_cache: None,
                        metadata: json!({
                            "parentOutcomeId": source.id,
                            "description": item.description,
                            "scheduledAt": item.scheduled_at,
                            "syncToMemory": item.sync_to_memory.unwrap_or(false),
                        }),
                        created_at: now,
                        updated_at: now,
                        archived_at: None,
                    };
                    OutcomeRepo::insert_outcome_in_tx(&mut tx, &child).await?;
                    sync_note_memory_in_tx(&mut tx, &child).await?;
                    sync_note_library_in_tx(&mut tx, &child).await?;
                    children.push(outcome_summary_json(&child));
                }
                if let Some(obj) = source.metadata.as_object_mut() {
                    obj.insert("triageStatus".to_owned(), json!("split"));
                }
                let updated_src = OutcomeRepo::save_outcome_in_tx(&mut tx, &source, None).await?;
                tx.commit().await?;
                state.wakeup.notify();
                return Ok(json!({
                    "strategy": "split_from_note",
                    "sourceOutcome": outcome_summary_json(&updated_src),
                    "children": children,
                }));
            }

            Err(ApiError::from(OutcomeErrors::invalid_request(
                "strategy must be 'single_convert' or 'split_from_note'",
            )))
        }

        OutcomeToolCall::SavePlan {
            outcome_id,
            contract_revision,
            tasks,
        } => {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if outcome.owner_id != actor_user_id {
                return Err(ApiError::from(OutcomeErrors::outcome_acceptance_forbidden(
                    "Owner mismatch",
                )));
            }
            let rev = OutcomeRepo::get_contract_revision_by_number_in_tx(
                &mut tx,
                outcome_id,
                contract_revision,
            )
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::contract_revision_not_found()))?;

            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let req_ords: Vec<i32> = criteria
                .iter()
                .filter(|c| c.required)
                .map(|c| c.ordinal)
                .collect();
            let topo = validate_plan_dag(&tasks, &req_ords)?;

            if rev.status == ContractRevisionStatus::Approved {
                let existing_items =
                    OutcomeRepo::list_work_items_for_revision_in_tx(&mut tx, rev.id).await?;
                let lock_infos: Vec<ExistingWorkItemLockInfo> = existing_items
                    .iter()
                    .map(|w| ExistingWorkItemLockInfo {
                        plan_key: w.plan_key.clone(),
                        status: w.status.clone(),
                        title: w.title.clone(),
                        instructions: w.instructions.clone(),
                        bot_id: w.bot_id,
                        depends_on: w
                            .depends_on
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect();
                validate_post_approval_plan_update(&lock_infos, &tasks)?;

                // Remove queued items not in proposed tasks, update queued items, insert new ones
                let proposed_keys: std::collections::HashSet<&str> =
                    tasks.iter().map(|t| t.key.trim()).collect();
                for existing in &existing_items {
                    if existing.status == "queued"
                        && !proposed_keys.contains(existing.plan_key.as_str())
                    {
                        sqlx::query("DELETE FROM outcome_work_items WHERE id = $1")
                            .bind(existing.id)
                            .execute(&mut *tx)
                            .await?;
                    }
                }
                let existing_by_key: std::collections::HashMap<&str, &OutcomeWorkItem> =
                    existing_items
                        .iter()
                        .map(|w| (w.plan_key.as_str(), w))
                        .collect();
                let now = Utc::now();
                let mut next_ord = existing_items.iter().map(|w| w.ordinal).max().unwrap_or(0);
                for t in &tasks {
                    let k = t.key.trim();
                    if let Some(ex) = existing_by_key.get(k) {
                        if ex.status == "queued" {
                            sqlx::query(
                                r#"
                                UPDATE outcome_work_items
                                SET title = $2, instructions = $3, bot_id = $4, depends_on = $5,
                                    scheduled_at = COALESCE($6, scheduled_at), updated_at = now()
                                WHERE id = $1
                                "#,
                            )
                            .bind(ex.id)
                            .bind(t.title.trim())
                            .bind(&t.instructions)
                            .bind(t.bot_id.or(outcome.lead_bot_id))
                            .bind(json!(t.depends_on))
                            .bind(t.start_at)
                            .execute(&mut *tx)
                            .await?;
                        }
                    } else {
                        next_ord += 1;
                        OutcomeRepo::insert_work_item_in_tx(
                            &mut tx,
                            &OutcomeWorkItem {
                                id: new_uuid_v7(),
                                outcome_id,
                                contract_revision_id: rev.id,
                                ordinal: next_ord,
                                plan_key: k.to_owned(),
                                bot_id: t.bot_id.or(outcome.lead_bot_id),
                                executor_type: t.executor_type,
                                kind: match t.executor_type {
                                    WorkItemExecutorType::Human => "human_action".to_owned(),
                                    _ => match t.nature {
                                        WorkItemNature::Action => "action".to_owned(),
                                        WorkItemNature::Deliverable => "deliverable".to_owned(),
                                    },
                                },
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
                            },
                        )
                        .await?;
                    }
                }
            }

            let mut deliv = rev.deliverables.clone();
            if let Some(obj) = deliv.as_object_mut() {
                obj.insert(
                    "plan".to_owned(),
                    serde_json::to_value(&tasks).unwrap_or(json!([])),
                );
            }
            OutcomeRepo::update_revision_deliverables_in_tx(&mut tx, rev.id, &deliv).await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_PLAN_SAVED,
                    outcome_id,
                    contract_revision: Some(rev.revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({ "taskCount": tasks.len(), "topoOrder": topo }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(json!({ "saved": true, "topoOrder": topo }))
        }

        OutcomeToolCall::RequestOutcomeDecision {
            outcome_id,
            work_item_id,
            reason_code,
            completed_summary,
            problem_summary,
            next_step_summary,
            recommendation,
            options,
            expires_in_hours,
            idempotency_key,
        } => {
            // Strictly strip any `credentialGrant` supplied by agent tools (`allow_server_credential_grant = false`)
            let sanitized = sanitize_and_freeze_decision_options(&reason_code, options, false)?;

            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            if let Some(wid) = work_item_id {
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;
            }
            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if outcome.owner_id != actor_user_id {
                return Err(ApiError::from(OutcomeErrors::outcome_acceptance_forbidden(
                    "Owner mismatch",
                )));
            }

            // Find revision ID (for tracked outcomes without revisions, create/use an internal rev or current approved)
            let rev_id = if let Some(rev) =
                OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, outcome_id).await?
            {
                rev.id
            } else if let Some(rev) =
                OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, outcome_id).await?
            {
                rev.id
            } else {
                // Tracked outcomes may raise decisions with no work item / revision; anchor on outcome_id
                outcome_id
            };

            let now = Utc::now();
            let dec_id = new_uuid_v7();
            let dec = OutcomeDecision {
                id: dec_id,
                outcome_id,
                contract_revision_id: rev_id,
                run_id: None,
                work_item_id,
                idempotency_key,
                status: DecisionStatus::Open,
                reason_code: reason_code.clone(),
                completed_summary,
                problem_summary,
                next_step_summary,
                recommendation,
                options: serde_json::to_value(&sanitized.options).unwrap_or(json!([])),
                resolution: None,
                resolved_by: None,
                resolved_at: None,
                expires_at: expires_in_hours.map(|h| now + Duration::hours(h.clamp(1, 720))),
                created_at: now,
            };
            OutcomeRepo::insert_decision_in_tx(&mut tx, &dec).await?;

            if let Some(wid) = work_item_id {
                let _ = OutcomeRepo::update_work_item_status_in_tx(
                    &mut tx,
                    wid,
                    "waiting_decision",
                    Some(&reason_code),
                    false,
                    false,
                )
                .await?;
            }

            if outcome.kind == OutcomeKind::Tracked {
                let mut upd = outcome.clone();
                upd.status = "decision_pending".to_owned();
                let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &upd, None).await?;
            } else {
                let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx,
                    outcome_id,
                    actor_user_id,
                )
                .await?;
            }

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_DECISION_REQUIRED,
                    outcome_id,
                    contract_revision: Some(outcome.current_contract_revision),
                    work_item_id,
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "decisionId": dec_id,
                        "reasonCode": reason_code,
                        "truncatedOptionCount": sanitized.truncated_option_count,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({
                "decision": dec,
                "truncatedOptionCount": sanitized.truncated_option_count,
            }))
        }

        OutcomeToolCall::RequestHumanAction {
            outcome_id,
            requested_by_work_item_id,
            title,
            purpose,
            prerequisites,
            steps,
            input_fields,
            evidence_requirements,
            references,
            scheduled_at,
        } => {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            if let Some(rwid) = requested_by_work_item_id {
                OutcomeRepo::lock_work_items_in_tx(&mut tx, &[rwid]).await?;
            }
            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if outcome.owner_id != actor_user_id {
                return Err(ApiError::from(OutcomeErrors::outcome_acceptance_forbidden(
                    "Owner mismatch",
                )));
            }
            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "RequestHumanAction requires an approved contract revision",
                    ))
                })?;

            let next_ord: i32 = sqlx::query_scalar(
                "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
            )
            .bind(rev.id)
            .fetch_one(&mut *tx)
            .await?;

            let human_wi_id = new_uuid_v7();
            let now = Utc::now();
            let human_wi = OutcomeWorkItem {
                id: human_wi_id,
                outcome_id,
                contract_revision_id: rev.id,
                ordinal: next_ord,
                plan_key: format!(
                    "human_{next_ord}_{}",
                    &human_wi_id.simple().to_string()[..6]
                ),
                bot_id: None,
                executor_type: WorkItemExecutorType::Human,
                kind: "human_action".to_owned(),
                title,
                instructions: Some(purpose.clone()),
                status: "ready".to_owned(),
                status_reason: Some("requested_by_agent".to_owned()),
                progress: 0,
                retry_count: 0,
                depends_on: json!([]),
                required_isolation_rank: 0,
                target_computer_id: None,
                desktop_required: false,
                working_directory: None,
                scheduled_at,
                started_at: None,
                completed_at: None,
                created_at: now,
                updated_at: now,
            };
            OutcomeRepo::insert_work_item_in_tx(&mut tx, &human_wi).await?;
            let card = OutcomeHumanActionCard {
                work_item_id: human_wi_id,
                purpose: purpose.clone(),
                prerequisites: json!(prerequisites),
                steps: json!(steps),
                input_fields: json!(input_fields),
                evidence_requirements: json!(evidence_requirements),
                references_json: json!(references),
                requested_by_work_item_id,
                source_decision_id: None,
                draft: None,
                started_by: None,
                started_at: None,
                updated_at: now,
            };
            OutcomeRepo::insert_human_action_card_in_tx(&mut tx, &card).await?;

            if let Some(rwid) = requested_by_work_item_id {
                let _ = OutcomeRepo::update_work_item_status_in_tx(
                    &mut tx,
                    rwid,
                    "waiting_human",
                    Some("awaiting_human_action"),
                    false,
                    false,
                )
                .await?;
            }
            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                outcome_id,
                actor_user_id,
            )
            .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_HUMAN_ACTION_REQUIRED,
                    outcome_id,
                    contract_revision: Some(rev.revision),
                    work_item_id: Some(human_wi_id),
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "humanWorkItemId": human_wi_id,
                        "requestedByWorkItemId": requested_by_work_item_id,
                        "purpose": purpose,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({ "workItem": human_wi, "card": card }))
        }

        OutcomeToolCall::ReportOutcomeProgress {
            outcome_id,
            work_item_id,
            progress,
            stage,
        } => {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[work_item_id]).await?;
            let updated = OutcomeRepo::update_work_item_progress_in_tx(
                &mut tx,
                work_item_id,
                progress,
                stage.as_deref(),
            )
            .await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_PROGRESS_UPDATED,
                    outcome_id,
                    contract_revision: None,
                    work_item_id: Some(work_item_id),
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({ "progress": updated.progress, "stage": stage }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(json!({ "workItem": updated }))
        }

        OutcomeToolCall::DeferWorkItem {
            outcome_id,
            work_item_id,
            resume_at,
            resume_note,
        } => {
            let policy = load_task_policy(&state.pool).await;
            let defer_policy = DeferPolicy {
                max_defers: policy.max_defers,
                max_defer_hours: policy.max_defer_hours,
            };

            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[work_item_id]).await?;
            let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, work_item_id)
                .await?
                .filter(|w| w.outcome_id == outcome_id)
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;

            // P1-1: DeferWorkItem is only allowed for Agent work items in active/waiting/queued states.
            if wi.executor_type != WorkItemExecutorType::Agent
                || !matches!(
                    wi.status.as_str(),
                    "queued" | "running" | "waiting_decision" | "waiting_human"
                )
            {
                return Err(ApiError::from(OutcomeErrors::schedule_not_editable(
                    format!(
                        "DeferWorkItem is not allowed for executor '{}' in status '{}'",
                        wi.executor_type.as_str(),
                        wi.status
                    ),
                )));
            }

            let defer_count = outcome
                .metadata
                .get("workItemDeferCounts")
                .and_then(|m| m.get(work_item_id.to_string()))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;

            validate_defer_work_item(defer_count, Utc::now(), resume_at, defer_policy)?;

            // Return to queued with `status_reason = deferred_by_agent` and new `scheduled_at` — ZERO contract mutation!
            sqlx::query(
                r#"
                UPDATE outcome_work_items
                SET status = 'queued',
                    status_reason = 'deferred_by_agent',
                    scheduled_at = $2,
                    updated_at = now()
                WHERE id = $1
                "#,
            )
            .bind(work_item_id)
            .bind(resume_at)
            .execute(&mut *tx)
            .await?;

            if let Some(obj) = outcome.metadata.as_object_mut() {
                let counts = obj
                    .entry("workItemDeferCounts".to_owned())
                    .or_insert_with(|| json!({}));
                if let Some(map) = counts.as_object_mut() {
                    map.insert(work_item_id.to_string(), json!(defer_count + 1));
                }
                if let Some(note) = &resume_note {
                    let notes = obj
                        .entry("workItemResumeNotes".to_owned())
                        .or_insert_with(|| json!({}));
                    if let Some(map) = notes.as_object_mut() {
                        map.insert(work_item_id.to_string(), json!(note));
                    }
                }
            }
            let updated_outcome = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None).await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_SCHEDULE_CHANGED,
                    outcome_id,
                    contract_revision: Some(updated_outcome.current_contract_revision),
                    work_item_id: Some(wi.id),
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "deferred": true,
                        "resumeAt": resume_at,
                        "deferCount": defer_count + 1,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({
                "deferred": true,
                "workItemId": work_item_id,
                "resumeAt": resume_at,
                "deferCount": defer_count + 1,
            }))
        }

        OutcomeToolCall::ReviewTaskResult {
            outcome_id,
            work_item_id,
            verdict,
            findings,
            note,
        } => {
            if !matches!(verdict.as_str(), "pass" | "reject") {
                return Err(ApiError::from(OutcomeErrors::invalid_request(
                    "verdict must be 'pass' or 'reject'",
                )));
            }
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[work_item_id]).await?;

            let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, work_item_id)
                .await?
                .filter(|w| w.outcome_id == outcome_id)
                .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;

            let reviewer_thread = OutcomeRepo::get_or_create_thread_in_tx(
                &mut tx,
                outcome_id,
                OutcomeThreadRole::Reviewer,
                outcome.lead_bot_id,
            )
            .await?;

            let mut spawned_rework_id = None;
            if verdict == "reject" {
                let nature = if wi.kind == "action" {
                    WorkItemNature::Action
                } else {
                    WorkItemNature::Deliverable
                };
                let prev_rejects = outcome
                    .metadata
                    .get("taskReviewRejectCounts")
                    .and_then(|m| m.get(work_item_id.to_string()))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;

                validate_task_review_rejection(wi.executor_type, nature, prev_rejects, &findings)?;

                if let Some(obj) = outcome.metadata.as_object_mut() {
                    let counts = obj
                        .entry("taskReviewRejectCounts".to_owned())
                        .or_insert_with(|| json!({}));
                    if let Some(map) = counts.as_object_mut() {
                        map.insert(work_item_id.to_string(), json!(prev_rejects + 1));
                    }
                }
                let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None).await?;

                // Spawn rework work item for original bot — STRICTLY NEVER pass reviewer `note` to execution bot!
                let next_ord: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
                )
                .bind(wi.contract_revision_id)
                .fetch_one(&mut *tx)
                .await?;
                let rework_id = new_uuid_v7();
                let now = Utc::now();
                let clean_instructions = format!(
                    "Please address the following review findings for '{}': {}",
                    wi.title,
                    findings.join("; ")
                );
                OutcomeRepo::insert_work_item_in_tx(
                    &mut tx,
                    &OutcomeWorkItem {
                        id: rework_id,
                        outcome_id,
                        contract_revision_id: wi.contract_revision_id,
                        ordinal: next_ord,
                        plan_key: format!("rework_{}", &rework_id.simple().to_string()[..8]),
                        bot_id: wi.bot_id,
                        executor_type: WorkItemExecutorType::Agent,
                        kind: "rework".to_owned(),
                        title: format!("Rework: {}", wi.title),
                        instructions: Some(clean_instructions),
                        status: "queued".to_owned(),
                        status_reason: Some("task_review_rejected".to_owned()),
                        progress: 0,
                        retry_count: 0,
                        depends_on: json!([]),
                        required_isolation_rank: wi.required_isolation_rank,
                        target_computer_id: wi.target_computer_id,
                        desktop_required: wi.desktop_required,
                        working_directory: wi.working_directory.clone(),
                        scheduled_at: None,
                        started_at: None,
                        completed_at: None,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await?;
                spawned_rework_id = Some(rework_id);
                let mut rework_job = EnqueueJob::new(
                    JobQueueName::Outcome,
                    json!({
                        "kind": "dispatch_work_items",
                        "outcomeId": outcome_id,
                        "workItemId": rework_id,
                        "actorId": actor_user_id,
                    }),
                );
                rework_job.dedupe_key = Some(format!("outcome-rework-dispatch:{rework_id}"));
                JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &rework_job).await?;
            }

            // Record private reviewer turn (note kept strictly inside reviewer thread, never forwarded)
            let turn = OutcomeRepo::append_turn_in_tx(
                &mut tx,
                reviewer_thread.id,
                None,
                None,
                "review_task",
                "completed",
                &json!({
                    "workItemId": work_item_id,
                    "verdict": verdict,
                    "findings": findings,
                    "privateNote": note,
                    "spawnedReworkId": spawned_rework_id,
                }),
            )
            .await?;

            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                outcome_id,
                actor_user_id,
            )
            .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_TASK_REVIEW_DECIDED,
                    outcome_id,
                    contract_revision: Some(outcome.current_contract_revision),
                    work_item_id: Some(work_item_id),
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "verdict": verdict,
                        "turnId": turn.id,
                        "spawnedReworkId": spawned_rework_id,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({
                "verdict": verdict,
                "turnId": turn.id,
                "spawnedReworkId": spawned_rework_id,
            }))
        }

        OutcomeToolCall::SubmitPrereview { outcome_id, report } => {
            validate_prereview_report(&report)?;
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            let outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "Prereview requires an approved contract revision",
                    ))
                })?;

            let reviewer_thread = OutcomeRepo::get_or_create_thread_in_tx(
                &mut tx,
                outcome_id,
                OutcomeThreadRole::Reviewer,
                outcome.lead_bot_id,
            )
            .await?;
            let turn = OutcomeRepo::append_turn_in_tx(
                &mut tx,
                reviewer_thread.id,
                None,
                None,
                "review",
                "completed",
                &json!({
                    "contractRevisionId": rev.id,
                    "contractRevision": rev.revision,
                    "result": report,
                }),
            )
            .await?;

            // Persist `credibility = ai_prereview` advisory evidence (NEVER independently supports PASS)
            let now = Utc::now();
            for sug in &report.criteria {
                OutcomeRepo::insert_evidence_in_tx(
                    &mut tx,
                    &OutcomeEvidence {
                        id: new_uuid_v7(),
                        outcome_id,
                        contract_revision_id: rev.id,
                        criterion_id: sug.criterion_id,
                        work_item_id: None,
                        output_id: None,
                        run_id: None,
                        source_type: "ai_prereview".to_owned(),
                        source_ref: Some(format!("turn:{}", turn.id)),
                        content_summary: sug
                            .rationale
                            .clone()
                            .or_else(|| Some(format!("Prereview verdict: {}", sug.verdict))),
                        content_hash: None,
                        credibility: EvidenceCredibility::AiPrereview,
                        created_at: now,
                    },
                )
                .await?;
            }

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_PREREVIEW_SUBMITTED,
                    outcome_id,
                    contract_revision: Some(rev.revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({
                        "turnId": turn.id,
                        "criteriaCount": report.criteria.len(),
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({ "turn": turn, "report": report }))
        }

        OutcomeToolCall::TrackOutcome {
            bot_id,
            channel_id,
            title,
            summary,
        } => {
            if title.trim().is_empty() {
                return Err(ApiError::from(OutcomeErrors::invalid_request(
                    "TrackOutcome requires non-empty title",
                )));
            }
            let now = Utc::now();
            let id = new_uuid_v7();
            let outcome = Outcome {
                id,
                owner_id: actor_user_id.to_owned(),
                owner_user_id: Some(actor_user_id.to_owned()),
                enterprise_id: enterprise_id.map(str::to_owned),
                kind: OutcomeKind::Tracked,
                status: "running".to_owned(),
                urgency: "normal".to_owned(),
                executor: "bot".to_owned(),
                lead_bot_id: Some(bot_id),
                channel_id,
                title: title.trim().to_owned(),
                summary,
                revision: 1,
                current_contract_revision: 0,
                due_at: None,
                accepted_at: None,
                brief_cache: None,
                metadata: json!({ "sourceRef": "chat:TrackOutcome" }),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_CREATED,
                    outcome_id: id,
                    contract_revision: Some(0),
                    work_item_id: None,
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({ "kind": "tracked", "title": outcome.title }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(outcome_summary_json(&outcome))
        }

        OutcomeToolCall::CloseOutcome {
            outcome_id,
            close_summary,
        } => {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, outcome_id).await?;
            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, outcome_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.owner_id != actor_user_id {
                return Err(ApiError::from(OutcomeErrors::outcome_acceptance_forbidden(
                    "Owner mismatch",
                )));
            }
            if current.kind != OutcomeKind::Tracked {
                return Err(ApiError::from(OutcomeErrors::invalid_outcome_transition(
                    "CloseOutcome is only supported for 'tracked' outcomes",
                )));
            }
            current.status = "accepted".to_owned();
            current.accepted_at = Some(Utc::now());
            if let Some(cs) = close_summary
                && let Some(obj) = current.metadata.as_object_mut()
            {
                obj.insert("closeSummary".to_owned(), json!(cs));
            }
            let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &current, None).await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_ACCEPTED,
                    outcome_id,
                    contract_revision: Some(0),
                    work_item_id: None,
                    run_id: None,
                    actor_id: actor_user_id,
                    correlation_id: None,
                    idempotency_key: None,
                    payload: json!({ "closedTracked": true }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();
            Ok(outcome_summary_json(&updated))
        }

        OutcomeToolCall::CreateTodo {
            title,
            description,
            bot_id,
            channel_id,
            owner_message_id,
            due_at,
            urgency,
            fallback_to_suggested,
        } => {
            if title.trim().is_empty() {
                return Err(ApiError::from(OutcomeErrors::invalid_request(
                    "Todo title must not be empty",
                )));
            }
            let policy = load_task_policy(&state.pool).await;
            let authorized = if let Some(msg_id) = owner_message_id {
                let row = sqlx::query(
                    r#"
                    SELECT channel_id, sender_kind, created_at
                    FROM channel_messages
                    WHERE id = $1
                    "#,
                )
                .bind(msg_id)
                .fetch_optional(&state.pool)
                .await?;
                match row {
                    Some(r) => {
                        let m_chan: Uuid = r.try_get("channel_id")?;
                        let sender: String = r.try_get("sender_kind")?;
                        let created: DateTime<Utc> = r.try_get("created_at")?;
                        let within_window = Utc::now() - created
                            <= Duration::minutes(policy.todo_auth_window_minutes);
                        m_chan == channel_id && sender == "user" && within_window
                    }
                    None => false,
                }
            } else {
                false
            };

            if !authorized && !fallback_to_suggested {
                return Err(ApiError::from(OutcomeErrors::todo_authorization_required(
                    "Creating an open todo requires a valid recent owner message reference in the same channel",
                )));
            }

            let now = Utc::now();
            let id = new_uuid_v7();
            let mut tx = state.pool.begin().await?;
            let (status, accepted_by, matched_rule_id) = if authorized {
                ("open", Some("owner_message"), None)
            } else if let Some(rule) = OutcomeRepo::match_and_increment_auto_accept_rule_in_tx(
                &mut tx,
                actor_user_id,
                None,
                bot_id,
                Some("chat"),
            )
            .await?
            {
                ("open", Some("rule"), Some(rule.id))
            } else {
                ("suggested", None, None)
            };

            let outcome = Outcome {
                id,
                owner_id: actor_user_id.to_owned(),
                owner_user_id: Some(actor_user_id.to_owned()),
                enterprise_id: enterprise_id.map(str::to_owned),
                kind: OutcomeKind::Todo,
                status: status.to_owned(),
                urgency: urgency.unwrap_or_else(|| "normal".to_owned()),
                executor: "human".to_owned(),
                lead_bot_id: bot_id,
                channel_id: Some(channel_id),
                title: title.trim().to_owned(),
                summary: description.clone(),
                revision: 1,
                current_contract_revision: 0,
                due_at,
                accepted_at: None,
                brief_cache: None,
                metadata: json!({
                    "description": description,
                    "ownerMessageId": owner_message_id,
                    "acceptedBy": accepted_by,
                    "autoAcceptRuleId": matched_rule_id,
                }),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({
                "outcome": outcome_summary_json(&outcome),
                "acceptedBy": accepted_by,
                "autoAcceptRuleId": matched_rule_id,
            }))
        }

        OutcomeToolCall::SuggestTodo {
            title,
            description,
            bot_id,
            routine_id,
            source_kind,
            due_at,
            urgency,
        } => {
            if title.trim().is_empty() {
                return Err(ApiError::from(OutcomeErrors::invalid_request(
                    "Todo title must not be empty",
                )));
            }
            let now = Utc::now();
            let id = new_uuid_v7();
            let mut tx = state.pool.begin().await?;
            let matched = OutcomeRepo::match_and_increment_auto_accept_rule_in_tx(
                &mut tx,
                actor_user_id,
                routine_id,
                bot_id,
                source_kind.as_deref(),
            )
            .await?;

            let (status, accepted_by, rule_id) = match matched {
                Some(r) => ("open", Some("rule"), Some(r.id)),
                None => ("suggested", None, None),
            };

            let outcome = Outcome {
                id,
                owner_id: actor_user_id.to_owned(),
                owner_user_id: Some(actor_user_id.to_owned()),
                enterprise_id: enterprise_id.map(str::to_owned),
                kind: OutcomeKind::Todo,
                status: status.to_owned(),
                urgency: urgency.unwrap_or_else(|| "normal".to_owned()),
                executor: "human".to_owned(),
                lead_bot_id: bot_id,
                channel_id: None,
                title: title.trim().to_owned(),
                summary: description.clone(),
                revision: 1,
                current_contract_revision: 0,
                due_at,
                accepted_at: None,
                brief_cache: None,
                metadata: json!({
                    "description": description,
                    "routineId": routine_id,
                    "sourceKind": source_kind,
                    "acceptedBy": accepted_by,
                    "autoAcceptRuleId": rule_id,
                }),
                created_at: now,
                updated_at: now,
                archived_at: None,
            };
            OutcomeRepo::insert_outcome_in_tx(&mut tx, &outcome).await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok(json!({
                "outcome": outcome_summary_json(&outcome),
                "acceptedBy": accepted_by,
                "autoAcceptRuleId": rule_id,
            }))
        }
    }
}

/// Enforce Outcome ownership for any tool invocation targeting `outcome_id` (`P0-1`).
pub async fn ensure_tool_owner(
    state: &AppState,
    auth: &AuthContext,
    outcome_id: Uuid,
) -> ApiResult<Outcome> {
    require_outcome_owner(state, auth, outcome_id).await
}

async fn ensure_tool_owner_by_user(
    state: &AppState,
    actor_user_id: &str,
    outcome_id: Uuid,
) -> ApiResult<Outcome> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let outcome = repo
        .get_outcome(outcome_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
    if outcome.owner_id != actor_user_id {
        return Err(ApiError::from(OutcomeErrors::outcome_not_found()));
    }
    Ok(outcome)
}

async fn resolve_turn_access_context(
    state: &AppState,
    expected_outcome_id: Uuid,
    ctx: &OutcomeToolTurnContext,
) -> ApiResult<Option<(OutcomeThreadRole, OutcomeThreadTurnMode)>> {
    if let Some(tid) = ctx.turn_id {
        let repo = OutcomeRepo::new(state.pool.clone());
        let (turn, turn_outcome_id, role) =
            repo.get_turn_with_thread_info(tid).await?.ok_or_else(|| {
                ApiError::from(OutcomeErrors::outcome_thread_tool_forbidden(
                    "Referenced outcome thread turn was not found",
                ))
            })?;
        if turn_outcome_id != expected_outcome_id {
            return Err(ApiError::from(
                OutcomeErrors::outcome_thread_tool_forbidden(
                    "Turn does not belong to the target Outcome",
                ),
            ));
        }
        let mode = match (role, turn.purpose.as_str()) {
            (OutcomeThreadRole::Reviewer, "review_task") => OutcomeThreadTurnMode::ReviewTask,
            (OutcomeThreadRole::Reviewer, _) => OutcomeThreadTurnMode::Review,
            (OutcomeThreadRole::Planner, "triage") => OutcomeThreadTurnMode::Triage,
            (OutcomeThreadRole::Planner, "owner_message") => OutcomeThreadTurnMode::OwnerMessage,
            (OutcomeThreadRole::Planner, _) => {
                match turn.payload.get("planMode").and_then(Value::as_str) {
                    Some("triage") => OutcomeThreadTurnMode::Triage,
                    Some("advice") => OutcomeThreadTurnMode::Advice,
                    _ => OutcomeThreadTurnMode::ContractPlan,
                }
            }
        };
        return Ok(Some((role, mode)));
    }
    if let (Some(role), Some(mode)) = (ctx.thread_role, ctx.turn_mode) {
        return Ok(Some((role, mode)));
    }
    Ok(None)
}
