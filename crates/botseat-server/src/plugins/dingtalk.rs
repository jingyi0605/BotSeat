//! Worker-host DingTalk Workspace (`dingtalk-workspace` / `dws`) runtime routes (`Spec 010.3`).
//! Executes `DingTalkRuntime` directly in pure Rust on the `botseat-daemon` / `botseat-server`
//! worker host with ZERO dependency on `botseat-computer` or `bash`.

use axum::Json;
use axum::extract::{Extension, Query, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::PluginInstallationStatus;
use botseat_db::Spec010PluginRepo;
use botseat_plugins::dingtalk_runtime::DingTalkActionInput;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct DingTalkStatusQuery {
    #[serde(default)]
    pub force: Option<String>,
}

/// `GET /api/plugins/dingtalk-workspace/runtime`
pub async fn get_dingtalk_workspace_runtime(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<DingTalkStatusQuery>,
) -> ApiResult<Json<Value>> {
    ensure_authorized_and_installed(&state, &auth).await?;
    let force = matches!(
        query.force.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let status = state.dingtalk_runtime.status(force).await;
    Ok(Json(json!(status)))
}

/// `POST /api/plugins/dingtalk-workspace/runtime`
pub async fn post_dingtalk_workspace_runtime(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(raw_body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let validated = parse_dingtalk_action(&raw_body)?;
    ensure_authorized_and_installed(&state, &auth).await?;
    let action_input: DingTalkActionInput = serde_json::from_value(validated).map_err(|_| {
        ApiError::bad_request("dingtalk_action_invalid", "Invalid DingTalk action.")
    })?;
    let status = state
        .dingtalk_runtime
        .action(action_input)
        .await
        .map_err(|msg| ApiError::bad_request("dingtalk_runtime_error", msg))?;
    Ok(Json(json!(status)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalDingTalkExecRequest {
    pub args: Vec<String>,
}

/// `POST /api/internal/dingtalk/exec` (protected by `/api/internal/*` `control_token` middleware).
/// Executes `dws` commands directly on the worker host without requiring any `computer` container.
pub async fn post_internal_dingtalk_exec(
    State(state): State<AppState>,
    Json(req): Json<InternalDingTalkExecRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation("dingtalk-workspace").await?;
    if !inst.is_some_and(|i| i.status == PluginInstallationStatus::Installed) {
        return Err(ApiError::conflict(
            "dingtalk_not_enabled",
            "Enable the DingTalk plugin first.",
        ));
    }
    let out = state
        .dingtalk_runtime
        .exec_dws(&req.args)
        .await
        .map_err(|msg| ApiError::bad_request("dingtalk_exec_failed", msg))?;
    Ok(Json(out))
}

/// Validate and normalize an incoming DingTalk Workspace runtime action payload.
pub fn parse_dingtalk_action(value: &Value) -> ApiResult<Value> {
    let Some(obj) = value.as_object() else {
        return Err(ApiError::bad_request(
            "dingtalk_action_invalid",
            "Invalid DingTalk action.",
        ));
    };
    const ALLOWED_KEYS: &[&str] = &["action", "operationId", "promptId", "values"];
    const ALLOWED_ACTIONS: &[&str] = &["install", "upgrade", "authenticate", "cancel", "respond"];

    if !obj.keys().all(|k| ALLOWED_KEYS.contains(&k.as_str())) {
        return Err(ApiError::bad_request(
            "dingtalk_action_invalid",
            "Invalid DingTalk action.",
        ));
    }
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err(ApiError::bad_request(
            "dingtalk_action_invalid",
            "Invalid DingTalk action.",
        ));
    };
    if !ALLOWED_ACTIONS.contains(&action) {
        return Err(ApiError::bad_request(
            "dingtalk_action_invalid",
            "Invalid DingTalk action.",
        ));
    }

    for id_key in ["operationId", "promptId"] {
        if let Some(v) = obj.get(id_key)
            && !v.is_null()
        {
            let Some(s) = v.as_str() else {
                return Err(ApiError::bad_request(
                    "dingtalk_action_invalid",
                    "Invalid DingTalk action.",
                ));
            };
            if s.len() > 100 {
                return Err(ApiError::bad_request(
                    "dingtalk_action_invalid",
                    "Invalid DingTalk action.",
                ));
            }
        }
    }

    if let Some(vals) = obj.get("values")
        && !vals.is_null()
    {
        let Some(arr) = vals.as_array() else {
            return Err(ApiError::bad_request(
                "dingtalk_action_invalid",
                "Invalid DingTalk action.",
            ));
        };
        if arr.len() > 50 {
            return Err(ApiError::bad_request(
                "dingtalk_action_invalid",
                "Invalid DingTalk action.",
            ));
        }
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(ApiError::bad_request(
                    "dingtalk_action_invalid",
                    "Invalid DingTalk action.",
                ));
            };
            if s.is_empty() || s.len() > 3 || !s.chars().all(|c| c.is_ascii_digit()) {
                return Err(ApiError::bad_request(
                    "dingtalk_action_invalid",
                    "Invalid DingTalk action.",
                ));
            }
        }
    }

    Ok(value.clone())
}

async fn ensure_authorized_and_installed(state: &AppState, auth: &AuthContext) -> ApiResult<()> {
    state.plugins.check_policy(
        auth,
        Some("dingtalk-workspace"),
        PluginPolicyAction::InvokeTool,
    )?;

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation("dingtalk-workspace").await?;
    if !inst.is_some_and(|i| i.status == PluginInstallationStatus::Installed) {
        return Err(ApiError::conflict(
            "dingtalk_not_enabled",
            "Enable the DingTalk plugin first.",
        ));
    }
    Ok(())
}
