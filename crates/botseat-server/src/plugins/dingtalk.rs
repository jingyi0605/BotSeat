//! Server-side DingTalk Workspace (`dingtalk-workspace` / `dws`) host runtime routes (`Spec 010.3`).
//! Executes `DingTalkRuntime` directly on the `botseat-server` / `botseat-daemon` host with ZERO
//! dependency on any `computer` container, so DingTalk Workspace works out-of-the-box even when no
//! cloud computer is deployed.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Extension, Query, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::PluginInstallationStatus;
use botseat_db::Spec010PluginRepo;
use botseat_plugins::connectors::builtin_plugin_package_files;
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
    let package_files = load_authorized_package_files(&state, &auth).await?;
    let force = matches!(
        query.force.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let status = state.dingtalk_runtime.status(&package_files, force).await;
    Ok(Json(json!(status)))
}

/// `POST /api/plugins/dingtalk-workspace/runtime`
pub async fn post_dingtalk_workspace_runtime(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(raw_body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let validated = parse_dingtalk_action(&raw_body)?;
    let package_files = load_authorized_package_files(&state, &auth).await?;
    let action_input: DingTalkActionInput = serde_json::from_value(validated).map_err(|_| {
        ApiError::bad_request("dingtalk_action_invalid", "Invalid DingTalk action.")
    })?;
    let status = state
        .dingtalk_runtime
        .action(action_input, &package_files)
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
/// Allows `botseat-worker` to execute `dws` commands on the same host where `botseat-server`
/// installed and authenticated DWS, without requiring any `computer` container.
pub async fn post_internal_dingtalk_exec(
    State(state): State<AppState>,
    Json(req): Json<InternalDingTalkExecRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation("dingtalk-workspace").await?;
    let Some(inst) = inst.filter(|i| i.status == PluginInstallationStatus::Installed) else {
        return Err(ApiError::conflict(
            "dingtalk_not_enabled",
            "Enable the DingTalk plugin first.",
        ));
    };
    let package_files = resolve_package_files(&inst.manifest);
    if !package_files.contains_key("skills/dingtalk-setup/scripts/dws.sh") {
        return Err(ApiError::conflict(
            "dingtalk_package_missing",
            "Update the DingTalk plugin to configure DWS.",
        ));
    }
    let out = state
        .dingtalk_runtime
        .exec_dws(&package_files, &req.args)
        .await
        .map_err(|msg| ApiError::bad_request("dingtalk_exec_failed", msg))?;
    Ok(Json(out))
}

/// Strict validation mirroring `OutcomeGo/apps/server/src/services/dingtalk.ts::parseDingTalkAction`.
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

fn resolve_package_files(manifest: &Value) -> BTreeMap<String, String> {
    // Prefer up-to-date built-in scripts for the built-in `dingtalk-workspace` package so script
    // fixes (e.g. GNU tar `./dws` extraction) take effect immediately without requiring reinstall.
    let builtin = builtin_plugin_package_files("dingtalk-workspace");
    if builtin.contains_key("skills/dingtalk-setup/scripts/dws.sh") {
        return builtin;
    }
    if let Some(files_obj) = manifest.get("files").and_then(Value::as_object) {
        let mut out = BTreeMap::new();
        for (k, v) in files_obj {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_owned());
            }
        }
        if out.contains_key("skills/dingtalk-setup/scripts/dws.sh") {
            return out;
        }
    }
    BTreeMap::new()
}

async fn load_authorized_package_files(
    state: &AppState,
    auth: &AuthContext,
) -> ApiResult<BTreeMap<String, String>> {
    state.plugins.check_policy(
        auth,
        Some("dingtalk-workspace"),
        PluginPolicyAction::InvokeTool,
    )?;

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation("dingtalk-workspace").await?;
    let Some(inst) = inst.filter(|i| i.status == PluginInstallationStatus::Installed) else {
        return Err(ApiError::conflict(
            "dingtalk_not_enabled",
            "Enable the DingTalk plugin first.",
        ));
    };

    let package_files = resolve_package_files(&inst.manifest);
    if !package_files.contains_key("skills/dingtalk-setup/scripts/dws.sh") {
        return Err(ApiError::conflict(
            "dingtalk_package_missing",
            "Update the DingTalk plugin to configure DWS.",
        ));
    }
    Ok(package_files)
}
