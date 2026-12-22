//! `8790` environment lifecycle, drain, wipe-user-state, telemetry, and task-capabilities handlers (`FP-047`).

use std::fs;
use std::path::PathBuf;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::lifecycle::ComputerLifecycleMode;
use crate::paths::{resolve_confined_path, validate_safe_segment};
use crate::routes::ComputerAppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainRequest {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub bot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub control_token_epoch: Option<u64>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainResponse {
    pub status: String,
    pub lifecycle_mode: ComputerLifecycleMode,
    pub current_control_epoch: u64,
    pub cancelled_run_ids: Vec<String>,
    pub pending_verification_run_ids: Vec<String>,
    pub released_screen_sessions: Vec<String>,
    pub stopped_background_shells: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WipeUserStateRequest {
    pub mode: String,
    #[serde(default)]
    pub bot_ids: Option<Vec<String>>,
    #[serde(default)]
    pub directory_scope: Option<String>,
    #[serde(default)]
    pub directory_scopes: Option<Vec<String>>,
    #[serde(default)]
    pub clear_client_certificates: bool,
    #[serde(default)]
    pub control_token_epoch: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WipeFailedStep {
    pub step: String,
    pub error: String,
}

pub async fn health_live() -> Response {
    (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response()
}

pub async fn health_ready(State(state): State<ComputerAppState>) -> Response {
    let lc = state.lifecycle.snapshot();
    let net = state
        .browser_network_state
        .lock()
        .expect("browser_network_state")
        .clone();
    let ws_ready = state.workspace_root.is_dir();
    let status_code = if ws_ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status_code,
        Json(json!({
            "status": if ws_ready { "ready" } else { "degraded" },
            "workspaceReady": ws_ready,
            "agentExecution": "sandbox_execution_plane",
            "lifecycleMode": lc.lifecycle_mode.as_str(),
            "controlTokenEpoch": lc.current_control_epoch,
            "browserNetwork": {
                "ready": net.ready,
                "mode": net.mode,
                "wsConnected": net.ws_connected,
                "failClosed": net.fail_closed,
                "socks5Port": net.socks5_port,
                "routeEpoch": net.route_epoch,
            },
        })),
    )
        .into_response()
}

pub async fn get_lifecycle(State(state): State<ComputerAppState>) -> Json<Value> {
    let snap = state.lifecycle.snapshot();
    Json(serde_json::to_value(snap).unwrap_or_else(|_| json!({})))
}

pub async fn get_telemetry(State(state): State<ComputerAppState>) -> Json<Value> {
    let sample = state.telemetry.sample();
    Json(serde_json::to_value(sample).unwrap_or_else(|_| json!({})))
}

pub async fn get_task_capabilities(State(state): State<ComputerAppState>) -> Json<Value> {
    let engines = state.runtime_registry.registered_engines();
    let registered = if engines.is_empty() {
        vec!["native".to_owned(), "acp".to_owned()]
    } else {
        engines
    };
    Json(json!({
        "boxAvailable": state.workspace_root.is_dir(),
        "desktopAvailable": true,
        "defaultRuntimeEngine": "native",
        "registeredEngines": registered,
        "capabilities": [
            "acp_enterprise_admission",
            "acp_enterprise_admission_v1",
            "sandbox_execution_plane_v1",
            "excel_native_rust_v1",
            "cdp_native_ws_v1"
        ],
    }))
}

pub async fn get_acp_health(State(state): State<ComputerAppState>) -> Json<Value> {
    let adapters = state.acp_adapter.health();
    Json(json!({
        "status": "ok",
        "modelProxyMode": "worker_short_lived_token",
        "adapters": adapters,
    }))
}

pub async fn post_drain(
    State(state): State<ComputerAppState>,
    Json(req): Json<DrainRequest>,
) -> Response {
    if let Err(err) = state
        .lifecycle
        .check_and_advance_epoch(req.control_token_epoch)
    {
        return crate::routes::control_gate_error_response(err);
    }

    let snap = state.lifecycle.mark_draining(req.reason.clone());

    let cancelled_run_ids = state.cancel_active_runs(req.bot_ids.as_deref()).await;
    let stopped_background_shells = match req.bot_ids.as_deref() {
        Some(ids) => ids
            .iter()
            .map(|id| state.shells.stop_for_bot(Some(id)))
            .sum(),
        None => state.shells.stop_for_bot(None),
    };
    let released_screen_sessions = state.screens.release_screens(req.bot_ids.as_deref());

    let _ = req.mode;
    (
        StatusCode::OK,
        Json(DrainResponse {
            status: "drained".to_owned(),
            lifecycle_mode: snap.lifecycle_mode,
            current_control_epoch: snap.current_control_epoch,
            cancelled_run_ids,
            pending_verification_run_ids: Vec::new(),
            released_screen_sessions,
            stopped_background_shells,
        }),
    )
        .into_response()
}

pub async fn post_wipe_user_state(
    State(state): State<ComputerAppState>,
    Json(req): Json<WipeUserStateRequest>,
) -> Response {
    if let Err(err) = state
        .lifecycle
        .check_and_advance_epoch(req.control_token_epoch)
    {
        return crate::routes::control_gate_error_response(err);
    }

    let mut failed_steps: Vec<WipeFailedStep> = Vec::new();
    let mut record_err = |step: &str, err: String| {
        failed_steps.push(WipeFailedStep {
            step: step.to_owned(),
            error: err,
        });
    };

    match req.mode.as_str() {
        "wipe_all" => {
            // 1. Suspend & drain box-store-sync BEFORE deleting anything to prevent stale async write-back.
            state.box_store.suspend_and_drain();
            state.browser_runtime.stop_all().await;
            let _ = state.shells.stop_for_bot(None);
            let _ = state.screens.release_screens(None);

            if let Err(e) = state.box_store.wipe_all() {
                record_err("box_store", e);
            }
            if let Err(e) = state.agent_stores.wipe_all() {
                record_err("agent_store", e);
            }
            if let Err(e) = state.transcripts.wipe_all() {
                record_err("transcript_mirror", e);
            }
            if let Err(e) = state
                .browser_broker
                .clear_all_state(req.clear_client_certificates)
            {
                record_err("browser_broker", e);
            }
            if let Err(e) = state.profile_authority.clear() {
                record_err("browser_profile_authority", e);
            }
            // Clear workspace contents while keeping workspace_root itself.
            if let Err(e) = clear_directory_contents(&state.workspace_root) {
                record_err("workspace", e);
            }
            if let Some(fail_step) = state
                .injected_wipe_failure
                .lock()
                .expect("wipe hook")
                .clone()
            {
                record_err(&fail_step, "injected wipe step failure".to_owned());
            }

            if failed_steps.is_empty() {
                let snap = state
                    .lifecycle
                    .mark_wiped(Some("wipe_all completed".to_owned()));
                return (
                    StatusCode::OK,
                    Json(json!({
                        "wiped": true,
                        "mode": "wipe_all",
                        "lifecycleMode": snap.lifecycle_mode.as_str(),
                        "currentControlEpoch": snap.current_control_epoch,
                    })),
                )
                    .into_response();
            }
        }
        "bots_only" | "wipe_bot" => {
            let bot_ids = req.bot_ids.unwrap_or_default();
            if bot_ids.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "wiped": false,
                        "error": "invalid_request",
                        "message": "botIds must be non-empty for bots_only/wipe_bot mode"
                    })),
                )
                    .into_response();
            }

            for bot_id in &bot_ids {
                if let Err(e) = validate_safe_segment(bot_id, "botId") {
                    record_err("validate_bot_id", e.message().to_owned());
                    continue;
                }
                let _ = state.browser_runtime.stop_bot(bot_id).await;
                let _ = state.shells.stop_for_bot(Some(bot_id));
                let _ = state.screens.destroy_screen(bot_id);
                if let Err(e) = state.agent_stores.delete_store(bot_id) {
                    record_err(&format!("agent_store:{bot_id}"), e);
                }
                if let Err(e) = state.transcripts.delete(bot_id) {
                    record_err(&format!("transcript:{bot_id}"), e);
                }
                if let Err(e) = state.box_store.delete_agent_prefix(bot_id) {
                    record_err(&format!("box_store:{bot_id}"), e);
                }
                if let Err(e) = state.browser_broker.clear_bot_state(bot_id) {
                    record_err(&format!("browser_state:{bot_id}"), e);
                }
                // Remove bot-specific workspace subdirectory if present, strictly without touching other bots!
                let bot_ws = state.workspace_root.join(bot_id);
                if bot_ws.exists()
                    && let Err(e) = fs::remove_dir_all(&bot_ws)
                {
                    record_err(&format!("workspace:{bot_id}"), e.to_string());
                }
            }

            // Also wipe any explicitly scoped workspace directories.
            let mut scopes: Vec<String> = req.directory_scopes.unwrap_or_default();
            if let Some(single) = req.directory_scope {
                scopes.push(single);
            }
            for scope in scopes {
                match resolve_confined_path(&state.workspace_root, None, &scope) {
                    Ok(path) if path != state.workspace_root && path.exists() => {
                        if let Err(e) = fs::remove_dir_all(&path) {
                            record_err(&format!("directory_scope:{scope}"), e.to_string());
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        record_err(&format!("directory_scope:{scope}"), e.message().to_owned())
                    }
                }
            }

            if let Some(fail_step) = state
                .injected_wipe_failure
                .lock()
                .expect("wipe hook")
                .clone()
            {
                record_err(&fail_step, "injected wipe step failure".to_owned());
            }

            if failed_steps.is_empty() {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "wiped": true,
                        "mode": req.mode,
                        "botIds": bot_ids,
                    })),
                )
                    .into_response();
            }
        }
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "wiped": false,
                    "error": "invalid_request",
                    "message": format!("Unsupported wipe mode '{other}'; expected wipe_all, bots_only, or wipe_bot")
                })),
            )
                .into_response();
        }
    }

    // Never swallow errors: return 500 with detailed failedSteps.
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({
            "wiped": false,
            "error": "env_wipe_failed",
            "failedSteps": failed_steps,
        })),
    )
        .into_response()
}

fn clear_directory_contents(dir: &PathBuf) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        } else {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
