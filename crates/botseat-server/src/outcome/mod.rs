//! Spec 006 Outcome Delivery, Decision Inbox, Human Work, 5-Tier Review, Recovery,
//! and Activity Panel `PanelApprovalPorts` integration (`FP-038` .. `FP-044`).

pub mod brief;
pub mod chat_tools;
pub mod human_routes;
pub mod inbox_routes;
pub mod memory_sync;
pub mod owner;
pub mod recovery_routes;
pub mod review_routes;
pub mod routes;

use axum::Router;
use axum::routing::{get, patch, post, put};

use crate::state::AppState;

/// Mount all Spec 006 Outcome, Inbox, Decision, Human Work, Review, Recovery, and Tool routes
/// under canonical `/api/*` (transparently exposed at `/api/v0/*` via `ApiV0NormalizeLayer`).
pub fn mount_outcome_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // FP-038: Unified Outcome CRUD, Intake, Convert, Actions, Cancel
        .route(
            "/api/outcomes",
            get(routes::list_outcomes_handler).post(routes::create_outcome_handler),
        )
        .route("/api/outcomes/intake", post(routes::intake_outcome_handler))
        // FP-042: Auto-accept rules (must precede `/api/outcomes/{id}` static-vs-param safety)
        .route(
            "/api/outcomes/auto-accept-rules",
            get(review_routes::list_auto_accept_rules_handler)
                .post(review_routes::create_auto_accept_rule_handler),
        )
        .route(
            "/api/outcomes/auto-accept-rules/{rid}",
            patch(review_routes::update_auto_accept_rule_handler)
                .delete(review_routes::delete_auto_accept_rule_handler),
        )
        // FP-043: Work threads by bot
        .route(
            "/api/outcomes/work-threads/{bot_id}",
            get(recovery_routes::list_work_threads_handler),
        )
        // Agent & Chat tool dispatch
        .route(
            "/api/outcomes/tools",
            post(chat_tools::invoke_outcome_tool_handler),
        )
        // Single Outcome CRUD & lifecycle
        .route(
            "/api/outcomes/{id}",
            get(routes::get_outcome_handler).patch(routes::update_outcome_handler),
        )
        .route(
            "/api/outcomes/{id}/attachments",
            get(routes::get_outcome_attachments_handler),
        )
        .route(
            "/api/outcomes/{id}/convert",
            post(routes::convert_outcome_handler),
        )
        .route(
            "/api/outcomes/{id}/actions",
            post(routes::act_on_outcome_handler),
        )
        .route(
            "/api/outcomes/{id}/cancel",
            post(routes::cancel_outcome_handler),
        )
        // FP-039: Planning/Review Threads, Contract Revisions & Approval, Orthogonal Schedule
        .route(
            "/api/outcomes/{id}/plan",
            post(routes::request_outcome_plan_handler),
        )
        .route(
            "/api/outcomes/{id}/thread",
            get(routes::get_outcome_thread_handler),
        )
        .route(
            "/api/outcomes/{id}/thread/messages",
            post(routes::post_outcome_thread_message_handler),
        )
        .route(
            "/api/outcomes/{id}/revisions",
            get(routes::list_contract_revisions_handler)
                .post(routes::create_contract_revision_handler),
        )
        .route(
            "/api/outcomes/{id}/revisions/{n}",
            get(routes::get_contract_revision_handler),
        )
        .route(
            "/api/outcomes/{id}/revisions/{n}/approve",
            post(routes::approve_contract_revision_handler),
        )
        .route(
            "/api/outcomes/{id}/revisions/{n}/results-summary",
            get(recovery_routes::get_revision_results_summary_handler),
        )
        .route(
            "/api/outcomes/{id}/runs",
            post(routes::start_outcome_run_handler),
        )
        .route(
            "/api/outcomes/{id}/due",
            put(routes::set_outcome_due_handler),
        )
        .route(
            "/api/outcomes/{id}/work-items/{wid}/schedule",
            put(routes::set_work_item_schedule_handler),
        )
        // FP-040: Decision Inbox & Decision Lifecycle
        .route(
            "/api/outcome-inbox",
            get(inbox_routes::get_global_inbox_handler),
        )
        .route(
            "/api/outcomes/{id}/inbox",
            get(inbox_routes::get_outcome_inbox_handler),
        )
        .route(
            "/api/decisions/{id}",
            get(inbox_routes::present_decision_handler)
                .post(inbox_routes::present_decision_handler),
        )
        .route(
            "/api/decisions/{id}/resolve",
            post(inbox_routes::resolve_decision_handler),
        )
        .route(
            "/api/decisions/{id}/withdraw",
            post(inbox_routes::withdraw_decision_handler),
        )
        // FP-041: Human Work Items, Action Cards, Receipts & Read-Only Knowledge
        .route(
            "/api/outcomes/{id}/work-items",
            get(human_routes::list_work_items_handler),
        )
        .route(
            "/api/work-items/{wid}",
            get(human_routes::get_work_item_detail_handler),
        )
        .route(
            "/api/work-items/{wid}/start",
            post(human_routes::start_human_work_item_handler),
        )
        .route(
            "/api/work-items/{wid}/pause",
            post(human_routes::pause_human_work_item_handler),
        )
        .route(
            "/api/work-items/{wid}/receipts",
            post(human_routes::submit_human_receipt_handler),
        )
        .route(
            "/api/work-items/{wid}/receipts/{rid}/decide",
            post(human_routes::decide_human_receipt_handler),
        )
        .route(
            "/api/outcomes/{id}/knowledge/search",
            post(human_routes::knowledge_search_handler),
        )
        .route(
            "/api/outcomes/{id}/knowledge/read",
            post(human_routes::knowledge_read_handler),
        )
        // FP-042: 5-Tier Reviews, Prereview Adoption, Final Acceptance & Rework
        .route(
            "/api/outcomes/{id}/reviews",
            post(review_routes::submit_outcome_reviews_handler),
        )
        .route(
            "/api/outcomes/{id}/reviews/adopt-prereview",
            post(review_routes::adopt_prereview_handler),
        )
        .route(
            "/api/outcomes/{id}/acceptance",
            post(review_routes::decide_outcome_acceptance_handler),
        )
        .route(
            "/api/outcomes/{id}/rework",
            post(review_routes::rework_outcome_handler),
        )
        // FP-043: Recovery, Reconcile, Metrics, Attention, Brief, Stop & Transcript
        .route(
            "/api/outcomes/{id}/recovery",
            get(recovery_routes::get_outcome_recovery_handler),
        )
        .route(
            "/api/outcomes/{id}/reconcile",
            post(recovery_routes::reconcile_outcome_handler),
        )
        .route(
            "/api/outcomes/{id}/metrics",
            get(recovery_routes::get_outcome_metrics_handler),
        )
        .route(
            "/api/outcomes/{id}/attention",
            post(recovery_routes::record_outcome_attention_handler),
        )
        .route(
            "/api/outcomes/{id}/brief",
            get(recovery_routes::get_outcome_brief_handler),
        )
        .route(
            "/api/outcomes/{id}/work-items/{wid}/stop",
            post(recovery_routes::stop_work_item_handler),
        )
        .route(
            "/api/outcomes/{id}/work-items/{wid}/transcript",
            get(recovery_routes::get_work_item_transcript_handler),
        )
}
