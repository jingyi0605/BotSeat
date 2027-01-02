//! Full `8790` Computer HTTP control plane router, authentication/epoch/lifecycle middleware,
//! and endpoint handlers (`FP-047`, `FP-049` .. `FP-055`, `FP-057`).

pub mod environment_control;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::enums::SpaceType;
use botseat_core::execution_env::RuntimeEngineKind;
use botseat_core::host_bridge::MAX_HOST_FILE_TRANSFER_BYTES;
use botseat_core::network_policy::ComputerNetworkPolicy;
use botseat_core::sandbox::{
    DEFAULT_AWAIT_SHELL_BLOCK_MS, MAX_AWAIT_SHELL_BLOCK_MS, MAX_SANDBOX_CHAT_FILE_BYTES,
    SandboxAwaitShellRequest, SandboxExecRequest, SandboxExecResponse, SandboxFsOp,
    SandboxFsResult, is_excluded_workspace_path,
};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tar::{Archive, Builder};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::box_clock::BoxClock;
use crate::browser::{
    BrowserBroker, BrowserProfileAuthority, BrowserProfileMode, BrowserRuntimeManager,
    BrowserToolRequest,
};
use crate::display_settings::DisplaySettingsCache;
use crate::infer_stream::{
    HttpStreamInferBackend, HttpStreamInferConfig, StreamInferBackend,
    apply_voice_digest_isolation, post_infer_stream,
};
use crate::lifecycle::{ControlGateError, EnvironmentLifecycleManager, verify_bearer_token_ct};
use crate::network::{
    BrowserNetworkState, NetworkPolicyReconciler, NetworkProbeRunner, apply_nftables_plan_linux,
};
use crate::paths::{resolve_confined_path, validate_safe_segment};
use crate::runtime::{
    AcpRuntimeAdapter, AcpToolBridge, AgentRuntimeAdapter, AwaitShellError, ComputerTurnRequest,
    PtyShellManager, RuntimeRegistry, SendToUserSpeech,
};
use crate::screen::frame_stream::{capture_x11_jpeg, capture_x11_png, format_mjpeg_part};
use crate::screen::{
    BROWSER_DEBUG_PORT_BASE, ClipboardRequest, ClipboardStore, ComputerControlStore,
    FRAME_STREAM_BOUNDARY, FrameStreamHub, ScreenActionRequest, ScreenBroker, TakeoverRequest,
    execute_screen_action,
};
use crate::storage::{AgentStoreManager, BoxStoreSync, DiskPressureMonitor, TranscriptMirror};
use crate::telemetry::TelemetryCollector;
use crate::tools::office_spreadsheet::{WorkbookData, read_workbook, write_xlsx_workbook};

/// Shared state for the `8790` HTTP sandbox execution server.
#[derive(Clone)]
pub struct ComputerAppState {
    pub control_token: String,
    pub workspace_root: PathBuf,
    pub state_dir: PathBuf,
    pub lifecycle: Arc<EnvironmentLifecycleManager>,
    pub telemetry: Arc<TelemetryCollector>,
    pub display_settings: Arc<DisplaySettingsCache>,
    pub box_clock: Arc<BoxClock>,
    pub shells: Arc<PtyShellManager>,
    pub screens: Arc<ScreenBroker>,
    pub control_store: Arc<ComputerControlStore>,
    pub clipboard: Arc<ClipboardStore>,
    pub frame_hub: Arc<FrameStreamHub>,
    pub browser_broker: Arc<BrowserBroker>,
    pub browser_runtime: Arc<BrowserRuntimeManager>,
    pub profile_authority: Arc<BrowserProfileAuthority>,
    pub box_store: Arc<BoxStoreSync>,
    pub agent_stores: Arc<AgentStoreManager>,
    pub transcripts: Arc<TranscriptMirror>,
    pub disk_pressure: Arc<DiskPressureMonitor>,
    pub network_reconciler: Arc<NetworkPolicyReconciler>,
    pub browser_network_state: Arc<Mutex<BrowserNetworkState>>,
    pub network_probes: Arc<NetworkProbeRunner>,
    pub runtime_registry: Arc<RuntimeRegistry>,
    pub acp_adapter: Arc<AcpRuntimeAdapter>,
    pub acp_tool_bridge: Arc<AcpToolBridge>,
    pub active_runs: Arc<tokio::sync::Mutex<HashMap<String, (String, CancellationToken)>>>,
    pub context_sessions: Arc<Mutex<HashMap<String, Value>>>,
    pub user_forms: Arc<Mutex<HashMap<String, Value>>>,
    pub mcp_connections: Arc<Mutex<HashMap<String, Value>>>,
    pub injected_wipe_failure: Arc<Mutex<Option<String>>>,
    pub space_type: SpaceType,
    pub infer_stream_backend: Arc<dyn StreamInferBackend>,
    pub resource_limits: Arc<Mutex<environment_control::PersistedResourceLimits>>,
}

impl ComputerAppState {
    pub fn initialize(
        control_token: String,
        workspace_root: PathBuf,
        state_dir: PathBuf,
        box_store_root: PathBuf,
    ) -> Result<Self, String> {
        fs::create_dir_all(&workspace_root).map_err(|e| e.to_string())?;
        fs::create_dir_all(&state_dir).map_err(|e| e.to_string())?;

        let lifecycle = Arc::new(EnvironmentLifecycleManager::open(&state_dir)?);
        let control_store = Arc::new(ComputerControlStore::open(&state_dir)?);
        let screens = Arc::new(ScreenBroker::new(Arc::clone(&control_store)));
        let browser_runtime = Arc::new(BrowserRuntimeManager::new(
            state_dir.join("chrome-profiles"),
        ));
        let acp_adapter = Arc::new(AcpRuntimeAdapter::new(state_dir.join("acp-runs")));

        let mut runtime_registry = RuntimeRegistry::new();
        runtime_registry.register(Arc::clone(&acp_adapter) as Arc<dyn AgentRuntimeAdapter>);

        let display_server_url = std::env::var("BOTSEAT_WORKER_INTERNAL_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let display_computer_id = std::env::var("BOTSEAT_COMPUTER_ID")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let display_token = if control_token.trim().is_empty() {
            None
        } else {
            Some(control_token.clone())
        };

        let persisted_limits = environment_control::load_persisted_resource_limits(&state_dir);
        let state = Self {
            control_token,
            telemetry: Arc::new(TelemetryCollector::new(workspace_root.clone())),
            display_settings: Arc::new(DisplaySettingsCache::new(
                display_server_url,
                display_token,
                display_computer_id,
            )),
            box_clock: Arc::new(BoxClock::new(false)),
            shells: Arc::new(PtyShellManager::open(state_dir.join("shell-jobs"))?),
            screens,
            control_store,
            clipboard: Arc::new(ClipboardStore::default()),
            frame_hub: Arc::new(FrameStreamHub::new()),
            browser_broker: Arc::new(BrowserBroker::new(state_dir.clone())),
            browser_runtime,
            profile_authority: Arc::new(BrowserProfileAuthority::new(&state_dir)),
            box_store: Arc::new(BoxStoreSync::new(box_store_root)?),
            agent_stores: Arc::new(AgentStoreManager::new(state_dir.join("agent-stores"))?),
            transcripts: Arc::new(TranscriptMirror::new(state_dir.join("transcripts"))?),
            disk_pressure: Arc::new(DiskPressureMonitor::open(&state_dir)?),
            network_reconciler: Arc::new(NetworkPolicyReconciler::new()),
            browser_network_state: Arc::new(Mutex::new(BrowserNetworkState::default())),
            network_probes: Arc::new(NetworkProbeRunner::default()),
            runtime_registry: Arc::new(runtime_registry),
            acp_adapter,
            acp_tool_bridge: Arc::new(AcpToolBridge::default()),
            active_runs: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            context_sessions: Arc::new(Mutex::new(HashMap::new())),
            user_forms: Arc::new(Mutex::new(HashMap::new())),
            mcp_connections: Arc::new(Mutex::new(HashMap::new())),
            injected_wipe_failure: Arc::new(Mutex::new(None)),
            space_type: if std::env::var("BOTSEAT_SPACE_TYPE")
                .ok()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("enterprise"))
            {
                SpaceType::Enterprise
            } else {
                SpaceType::Personal
            },
            infer_stream_backend: Arc::new(HttpStreamInferBackend::new(
                HttpStreamInferConfig::from_env(),
            )),
            resource_limits: Arc::new(Mutex::new(persisted_limits.clone())),
            workspace_root,
            state_dir,
            lifecycle,
        };
        if persisted_limits.cpu_limit_cores.is_some()
            || persisted_limits.memory_limit_bytes.is_some()
        {
            let _ = environment_control::apply_runtime_resource_limits(&state, &persisted_limits);
        }
        Ok(state)
    }

    pub fn with_space_type(mut self, space_type: SpaceType) -> Self {
        self.space_type = space_type;
        self
    }

    pub fn with_infer_stream_backend(mut self, backend: Arc<dyn StreamInferBackend>) -> Self {
        self.infer_stream_backend = backend;
        self
    }

    pub async fn active_run_bot_ids(&self) -> BTreeSet<String> {
        self.active_runs
            .lock()
            .await
            .values()
            .map(|(bot_id, _)| bot_id.clone())
            .collect()
    }

    /// Maximum concurrent active virtual desktops before proactive LRU eviction kicks in.
    /// Defaults to `(container_memory / 1.5 GiB).clamp(2, 8)` unless overridden via
    /// `BOTSEAT_MAX_ACTIVE_DESKTOPS` (`0` disables the concurrency cap).
    pub fn max_active_desktops(&self) -> usize {
        if let Ok(raw) = std::env::var("BOTSEAT_MAX_ACTIVE_DESKTOPS")
            && let Ok(v) = raw.trim().parse::<usize>()
        {
            return v;
        }
        let sample = self.telemetry.sample();
        let mem_bytes = sample.resources.memory_total_bytes;
        let per_desktop_budget: u64 = 1536 * 1024 * 1024;
        ((mem_bytes / per_desktop_budget) as usize).clamp(2, 8)
    }

    /// Container memory usage percentage threshold at which LRU browser/desktop eviction triggers.
    /// Defaults to `78.0%` unless overridden via `BOTSEAT_MEMORY_EVICT_PERCENT` (`0` disables).
    pub fn memory_evict_high_watermark_percent(&self) -> f64 {
        if let Ok(raw) = std::env::var("BOTSEAT_MEMORY_EVICT_PERCENT")
            && let Ok(v) = raw.trim().parse::<f64>()
            && v.is_finite()
            && v >= 0.0
        {
            return v;
        }
        78.0
    }

    /// Combined set of bot IDs that MUST NOT be evicted right now (active agent runs, active
    /// human VNC viewers, active human takeover leases, plus an optional incoming `reserve_bot`).
    pub async fn protected_desktop_bot_ids(&self, reserve_bot: Option<&str>) -> BTreeSet<String> {
        let mut protected = self.screens.protected_bot_ids();
        protected.extend(self.active_run_bot_ids().await);
        if let Some(bot) = reserve_bot {
            protected.insert(bot.to_owned());
        }
        protected
    }

    /// Proactively shed LRU unprotected Chromium/desktop slots when launching a new slot would
    /// exceed `max_active_desktops` or when container memory is above the high watermark.
    pub async fn evict_for_pressure_or_cap(&self, reserve_for_bot: Option<&str>) {
        let max_slots = self.max_active_desktops();
        let high_watermark = self.memory_evict_high_watermark_percent();
        let active_cnt = self.screens.active_and_launching_count();
        let mem_pct = self.telemetry.sample().resources.memory_percent;

        let incoming = usize::from(reserve_for_bot.is_some());
        let projected_cnt = active_cnt.saturating_add(incoming);
        let over_cap = max_slots > 0 && projected_cnt > max_slots;
        let over_mem = high_watermark > 0.0 && mem_pct >= high_watermark;
        if !over_cap && !over_mem {
            return;
        }

        let protected = self.protected_desktop_bot_ids(reserve_for_bot).await;
        // Under memory pressure alone (not over slot cap), first try evicting one LRU Chromium
        // instance before tearing down an entire desktop slot.
        if over_mem
            && !over_cap
            && let Some(evicted_bot) = self.browser_runtime.evict_lru_instance(&protected).await
        {
            tracing::info!(
                bot_id = %evicted_bot,
                memory_percent = mem_pct,
                high_watermark,
                "Shed LRU Chromium under memory pressure"
            );
            return;
        }

        let slots_to_evict = if over_cap {
            projected_cnt.saturating_sub(max_slots).max(1)
        } else {
            1
        };
        let reaping = self
            .screens
            .begin_evict_lru_slots(slots_to_evict, &protected);
        for slot_guard in reaping {
            let bot_id = slot_guard.bot_id().to_owned();
            let _ = self.browser_runtime.stop_bot(&bot_id).await;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = slot_guard.finish();
            })
            .await;
            tracing::info!(
                bot_id = %bot_id,
                memory_percent = mem_pct,
                max_slots,
                "Evicted LRU virtual desktop slot for resource cap/pressure"
            );
        }
    }

    pub async fn cancel_active_runs(&self, bot_ids: Option<&[String]>) -> Vec<String> {
        let mut runs = self.active_runs.lock().await;
        let to_cancel: Vec<String> = runs
            .iter()
            .filter(|(_, (bot_id, _))| bot_ids.is_none_or(|ids| ids.iter().any(|id| id == bot_id)))
            .map(|(run_id, _)| run_id.clone())
            .collect();
        for run_id in &to_cancel {
            if let Some((_, tok)) = runs.remove(run_id) {
                tok.cancel();
            }
            let _ = self.acp_adapter.cancel_turn(run_id).await;
        }
        to_cancel
    }
}

/// Build the full `8790` HTTP Axum router with constant-time Bearer auth, monotonic
/// `X-BotSeat-Control-Epoch` validation, and `active -> draining -> wiped` enforcement.
pub fn build_computer_router(state: ComputerAppState) -> Router {
    Router::new()
        // Health & telemetry
        .route("/health/live", get(environment_control::health_live))
        .route("/health", get(environment_control::health_ready))
        .route("/v1/health", get(environment_control::health_ready))
        .route(
            "/health/authenticated",
            get(environment_control::health_ready),
        )
        .route(
            "/v1/runtime/lifecycle",
            get(environment_control::get_lifecycle),
        )
        .route(
            "/v1/system/telemetry",
            get(environment_control::get_telemetry),
        )
        .route(
            "/v1/system/resources",
            get(environment_control::get_system_resources)
                .put(environment_control::put_system_resources),
        )
        .route(
            "/v1/task-capabilities",
            get(environment_control::get_task_capabilities),
        )
        .route(
            "/v1/runtime/acp/health",
            get(environment_control::get_acp_health),
        )
        // Drain & wipe
        .route("/v1/runtime/drain", post(environment_control::post_drain))
        .route(
            "/v1/runtime/wipe-user-state",
            post(environment_control::post_wipe_user_state),
        )
        // Sandbox execution primitives (called by worker `DockerComputerDriver` — ZERO LLM keys here!)
        .route("/v1/sandbox/exec", post(post_sandbox_exec))
        .route("/v1/sandbox/await-shell", post(post_sandbox_await_shell))
        .route(
            "/v1/sandbox/shell-completions",
            get(get_sandbox_shell_completions),
        )
        .route(
            "/v1/sandbox/shell-completions/ack",
            post(post_sandbox_shell_completions_ack),
        )
        .route("/v1/sandbox/fs", post(post_sandbox_fs))
        .route(
            "/v1/sandbox/file",
            get(get_sandbox_file)
                .put(put_sandbox_file)
                .layer(DefaultBodyLimit::max(MAX_HOST_FILE_TRANSFER_BYTES as usize)),
        )
        .route("/v1/sandbox/excel/read", post(post_excel_read))
        .route("/v1/sandbox/excel/write", post(post_excel_write))
        // Remote workspace tar.gz archive transfer for `AgentHomeStore` (`P0-4`)
        .route(
            "/v1/workspace/archive/{bot_id}",
            get(get_workspace_archive)
                .put(put_workspace_archive)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        // Turns (ACP streaming only; `native` strictly lives in worker!) & background shells
        .route("/v1/infer/stream", post(post_infer_stream))
        .route("/v1/turns", post(post_turn))
        .route("/v1/turns/{run_id}/cancel", post(post_turn_cancel))
        .route(
            "/v1/bots/{bot_id}/background-shells/stop",
            post(post_shells_stop),
        )
        .route(
            "/v1/bots/{bot_id}/background-shells/stop-runs",
            post(post_shells_stop_runs),
        )
        .route(
            "/v1/context-sessions/{id}",
            get(get_context_session)
                .put(put_context_session)
                .delete(delete_context_session),
        )
        // Screens & atomic control
        .route(
            "/v1/screens/{bot_id}",
            get(get_screen).delete(delete_screen),
        )
        .route("/v1/screens/{bot_id}/frame", get(get_screen_frame))
        .route("/v1/screens/{bot_id}/stream", get(get_screen_stream))
        .route("/v1/screens/{bot_id}/actions", post(post_screen_actions))
        .route(
            "/v1/screens/{bot_id}/clipboard",
            post(post_screen_clipboard),
        )
        .route("/v1/screens/{bot_id}/control", post(post_screen_control))
        .route("/v1/screens/{bot_id}/takeover", post(post_screen_takeover))
        .route("/v1/screens/{bot_id}/pause", post(post_screen_pause))
        // Browser execution plane (real Chromium + native WebSocket CDP) & network
        .route("/v1/browser/call", post(post_browser_call))
        .route("/v1/browser/status", get(get_browser_status))
        .route("/v1/browser/clear-state", post(post_browser_clear_state))
        .route(
            "/v1/browser/state/{bot_id}",
            delete(delete_browser_bot_state),
        )
        .route("/v1/browser-network", get(get_browser_network))
        .route(
            "/v1/browser-network/egress",
            post(post_browser_network_egress),
        )
        .route(
            "/v1/browser-network/quality",
            post(post_browser_network_quality),
        )
        .route(
            "/v1/computer-network-policy",
            get(get_computer_network_policy),
        )
        .route(
            "/v1/computer-network-policy/apply",
            post(post_computer_network_policy_apply),
        )
        // Workspaces, directories & storage
        .route("/v1/workspaces/{bot_id}", put(put_workspace))
        .route("/v1/directories", put(put_directory))
        .route("/v1/agent-stores", get(get_agent_stores))
        .route(
            "/v1/agent-stores/{bot_id}",
            put(put_agent_store).delete(delete_agent_store),
        )
        .route(
            "/v1/agent-stores/reconcile",
            post(post_agent_stores_reconcile),
        )
        .route(
            "/v1/transcripts/{bot_id}",
            get(get_transcript)
                .put(put_transcript)
                .delete(delete_transcript),
        )
        .route(
            "/v1/box-store/agents/{bot_id}",
            delete(delete_box_store_agent),
        )
        // User forms and local stdio MCP
        .route(
            "/v1/user-forms/{bot_id}/{form_id}/{action}",
            post(post_user_form_action),
        )
        .route(
            "/v1/mcp/connections/{id}",
            get(get_mcp_connection).delete(delete_mcp_connection),
        )
        .route(
            "/v1/mcp/connections/{id}/{action}",
            post(post_mcp_connection_action),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            control_plane_gate_middleware,
        ))
        .with_state(state)
}

async fn control_plane_gate_middleware(
    State(state): State<ComputerAppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_owned();

    // Unauthenticated health probes
    if path == "/health/live" || path == "/health" || path == "/v1/health" {
        return next.run(req).await;
    }

    // 1. Constant-time Bearer token check
    let auth_hdr = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if !verify_bearer_token_ct(auth_hdr, &state.control_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }

    // 2. Monotonic `X-BotSeat-Control-Epoch` header gate
    let epoch_hdr = req
        .headers()
        .get("x-botseat-control-epoch")
        .and_then(|v| v.to_str().ok());
    match crate::lifecycle::EnvironmentLifecycleManager::parse_epoch_header(epoch_hdr) {
        Ok(epoch_opt) => {
            if let Err(err) = state.lifecycle.check_and_advance_epoch(epoch_opt) {
                return control_gate_error_response(err);
            }
        }
        Err(err) => return control_gate_error_response(err),
    }

    // 3. Lifecycle gate: block new business requests once draining/wiped, while allowing
    //    lifecycle/health/drain/wipe/cancel/stop queries to complete cleanly.
    let exempt_when_frozen = path == "/health/authenticated"
        || path == "/v1/runtime/lifecycle"
        || path == "/v1/runtime/drain"
        || path == "/v1/runtime/wipe-user-state"
        || path == "/v1/system/telemetry"
        || path == "/v1/task-capabilities"
        || path == "/v1/runtime/acp/health"
        || path.ends_with("/cancel")
        || path.ends_with("/background-shells/stop")
        || path.ends_with("/background-shells/stop-runs");

    if !exempt_when_frozen && let Err(err) = state.lifecycle.ensure_active() {
        return control_gate_error_response(err);
    }

    next.run(req).await
}

pub fn control_gate_error_response(err: ControlGateError) -> Response {
    match err {
        ControlGateError::InvalidEpoch(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_control_token_epoch",
                "message": msg,
            })),
        )
            .into_response(),
        ControlGateError::StaleEpoch { supplied, current } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "env_control_token_epoch_stale",
                "suppliedControlEpoch": supplied,
                "currentControlEpoch": current,
            })),
        )
            .into_response(),
        ControlGateError::FrozenByLifecycle { mode } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "env_frozen_by_lifecycle",
                "lifecycleMode": mode.as_str(),
            })),
        )
            .into_response(),
        ControlGateError::PersistFailed(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": "control_epoch_persist_failed",
                "message": msg,
            })),
        )
            .into_response(),
    }
}

fn core_error_response(err: CoreError) -> Response {
    let status =
        StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(json!({
            "error": err.code(),
            "message": err.message(),
            "details": err.details(),
        })),
    )
        .into_response()
}

fn header_directory_scope(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-botseat-directory-scope")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn header_browser_profile_mode(headers: &HeaderMap) -> Result<BrowserProfileMode, Response> {
    let raw = headers
        .get("x-botseat-browser-profile-mode")
        .and_then(|v| v.to_str().ok());
    BrowserProfileMode::parse(raw).map_err(|msg| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": msg })),
        )
            .into_response()
    })
}

fn header_desktop_required(headers: &HeaderMap) -> bool {
    headers
        .get("x-botseat-desktop-required")
        .and_then(|v| v.to_str().ok())
        .map(|v| !v.eq_ignore_ascii_case("false") && v != "0")
        .unwrap_or(true)
}

// --- Sandbox Execution Primitives (worker -> computer) ---

async fn post_sandbox_exec(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<SandboxExecRequest>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let cwd = match req.cwd.as_deref() {
        Some(c) => match resolve_confined_path(&state.workspace_root, scope, c) {
            Ok(p) => Some(p),
            Err(e) => return core_error_response(e),
        },
        None => Some(state.workspace_root.clone()),
    };
    let timeout = Duration::from_millis(
        req.timeout_ms
            .unwrap_or(10_000)
            .min(MAX_AWAIT_SHELL_BLOCK_MS),
    );
    match state
        .shells
        .run_command_with_env(
            req.bot_id,
            req.run_id,
            req.channel_id,
            req.command,
            req.title,
            cwd,
            timeout,
            req.env,
        )
        .await
    {
        Ok(res) => (
            StatusCode::OK,
            Json(SandboxExecResponse {
                status: res.status,
                shell_id: Some(res.shell_id),
                exit_code: res.exit_code,
                stdout: res.output,
                stderr: String::new(),
            }),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "sandbox_exec_failed", "message": e })),
        )
            .into_response(),
    }
}

async fn post_sandbox_await_shell(
    State(state): State<ComputerAppState>,
    Json(req): Json<SandboxAwaitShellRequest>,
) -> Response {
    if req.shell_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "message": "shellId must be a non-empty string",
            })),
        )
            .into_response();
    }
    let block_ms = req.block_until_ms.unwrap_or(DEFAULT_AWAIT_SHELL_BLOCK_MS);
    if block_ms > MAX_AWAIT_SHELL_BLOCK_MS {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_request",
                "message": format!("blockUntilMs must not exceed {MAX_AWAIT_SHELL_BLOCK_MS}"),
            })),
        )
            .into_response();
    }
    match state
        .shells
        .await_shell_with_options(
            Some(req.bot_id.as_str()),
            req.shell_id.trim(),
            Duration::from_millis(block_ms),
            req.pattern.as_deref(),
        )
        .await
    {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err(AwaitShellError::NotFound(msg)) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "shell_not_found", "message": msg })),
        )
            .into_response(),
        Err(AwaitShellError::InvalidPattern(msg)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_pattern", "message": msg })),
        )
            .into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellCompletionsQuery {
    #[serde(default)]
    bot_id: Option<String>,
}

async fn get_sandbox_shell_completions(
    State(state): State<ComputerAppState>,
    Query(query): Query<ShellCompletionsQuery>,
) -> Response {
    let completions = state
        .shells
        .pending_revivals(query.bot_id.as_deref().filter(|s| !s.trim().is_empty()));
    (StatusCode::OK, Json(json!({ "completions": completions }))).into_response()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AckShellCompletionsRequest {
    #[serde(default)]
    shell_ids: Vec<String>,
}

async fn post_sandbox_shell_completions_ack(
    State(state): State<ComputerAppState>,
    Json(req): Json<AckShellCompletionsRequest>,
) -> Response {
    let acked = state.shells.mark_notified(&req.shell_ids);
    (StatusCode::OK, Json(json!({ "acked": acked }))).into_response()
}

/// Background push forwarder delivering unnotified background shell completions from
/// `botseat-computer` to `botseat-server`'s `POST /api/internal/shell-completions`.
/// Retries automatically on transient outage or when the server defers delivery until the
/// originating turn ends (`deferred: true`).
pub fn spawn_shell_revival_forwarder(
    state: ComputerAppState,
    server_base_url: String,
    computer_id: Option<String>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let url = format!(
        "{}/api/internal/shell-completions",
        server_base_url.trim_end_matches('/')
    );
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    tokio::spawn(async move {
        let mut rx = state.shells.subscribe_revivals();
        let mut interval = tokio::time::interval(Duration::from_millis(1500));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                res = rx.recv() => {
                    if matches!(res, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                }
                _ = interval.tick() => {}
            }

            let pending = state.shells.pending_revivals(None);
            for item in pending {
                if cancel.is_cancelled() {
                    break;
                }
                let mut req_builder = http.post(&url).json(&json!({
                    "runId": item.run_id,
                    "botId": item.bot_id,
                    "channelId": item.channel_id,
                    "shellId": item.shell_id,
                    "command": item.command,
                    "status": item.status,
                    "exitCode": item.exit_code,
                    "summary": item.output_tail,
                    "outputTail": item.output_tail,
                    "elapsedMs": item.elapsed_ms,
                    "wakeBot": true,
                }));
                if !state.control_token.trim().is_empty() {
                    req_builder = req_builder.bearer_auth(&state.control_token);
                }
                if let Some(cid) = computer_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    req_builder = req_builder.header("x-botseat-computer-id", cid);
                }
                let epoch = state.lifecycle.current_epoch();
                if epoch > 0 {
                    req_builder = req_builder.header("x-botseat-control-epoch", epoch.to_string());
                }

                match req_builder.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                        let deferred = body
                            .get("deferred")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if !deferred {
                            state
                                .shells
                                .mark_notified(std::slice::from_ref(&item.shell_id));
                        }
                    }
                    Ok(resp) => {
                        tracing::debug!(
                            shell_id = %item.shell_id,
                            status = resp.status().as_u16(),
                            "Shell completion push delivery not accepted; will retry"
                        );
                    }
                    Err(err) => {
                        tracing::debug!(
                            shell_id = %item.shell_id,
                            error = %err,
                            "Shell completion push delivery failed (worker may pull instead)"
                        );
                    }
                }
            }
        }
    })
}

async fn post_sandbox_fs(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(op): Json<SandboxFsOp>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let res = match op {
        SandboxFsOp::ReadFile { path } => {
            match resolve_confined_path(&state.workspace_root, scope, &path) {
                Ok(p) => match fs::read(&p) {
                    Ok(bytes) => {
                        if bytes.len() <= MAX_AVATAR_BYTES
                            && let Some(fmt) = sniff_avatar_image(&bytes)
                            && fmt.is_raster()
                        {
                            SandboxFsResult {
                                ok: true,
                                content: None,
                                content_base64: Some(B64.encode(&bytes)),
                                mime_type: Some(fmt.mime_type().to_owned()),
                                entries: Vec::new(),
                                error: None,
                            }
                        } else {
                            match String::from_utf8(bytes) {
                                Ok(content) => SandboxFsResult {
                                    ok: true,
                                    content: Some(content),
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: None,
                                },
                                Err(e) => SandboxFsResult {
                                    ok: false,
                                    content: None,
                                    content_base64: None,
                                    mime_type: None,
                                    entries: Vec::new(),
                                    error: Some(e.to_string()),
                                },
                            }
                        }
                    }
                    Err(e) => SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    },
                },
                Err(e) => return core_error_response(e),
            }
        }
        SandboxFsOp::WriteFile { path, content } => {
            match resolve_confined_path(&state.workspace_root, scope, &path) {
                Ok(p) => {
                    if let Some(parent) = p.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    match fs::write(&p, content) {
                        Ok(()) => SandboxFsResult {
                            ok: true,
                            content: None,
                            content_base64: None,
                            mime_type: None,
                            entries: Vec::new(),
                            error: None,
                        },
                        Err(e) => SandboxFsResult {
                            ok: false,
                            content: None,
                            content_base64: None,
                            mime_type: None,
                            entries: Vec::new(),
                            error: Some(e.to_string()),
                        },
                    }
                }
                Err(e) => return core_error_response(e),
            }
        }
        SandboxFsOp::ListDir { path } => {
            match resolve_confined_path(&state.workspace_root, scope, &path) {
                Ok(p) => match fs::read_dir(&p) {
                    Ok(rd) => {
                        let mut entries: Vec<String> = rd
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect();
                        entries.sort();
                        SandboxFsResult {
                            ok: true,
                            content: None,
                            content_base64: None,
                            mime_type: None,
                            entries,
                            error: None,
                        }
                    }
                    Err(e) => SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    },
                },
                Err(e) => return core_error_response(e),
            }
        }
        SandboxFsOp::Mkdir { path } => {
            match resolve_confined_path(&state.workspace_root, scope, &path) {
                Ok(p) => match fs::create_dir_all(&p) {
                    Ok(()) => SandboxFsResult {
                        ok: true,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: None,
                    },
                    Err(e) => SandboxFsResult {
                        ok: false,
                        content: None,
                        content_base64: None,
                        mime_type: None,
                        entries: Vec::new(),
                        error: Some(e.to_string()),
                    },
                },
                Err(e) => return core_error_response(e),
            }
        }
    };
    (StatusCode::OK, Json(res)).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SandboxFileReadQuery {
    path: String,
    #[serde(default)]
    max_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SandboxFileWriteQuery {
    path: String,
}

fn normalize_workspace_file_arg<'a>(workspace_root: &FsPath, raw: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if workspace_root != FsPath::new("/workspace") {
        if trimmed == "/workspace" {
            return ".";
        }
        if let Some(stripped) = trimmed.strip_prefix("/workspace/") {
            return stripped;
        }
    }
    trimmed
}

async fn get_sandbox_file(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Query(query): Query<SandboxFileReadQuery>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let candidate = normalize_workspace_file_arg(&state.workspace_root, &query.path);
    let path = match resolve_confined_path(&state.workspace_root, scope, candidate) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return core_error_response(CoreError::not_found(
                "file_not_found",
                format!("File '{}' does not exist in sandbox", query.path),
            ));
        }
        Err(e) => {
            return core_error_response(CoreError::unavailable(
                "sandbox_file_read_failed",
                format!("Failed reading metadata for '{}': {e}", query.path),
            ));
        }
    };
    if !meta.is_file() {
        return core_error_response(CoreError::validation(
            "invalid_sandbox_file",
            format!("Path '{}' is not a regular file", query.path),
        ));
    }
    let limit = query
        .max_bytes
        .unwrap_or(MAX_SANDBOX_CHAT_FILE_BYTES)
        .min(MAX_HOST_FILE_TRANSFER_BYTES);
    if meta.len() > limit {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "error": "file_too_large",
                "message": format!(
                    "File '{}' is {} bytes, exceeding the {} byte limit",
                    query.path,
                    meta.len(),
                    limit
                )
            })),
        )
            .into_response();
    }
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            if bytes.len() as u64 > limit {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(json!({
                        "error": "file_too_large",
                        "message": format!(
                            "File '{}' exceeds the {} byte limit",
                            query.path,
                            limit
                        )
                    })),
                )
                    .into_response();
            }
            (
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                )],
                bytes,
            )
                .into_response()
        }
        Err(e) => core_error_response(CoreError::unavailable(
            "sandbox_file_read_failed",
            format!("Failed reading '{}': {e}", query.path),
        )),
    }
}

async fn put_sandbox_file(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Query(query): Query<SandboxFileWriteQuery>,
    body: Bytes,
) -> Response {
    let scope = header_directory_scope(&headers);
    let candidate = normalize_workspace_file_arg(&state.workspace_root, &query.path);
    let path = match resolve_confined_path(&state.workspace_root, scope, candidate) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    if body.len() as u64 > MAX_HOST_FILE_TRANSFER_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "error": "file_too_large",
                "message": format!(
                    "Payload exceeds {} byte transfer limit",
                    MAX_HOST_FILE_TRANSFER_BYTES
                )
            })),
        )
            .into_response();
    }
    if let Some(parent) = path.parent()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
    {
        return core_error_response(CoreError::unavailable(
            "sandbox_file_write_failed",
            format!("Failed creating parent directory: {e}"),
        ));
    }
    let verified = match resolve_confined_path(&state.workspace_root, scope, candidate) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    match tokio::fs::write(&verified, &body).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "path": query.path,
                "byteSize": body.len(),
            })),
        )
            .into_response(),
        Err(e) => core_error_response(CoreError::unavailable(
            "sandbox_file_write_failed",
            format!("Failed writing '{}': {e}", query.path),
        )),
    }
}

// --- Remote Workspace tar.gz Archive Endpoints (`P0-4` AgentHomeStore) ---

async fn get_workspace_archive(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let bot_dir = state.workspace_root.join(&bot_id);
    let packed = tokio::task::spawn_blocking(move || pack_filtered_tar_gz(&bot_dir)).await;
    match packed {
        Ok(Ok((gz_bytes, file_count))) => {
            let sha256 = hex::encode(Sha256::digest(&gz_bytes));
            let mut resp = (
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/gzip"),
                )],
                gz_bytes,
            )
                .into_response();
            if let Ok(hv) = HeaderValue::from_str(&sha256) {
                resp.headers_mut().insert("x-botseat-archive-sha256", hv);
            }
            if let Ok(hv) = HeaderValue::from_str(&file_count.to_string()) {
                resp.headers_mut().insert("x-botseat-archive-files", hv);
            }
            resp
        }
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "workspace_archive_pack_failed", "message": e })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "workspace_archive_pack_failed", "message": e.to_string() })),
        )
            .into_response(),
    }
}

async fn put_workspace_archive(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let bot_dir = state.workspace_root.join(&bot_id);
    let sha256 = hex::encode(Sha256::digest(&body));
    let unpacked = tokio::task::spawn_blocking(move || unpack_safe_tar_gz(&body, &bot_dir)).await;
    match unpacked {
        Ok(Ok(file_count)) => (
            StatusCode::OK,
            Json(json!({
                "restored": true,
                "botId": bot_id,
                "fileCount": file_count,
                "sha256": sha256,
            })),
        )
            .into_response(),
        Ok(Err(e)) => core_error_response(e),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "workspace_archive_unpack_failed", "message": e.to_string() })),
        )
            .into_response(),
    }
}

fn pack_filtered_tar_gz(dir: &FsPath) -> Result<(Vec<u8>, u64), String> {
    let mut gz_buf = Vec::new();
    let mut file_count = 0u64;
    {
        let encoder = GzEncoder::new(&mut gz_buf, Compression::fast());
        let mut tar = Builder::new(encoder);
        if dir.is_dir() {
            append_filtered_dir(dir, dir, &mut tar, &mut file_count)?;
        }
        let encoder = tar.into_inner().map_err(|e| e.to_string())?;
        encoder.finish().map_err(|e| e.to_string())?;
    }
    Ok((gz_buf, file_count))
}

fn append_filtered_dir<W: Write>(
    root: &FsPath,
    dir: &FsPath,
    tar: &mut Builder<W>,
    file_count: &mut u64,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if is_excluded_workspace_path(&rel_str) {
            continue;
        }
        if path.is_dir() {
            append_filtered_dir(root, &path, tar, file_count)?;
        } else if path.is_file() {
            tar.append_path_with_name(&path, rel)
                .map_err(|e| e.to_string())?;
            *file_count += 1;
        }
    }
    Ok(())
}

fn unpack_safe_tar_gz(gz_bytes: &[u8], dest_dir: &FsPath) -> Result<u64, CoreError> {
    // Pass 1: validate every tar entry BEFORE touching `dest_dir` so malformed/malicious archives
    // (absolute paths, `..`, Symlinks, or Hard Links) NEVER wipe or mutate existing workspace files (`P2-2`).
    {
        let decoder = GzDecoder::new(gz_bytes);
        let mut archive = Archive::new(decoder);
        for entry_res in archive
            .entries()
            .map_err(|e| CoreError::validation("invalid_tar_gz", e.to_string()))?
        {
            let entry =
                entry_res.map_err(|e| CoreError::validation("invalid_tar_entry", e.to_string()))?;
            let entry_type = entry.header().entry_type();
            if entry_type.is_symlink() || entry_type.is_hard_link() {
                return Err(CoreError::validation(
                    "unsafe_archive_link",
                    format!(
                        "Refusing tar archive link entry ({entry_type:?}); symlinks and hard links are forbidden"
                    ),
                ));
            }
            let rel = entry
                .path()
                .map_err(|e| CoreError::validation("invalid_tar_path", e.to_string()))?
                .into_owned();
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(CoreError::validation(
                    "unsafe_archive_path",
                    format!("Refusing unsafe tar entry path '{}'", rel.display()),
                ));
            }
        }
    }

    // Pass 2: clean existing workspace contents before restoring validated archive (`P2-2`).
    if dest_dir.is_dir() {
        for entry in fs::read_dir(dest_dir)
            .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?
        {
            let entry =
                entry.map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
            let path = entry.path();
            if path.is_dir() {
                fs::remove_dir_all(&path)
                    .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
            } else {
                fs::remove_file(&path)
                    .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
            }
        }
    } else {
        fs::create_dir_all(dest_dir)
            .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
    }

    let decoder = GzDecoder::new(gz_bytes);
    let mut archive = Archive::new(decoder);
    let mut file_count = 0u64;
    for entry_res in archive
        .entries()
        .map_err(|e| CoreError::validation("invalid_tar_gz", e.to_string()))?
    {
        let mut entry =
            entry_res.map_err(|e| CoreError::validation("invalid_tar_entry", e.to_string()))?;
        let rel = entry
            .path()
            .map_err(|e| CoreError::validation("invalid_tar_path", e.to_string()))?
            .into_owned();
        let target = dest_dir.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
        }
        entry
            .unpack(&target)
            .map_err(|e| CoreError::unavailable("workspace_restore_io", e.to_string()))?;
        if target.is_file() {
            file_count += 1;
        }
    }
    Ok(file_count)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExcelReadReq {
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExcelWriteReq {
    path: String,
    workbook: WorkbookData,
    #[serde(default = "default_true")]
    bold_header_row: bool,
}

fn default_true() -> bool {
    true
}

async fn post_excel_read(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<ExcelReadReq>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let path = match resolve_confined_path(&state.workspace_root, scope, &req.path) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    match read_workbook(&path) {
        Ok(data) => (StatusCode::OK, Json(data)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "excel_read_failed", "message": e })),
        )
            .into_response(),
    }
}

async fn post_excel_write(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<ExcelWriteReq>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let path = match resolve_confined_path(&state.workspace_root, scope, &req.path) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    match write_xlsx_workbook(&path, &req.workbook, req.bold_header_row) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "path": req.path })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "excel_write_failed", "message": e })),
        )
            .into_response(),
    }
}

// --- Turns, Shells, Context Sessions ---

async fn post_turn(
    State(state): State<ComputerAppState>,
    Json(mut req): Json<ComputerTurnRequest>,
) -> Response {
    if let Some(tz) = req.time_zone.as_deref()
        && let Err(e) = state.box_clock.sync(tz)
    {
        return core_error_response(e);
    }

    if req.runtime_engine == RuntimeEngineKind::Native {
        // Per 2026-12-22 architecture revision (P0-2): NativeAgentLoop runs strictly inside
        // `botseat-worker` and NEVER accepts fake `/v1/turns` completions on `:8790`.
        return (
            StatusCode::GONE,
            Json(json!({
                "error": "native_runtime_moved_to_worker",
                "message": "NativeAgentLoop executes in botseat-worker; use /v1/sandbox/* and /v1/browser/* primitives on :8790 instead of /v1/turns with runtimeEngine=native",
            })),
        )
            .into_response();
    }

    // Enforce `voice-digest-silent` tool stripping & zero-reply isolation (`P1-2`)
    let candidate_tools = req.allowed_tools.clone().unwrap_or_default();
    let digest_policy =
        apply_voice_digest_isolation(req.request_source.as_deref(), &candidate_tools);
    if digest_policy.is_silent_digest {
        req.voice_speech = false;
        req.allowed_tools = Some(digest_policy.allowed_tools);
    }

    let voice_stream_cfg = if req.voice_speech
        && let (Some(session_id), Some(callback_url)) =
            (req.voice_session_id.clone(), req.voice_callback_url.clone())
    {
        Some((
            session_id,
            req.voice_turn_id
                .clone()
                .unwrap_or_else(|| req.run_id.clone()),
            req.run_id.clone(),
            req.bot_id.clone(),
            req.voice_channel_id.clone().unwrap_or_default(),
            callback_url.trim_end_matches('/').to_owned(),
            req.voice_callback_token.clone(),
        ))
    } else {
        None
    };

    let cancel_tok = CancellationToken::new();
    let run_id = req.run_id.clone();
    state
        .active_runs
        .lock()
        .await
        .insert(run_id.clone(), (req.bot_id.clone(), cancel_tok.clone()));

    let mut rx = match state.acp_adapter.execute_turn_stream(req, cancel_tok).await {
        Ok(rx) => rx,
        Err(e) => {
            state.active_runs.lock().await.remove(&run_id);
            return core_error_response(e);
        }
    };

    // Optional group voice write-while-speaking tee (`P0-5`): chunks streaming assistant deltas
    // via `SendToUserSpeech::for_group_room` and POSTs them to `/api/internal/voice/group-speech-chunk`.
    let out_rx = if let Some((
        session_id,
        turn_id,
        run_id_s,
        bot_id_s,
        channel_id,
        callback_base,
        callback_token,
    )) = voice_stream_cfg
    {
        let (fwd_tx, fwd_rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            let mut speech = SendToUserSpeech::for_group_room(channel_id);
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            let endpoint = format!("{callback_base}/api/internal/voice/group-speech-chunk");
            let call_id = format!("stream-call:{run_id_s}");

            while let Some(ev) = rx.recv().await {
                let inner = ev.payload.get("payload").unwrap_or(&ev.payload);
                if let Some(delta) = inner
                    .get("delta")
                    .or_else(|| inner.get("text"))
                    .or_else(|| inner.get("content"))
                    .or_else(|| ev.payload.get("delta"))
                    .or_else(|| ev.payload.get("text"))
                    .or_else(|| ev.payload.get("content"))
                    .and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let target = inner
                        .get("target")
                        .or_else(|| ev.payload.get("target"))
                        .and_then(Value::as_str);
                    let ev_chan = inner
                        .get("channelId")
                        .or_else(|| ev.payload.get("channelId"))
                        .and_then(Value::as_str);
                    if speech.matches_target(target, ev_chan) {
                        let chunks = speech.push_delta(delta, |_| Ok(()));
                        for chunk in chunks {
                            let mut req_b = http.post(&endpoint).json(&json!({
                                "sessionId": session_id,
                                "turnId": turn_id,
                                "runId": run_id_s,
                                "callId": call_id,
                                "speakerBotId": bot_id_s,
                                "chunk": chunk,
                            }));
                            if let Some(tok) = callback_token.as_deref() {
                                req_b = req_b.bearer_auth(tok);
                            }
                            let _ = req_b.send().await;
                        }
                    }
                }
                if fwd_tx.send(ev).await.is_err() {
                    break;
                }
            }
            if let Some(last) = speech.finish(|_| Ok(())) {
                let mut req_b = http.post(&endpoint).json(&json!({
                    "sessionId": session_id,
                    "turnId": turn_id,
                    "runId": run_id_s,
                    "callId": call_id,
                    "speakerBotId": bot_id_s,
                    "chunk": last,
                }));
                if let Some(tok) = callback_token.as_deref() {
                    req_b = req_b.bearer_auth(tok);
                }
                let _ = req_b.send().await;
            }
        });
        fwd_rx
    } else {
        rx
    };

    // True streaming NDJSON body (`P1-5`): emit each event immediately as the ACP child produces it.
    let active_runs = Arc::clone(&state.active_runs);
    let stream = ReceiverStream::new(out_rx)
        .map(|ev| {
            let mut line = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
            line.push('\n');
            Ok::<Bytes, std::io::Error>(Bytes::from(line))
        })
        .chain(futures_util::stream::once(async move {
            active_runs.lock().await.remove(&run_id);
            Ok::<Bytes, std::io::Error>(Bytes::new())
        }))
        .filter(|item| futures_util::future::ready(!matches!(item, Ok(b) if b.is_empty())));

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-ndjson"),
        )
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"))
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn post_turn_cancel(
    State(state): State<ComputerAppState>,
    Path(run_id): Path<String>,
) -> Response {
    let removed = state.active_runs.lock().await.remove(&run_id);
    let acp_killed = state.acp_adapter.cancel_turn(&run_id).await;
    if let Some((_, tok)) = removed {
        tok.cancel();
        return (
            StatusCode::OK,
            Json(json!({ "cancelled": true, "runId": run_id })),
        )
            .into_response();
    }
    if acp_killed {
        return (
            StatusCode::OK,
            Json(json!({ "cancelled": true, "runId": run_id })),
        )
            .into_response();
    }
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "run_not_dispatched",
            "runId": run_id,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopRunsBody {
    #[serde(default)]
    run_ids: Vec<String>,
}

async fn post_shells_stop(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let stopped = state.shells.stop_for_bot(Some(&bot_id));
    (StatusCode::OK, Json(json!({ "stopped": stopped }))).into_response()
}

async fn post_shells_stop_runs(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(body): Json<StopRunsBody>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let stopped = state.shells.stop_for_runs(&bot_id, &body.run_ids);
    (
        StatusCode::OK,
        Json(json!({ "stopped": stopped, "runIds": body.run_ids })),
    )
        .into_response()
}

async fn get_context_session(
    State(state): State<ComputerAppState>,
    Path(id): Path<String>,
) -> Response {
    match state
        .context_sessions
        .lock()
        .expect("context_sessions")
        .get(&id)
        .cloned()
    {
        Some(v) => (StatusCode::OK, Json(v)).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
    }
}

async fn put_context_session(
    State(state): State<ComputerAppState>,
    Path(id): Path<String>,
    Json(val): Json<Value>,
) -> Response {
    state
        .context_sessions
        .lock()
        .expect("context_sessions")
        .insert(id, val.clone());
    (StatusCode::OK, Json(val)).into_response()
}

async fn delete_context_session(
    State(state): State<ComputerAppState>,
    Path(id): Path<String>,
) -> Response {
    let removed = state
        .context_sessions
        .lock()
        .expect("context_sessions")
        .remove(&id)
        .is_some();
    (StatusCode::OK, Json(json!({ "deleted": removed }))).into_response()
}

// --- Screens & Atomic Control ---

/// Ensure a bot's virtual desktop slot exists and, when freshly created in `Shared` mode,
/// hydrate portable browser profile entries from `BrowserProfileAuthority` before Chromium boots.
async fn ensure_screen_with_authority(
    state: &ComputerAppState,
    bot_id: &str,
    profile_mode: BrowserProfileMode,
    desktop_required: bool,
) -> Result<crate::screen::ScreenSession, CoreError> {
    let existed_or_launching = state.screens.is_active_or_launching(bot_id);
    if !existed_or_launching && desktop_required {
        state.evict_for_pressure_or_cap(Some(bot_id)).await;
    }
    let display = state.display_settings.get().await;
    let screens = Arc::clone(&state.screens);
    let bot_id_owned = bot_id.to_owned();
    let session = tokio::task::spawn_blocking(move || {
        screens.ensure_screen(&bot_id_owned, display, profile_mode, desktop_required)
    })
    .await
    .map_err(|e| {
        CoreError::unavailable(
            "screen_spawn_failed",
            format!("screen spawn task failed: {e}"),
        )
    })??;
    if !existed_or_launching && session.browser_profile_mode == BrowserProfileMode::Shared {
        let _ = state.profile_authority.hydrate_slot(
            FsPath::new(&session.browser_profile_dir),
            BrowserProfileMode::Shared,
        );
    }
    Ok(session)
}

async fn get_screen(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let profile_mode = match header_browser_profile_mode(&headers) {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let desktop_required = header_desktop_required(&headers);
    match ensure_screen_with_authority(&state, &bot_id, profile_mode, desktop_required).await {
        Ok(session) => (StatusCode::OK, Json(session)).into_response(),
        Err(e) => core_error_response(e),
    }
}

async fn delete_screen(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let prior = state.screens.get_screen(&bot_id);
    let _ = state.browser_runtime.stop_bot(&bot_id).await;
    let screens = Arc::clone(&state.screens);
    let bot_id_owned = bot_id.clone();
    let destroyed = tokio::task::spawn_blocking(move || screens.destroy_screen(&bot_id_owned))
        .await
        .unwrap_or(false);
    if destroyed
        && let Some(session) = prior
        && session.browser_profile_mode == BrowserProfileMode::Shared
    {
        let _ = state.profile_authority.publish_from_slot(
            FsPath::new(&session.browser_profile_dir),
            BrowserProfileMode::Shared,
        );
    }
    (StatusCode::OK, Json(json!({ "destroyed": destroyed }))).into_response()
}

async fn get_screen_frame(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }

    if state.screens.get_screen(&bot_id).is_none()
        && let Ok(profile_mode) = header_browser_profile_mode(&headers)
        && header_desktop_required(&headers)
    {
        let _ = ensure_screen_with_authority(&state, &bot_id, profile_mode, true).await;
    }

    let png = if let Some(session) = state.screens.get_screen(&bot_id)
        && session.live_x11
    {
        let disp = session.display.clone();
        match tokio::task::spawn_blocking(move || capture_x11_png(&disp)).await {
            Ok(Ok(bytes)) => {
                state.frame_hub.update_png_frame(&bot_id, bytes.clone());
                bytes
            }
            Ok(Err(e)) => return core_error_response(e),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "screen_capture_panicked", "message": e.to_string() })),
                )
                    .into_response();
            }
        }
    } else if let Some(cached) = state.frame_hub.current_png_frame(&bot_id) {
        cached
    } else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "screen_not_running",
                "message": format!("No live X11 desktop or captured frame available for bot '{bot_id}'"),
            })),
        )
            .into_response();
    };

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            ),
        ],
        png,
    )
        .into_response()
}

async fn get_screen_stream(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let sub = match state.frame_hub.subscribe(&bot_id) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": e.code(), "message": e.message() })),
            )
                .into_response();
        }
    };

    let jpeg = if let Some(session) = state.screens.get_screen(&bot_id)
        && session.live_x11
    {
        let disp = session.display.clone();
        match tokio::task::spawn_blocking(move || capture_x11_jpeg(&disp)).await {
            Ok(Ok(frame)) => {
                state.frame_hub.publish_mjpeg_frame(&bot_id, frame.clone());
                frame
            }
            Ok(Err(e)) => return core_error_response(e),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "screen_stream_failed", "message": e.to_string() })),
                )
                    .into_response();
            }
        }
    } else {
        let latest = sub.latest_frame();
        if latest.is_empty() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "screen_not_running",
                    "message": format!("No live X11 desktop stream available for bot '{bot_id}'"),
                })),
            )
                .into_response();
        }
        latest
    };

    let first = format_mjpeg_part(&jpeg);
    let content_type = format!("multipart/x-mixed-replace; boundary={FRAME_STREAM_BOUNDARY}");
    let hv = HeaderValue::from_str(&content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("multipart/x-mixed-replace"));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, hv),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        first,
    )
        .into_response()
}

fn parse_screen_action_batch(raw_body: Value) -> Result<Vec<ScreenActionRequest>, CoreError> {
    if let Some(arr) = raw_body.get("actions").and_then(|v| v.as_array()) {
        let shared_control: Option<crate::screen::actions::ControlCredential> = raw_body
            .get("control")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok());
        let mut list = Vec::with_capacity(arr.len());
        for item in arr {
            let mut req: ScreenActionRequest =
                serde_json::from_value(item.clone()).map_err(|e| {
                    CoreError::validation(
                        "invalid_screen_action",
                        format!("Invalid action payload in batch: {e}"),
                    )
                })?;
            if req.control.is_none() {
                req.control = shared_control.clone();
            }
            list.push(req);
        }
        return Ok(list);
    }

    let then_items = raw_body
        .get("then")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let primary: ScreenActionRequest = serde_json::from_value(raw_body).map_err(|e| {
        CoreError::validation(
            "invalid_screen_action",
            format!("Invalid screen action payload: {e}"),
        )
    })?;
    let shared_control = primary.control.clone();
    let mut list = Vec::with_capacity(1 + then_items.len());
    list.push(primary);
    for item in then_items {
        let mut req: ScreenActionRequest = serde_json::from_value(item).map_err(|e| {
            CoreError::validation(
                "invalid_screen_action",
                format!("Invalid action payload in 'then' chain: {e}"),
            )
        })?;
        if req.control.is_none() {
            req.control = shared_control.clone();
        }
        list.push(req);
    }
    Ok(list)
}

async fn post_screen_actions(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
    Json(raw_body): Json<Value>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }

    let batch_requests = match parse_screen_action_batch(raw_body) {
        Ok(list) => list,
        Err(e) => return core_error_response(e),
    };

    let is_agent = batch_requests.iter().all(|r| r.control.is_none());
    if is_agent && state.screens.is_agent_paused(&bot_id) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "screen_agent_paused" })),
        )
            .into_response();
    }

    if state.screens.get_screen(&bot_id).is_none()
        && let Ok(profile_mode) = header_browser_profile_mode(&headers)
        && header_desktop_required(&headers)
    {
        let _ = ensure_screen_with_authority(&state, &bot_id, profile_mode, true).await;
    }

    let live_display = state
        .screens
        .get_screen(&bot_id)
        .filter(|s| s.live_x11)
        .map(|s| s.display);

    if batch_requests.len() == 1 {
        let req = &batch_requests[0];
        let interrupted = Arc::new(AtomicBool::new(false));
        let release_log = Arc::new(Mutex::new(Vec::new()));
        return match execute_screen_action(
            &bot_id,
            req,
            &state.control_store,
            live_display.as_deref(),
            interrupted,
            release_log,
        ) {
            Ok(res) => (StatusCode::OK, Json(res)).into_response(),
            Err(e) => core_error_response(e),
        };
    }

    let mut results = Vec::with_capacity(batch_requests.len());
    for req in &batch_requests {
        let interrupted = Arc::new(AtomicBool::new(false));
        let release_log = Arc::new(Mutex::new(Vec::new()));
        match execute_screen_action(
            &bot_id,
            req,
            &state.control_store,
            live_display.as_deref(),
            interrupted,
            release_log,
        ) {
            Ok(res) => results.push(res),
            Err(e) => return core_error_response(e),
        }
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "results": results })),
    )
        .into_response()
}

async fn post_screen_clipboard(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(req): Json<ClipboardRequest>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let live_display = state
        .screens
        .get_screen(&bot_id)
        .filter(|s| s.live_x11)
        .map(|s| s.display);
    match state
        .clipboard
        .handle(&bot_id, &req, &state.control_store, live_display.as_deref())
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => core_error_response(e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScreenControlCheckReq {
    #[serde(default)]
    control_id: Option<String>,
    #[serde(default)]
    generation: Option<u64>,
}

async fn post_screen_control(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(req): Json<ScreenControlCheckReq>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let allowed =
        state
            .control_store
            .viewer_may_input(&bot_id, req.control_id.as_deref(), req.generation);
    (StatusCode::OK, Json(json!({ "allowed": allowed }))).into_response()
}

async fn post_screen_takeover(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(req): Json<TakeoverRequest>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    match state.control_store.takeover(&bot_id, &req) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => core_error_response(e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScreenPauseReq {
    #[serde(default)]
    cwd: Option<String>,
    paused: bool,
}

async fn post_screen_pause(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(req): Json<ScreenPauseReq>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let _ = req.cwd;
    match state.screens.set_paused(&bot_id, req.paused) {
        Some(session) => (StatusCode::OK, Json(session)).into_response(),
        None => (
            StatusCode::OK,
            Json(json!({ "botId": bot_id, "paused": req.paused })),
        )
            .into_response(),
    }
}

// --- Browser Execution Plane & Network ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserCallRouteReq {
    #[serde(default = "default_browser_bot_id")]
    bot_id: String,
    tool: String,
    #[serde(default)]
    args: Value,
}

fn default_browser_bot_id() -> String {
    "default".to_owned()
}

/// Pick a local ephemeral port strictly outside the desktop slot debug port range
/// (`BROWSER_DEBUG_PORT_BASE..BROWSER_DEBUG_PORT_BASE+MAX_SCREENS`) so headless Chromium
/// instances never collide with or sweep a desktop slot's Chromium.
fn allocate_headless_debug_port() -> u16 {
    let slot_range = BROWSER_DEBUG_PORT_BASE
        ..BROWSER_DEBUG_PORT_BASE.saturating_add(crate::screen::broker::MAX_SCREENS);
    for _ in 0..8 {
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", 0))
            && let Ok(addr) = listener.local_addr()
        {
            let port = addr.port();
            if !slot_range.contains(&port) {
                return port;
            }
        }
    }
    BROWSER_DEBUG_PORT_BASE.saturating_add(crate::screen::broker::MAX_SCREENS)
}

async fn post_browser_call(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<BrowserCallRouteReq>,
) -> Response {
    if let Err(e) = validate_safe_segment(&req.bot_id, "botId") {
        return core_error_response(e);
    }
    let profile_mode = header_browser_profile_mode(&headers).unwrap_or(BrowserProfileMode::Shared);
    let desktop_required = header_desktop_required(&headers);
    if state.screens.get_screen(&req.bot_id).is_none()
        && desktop_required
        && let Err(e) = ensure_screen_with_authority(&state, &req.bot_id, profile_mode, true).await
    {
        return core_error_response(e);
    }
    let session = state.screens.get_screen(&req.bot_id);
    let debug_port = session
        .as_ref()
        .map(|s| s.browser_debug_port)
        .unwrap_or_else(allocate_headless_debug_port);
    let display = session
        .as_ref()
        .filter(|s| s.live_x11)
        .map(|s| s.display.clone());
    let effective_mode = session
        .as_ref()
        .map(|s| s.browser_profile_mode)
        .unwrap_or(profile_mode);
    let profile_dir = session
        .as_ref()
        .map(|s| PathBuf::from(&s.browser_profile_dir))
        .unwrap_or_else(|| {
            crate::screen::broker::resolve_headless_browser_profile_dir(&req.bot_id)
        });

    let tool_req = BrowserToolRequest {
        tool: req.tool,
        args: req.args,
    };
    match state
        .browser_runtime
        .call_tool(
            &req.bot_id,
            debug_port,
            display.as_deref(),
            &profile_dir,
            effective_mode,
            &state.browser_broker,
            &tool_req,
        )
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => core_error_response(e),
    }
}

async fn get_browser_status(State(state): State<ComputerAppState>) -> Json<Value> {
    let instances = state.browser_runtime.status().await;
    Json(json!({
        "instances": instances,
        "supportedTools": crate::browser::ALL_18_BROWSER_TOOLS,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearBrowserStateReq {
    #[serde(default)]
    clear_client_certificates: bool,
}

async fn post_browser_clear_state(
    State(state): State<ComputerAppState>,
    body: Option<Json<ClearBrowserStateReq>>,
) -> Response {
    state.browser_runtime.stop_all().await;
    let clear_certs = body.is_some_and(|b| b.clear_client_certificates);
    if let Err(e) = state.browser_broker.clear_all_state(clear_certs) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "browser_clear_failed", "message": e })),
        )
            .into_response();
    }
    let _ = state.profile_authority.clear();
    state.box_store.mark_dirty_prefix("chromeProfiles");
    (StatusCode::OK, Json(json!({ "cleared": true }))).into_response()
}

async fn delete_browser_bot_state(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let _ = state.browser_runtime.stop_bot(&bot_id).await;
    match state.browser_broker.clear_bot_state(&bot_id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "cleared": true, "botId": bot_id })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "browser_clear_failed", "message": e })),
        )
            .into_response(),
    }
}

async fn get_browser_network(State(state): State<ComputerAppState>) -> Json<Value> {
    let net = state
        .browser_network_state
        .lock()
        .expect("browser_network_state")
        .clone();
    let pol = state.network_reconciler.status();
    Json(json!({
        "ready": net.ready,
        "mode": net.mode,
        "activeSource": net.active_source,
        "activeConnections": net.active_connections,
        "verifyFailed": net.verify_failed,
        "wsConnected": net.ws_connected,
        "routeEpoch": net.route_epoch,
        "failClosed": net.fail_closed,
        "socks5Port": net.socks5_port,
        "socks5ListenAddr": net.socks5_listen_addr,
        "dohPort": net.doh_port,
        "staleFramesDropped": net.stale_frames_dropped,
        "rejectedConnections": net.rejected_connections,
        "policy": pol,
    }))
}

async fn post_browser_network_egress(State(state): State<ComputerAppState>) -> Response {
    match state.network_probes.probe_egress(false).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "dependency_unavailable", "message": e })),
        )
            .into_response(),
    }
}

async fn post_browser_network_quality(State(state): State<ComputerAppState>) -> Response {
    match state.network_probes.probe_quality(false).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "dependency_unavailable", "message": e })),
        )
            .into_response(),
    }
}

async fn get_computer_network_policy(State(state): State<ComputerAppState>) -> Json<Value> {
    Json(serde_json::to_value(state.network_reconciler.status()).unwrap_or_else(|_| json!({})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyNetworkPolicyReq {
    policy: ComputerNetworkPolicy,
    #[serde(default)]
    model_base_urls: Vec<String>,
}

async fn post_computer_network_policy_apply(
    State(state): State<ComputerAppState>,
    Json(req): Json<ApplyNetworkPolicyReq>,
) -> Response {
    let last_good = state.network_reconciler.last_good_ruleset();
    let reconciler = Arc::clone(&state.network_reconciler);
    let policy = req.policy;
    let model_urls = req.model_base_urls;

    let res = tokio::task::spawn_blocking(move || {
        reconciler.reconcile_with(&policy, &model_urls, |plan| {
            apply_nftables_plan_linux(plan, last_good.as_deref())
        })
    })
    .await;

    match res {
        Ok(Ok(reloaded)) => (
            StatusCode::OK,
            Json(json!({
                "reloaded": reloaded,
                "status": state.network_reconciler.status(),
            })),
        )
            .into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": "network_policy_apply_failed",
                "message": err,
                "status": state.network_reconciler.status(),
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": "network_policy_apply_panicked",
                "message": e.to_string(),
            })),
        )
            .into_response(),
    }
}

// --- Workspaces, Directories, Agent Stores, Transcripts ---

async fn put_workspace(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    let scope = header_directory_scope(&headers);
    let target = match resolve_confined_path(&state.workspace_root, scope, &bot_id) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    if let Err(e) = fs::create_dir_all(&target) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "workspace_create_failed", "message": e.to_string() })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({ "botId": bot_id, "path": target.display().to_string() })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PutDirectoryReq {
    path: String,
}

async fn put_directory(
    State(state): State<ComputerAppState>,
    headers: HeaderMap,
    Json(req): Json<PutDirectoryReq>,
) -> Response {
    let scope = header_directory_scope(&headers);
    let target = match resolve_confined_path(&state.workspace_root, scope, &req.path) {
        Ok(p) => p,
        Err(e) => return core_error_response(e),
    };
    if let Err(e) = fs::create_dir_all(&target) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "directory_create_failed", "message": e.to_string() })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({ "path": target.display().to_string() })),
    )
        .into_response()
}

async fn get_agent_stores(State(state): State<ComputerAppState>, headers: HeaderMap) -> Response {
    let listed = match state.agent_stores.list_with_etag() {
        Ok(l) => l,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "agent_store_error", "message": e })),
            )
                .into_response();
        }
    };
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    if if_none_match == Some(listed.etag.as_str()) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        if let Ok(hv) = HeaderValue::from_str(&listed.etag) {
            resp.headers_mut().insert(header::ETAG, hv);
        }
        return resp;
    }

    let mut resp = (StatusCode::OK, Json(listed.stores)).into_response();
    if let Ok(hv) = HeaderValue::from_str(&listed.etag) {
        resp.headers_mut().insert(header::ETAG, hv);
    }
    resp
}

async fn put_agent_store(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(payload): Json<Value>,
) -> Response {
    match state.agent_stores.put_store(&bot_id, &payload) {
        Ok(()) => {
            state
                .box_store
                .mark_dirty_prefix(format!("agents/{bot_id}"));
            (StatusCode::OK, Json(json!({ "ok": true, "botId": bot_id }))).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": e })),
        )
            .into_response(),
    }
}

async fn delete_agent_store(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    match state.agent_stores.delete_store(&bot_id) {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReconcileStoresReq {
    known_bot_ids: Vec<String>,
}

async fn post_agent_stores_reconcile(
    State(state): State<ComputerAppState>,
    Json(req): Json<ReconcileStoresReq>,
) -> Response {
    match state.agent_stores.reconcile(&req.known_bot_ids) {
        Ok(quarantined) => {
            (StatusCode::OK, Json(json!({ "quarantined": quarantined }))).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "reconcile_failed", "message": e })),
        )
            .into_response(),
    }
}

async fn get_transcript(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    match state.transcripts.get(&bot_id) {
        Ok(Some(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": e })),
        )
            .into_response(),
    }
}

async fn put_transcript(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
    Json(payload): Json<Value>,
) -> Response {
    match state.transcripts.put(&bot_id, &payload) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": e })),
        )
            .into_response(),
    }
}

async fn delete_transcript(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    match state.transcripts.delete(&bot_id) {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_request", "message": e })),
        )
            .into_response(),
    }
}

async fn delete_box_store_agent(
    State(state): State<ComputerAppState>,
    Path(bot_id): Path<String>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    match state.box_store.delete_agent_prefix(&bot_id) {
        Ok(removed) => (StatusCode::OK, Json(json!({ "removedEntries": removed }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "box_store_delete_failed", "message": e })),
        )
            .into_response(),
    }
}

// --- User Forms and Local Stdio MCP ---

async fn post_user_form_action(
    State(state): State<ComputerAppState>,
    Path((bot_id, form_id, action)): Path<(String, String, String)>,
    Json(payload): Json<Value>,
) -> Response {
    if let Err(e) = validate_safe_segment(&bot_id, "botId") {
        return core_error_response(e);
    }
    if let Err(e) = validate_safe_segment(&form_id, "formId") {
        return core_error_response(e);
    }
    if !matches!(
        action.as_str(),
        "prepare" | "submit" | "dismiss" | "prefill"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_form_action" })),
        )
            .into_response();
    }
    let key = format!("{bot_id}:{form_id}");
    let record = json!({
        "botId": bot_id,
        "formId": form_id,
        "action": action,
        "payload": payload,
    });
    state
        .user_forms
        .lock()
        .expect("user_forms")
        .insert(key, record.clone());
    (StatusCode::OK, Json(record)).into_response()
}

async fn get_mcp_connection(
    State(state): State<ComputerAppState>,
    Path(id): Path<String>,
) -> Response {
    match state
        .mcp_connections
        .lock()
        .expect("mcp_connections")
        .get(&id)
        .cloned()
    {
        Some(v) => (StatusCode::OK, Json(v)).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response(),
    }
}

async fn delete_mcp_connection(
    State(state): State<ComputerAppState>,
    Path(id): Path<String>,
) -> Response {
    let removed = state
        .mcp_connections
        .lock()
        .expect("mcp_connections")
        .remove(&id)
        .is_some();
    (StatusCode::OK, Json(json!({ "deleted": removed }))).into_response()
}

async fn post_mcp_connection_action(
    State(state): State<ComputerAppState>,
    Path((id, action)): Path<(String, String)>,
    Json(payload): Json<Value>,
) -> Response {
    if !matches!(action.as_str(), "discover" | "call") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_mcp_action" })),
        )
            .into_response();
    }
    let entry = json!({
        "connectionId": id,
        "action": action,
        "status": "ok",
        "payload": payload,
    });
    state
        .mcp_connections
        .lock()
        .expect("mcp_connections")
        .insert(id, entry.clone());
    (StatusCode::OK, Json(entry)).into_response()
}

#[cfg(test)]
mod archive_security_tests {
    use super::*;

    #[test]
    fn unpack_safe_tar_gz_rejects_symlinks_and_hardlinks_and_cleans_stale_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("bot-ws");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("stale.txt"), "old-content").unwrap();

        // 1. Archive containing a symlink MUST be rejected without deleting `stale.txt`
        let mut symlink_gz = Vec::new();
        {
            let enc = GzEncoder::new(&mut symlink_gz, Compression::fast());
            let mut tar = Builder::new(enc);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(tar::EntryType::Symlink);
            hdr.set_size(0);
            hdr.set_mode(0o777);
            hdr.set_cksum();
            tar.append_link(&mut hdr, "escape", "/etc/passwd").unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let err = unpack_safe_tar_gz(&symlink_gz, &dest).unwrap_err();
        assert_eq!(err.code(), "unsafe_archive_link");
        assert!(dest.join("stale.txt").is_file());

        // 2. Archive containing a hard link MUST also be rejected
        let mut hardlink_gz = Vec::new();
        {
            let enc = GzEncoder::new(&mut hardlink_gz, Compression::fast());
            let mut tar = Builder::new(enc);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(tar::EntryType::Link);
            hdr.set_size(0);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            tar.append_link(&mut hdr, "hard", "stale.txt").unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let err_hl = unpack_safe_tar_gz(&hardlink_gz, &dest).unwrap_err();
        assert_eq!(err_hl.code(), "unsafe_archive_link");

        // 3. Valid archive cleans `stale.txt` before unpacking fresh contents
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("fresh.txt"), "new-content").unwrap();
        let (valid_gz, _) = pack_filtered_tar_gz(&src).unwrap();
        let count = unpack_safe_tar_gz(&valid_gz, &dest).unwrap();
        assert_eq!(count, 1);
        assert!(!dest.join("stale.txt").exists());
        assert_eq!(
            fs::read_to_string(dest.join("fresh.txt")).unwrap(),
            "new-content"
        );
    }

    #[test]
    fn parse_screen_action_batch_expands_then_chain_and_actions_array() {
        let chained = parse_screen_action_batch(json!({
            "action": "click",
            "x": 400,
            "y": 300,
            "then": [
                { "action": "type", "text": "hello" },
                { "action": "key", "key": "Return" }
            ]
        }))
        .unwrap();
        assert_eq!(chained.len(), 3);
        assert_eq!(chained[0].action, "click");
        assert_eq!(chained[1].action, "type");
        assert_eq!(chained[1].text.as_deref(), Some("hello"));
        assert_eq!(chained[2].action, "key");

        let batch = parse_screen_action_batch(json!({
            "actions": [
                { "action": "type", "text": "pw" }
            ]
        }))
        .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].action, "type");
        assert_eq!(batch[0].text.as_deref(), Some("pw"));
    }
}
