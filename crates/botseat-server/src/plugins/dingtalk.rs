//! Server-side DingTalk Workspace (`dingtalk-workspace` / `dws`) runtime management routes (`Spec 010.3`).
//! Mirrors `OutcomeGo/apps/server/src/services/dingtalk.ts` and `routes/plugin-management.ts`:
//! management proxy only — DWS execution and credentials stay strictly on the Bot Computer.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{ComputerRole, PluginInstallationStatus};
use botseat_db::{ComputersRepo, Spec010PluginRepo};
use botseat_plugins::connectors::builtin_plugin_package_files;
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::spec007::execution_environment::resolve_computer_token;
use crate::state::AppState;

const COMPUTER_DINGTALK_TIMEOUT: Duration = Duration::from_secs(120);

/// `GET /api/plugins/dingtalk-workspace/runtime`
pub async fn get_dingtalk_workspace_runtime(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let status = call_computer_dingtalk(&state, &auth, None).await?;
    Ok(Json(status))
}

/// `POST /api/plugins/dingtalk-workspace/runtime`
pub async fn post_dingtalk_workspace_runtime(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(raw_body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let validated = parse_dingtalk_action(&raw_body)?;
    let status = call_computer_dingtalk(&state, &auth, Some(validated)).await?;
    Ok(Json(status))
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

async fn resolve_target_computer(
    state: &AppState,
    auth: &AuthContext,
) -> ApiResult<(String, Option<String>)> {
    let repo = ComputersRepo::new(state.pool.clone());
    let list = repo
        .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
        .await?;
    if let Some(comp) = list
        .iter()
        .find(|c| c.role == ComputerRole::Default)
        .or_else(|| list.first())
    {
        let tok = resolve_computer_token(state, comp);
        return Ok((comp.base_url.clone(), tok));
    }
    if let Some(ref base) = state.config.computer_base_url {
        return Ok((base.clone(), state.config.computer_control_token.clone()));
    }
    Err(ApiError::unavailable(
        "dingtalk_computer_unavailable",
        "Could not reach the Bot Computer. Check its connection and try again.",
    ))
}

fn resolve_package_files(manifest: &Value) -> BTreeMap<String, String> {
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
    builtin_plugin_package_files("dingtalk-workspace")
}

async fn call_computer_dingtalk(
    state: &AppState,
    auth: &AuthContext,
    input: Option<Value>,
) -> ApiResult<Value> {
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

    let (base_url, token) = resolve_target_computer(state, auth).await?;
    let url = format!("{}/v1/dingtalk", base_url.trim_end_matches('/'));
    let mut payload = json!({ "packageFiles": package_files });
    if let Some(act) = input {
        payload["input"] = act;
    }

    let client = reqwest::Client::builder()
        .timeout(COMPUTER_DINGTALK_TIMEOUT)
        .build()
        .map_err(|_| {
            ApiError::unavailable(
                "dingtalk_computer_unavailable",
                "Could not reach the Bot Computer. Check its connection and try again.",
            )
        })?;
    let mut req = client.post(&url).json(&payload);
    if let Some(tok) = token
        && !tok.trim().is_empty()
    {
        req = req.header(axum::http::header::AUTHORIZATION, format!("Bearer {tok}"));
    }

    let resp = req.send().await.map_err(|_| {
        ApiError::unavailable(
            "dingtalk_computer_unavailable",
            "Could not reach the Bot Computer. Check its connection and try again.",
        )
    })?;
    let status_code = resp.status();
    let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
    if !status_code.is_success() {
        if status_code.as_u16() == 404 {
            return Err(ApiError::conflict(
                "dingtalk_runtime_error",
                "Update the Bot Computer to manage DingTalk from Marketplace.",
            ));
        }
        let msg = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("The Bot Computer could not complete the DWS request.");
        return Err(ApiError::unavailable("dingtalk_runtime_error", msg));
    }
    Ok(body)
}
