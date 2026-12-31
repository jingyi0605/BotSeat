//! Host browser-network egress settings (`source_order` / `sourceOrder`), retry probe,
//! and real `botseat-browser-network.v1` 12-byte binary mux WS tunnel endpoints (`FP-054`, `FP-092`).

use std::time::Duration;

use axum::Json;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::Response;
use botseat_core::enums::{ComputerRole, SettingsNamespace};
use botseat_core::host_bridge::{MuxFrame, NETWORK_PROTOCOL, normalize_source_order};
use botseat_core::network_policy::BrowserNetworkSettings;
use botseat_db::{ComputersRepo, HostMachineGrantsRepo, IdentityRepo};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::host_bridge::browser_network_service::{
    BrowserNetworkRuntimeView, check_provider_eligible,
};
use crate::host_bridge::routes::authenticate_machine_channel;
use crate::spec007::execution_environment::resolve_computer_token;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct PatchBrowserNetworkRequest {
    #[serde(default, alias = "deploymentId")]
    pub deployment_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, alias = "machineId")]
    pub machine_id: Option<String>,
    #[serde(default, alias = "sourceOrder")]
    pub source_order: Option<Vec<String>>,
    #[serde(default, alias = "expectedRevision")]
    pub expected_revision: Option<i64>,
    #[serde(default, alias = "computerId")]
    pub computer_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkDeviceView {
    pub machine_id: String,
    pub label: String,
    pub connected: bool,
    pub enabled: bool,
    pub sharing_allowed: bool,
    pub working: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkWireResponse {
    pub deployment_id: Option<String>,
    pub mode: String,
    pub machine_id: Option<String>,
    pub source_order: Vec<String>,
    pub revision: i64,
    pub by_computer: std::collections::BTreeMap<String, Vec<String>>,
    pub devices: Vec<BrowserNetworkDeviceView>,
    pub runtime: BrowserNetworkRuntimeView,
}

impl BrowserNetworkWireResponse {
    fn from_parts(
        s: BrowserNetworkSettings,
        runtime: BrowserNetworkRuntimeView,
        devices: Vec<BrowserNetworkDeviceView>,
    ) -> Self {
        Self {
            deployment_id: s.deployment_id,
            mode: s.mode,
            machine_id: None,
            source_order: s.source_order,
            revision: s.revision,
            by_computer: s.by_computer,
            devices,
            runtime,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkQuery {
    #[serde(default)]
    pub computer_id: Option<String>,
}

async fn collect_browser_network_devices(
    state: &AppState,
    auth: Option<&AuthContext>,
    rt: &BrowserNetworkRuntimeView,
) -> Vec<BrowserNetworkDeviceView> {
    let mut devices = Vec::new();
    let Some(a) = auth else {
        return devices;
    };
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machines = repo
        .list_host_machines(&a.user_id)
        .await
        .unwrap_or_default();
    for m in machines {
        let mid_str = m.machine_id.to_string();
        let src = rt.sources.iter().find(|s| s.id == mid_str);
        let online = src.is_some_and(|s| s.online);
        let working = src.is_some_and(|s| s.online && s.leased);
        devices.push(BrowserNetworkDeviceView {
            machine_id: mid_str,
            label: m.display_name,
            connected: online,
            enabled: m.enabled,
            sharing_allowed: m.enabled,
            working,
        });
    }
    devices
}

async fn resolve_probe_computer_endpoint(
    state: &AppState,
    auth: Option<&AuthContext>,
    computer_id: Option<&str>,
) -> ApiResult<(String, Option<String>)> {
    let repo = ComputersRepo::new(state.pool.clone());
    if let Some(cid_str) = computer_id.map(str::trim).filter(|s| !s.is_empty()) {
        let cid = Uuid::parse_str(cid_str)
            .map_err(|_| ApiError::bad_request("invalid_computer_id", "Invalid computerId UUID"))?;
        let comp = repo.get_by_id(cid).await?.ok_or_else(|| {
            ApiError::not_found("computer_not_found", format!("Computer '{cid}' not found"))
        })?;
        if let Some(a) = auth
            && comp.owner_user_id != a.user_id
        {
            return Err(ApiError::forbidden(
                "forbidden",
                "Not owner of this computer",
            ));
        }
        let tok = resolve_computer_token(state, &comp);
        return Ok((comp.base_url, tok));
    }
    if let Some(a) = auth {
        let list = repo
            .list_for_owner(&a.user_id, a.enterprise_id.as_deref())
            .await?;
        if let Some(comp) = list
            .iter()
            .find(|c| c.role == ComputerRole::Default)
            .or_else(|| list.first())
        {
            let tok = resolve_computer_token(state, comp);
            return Ok((comp.base_url.clone(), tok));
        }
        if !state.config.is_enterprise()
            && repo
                .is_default_auto_seed_dismissed(&a.user_id)
                .await
                .unwrap_or(false)
        {
            return Err(ApiError::unavailable(
                "computer_not_configured",
                "No virtual computer endpoint is configured",
            ));
        }
    }
    if let Some(base) = &state.config.computer_base_url {
        return Ok((base.clone(), state.config.computer_control_token.clone()));
    }
    Err(ApiError::unavailable(
        "computer_not_configured",
        "No virtual computer endpoint is configured",
    ))
}

/// `GET /api/server-settings/browser-network`
pub async fn get_browser_network(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Query(_q): Query<BrowserNetworkQuery>,
) -> ApiResult<Json<BrowserNetworkWireResponse>> {
    let (_, current, _) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;
    let rt = state
        .host_bridge
        .browser_network
        .runtime_view(&current)
        .await;
    let devices = collect_browser_network_devices(&state, auth.as_ref().map(|e| &e.0), &rt).await;
    Ok(Json(BrowserNetworkWireResponse::from_parts(
        current, rt, devices,
    )))
}

/// `PATCH /api/server-settings/browser-network`
pub async fn patch_browser_network(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<PatchBrowserNetworkRequest>,
) -> ApiResult<Json<BrowserNetworkWireResponse>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let (db_ver, mut current, _dep_id) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;

    if let Some(exp) = req.expected_revision
        && current.revision != exp
    {
        return Err(ApiError::conflict(
            "network_revision_conflict",
            format!("Expected revision {exp}, current is {}", current.revision),
        ));
    }

    if let Some(dep) = req.deployment_id {
        current.deployment_id = Some(dep);
    }
    if let Some(mode) = req.mode {
        current.mode = mode;
    }

    if let Some(order) = req.source_order {
        let normalized = normalize_source_order(&order)?;

        // Enterprise anti-proliferation check on manual source pinning for a specific computer
        if state.config.is_enterprise() {
            let comp_opt = match req
                .computer_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                Some(cid) => {
                    botseat_db::ComputersRepo::new(state.pool.clone())
                        .get_by_id(cid)
                        .await?
                }
                None => None,
            };
            for src in &normalized {
                if src == "server" {
                    continue;
                }
                if let Ok(mid) = Uuid::parse_str(src) {
                    let machine_opt = botseat_db::HostMachineGrantsRepo::new(state.pool.clone())
                        .get_host_machine_by_any_id(mid)
                        .await?;
                    if let Some(ref m) = machine_opt {
                        let ok = crate::host_bridge::grants::HostMachineGrantService::can_use_as_browser_egress(
                            &state.pool,
                            true,
                            m,
                            comp_opt.as_ref(),
                        )
                        .await?;
                        if !ok {
                            return Err(ApiError::forbidden(
                                "env_host_machine_unauthorized",
                                "Enterprise policy forbids using this host machine as browser network egress for this computer",
                            ));
                        }
                    }
                }
            }
        }

        if let Some(cid) = req.computer_id {
            current.by_computer.insert(cid, normalized);
        } else {
            current.source_order = normalized;
        }
    }

    current.revision += 1;

    let val: Value = serde_json::to_value(&current).map_err(|e| {
        ApiError::bad_request(
            "serialize_error",
            format!("Failed to serialize settings: {e}"),
        )
    })?;
    let cas = repo
        .cas_update_setting(SettingsNamespace::BrowserNetwork, db_ver, &val)
        .await?;
    if cas.is_none() {
        return Err(ApiError::conflict(
            "network_revision_conflict",
            "Concurrent update to browser_network settings",
        ));
    }

    // Manual update immediately reconciles with prefer_first=true and forces a new routeEpoch fence!
    let rt = state
        .host_bridge
        .browser_network
        .reconcile(&state.pool, true, true)
        .await?;

    let devices = collect_browser_network_devices(&state, auth.as_ref().map(|e| &e.0), &rt).await;
    Ok(Json(BrowserNetworkWireResponse::from_parts(
        current, rt, devices,
    )))
}

/// `POST /api/server-settings/browser-network/retry` (also `/api/v0/server-settings/browser-network/retry`).
/// Forces active health reconciliation and epoch fencing for the browser network egress channel.
pub async fn retry_browser_network(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> ApiResult<Json<BrowserNetworkWireResponse>> {
    let (_, current, _) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;
    let rt = state
        .host_bridge
        .browser_network
        .reconcile(&state.pool, true, true)
        .await?;
    let devices = collect_browser_network_devices(&state, auth.as_ref().map(|e| &e.0), &rt).await;
    Ok(Json(BrowserNetworkWireResponse::from_parts(
        current, rt, devices,
    )))
}

/// `POST /api/server-settings/browser-network/egress` — proxies exit IP & location probe to target computer.
pub async fn probe_browser_network_egress(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<BrowserNetworkQuery>,
    body: Option<Json<BrowserNetworkQuery>>,
) -> ApiResult<Json<Value>> {
    let cid = body.and_then(|b| b.0.computer_id).or(q.computer_id);
    let (base_url, token) =
        resolve_probe_computer_endpoint(&state, auth.as_ref().map(|e| &e.0), cid.as_deref())
            .await?;
    let (_, current, _) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;
    let rt = state
        .host_bridge
        .browser_network
        .runtime_view(&current)
        .await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let url = format!(
        "{}/v1/browser-network/egress",
        base_url.trim_end_matches('/')
    );
    let mut req = client.post(&url);
    if let Some(t) = token.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::unavailable(
            "computer_unreachable",
            format!("Failed to probe browser network egress: {e}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "egress_probe_failed",
            format!("Computer egress probe returned HTTP {}", resp.status()),
        ));
    }
    let raw: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::unavailable("invalid_probe_response", e.to_string()))?;
    let ip = raw.get("ip").and_then(|v| v.as_str()).unwrap_or("");
    let city = raw
        .get("city")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let country = raw
        .get("country")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let location = match (city.is_empty(), country.is_empty()) {
        (false, false) => format!("{city}, {country}"),
        (false, true) => city.to_owned(),
        (true, false) => country.to_owned(),
        (true, true) => String::new(),
    };
    Ok(Json(json!({
        "ip": ip,
        "location": location,
        "city": raw.get("city").cloned().unwrap_or(Value::Null),
        "country": raw.get("country").cloned().unwrap_or(Value::Null),
        "isp": raw.get("isp").cloned().unwrap_or(Value::Null),
        "latencyMs": raw.get("latencyMs").cloned().unwrap_or(Value::Null),
        "secondaryReachable": raw.get("secondaryReachable").cloned().unwrap_or(json!(false)),
        "cached": raw.get("cached").cloned().unwrap_or(json!(false)),
        "epoch": rt.route_epoch,
    })))
}

/// `POST /api/server-settings/browser-network/quality` — proxies latency & speed probe to target computer.
pub async fn probe_browser_network_quality(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<BrowserNetworkQuery>,
    body: Option<Json<BrowserNetworkQuery>>,
) -> ApiResult<Json<Value>> {
    let cid = body.and_then(|b| b.0.computer_id).or(q.computer_id);
    let (base_url, token) =
        resolve_probe_computer_endpoint(&state, auth.as_ref().map(|e| &e.0), cid.as_deref())
            .await?;
    let (_, current, _) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;
    let rt = state
        .host_bridge
        .browser_network
        .runtime_view(&current)
        .await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(26))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let url = format!(
        "{}/v1/browser-network/quality",
        base_url.trim_end_matches('/')
    );
    let mut req = client.post(&url);
    if let Some(t) = token.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::unavailable(
            "computer_unreachable",
            format!("Failed to probe browser network quality: {e}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "quality_probe_failed",
            format!("Computer quality probe returned HTTP {}", resp.status()),
        ));
    }
    let raw: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::unavailable("invalid_probe_response", e.to_string()))?;
    let latency_ms = raw
        .get("medianLatencyMs")
        .or_else(|| raw.get("latencyMs"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let download_mbps = raw
        .get("downloadMbps")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let upload_mbps = raw
        .get("uploadMbps")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    Ok(Json(json!({
        "latencyMs": latency_ms,
        "medianLatencyMs": latency_ms,
        "latenciesMs": raw.get("latenciesMs").cloned().unwrap_or_else(|| json!([])),
        "downloadMbps": download_mbps,
        "uploadMbps": upload_mbps,
        "cached": raw.get("cached").cloned().unwrap_or(json!(false)),
        "epoch": rt.route_epoch,
    })))
}

/// `GET /api/machines/channel/browser-network` — Real 12-byte binary mux Provider WS (`FP-092`).
pub async fn ws_machine_browser_network(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if headers.contains_key(header::ORIGIN) {
        return Err(ApiError::forbidden(
            "network_unauthorized",
            "Browser network provider WebSocket must not send an Origin header",
        ));
    }
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let cid = conn_id.expect("required");

    // Spec 017: enforce `host_bridge.allow_browser_egress` and `external_egress_restricted`.
    state.enterprise_policy.check_host_bridge(
        state.config.is_enterprise(),
        botseat_core::enterprise::HostBridgeOp::UseBrowserEgress,
    )?;

    let eligible = check_provider_eligible(
        &state.pool,
        state.config.is_enterprise(),
        machine.machine_id,
    )
    .await;
    if state.config.is_enterprise() && !eligible {
        return Err(ApiError::forbidden(
            "network_unauthorized",
            "Enterprise host_machine_grant with allow_browser_egress=true is required",
        ));
    }

    let (rx, cancel) = state
        .host_bridge
        .browser_network
        .attach_provider(machine.machine_id)
        .await?;
    let st = state.clone();
    let mid = machine.machine_id;

    Ok(ws
        .protocols([NETWORK_PROTOCOL])
        .on_upgrade(move |socket| run_provider_mux_ws(st, mid, cid, eligible, rx, cancel, socket)))
}

async fn run_provider_mux_ws(
    state: AppState,
    machine_id: Uuid,
    connection_id: Uuid,
    can_auto_register: bool,
    mut out_rx: tokio::sync::mpsc::Receiver<MuxFrame>,
    cancel: tokio_util::sync::CancellationToken,
    socket: WebSocket,
) {
    let (mut sink, mut reader) = socket.split();
    let mut recheck = tokio::time::interval(Duration::from_secs(10));
    recheck.tick().await;

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = sink.send(WsMessage::Close(None)).await;
                break;
            }
            _ = recheck.tick() => {
                let live = state
                    .host_bridge
                    .relay
                    .verify_connection(machine_id, connection_id)
                    .await;
                let still_ok = live
                    && (!state.config.is_enterprise()
                        || check_provider_eligible(&state.pool, true, machine_id).await);
                if !still_ok {
                    let _ = sink.send(WsMessage::Close(None)).await;
                    break;
                }
            }
            maybe_out = out_rx.recv() => {
                let Some(frame) = maybe_out else { break };
                if let Ok(encoded) = frame.encode()
                    && sink.send(WsMessage::Binary(encoded.into())).await.is_err()
                {
                    break;
                }
            }
            maybe_in = reader.next() => {
                let Some(Ok(msg)) = maybe_in else { break };
                match msg {
                    WsMessage::Binary(raw) => {
                        state
                            .host_bridge
                            .relay
                            .touch_activity(machine_id, Some(connection_id))
                            .await;
                        if let Ok(frame) = MuxFrame::decode(&raw) {
                            state
                                .host_bridge
                                .browser_network
                                .on_provider_frame(&state.pool, machine_id, frame, can_auto_register)
                                .await;
                        }
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    state
        .host_bridge
        .browser_network
        .detach_provider(&state.pool, machine_id)
        .await;
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InternalBrowserNetworkQuery {
    #[serde(default)]
    pub computer_id: Option<Uuid>,
}

/// `GET /api/internal/browser-network/channel?computerId=<UUID>` — Real 12-byte binary mux Computer WS (`FP-092`).
///
/// Enforces runtime enterprise anti-proliferation (`P1-3`): dedicated (`role == Dedicated`) or
/// high-isolation (`isolation_rank > 0`) enterprise computers are strictly forced to `"server"` only
/// and can NEVER route traffic through employee host machine egress!
pub async fn ws_internal_browser_network(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<InternalBrowserNetworkQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if headers.contains_key(header::ORIGIN) {
        return Err(ApiError::forbidden(
            "network_unauthorized",
            "Internal browser network WebSocket must not send an Origin header",
        ));
    }

    let computer_id = q.computer_id.or_else(|| {
        headers
            .get("x-botseat-computer-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
    });

    let force_server_only = if state.config.is_enterprise() {
        match computer_id {
            Some(cid) => match botseat_db::ComputersRepo::new(state.pool.clone())
                .get_by_id(cid)
                .await?
            {
                Some(comp) => {
                    comp.isolation_rank > 0
                        || comp.role == botseat_core::enums::ComputerRole::Dedicated
                }
                // Fail-Closed in enterprise space if computer_id is unknown
                None => true,
            },
            // Fail-Closed in enterprise space if computer identity is omitted
            None => true,
        }
    } else {
        false
    };

    let (peer_id, rx, cancel) = state
        .host_bridge
        .browser_network
        .attach_computer(&state.pool, computer_id, force_server_only)
        .await?;
    let st = state.clone();

    Ok(ws
        .protocols([NETWORK_PROTOCOL])
        .on_upgrade(move |socket| run_computer_mux_ws(st, peer_id, rx, cancel, socket)))
}

async fn run_computer_mux_ws(
    state: AppState,
    peer_id: Uuid,
    mut out_rx: tokio::sync::mpsc::Receiver<MuxFrame>,
    cancel: tokio_util::sync::CancellationToken,
    socket: WebSocket,
) {
    let (mut sink, mut reader) = socket.split();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = sink.send(WsMessage::Close(None)).await;
                break;
            }
            maybe_out = out_rx.recv() => {
                let Some(frame) = maybe_out else { break };
                if let Ok(encoded) = frame.encode()
                    && sink.send(WsMessage::Binary(encoded.into())).await.is_err()
                {
                    break;
                }
            }
            maybe_in = reader.next() => {
                let Some(Ok(msg)) = maybe_in else { break };
                match msg {
                    WsMessage::Binary(raw) => {
                        if let Ok(frame) = MuxFrame::decode(&raw) {
                            state
                                .host_bridge
                                .browser_network
                                .on_computer_frame(peer_id, frame)
                                .await;
                        }
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
        }
    }
    state
        .host_bridge
        .browser_network
        .detach_computer(peer_id)
        .await;
}
