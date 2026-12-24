//! HTTP handlers for Activity, Needs-Me, Plugin-Work, and Activity Status Panel.
//! Every response includes `Cache-Control: no-store`.

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use uuid::Uuid;

use crate::activity::PanelApprovalAction;
use crate::activity::panel::{
    build_panel_bot_detail, build_panel_overview, build_panel_task_detail, decide_panel_approval,
    dismiss_panel_task,
};
use crate::activity::service::{
    AcknowledgePluginWorkRequest, ActivityQuery, PluginWorkQuery, acknowledge_plugin_work,
    get_activity_request, get_activity_summary, get_needs_me, get_plugin_work,
    stop_activity_request,
};
use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::state::AppState;

fn no_store_json(val: Value) -> Response {
    let mut resp = (StatusCode::OK, Json(val)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub async fn get_activity_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ActivityQuery>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        get_activity_summary(&state, &auth, &query).await?,
    ))
}

pub async fn get_activity_request_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(request_run_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        get_activity_request(&state, &auth, request_run_id).await?,
    ))
}

pub async fn stop_activity_request_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(request_run_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        stop_activity_request(&state, &auth, request_run_id).await?,
    ))
}

pub async fn get_needs_me_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    Ok(no_store_json(get_needs_me(&state, &auth).await?))
}

pub async fn get_plugin_work_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PluginWorkQuery>,
) -> ApiResult<Response> {
    Ok(no_store_json(get_plugin_work(&state, &auth, &query).await?))
}

pub async fn acknowledge_plugin_work_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(work_id): Path<Uuid>,
    Json(req): Json<AcknowledgePluginWorkRequest>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        acknowledge_plugin_work(&state, &auth, work_id, req.revision).await?,
    ))
}

pub async fn get_panel_overview_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    Ok(no_store_json(build_panel_overview(&state, &auth).await?))
}

pub async fn get_panel_bot_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        build_panel_bot_detail(&state, &auth, bot_id).await?,
    ))
}

pub async fn get_panel_group_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(channel_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        crate::activity::panel::build_panel_group_runs(&state, &auth, channel_id).await?,
    ))
}

pub async fn get_panel_task_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(task_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        build_panel_task_detail(&state, &auth, task_id).await?,
    ))
}

pub async fn dismiss_panel_task_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(task_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        dismiss_panel_task(&state, &auth, task_id).await?,
    ))
}

pub async fn approve_panel_approval_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        decide_panel_approval(&state, &auth, approval_id, PanelApprovalAction::Approve).await?,
    ))
}

pub async fn reject_panel_approval_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
) -> ApiResult<Response> {
    Ok(no_store_json(
        decide_panel_approval(&state, &auth, approval_id, PanelApprovalAction::Reject).await?,
    ))
}
