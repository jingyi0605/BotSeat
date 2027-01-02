//! `8790` environment lifecycle, drain, wipe-user-state, telemetry, and task-capabilities handlers (`FP-047`).

use std::fs;
use std::path::PathBuf;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::init::cgroup::{apply_cgroup_cpu_limit, apply_cgroup_memory_limit};
use crate::lifecycle::ComputerLifecycleMode;
use crate::paths::{resolve_confined_path, validate_safe_segment};
use crate::routes::ComputerAppState;

pub const MIN_COMPUTER_MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_COMPUTER_MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024 * 1024;
pub const MIN_COMPUTER_CPU_LIMIT_CORES: f64 = 0.5;
pub const MAX_COMPUTER_CPU_LIMIT_CORES: f64 = 256.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedResourceLimits {
    #[serde(default)]
    pub cpu_limit_cores: Option<f64>,
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutSystemResourcesRequest {
    #[serde(default)]
    pub cpu_limit_cores: Option<f64>,
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemResourcesConfigView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
    pub cpu_limit_cores: Option<f64>,
    pub memory_limit_bytes: Option<u64>,
    pub host_cpu_cores: u32,
    pub host_memory_bytes: u64,
    pub container_cpu_limit_cores: Option<f64>,
    pub container_memory_limit_bytes: Option<u64>,
    pub effective_cpu_limit_cores: Option<f64>,
    pub effective_memory_limit_bytes: u64,
    pub cgroup_writable: bool,
    pub apply_state: String,
    pub apply_message: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

fn detect_container_id() -> Option<String> {
    if let Ok(raw) = fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub fn load_persisted_resource_limits(state_dir: &std::path::Path) -> PersistedResourceLimits {
    let path = state_dir.join("resource-limits.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<PersistedResourceLimits>(&raw).ok())
        .unwrap_or_default()
}

fn save_persisted_resource_limits(
    state_dir: &std::path::Path,
    limits: &PersistedResourceLimits,
) -> Result<(), String> {
    let path = state_dir.join("resource-limits.json");
    let tmp = state_dir.join(format!("resource-limits.{}.tmp", uuid::Uuid::new_v4()));
    let raw = serde_json::to_string_pretty(limits).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| format!("Failed writing '{}': {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed renaming '{}': {e}", path.display())
    })?;
    Ok(())
}

fn build_resource_limits_view(
    state: &ComputerAppState,
    limits: &PersistedResourceLimits,
    cgroup_writable: bool,
    requested_cgroup_ok: bool,
) -> SystemResourcesConfigView {
    let (host_cpus, host_mem, container_cpu, container_mem) =
        state.telemetry.inspect_host_and_container_limits();
    let hard_mem_ceiling = container_mem.unwrap_or(host_mem);
    let effective_mem = match limits.memory_limit_bytes {
        Some(req_mem) => hard_mem_ceiling.min(req_mem),
        None => hard_mem_ceiling,
    };
    let hard_cpu_ceiling = container_cpu.unwrap_or(host_cpus as f64);
    let effective_cpu = match (container_cpu, limits.cpu_limit_cores) {
        (Some(c), Some(req_cpu)) => Some(c.min(req_cpu)),
        (Some(c), None) => Some(c),
        (None, Some(req_cpu)) => Some(req_cpu.min(host_cpus as f64)),
        (None, None) => None,
    };

    let mem_clamped = limits
        .memory_limit_bytes
        .is_some_and(|req| req > hard_mem_ceiling);
    let cpu_clamped = limits
        .cpu_limit_cores
        .is_some_and(|req| req > hard_cpu_ceiling);

    let (apply_state, apply_message) = if mem_clamped || cpu_clamped {
        let mut parts = Vec::new();
        if mem_clamped {
            parts.push(format!(
                "container memory ceiling is {:.1} GiB",
                hard_mem_ceiling as f64 / (1024.0 * 1024.0 * 1024.0)
            ));
        }
        if cpu_clamped {
            parts.push(format!(
                "container/host CPU ceiling is {:.1} cores",
                hard_cpu_ceiling
            ));
        }
        (
            "clamped_by_container".to_owned(),
            Some(format!(
                "Saved, but currently capped because {}; raise Docker mem_limit/cpus and recreate the container to unlock higher limits.",
                parts.join("; ")
            )),
        )
    } else if requested_cgroup_ok {
        ("applied".to_owned(), None)
    } else if cgroup_writable {
        (
            "advisory".to_owned(),
            Some(
                "Saved and applied to desktop slot budgets; not all requested cgroup v2 controllers (cpu/memory) are delegated, so hard OS limits follow host Docker settings."
                    .to_owned(),
            ),
        )
    } else {
        (
            "advisory".to_owned(),
            Some(
                "Saved and applied to desktop slot budgets; container cgroup v2 is read-only so hard OS enforcement follows the host Docker mem_limit/cpus."
                    .to_owned(),
            ),
        )
    };

    SystemResourcesConfigView {
        container_id: detect_container_id(),
        cpu_limit_cores: limits.cpu_limit_cores,
        memory_limit_bytes: limits.memory_limit_bytes,
        host_cpu_cores: host_cpus,
        host_memory_bytes: host_mem,
        container_cpu_limit_cores: container_cpu,
        container_memory_limit_bytes: container_mem,
        effective_cpu_limit_cores: effective_cpu,
        effective_memory_limit_bytes: effective_mem,
        cgroup_writable,
        apply_state,
        apply_message,
        updated_at: limits.updated_at,
    }
}

/// Read-only inspection of current resource limits & cgroup capability (zero side effects).
pub fn inspect_runtime_resource_limits(
    state: &ComputerAppState,
    limits: &PersistedResourceLimits,
) -> SystemResourcesConfigView {
    let desktops_dir = state.screens.desktops_cgroup_dir();
    let mem_writable = desktops_dir.is_dir()
        && fs::OpenOptions::new()
            .write(true)
            .open(desktops_dir.join("memory.max"))
            .is_ok();
    let cpu_writable = desktops_dir.is_dir()
        && fs::OpenOptions::new()
            .write(true)
            .open(desktops_dir.join("cpu.max"))
            .is_ok();
    let cgroup_writable = mem_writable || cpu_writable;
    let mem_requested_ok = limits.memory_limit_bytes.is_none() || mem_writable;
    let cpu_requested_ok = limits.cpu_limit_cores.is_none() || cpu_writable;
    let requested_cgroup_ok = cgroup_writable && mem_requested_ok && cpu_requested_ok;
    build_resource_limits_view(state, limits, cgroup_writable, requested_cgroup_ok)
}

pub fn apply_runtime_resource_limits(
    state: &ComputerAppState,
    limits: &PersistedResourceLimits,
) -> SystemResourcesConfigView {
    let (host_cpus, host_mem, container_cpu, container_mem) =
        state.telemetry.inspect_host_and_container_limits();
    let hard_mem_ceiling = container_mem.unwrap_or(host_mem);
    let effective_mem = match limits.memory_limit_bytes {
        Some(req_mem) => hard_mem_ceiling.min(req_mem),
        None => hard_mem_ceiling,
    };
    let effective_cpu = match (container_cpu, limits.cpu_limit_cores) {
        (Some(c), Some(req_cpu)) => Some(c.min(req_cpu)),
        (Some(c), None) => Some(c),
        (None, Some(req_cpu)) => Some(req_cpu.min(host_cpus as f64)),
        (None, None) => None,
    };

    // Update live telemetry ceiling and per-slot defaults on ScreenBroker.
    // Passing `None` restores the initial default slot memory budget.
    state
        .telemetry
        .set_configured_limits(limits.cpu_limit_cores, limits.memory_limit_bytes);
    let slot_mem_budget = limits
        .memory_limit_bytes
        .map(|_| effective_mem.max(MIN_COMPUTER_MEMORY_LIMIT_BYTES));
    state
        .screens
        .set_slot_resource_limits(slot_mem_budget, effective_cpu);

    // Best-effort live enforcement on delegated cgroup v2 `desktops/` and existing active slots.
    let desktops_dir = state.screens.desktops_cgroup_dir();
    let mut mem_ok = false;
    let mut cpu_ok = false;
    if desktops_dir.is_dir() {
        mem_ok = apply_cgroup_memory_limit(
            desktops_dir,
            limits.memory_limit_bytes.map(|_| effective_mem),
        )
        .is_ok();
        cpu_ok = apply_cgroup_cpu_limit(desktops_dir, effective_cpu).is_ok();
        if mem_ok || cpu_ok {
            let slot_mem_effective = slot_mem_budget.unwrap_or_else(|| {
                state
                    .screens
                    .default_slot_memory_max_bytes()
                    .min(hard_mem_ceiling)
            });
            for bot_id in state.screens.active_bot_ids() {
                let slot_dir = desktops_dir.join(&bot_id);
                if slot_dir.is_dir() {
                    if mem_ok {
                        let _ = apply_cgroup_memory_limit(&slot_dir, Some(slot_mem_effective));
                    }
                    if cpu_ok {
                        let _ = apply_cgroup_cpu_limit(&slot_dir, effective_cpu);
                    }
                }
            }
        }
    }

    let cgroup_writable = mem_ok || cpu_ok;
    let mem_requested_ok = limits.memory_limit_bytes.is_none() || mem_ok;
    let cpu_requested_ok = limits.cpu_limit_cores.is_none() || cpu_ok;
    let requested_cgroup_ok = cgroup_writable && mem_requested_ok && cpu_requested_ok;

    build_resource_limits_view(state, limits, cgroup_writable, requested_cgroup_ok)
}

pub async fn get_system_resources(State(state): State<ComputerAppState>) -> Json<Value> {
    let limits = state
        .resource_limits
        .lock()
        .expect("resource_limits mutex poisoned")
        .clone();
    let view = inspect_runtime_resource_limits(&state, &limits);
    Json(serde_json::to_value(view).unwrap_or_else(|_| json!({})))
}

pub async fn put_system_resources(
    State(state): State<ComputerAppState>,
    Json(req): Json<PutSystemResourcesRequest>,
) -> Response {
    if let Some(cpu) = req.cpu_limit_cores
        && (!cpu.is_finite()
            || !(MIN_COMPUTER_CPU_LIMIT_CORES..=MAX_COMPUTER_CPU_LIMIT_CORES).contains(&cpu))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_resource_limits",
                "message": format!(
                    "cpuLimitCores must be between {MIN_COMPUTER_CPU_LIMIT_CORES} and {MAX_COMPUTER_CPU_LIMIT_CORES} (or null for unlimited)"
                ),
            })),
        )
            .into_response();
    }
    if let Some(mem) = req.memory_limit_bytes
        && !(MIN_COMPUTER_MEMORY_LIMIT_BYTES..=MAX_COMPUTER_MEMORY_LIMIT_BYTES).contains(&mem)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_resource_limits",
                "message": "memoryLimitBytes must be between 512 MiB and 512 GiB (or null for container default)",
            })),
        )
            .into_response();
    }

    let next = PersistedResourceLimits {
        cpu_limit_cores: req.cpu_limit_cores.map(|v| (v * 100.0).round() / 100.0),
        memory_limit_bytes: req.memory_limit_bytes,
        updated_at: Some(Utc::now()),
    };

    // Serialize persistence, in-memory state update, and cgroup application under the mutex so
    // concurrent PUTs never race on disk or apply limits out of order.
    let mut guard = state
        .resource_limits
        .lock()
        .expect("resource_limits mutex poisoned");
    if let Err(err) = save_persisted_resource_limits(&state.state_dir, &next) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": "persist_resource_limits_failed",
                "message": err,
            })),
        )
            .into_response();
    }
    *guard = next.clone();
    let view = apply_runtime_resource_limits(&state, &next);
    drop(guard);

    (
        StatusCode::OK,
        Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))),
    )
        .into_response()
}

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
    match req.bot_ids.as_deref() {
        Some(ids) => {
            for id in ids {
                let _ = state.browser_runtime.stop_bot(id).await;
            }
        }
        None => {
            state.browser_runtime.stop_all().await;
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn system_resources_endpoint_persists_validates_and_updates_telemetry() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let st = tmp.path().join("state");
        let store = tmp.path().join("box-store");
        let state =
            ComputerAppState::initialize("tok-test".to_owned(), ws, st.clone(), store).unwrap();
        let app = crate::routes::build_computer_router(state.clone());

        // Reject invalid memory (< 512 MiB)
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/v1/system/resources")
                    .header("authorization", "Bearer tok-test")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"cpuLimitCores":2,"memoryLimitBytes":1024}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // Save valid limits
        let mem_2g: u64 = 2 * 1024 * 1024 * 1024;
        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/v1/system/resources")
                    .header("authorization", "Bearer tok-test")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"cpuLimitCores":2.5,"memoryLimitBytes":{mem_2g}}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let body_bytes = axum::body::to_bytes(ok_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body["cpuLimitCores"], 2.5);
        assert_eq!(body["memoryLimitBytes"], mem_2g);

        // Persisted on disk and reloaded cleanly
        let loaded = load_persisted_resource_limits(&st);
        assert_eq!(loaded.cpu_limit_cores, Some(2.5));
        assert_eq!(loaded.memory_limit_bytes, Some(mem_2g));

        // GET returns the saved values
        let get_resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/system/resources")
                    .header("authorization", "Bearer tok-test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);
        let get_bytes = axum::body::to_bytes(get_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let get_body: Value = serde_json::from_slice(&get_bytes).unwrap();
        assert_eq!(get_body["cpuLimitCores"], 2.5);
        assert_eq!(get_body["memoryLimitBytes"], mem_2g);
    }
}
