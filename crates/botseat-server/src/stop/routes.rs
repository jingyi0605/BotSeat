//! HTTP handlers for `FP-024` immediate conversation stop routes.

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use serde_json::Value;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::state::AppState;
use crate::stop::branch_stop::{
    ListBranchesQuery, list_channel_branches, stop_bot, stop_channel_branch,
};
use crate::stop::round_stop::{StopChannelRoundRequest, stop_channel_round};
use crate::stop::run_cancel::cancel_run;

pub async fn get_channel_branches_handler(
    State(state): State<AppState>,
    Path(channel_id): Path<Uuid>,
    Query(query): Query<ListBranchesQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        list_channel_branches(&state, channel_id, &query).await?,
    ))
}

pub async fn stop_channel_branch_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((channel_id, branch_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        stop_channel_branch(&state, &auth, channel_id, branch_id).await?,
    ))
}

pub async fn cancel_run_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    Ok(Json(cancel_run(&state, &auth, run_id).await?))
}

pub async fn stop_channel_round_handler(
    State(state): State<AppState>,
    Path(channel_id): Path<Uuid>,
    Extension(auth): Extension<AuthContext>,
    body: Option<Json<StopChannelRoundRequest>>,
) -> ApiResult<Json<Value>> {
    botseat_db::Spec005ChatRepo::new(state.pool.clone())
        .verify_channel_access(channel_id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(stop_channel_round(&state, channel_id, req).await?))
}

pub async fn stop_bot_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    Ok(Json(stop_bot(&state, &auth, bot_id).await?))
}
