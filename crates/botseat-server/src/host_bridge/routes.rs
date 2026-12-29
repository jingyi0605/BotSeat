//! Full Axum HTTP & WebSocket routes for Spec 013 (`FP-090`..`FP-092`, `FP-095`, `FP-098`).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::enums::HostDeviceKind;
use botseat_core::host_bridge::{
    FileTransferCompleteResponse, FileTransferInitRequest, FileTransferInitResponse,
    HostMachineCapabilities, HostMachineObserveItem, HostMessagesCapability, HostScreenCapability,
    HostScreenPermissions, HostShellJobRequest, HostShellJobStatus, HostShellJobView,
    MAX_HOST_FILE_TRANSFER_BYTES, MachineCleanupMode, SCREEN_STREAM_PROTOCOL, ScreenStreamMessage,
    validate_hardware_fingerprint, validate_machine_label,
};
use botseat_core::models::HostMachine;
use botseat_core::sha256_hex;
use botseat_db::{EnrollMachineInput, HostMachineGrantsRepo, ISOLATED_FINGERPRINT_PREFIX};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::host_bridge::grants::{GrantAuthRequest, HostMachineGrantService};
use crate::host_bridge::relay::RelayForwardRequest;
use crate::host_bridge::screen_stream::ScreenFrameStreamService;
use crate::state::AppState;

/// Assemble all Spec 013 routes under canonical `/api/*` (auto-accessible via `/api/v0/*`).
pub fn router() -> Router<AppState> {
    Router::new()
        // Owner device lifecycle, manual bridge registration & cleanup (`FP-091`)
        .route("/api/machines/enroll", post(enroll_machine))
        .route(
            "/api/machines",
            get(list_machines).post(register_manual_bridge_machine),
        )
        .route(
            "/api/machines/{machine_id}",
            patch(patch_machine).delete(delete_machine),
        )
        .route(
            "/api/machines/{machine_id}/messages",
            get(get_machine_messages_settings).patch(patch_machine_messages_settings),
        )
        .route("/api/machines/cleanup", post(cleanup_machines))
        // Compatibility route aliases under `/api/v0/server-settings/machines*`
        .route(
            "/api/server-settings/machines",
            get(list_machines).post(register_manual_bridge_machine),
        )
        .route(
            "/api/server-settings/machines/{machine_id}",
            patch(patch_machine).delete(delete_machine),
        )
        .route(
            "/api/server-settings/machines/{machine_id}/messages",
            get(get_machine_messages_settings).patch(patch_machine_messages_settings),
        )
        .route(
            "/api/server-settings/machines/cleanup",
            post(cleanup_machines),
        )
        // `SendIMessage` approval card mutations (`FP-093`)
        .route(
            "/api/channel-messages/{message_id}/imessage-send",
            post(crate::host_bridge::messages_send::post_mutate_imessage_send),
        )
        // Pure outbound machine relay channel (`FP-091`, device credential auth)
        .route("/api/machines/channel/connect", post(channel_connect))
        .route("/api/machines/channel/disconnect", post(channel_disconnect))
        .route("/api/machines/channel/heartbeat", post(channel_heartbeat))
        .route("/api/machines/channel/poll", post(channel_poll))
        .route(
            "/api/machines/channel/requests/{req_id}/body",
            get(channel_claim_body),
        )
        .route(
            "/api/machines/channel/requests/{req_id}/response",
            post(channel_submit_response).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/api/machines/channel/requests/{req_id}/failure",
            post(channel_submit_failure),
        )
        // Browser network deployment identity (`FP-092`)
        .route(
            "/api/machines/channel/browser-network-identity",
            get(channel_browser_network_identity),
        )
        // Machine-channel streaming file transfer (`FP-098`, device credential auth)
        .route(
            "/api/machines/channel/file-transfer/{transfer_id}",
            put(channel_upload_file_transfer)
                .get(channel_download_file_transfer)
                .layer(DefaultBodyLimit::disable()),
        )
        // Screen frame stream publisher & viewer WebSockets (`FP-090`)
        .route(
            "/api/machines/channel/screen-stream",
            get(ws_machine_screen_stream_publish),
        )
        .route(
            "/api/machines/{machine_id}/screen-stream",
            get(ws_viewer_screen_stream),
        )
        // Host action remote approval (`approval_requests(kind = 'host_action')`)
        .route(
            "/api/host-action-approvals",
            get(list_host_action_approvals).post(create_host_action_approval),
        )
        .route(
            "/api/host-action-approvals/{approval_id}/decide",
            post(decide_host_action_approval),
        )
        // Internal screen selection, frame read, viewer stream, capability bridge (`FP-090`, `FP-095`)
        .route(
            "/api/internal/machines/screen",
            get(internal_select_screen_machine),
        )
        .route(
            "/api/internal/machines/{machine_id}/screen-frame",
            get(internal_get_latest_screen_frame),
        )
        .route(
            "/api/internal/machines/screen-stream",
            get(ws_internal_screen_stream),
        )
        .route(
            "/api/internal/machines/{machine_id}/bridge/v1/capabilities",
            post(internal_bridge_capabilities),
        )
        .route(
            "/api/internal/machines/{machine_id}/bridge/v1/screen/{action}",
            post(internal_bridge_screen_voice),
        )
        // FP-098: Host Shell jobs (`host/jobs`) & 256 MiB streaming file transfer (`CopyToBox`/`CopyFromBox`)
        .route(
            "/api/internal/machines/{machine_id}/host/jobs",
            post(internal_spawn_host_shell_job),
        )
        .route(
            "/api/internal/machines/{machine_id}/host/jobs/{job_id}",
            get(internal_await_host_shell_job).delete(internal_cancel_host_shell_job),
        )
        .route(
            "/api/internal/machines/{machine_id}/bridge/v1/file-transfer",
            post(internal_init_file_transfer),
        )
        .route(
            "/api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}",
            put(internal_upload_file_transfer)
                .get(internal_download_file_transfer)
                .layer(DefaultBodyLimit::disable()),
        )
}

// ---------------------------------------------------------------------------
// Sanitized public device view (NEVER exposes credential_hash / hardware_fingerprint_hash / auth_session_id)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMachinePublicView {
    pub id: Uuid,
    pub machine_id: Uuid,
    pub display_name: String,
    pub label: String,
    pub device_kind: String,
    pub transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bridge_url: Option<String>,
    pub enabled: bool,
    pub online: bool,
    pub connected: bool,
    pub screen: String,
    pub messages: String,
    pub capabilities: Value,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn build_public_machine_view(
    m: &HostMachine,
    online: bool,
    is_enterprise: bool,
) -> HostMachinePublicView {
    let effective_online = if m.transport == "bridge" {
        m.enabled && m.bridge_url.is_some()
    } else {
        online
    };
    let mut caps: HostMachineCapabilities =
        serde_json::from_value(m.capabilities.clone()).unwrap_or_default();
    let screen = if is_enterprise {
        caps.screen = None;
        "unavailable".to_owned()
    } else if m.device_kind != HostDeviceKind::Desktop {
        "unavailable".to_owned()
    } else {
        caps.screen
            .as_ref()
            .map(HostScreenCapability::effective_status)
            .unwrap_or("off")
            .to_owned()
    };

    let messages = if is_enterprise {
        caps.extensions.remove("messages");
        caps.extensions.remove("contacts");
        "unavailable".to_owned()
    } else if m.device_kind != HostDeviceKind::Desktop {
        "unsupported".to_owned()
    } else {
        caps.messages()
            .as_ref()
            .map(HostMessagesCapability::effective_status)
            .unwrap_or("unsupported")
            .to_owned()
    };

    HostMachinePublicView {
        id: m.id,
        machine_id: m.machine_id,
        display_name: m.display_name.clone(),
        label: m.display_name.clone(),
        device_kind: m.device_kind.as_str().to_owned(),
        transport: m.transport.clone(),
        bridge_url: m.bridge_url.clone(),
        enabled: m.enabled,
        online: effective_online,
        connected: effective_online,
        screen,
        messages,
        capabilities: serde_json::to_value(&caps).unwrap_or_else(|_| json!({})),
        last_seen_at: m.last_seen_at,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

/// Forward a whitelisted host-bridge request to either an outbound-relay host or a manual HTTP
/// `bridge_url` host (`transport = "bridge"`).
pub async fn forward_to_host_machine(
    state: &AppState,
    machine: &HostMachine,
    req: RelayForwardRequest,
) -> ApiResult<crate::host_bridge::relay::RelayForwardResponse> {
    if machine.transport == "bridge"
        && let Some(ref bridge_url) = machine.bridge_url
    {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(req.timeout)
            .build()
            .map_err(|e| ApiError::unavailable("bridge_http_init", e.to_string()))?;
        let target_url = format!("{}{}", bridge_url.trim_end_matches('/'), req.path);
        let method = reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|_| {
            ApiError::bad_request("invalid_method", "Unsupported HTTP method for bridge")
        })?;
        let mut builder = client.request(method, &target_url);
        if let Some(tok) = state.config.control_token.as_deref()
            && !tok.trim().is_empty()
        {
            builder = builder.bearer_auth(tok.trim());
        }
        for (k, v) in &req.headers {
            if k.eq_ignore_ascii_case("content-type") {
                builder = builder.header(header::CONTENT_TYPE, v);
            }
        }
        if !req.body.is_empty() {
            builder = builder.body(req.body);
        }
        let resp = builder.send().await.map_err(|e| {
            ApiError::conflict(
                "machine_disconnected",
                format!("Manual host bridge request failed: {e}"),
            )
        })?;
        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let body = resp.bytes().await.map_err(|e| {
            ApiError::conflict(
                "machine_disconnected",
                format!("Failed reading manual host bridge response: {e}"),
            )
        })?;
        return Ok(crate::host_bridge::relay::RelayForwardResponse {
            status,
            content_type,
            body,
        });
    }

    state
        .host_bridge
        .relay
        .forward_request(machine.machine_id, req)
        .await
        .map_err(ApiError::from)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterManualBridgeRequest {
    pub bridge_url: String,
    #[serde(default)]
    pub label: Option<String>,
}

/// `POST /api/v0/machines` & `POST /api/v0/server-settings/machines` — register a manual HTTP/HTTPS
/// host bridge origin (`transport = 'bridge'`, `bridge_url = origin`).
pub async fn register_manual_bridge_machine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<RegisterManualBridgeRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise()
        && !HostMachineGrantService::is_enterprise_host_machine_allowed(&state.pool, true).await?
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Enterprise host-machine policy is disabled",
        ));
    }

    let raw_url = req.bridge_url.trim();
    if raw_url.is_empty() {
        return Err(ApiError::bad_request(
            "machine_url_required",
            "Enter the computer's bridge URL",
        ));
    }
    let parsed = reqwest::Url::parse(raw_url).map_err(|_| {
        ApiError::bad_request("machine_url_invalid", "Use an HTTP or HTTPS bridge URL")
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.path() != "/" && !parsed.path().is_empty())
    {
        return Err(ApiError::bad_request(
            "machine_url_invalid",
            "Use an HTTP or HTTPS origin without credentials, paths or query parameters",
        ));
    }
    let host = parsed.host_str().ok_or_else(|| {
        ApiError::bad_request("machine_url_invalid", "Bridge URL must include a hostname")
    })?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| ApiError::unavailable("bridge_http_init", e.to_string()))?;

    let mut probe_req = client
        .post(format!("{origin}/v1/machines"))
        .header(header::CONTENT_TYPE, "application/json")
        .body("{}");
    if let Some(tok) = state.config.control_token.as_deref()
        && !tok.trim().is_empty()
    {
        probe_req = probe_req.bearer_auth(tok.trim());
    }

    let (probed_machine_id, probed_label) = match probe_req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let body: Value = resp.json().await.map_err(|_| {
                ApiError::conflict(
                    "machine_identity_invalid",
                    "The bridge returned an invalid machine identity payload",
                )
            })?;
            let list = body["machines"].as_array().ok_or_else(|| {
                ApiError::conflict(
                    "machine_identity_invalid",
                    "The endpoint must identify one physical computer",
                )
            })?;
            if list.len() != 1 {
                return Err(ApiError::conflict(
                    "machine_identity_invalid",
                    "The endpoint must identify one physical computer",
                ));
            }
            let item = &list[0];
            let mid = item["machineId"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .unwrap_or_else(|| {
                    let fp = sha256_hex(format!("botseat-bridge:{origin}").as_bytes());
                    botseat_core::host_bridge::derive_machine_id_v5(&fp)
                        .unwrap_or_else(|_| botseat_core::new_uuid_v7())
                });
            let lbl = item["label"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    req.label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| host.to_owned());
            (mid, lbl)
        }
        Ok(resp) if resp.status() == StatusCode::NOT_FOUND => {
            // Fallback to `GET /health` for bridges exposing only the minimal health route
            let health_resp = client
                .get(format!("{origin}/health"))
                .send()
                .await
                .map_err(|_| {
                    ApiError::conflict(
                        "machine_unavailable",
                        "Could not reach the computer bridge address. Open its desktop app and check the address.",
                    )
                })?;
            if !health_resp.status().is_success() {
                return Err(ApiError::conflict(
                    "machine_unavailable",
                    "The computer did not accept the bridge probe. Check the bridge address and token.",
                ));
            }
            let fp = sha256_hex(format!("botseat-bridge:{origin}").as_bytes());
            let mid = botseat_core::host_bridge::derive_machine_id_v5(&fp)
                .unwrap_or_else(|_| botseat_core::new_uuid_v7());
            let lbl = req
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| host.to_owned());
            (mid, lbl)
        }
        Ok(_) | Err(_) => {
            return Err(ApiError::conflict(
                "machine_unavailable",
                "The computer did not accept the deployment bridge token. Open its desktop app and check the address.",
            ));
        }
    };

    let label = validate_machine_label(&probed_label)?;
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    if let Some(existing) = repo
        .get_host_machine_by_machine_id(probed_machine_id)
        .await?
    {
        if existing.owner_user_id != auth.user_id
            || existing.transport == "relay"
            || existing.bridge_url.as_deref() != Some(origin.as_str())
        {
            return Err(ApiError::conflict(
                "machine_identity_conflict",
                "This computer ID already belongs to another connection",
            ));
        }
    }

    let now = Utc::now();
    let cred_hash = sha256_hex(generate_machine_credential()?.as_bytes());
    let fp_hash = format!("{ISOLATED_FINGERPRINT_PREFIX}bridge:{probed_machine_id}");
    let saved = repo
        .upsert_host_machine(&HostMachine {
            id: botseat_core::new_uuid_v7(),
            owner_user_id: auth.user_id.clone(),
            machine_id: probed_machine_id,
            device_kind: HostDeviceKind::Desktop,
            hardware_fingerprint_hash: fp_hash,
            display_name: label,
            transport: "bridge".to_owned(),
            bridge_url: Some(origin),
            credential_hash: cred_hash,
            auth_session_id: auth.session_id.clone(),
            enabled: true,
            capabilities: json!({}),
            last_seen_at: Some(now),
            created_at: now,
            updated_at: now,
        })
        .await?;

    let view = build_public_machine_view(&saved, true, state.config.is_enterprise());
    Ok(Json(
        serde_json::to_value(&view).unwrap_or_else(|_| json!({})),
    ))
}

// ---------------------------------------------------------------------------
// Owner device enrollment, listing, enable/disable, deletion & one-click cleanup (`FP-091`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollMachineRequest {
    pub machine_id: Uuid,
    pub label: String,
    #[serde(default = "default_device_kind")]
    pub device_kind: String,
    #[serde(default)]
    pub hardware_fingerprint: Option<String>,
}

fn default_device_kind() -> String {
    "desktop".to_owned()
}

/// `POST /api/v0/machines/enroll`
pub async fn enroll_machine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<EnrollMachineRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise()
        && !HostMachineGrantService::is_enterprise_host_machine_allowed(&state.pool, true).await?
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Enterprise host-machine policy is disabled",
        ));
    }

    let label = validate_machine_label(&req.label)?;
    let device_kind: HostDeviceKind = req.device_kind.trim().parse().map_err(|_| {
        ApiError::bad_request(
            "machine_identity_invalid",
            "deviceKind must be 'desktop' or 'mobile'",
        )
    })?;

    let (fp_hash, has_real_fp) = match req.hardware_fingerprint.as_deref() {
        Some(fp) => {
            validate_hardware_fingerprint(fp)?;
            (sha256_hex(fp.as_bytes()), true)
        }
        None => (
            format!("{ISOLATED_FINGERPRINT_PREFIX}{}", req.machine_id),
            false,
        ),
    };

    let raw_credential = generate_machine_credential()?;
    let credential_hash = sha256_hex(raw_credential.as_bytes());

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let outcome = repo
        .enroll_with_fingerprint_dedup(&EnrollMachineInput {
            owner_user_id: auth.user_id.clone(),
            machine_id: req.machine_id,
            device_kind,
            hardware_fingerprint_hash: fp_hash,
            has_real_fingerprint: has_real_fp,
            display_name: label,
            transport: "relay".to_owned(),
            bridge_url: None,
            credential_hash,
            auth_session_id: auth.session_id.clone(),
            capabilities: json!({}),
        })
        .await?;

    // Disconnect current & all merged duplicate connections immediately!
    let mut to_disconnect = vec![outcome.machine.machine_id];
    to_disconnect.extend_from_slice(&outcome.merged_machine_ids);
    state
        .host_bridge
        .cascade_revoke_machines(&to_disconnect, "re_enrolled")
        .await;

    Ok(Json(json!({
        "id": outcome.machine.id,
        "machineId": outcome.machine.machine_id,
        "credential": raw_credential,
        "deviceKind": outcome.machine.device_kind.as_str(),
        "mergedMachineIds": outcome.merged_machine_ids,
    })))
}

/// `GET /api/v0/machines`
pub async fn list_machines(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machines = repo.list_host_machines(&auth.user_id).await?;
    let online_set = state.host_bridge.relay.online_machine_ids().await;
    let is_ent = state.config.is_enterprise();
    let views: Vec<HostMachinePublicView> = machines
        .iter()
        .map(|m| build_public_machine_view(m, online_set.contains(&m.machine_id), is_ent))
        .collect();
    Ok(Json(json!({ "machines": views })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchMachineRequest {
    pub enabled: bool,
}

/// `PATCH /api/v0/machines/{machine_id}`
pub async fn patch_machine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(machine_id): Path<Uuid>,
    Json(req): Json<PatchMachineRequest>,
) -> ApiResult<Json<Value>> {
    let rotated = if !req.enabled {
        Some(sha256_hex(generate_machine_credential()?.as_bytes()))
    } else {
        None
    };
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let updated = repo
        .set_machine_enabled(machine_id, &auth.user_id, req.enabled, rotated.as_deref())
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    if !req.enabled {
        state
            .host_bridge
            .cascade_revoke_machine(updated.machine_id, "machine_disabled")
            .await;
        HostMachineGrantService::record_audit_event(
            &state.pool,
            "env.host_machine_disabled",
            Some(updated.machine_id.to_string()),
            json!({
                "machineId": updated.machine_id,
                "ownerUserId": auth.user_id,
            }),
        )
        .await;
    }

    Ok(Json(json!({
        "updated": true,
        "machineId": updated.machine_id,
        "enabled": updated.enabled,
    })))
}

/// `DELETE /api/v0/machines/{machine_id}`
pub async fn delete_machine(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(machine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let deleted = repo
        .delete_host_machine(machine_id, &auth.user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    state
        .host_bridge
        .cascade_revoke_machine(deleted.machine_id, "machine_deleted")
        .await;

    Ok(Json(json!({
        "removed": true,
        "machineId": deleted.machine_id,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupMachinesRequest {
    #[serde(default = "default_cleanup_mode")]
    pub mode: String,
    #[serde(default)]
    pub exclude_machine_id: Option<Uuid>,
}

fn default_cleanup_mode() -> String {
    "offline".to_owned()
}

/// `POST /api/v0/machines/cleanup`
pub async fn cleanup_machines(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CleanupMachinesRequest>,
) -> ApiResult<Json<Value>> {
    let mode = MachineCleanupMode::parse(&req.mode)?;
    let online_set = state.host_bridge.relay.online_machine_ids().await;
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let out = repo
        .cleanup_machines(&auth.user_id, mode, &online_set, req.exclude_machine_id)
        .await?;
    Ok(Json(json!({
        "removedCount": out.removed_machine_ids.len(),
        "removedMachineIds": out.removed_machine_ids,
    })))
}

// ---------------------------------------------------------------------------
// Machine Channel Credential Authentication + Pure Outbound Relay Endpoints
// ---------------------------------------------------------------------------

/// Authenticate device channel requests via:
/// - `Authorization: Bearer <machine_credential>` (SHA-256 CT match vs `host_machines.credential_hash`)
/// - `x-botseat-machine-id: <UUID>`
/// - Optional `x-botseat-connection-id: <UUID>` (required on all routes except `/connect`)
/// - Also verifies `host_machines.enabled == true` and bound `auth_session_id` is still live!
pub async fn authenticate_machine_channel(
    state: &AppState,
    headers: &HeaderMap,
    require_connection_id: bool,
) -> ApiResult<(HostMachine, Option<Uuid>)> {
    if state.config.is_enterprise()
        && !HostMachineGrantService::is_enterprise_host_machine_allowed(&state.pool, true).await?
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Enterprise host-machine policy is disabled",
        ));
    }

    let raw_cred = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::unauthorized("machine_unauthorized", "Missing machine bearer credential")
        })?;

    let mid_str = headers
        .get("x-botseat-machine-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .ok_or_else(|| {
            ApiError::unauthorized(
                "machine_unauthorized",
                "Missing x-botseat-machine-id header",
            )
        })?;
    let machine_id = Uuid::parse_str(mid_str).map_err(|_| {
        ApiError::unauthorized("machine_unauthorized", "Invalid x-botseat-machine-id UUID")
    })?;

    let conn_id = match headers
        .get("x-botseat-connection-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(Uuid::parse_str(s).map_err(|_| {
            ApiError::unauthorized(
                "machine_unauthorized",
                "Invalid x-botseat-connection-id UUID",
            )
        })?),
        None if require_connection_id => {
            return Err(ApiError::unauthorized(
                "machine_unauthorized",
                "Missing x-botseat-connection-id header",
            ));
        }
        None => None,
    };

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_machine_id(machine_id)
        .await?
        .ok_or_else(|| {
            ApiError::unauthorized("machine_unauthorized", "Host machine not registered")
        })?;

    if !machine.enabled {
        return Err(ApiError::forbidden(
            "machine_disabled",
            "Host machine is disabled",
        ));
    }

    let computed_hash = sha256_hex(raw_cred.as_bytes());
    let hash_matches: bool = computed_hash
        .as_bytes()
        .ct_eq(machine.credential_hash.as_bytes())
        .into();
    if !hash_matches {
        return Err(ApiError::unauthorized(
            "machine_unauthorized",
            "Invalid host machine credential",
        ));
    }

    // Verify bound owner login session has not been revoked or expired
    if let Some(ref sid) = machine.auth_session_id {
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = $1 AND revoked_at IS NULL AND expires_at > now())",
        )
        .bind(sid)
        .fetch_one(&state.pool)
        .await?;
        if !live {
            return Err(ApiError::unauthorized(
                "machine_unauthorized",
                "Bound owner session is revoked or expired",
            ));
        }
    }

    if let Some(cid) = conn_id
        && require_connection_id
        && !state
            .host_bridge
            .relay
            .verify_connection(machine.machine_id, cid)
            .await
    {
        return Err(ApiError::unauthorized(
            "machine_unauthorized",
            "Machine relay connectionId is invalid or disconnected",
        ));
    }

    Ok((machine, conn_id))
}

/// `POST /api/v0/machines/channel/connect`
pub async fn channel_connect(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (machine, _) = authenticate_machine_channel(&state, &headers, false).await?;
    let conn_id = state.host_bridge.relay.connect(machine.machine_id).await;
    let _ = HostMachineGrantsRepo::new(state.pool.clone())
        .update_machine_heartbeat(machine.machine_id, None, None)
        .await;
    Ok(Json(json!({ "connectionId": conn_id })))
}

/// `POST /api/v0/machines/channel/disconnect`
pub async fn channel_disconnect(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let (machine, _) = authenticate_machine_channel(&state, &headers, true).await?;
    state
        .host_bridge
        .cascade_revoke_machine(machine.machine_id, "disposed")
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenHeartbeatInput {
    pub enabled: bool,
    #[serde(default)]
    pub screen_recording: bool,
    #[serde(default)]
    pub accessibility: bool,
    #[serde(default)]
    pub routes_ready: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelHeartbeatRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub screen: Option<ScreenHeartbeatInput>,
    #[serde(default)]
    pub messages: Option<HostMessagesCapability>,
}

/// `POST /api/v0/machines/channel/heartbeat`
pub async fn channel_heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChannelHeartbeatRequest>,
) -> ApiResult<StatusCode> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    state
        .host_bridge
        .relay
        .touch_activity(machine.machine_id, conn_id)
        .await;

    let (updated_caps, messages_toggled) = build_updated_capabilities(
        &machine,
        req.screen.as_ref(),
        req.messages.as_ref(),
        state.config.is_enterprise(),
    );

    if !state.config.is_enterprise()
        && let Some(ref scr) = req.screen
        && !scr.enabled
    {
        state
            .host_bridge
            .notify_screen_revoked(machine.machine_id, "screen_off");
        state
            .host_bridge
            .screen_stream
            .revoke_machine(machine.machine_id, "screen_off")
            .await;
    }

    let label_ref = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let _ = repo
        .update_machine_heartbeat(machine.machine_id, label_ref, updated_caps.as_ref())
        .await;
    if messages_toggled {
        let _ = repo.clear_messages_send_rules(machine.machine_id).await;
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPollRequest {
    #[serde(default)]
    pub active: Vec<Uuid>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub screen: Option<ScreenHeartbeatInput>,
    #[serde(default)]
    pub messages: Option<HostMessagesCapability>,
    /// Optional bounded timeout override in ms (`100..=20_000`) for responsive clients/tests.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// `POST /api/v0/machines/channel/poll`
pub async fn channel_poll(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChannelPollRequest>,
) -> ApiResult<Json<Value>> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let cid = conn_id.expect("required");

    let (updated_caps, messages_toggled) = build_updated_capabilities(
        &machine,
        req.screen.as_ref(),
        req.messages.as_ref(),
        state.config.is_enterprise(),
    );
    if !state.config.is_enterprise()
        && let Some(ref scr) = req.screen
        && !scr.enabled
    {
        state
            .host_bridge
            .notify_screen_revoked(machine.machine_id, "screen_off");
        state
            .host_bridge
            .screen_stream
            .revoke_machine(machine.machine_id, "screen_off")
            .await;
    }
    let label_ref = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if label_ref.is_some() || updated_caps.is_some() {
        let repo = HostMachineGrantsRepo::new(state.pool.clone());
        let _ = repo
            .update_machine_heartbeat(machine.machine_id, label_ref, updated_caps.as_ref())
            .await;
        if messages_toggled {
            let _ = repo.clear_messages_send_rules(machine.machine_id).await;
        }
    }

    let override_timeout = req
        .timeout_ms
        .map(|ms| Duration::from_millis(ms.clamp(50, 20_000)));
    let batch = state
        .host_bridge
        .relay
        .poll(machine.machine_id, cid, override_timeout)
        .await?;
    Ok(Json(
        serde_json::to_value(batch).unwrap_or_else(|_| json!({})),
    ))
}

/// `GET /api/v0/machines/channel/requests/{req_id}/body`
pub async fn channel_claim_body(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(req_id): Path<Uuid>,
) -> ApiResult<Response> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let bytes = state
        .host_bridge
        .relay
        .claim_request_body(machine.machine_id, conn_id.expect("required"), req_id)
        .await?;
    Ok((StatusCode::OK, bytes).into_response())
}

/// `POST /api/v0/machines/channel/requests/{req_id}/response`
pub async fn channel_submit_response(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(req_id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let status = headers
        .get("x-botseat-status")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(200);
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();

    state
        .host_bridge
        .relay
        .submit_response(
            machine.machine_id,
            conn_id.expect("required"),
            req_id,
            status,
            content_type,
            body,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, Default)]
pub struct ChannelFailureRequest {
    #[serde(default)]
    pub error: String,
}

/// `POST /api/v0/machines/channel/requests/{req_id}/failure`
pub async fn channel_submit_failure(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(req_id): Path<Uuid>,
    body: Option<Json<ChannelFailureRequest>>,
) -> ApiResult<StatusCode> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let reason = body.map(|Json(b)| b.error).unwrap_or_default();
    state
        .host_bridge
        .relay
        .submit_failure(
            machine.machine_id,
            conn_id.expect("required"),
            req_id,
            reason,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v0/machines/channel/browser-network-identity`
pub async fn channel_browser_network_identity(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    state
        .host_bridge
        .relay
        .touch_activity(machine.machine_id, conn_id)
        .await;
    let (_, _, dep_id) = state
        .host_bridge
        .browser_network
        .ensure_settings(&state.pool)
        .await?;
    Ok(Json(json!({ "deploymentId": dep_id })))
}

// ---------------------------------------------------------------------------
// Screen Frame Stream WebSockets (`FP-090`, `botseat-screen-stream-v1`)
// ---------------------------------------------------------------------------

/// `GET /api/v0/machines/channel/screen-stream` (Publisher WS, no Origin, personal space only).
pub async fn ws_machine_screen_stream_publish(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }
    if headers.contains_key(header::ORIGIN) {
        return Err(ApiError::forbidden(
            "screen_origin_forbidden",
            "Publisher screen-stream WebSocket must not send an Origin header",
        ));
    }
    let (machine, _conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    let caps: HostMachineCapabilities =
        serde_json::from_value(machine.capabilities.clone()).unwrap_or_default();
    if caps.screen.as_ref().is_some_and(|s| !s.enabled) {
        return Err(ApiError::conflict(
            "screen_off",
            "Screen control switch is off on this host machine",
        ));
    }

    let pub_cancel = state
        .host_bridge
        .screen_stream
        .register_publisher(machine.machine_id)
        .await?;
    let mid = machine.machine_id;
    let st = state.clone();

    Ok(ws
        .protocols([SCREEN_STREAM_PROTOCOL])
        .on_upgrade(move |socket| run_screen_publisher_ws(st, mid, pub_cancel, socket)))
}

async fn run_screen_publisher_ws(
    state: AppState,
    machine_id: Uuid,
    cancel: tokio_util::sync::CancellationToken,
    mut socket: WebSocket,
) {
    let mut recheck = tokio::time::interval(Duration::from_secs(10));
    recheck.tick().await;

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = socket.close().await;
                break;
            }
            _ = recheck.tick() => {
                let still_online = state.host_bridge.relay.is_online(machine_id).await;
                if !still_online {
                    let _ = socket.close().await;
                    break;
                }
            }
            msg_opt = socket.recv() => {
                let Some(Ok(msg)) = msg_opt else { break };
                match msg {
                    WsMessage::Text(txt) => {
                        if let Ok(parsed) = serde_json::from_str::<ScreenStreamMessage>(&txt) {
                            let _ = state
                                .host_bridge
                                .screen_stream
                                .publish_message(machine_id, parsed)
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
        .screen_stream
        .revoke_machine(machine_id, "disposed")
        .await;
}

/// `GET /api/v0/machines/{machine_id}/screen-stream` (Viewer WS, CSWSH Origin check + 10s re-verify).
pub async fn ws_viewer_screen_stream(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    connect_info: Option<Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Path(machine_id): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }

    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let peer_ip = connect_info.map(|Extension(ci)| ci.0.ip());
    let effective = crate::auth_request::resolve_request_origin(&headers, peer_ip, &state.config);
    let (expected_scheme, effective_host): (&str, Option<String>) = if let Some(eff) =
        effective.as_deref()
        && let Some((scheme, rest)) = eff.split_once("://")
    {
        (scheme, Some(rest.to_owned()))
    } else {
        (
            if state.config.cookie_secure {
                "https"
            } else {
                "http"
            },
            headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        )
    };
    ScreenFrameStreamService::validate_viewer_origin(
        origin,
        effective_host.as_deref(),
        expected_scheme,
        &state.config.trusted_origins,
    )?;

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this host machine",
        ));
    }

    let (viewer_id, rx, queued_bytes, cancel) = state
        .host_bridge
        .screen_stream
        .subscribe_viewer(machine.machine_id)
        .await?;
    let st = state.clone();
    let mid = machine.machine_id;
    let session_id = auth.session_id.clone();

    Ok(ws
        .protocols([SCREEN_STREAM_PROTOCOL])
        .on_upgrade(move |socket| {
            run_screen_viewer_ws(
                st,
                mid,
                viewer_id,
                session_id,
                rx,
                queued_bytes,
                cancel,
                socket,
            )
        }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalScreenStreamQuery {
    pub machine_id: Uuid,
}

/// `GET /api/internal/machines/screen-stream?machineId=<UUID>` (Internal viewer WS).
pub async fn ws_internal_screen_stream(
    State(state): State<AppState>,
    Query(q): Query<InternalScreenStreamQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }
    let (viewer_id, rx, queued_bytes, cancel) = state
        .host_bridge
        .screen_stream
        .subscribe_viewer(q.machine_id)
        .await?;
    let st = state.clone();
    let mid = q.machine_id;
    Ok(ws
        .protocols([SCREEN_STREAM_PROTOCOL])
        .on_upgrade(move |socket| {
            run_screen_viewer_ws(st, mid, viewer_id, None, rx, queued_bytes, cancel, socket)
        }))
}

#[allow(clippy::too_many_arguments)]
async fn run_screen_viewer_ws(
    state: AppState,
    machine_id: Uuid,
    viewer_id: Uuid,
    session_id: Option<String>,
    mut rx: tokio::sync::mpsc::Receiver<String>,
    queued_bytes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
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
                if let Some(ref sid) = session_id {
                    let ok: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = $1 AND revoked_at IS NULL AND expires_at > now())",
                    )
                    .bind(sid)
                    .fetch_one(&state.pool)
                    .await
                    .unwrap_or(false);
                    if !ok {
                        let _ = sink.send(WsMessage::Close(None)).await;
                        break;
                    }
                }
            }
            maybe_msg = rx.recv() => {
                let Some(payload) = maybe_msg else { break };
                let len = payload.len();
                queued_bytes.fetch_sub(len.min(queued_bytes.load(Ordering::Relaxed)), Ordering::Relaxed);
                if sink.send(WsMessage::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            client_in = reader.next() => {
                match client_in {
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    state
        .host_bridge
        .screen_stream
        .unsubscribe_viewer(machine_id, viewer_id)
        .await;
}

/// `GET /api/internal/machines/{machine_id}/screen-frame`
pub async fn internal_get_latest_screen_frame(
    State(state): State<AppState>,
    Path(machine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }
    let frame = state
        .host_bridge
        .screen_stream
        .latest_frame(machine_id)
        .await
        .ok_or_else(|| {
            ApiError::not_found(
                "screen_frame_unavailable",
                "No live screen frame cached in memory for this host machine",
            )
        })?;
    Ok(Json(
        serde_json::to_value(frame).unwrap_or_else(|_| json!({})),
    ))
}

// ---------------------------------------------------------------------------
// Internal Screen Machine Selection, Observe (`ListMachines`), Bridge & Voice (`FP-090`, `FP-095`, `FP-098`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserveMachinesQuery {
    #[serde(default)]
    pub owner_user_id: Option<String>,
    #[serde(default)]
    pub scope_type: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
}

/// `GET /api/internal/machines/observe` — backs `ListMachines` (`FP-098`).
/// Never exposes credential hashes, hardware fingerprints, or session IDs.
pub async fn get_internal_machines_observe(
    State(state): State<AppState>,
    Query(q): Query<ObserveMachinesQuery>,
) -> ApiResult<Json<Value>> {
    let owner_uid = q
        .owner_user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_request",
                "ownerUserId query parameter is required to observe host machines",
            )
        })?;
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machines = repo.list_host_machines(owner_uid).await?;
    let online_set = state.host_bridge.relay.online_machine_ids().await;
    let is_ent = state.config.is_enterprise();

    let mut items = Vec::with_capacity(machines.len());
    for m in machines {
        let grants = repo.list_active_grants_for_machine(m.id).await?;
        let matching = |pred: &dyn Fn(&botseat_core::models::HostMachineGrant) -> bool| -> bool {
            let scoped: Vec<_> = grants
                .iter()
                .filter(|g| {
                    q.scope_type.as_deref().is_none_or(|st| g.scope_type == st)
                        && q.scope_id.as_deref().is_none_or(|sid| g.scope_id == sid)
                })
                .collect();
            if is_ent {
                scoped.iter().any(|g| pred(g))
            } else if scoped.is_empty() {
                m.enabled
            } else {
                scoped.iter().any(|g| pred(g))
            }
        };

        let pub_view = build_public_machine_view(&m, online_set.contains(&m.machine_id), is_ent);
        items.push(HostMachineObserveItem {
            id: m.id,
            machine_id: m.machine_id,
            display_name: m.display_name,
            device_kind: m.device_kind.as_str().to_owned(),
            enabled: m.enabled,
            online: pub_view.online,
            screen: pub_view.screen,
            allow_host_shell: matching(&|g| g.allow_host_shell),
            allow_file_transfer: matching(&|g| g.allow_file_transfer),
            allow_browser_egress: matching(&|g| g.allow_browser_egress),
        });
    }

    Ok(Json(json!({ "machines": items })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectScreenMachineQuery {
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub channel_id: Option<Uuid>,
    #[serde(default)]
    pub machine_id: Option<Uuid>,
    #[serde(default)]
    pub preferred_machine_id: Option<Uuid>,
    #[serde(default)]
    pub owner_user_id: Option<String>,
}

/// `GET /api/internal/machines/screen` — deterministic host screen routing (`requirements.md` 7.3):
/// 1. Enterprise space -> `403 screen_space_unsupported`
/// 2. Explicit `machineId` -> validate desktop, enabled, online, screen != off
/// 3. Preferred source device (`preferredMachineId`) -> must be online & enabled (NEVER silently drift!)
/// 4. Unique online ready/needs_permission desktop machine -> select; >1 -> `409 screen_machine_ambiguous`
pub async fn internal_select_screen_machine(
    State(state): State<AppState>,
    Query(q): Query<SelectScreenMachineQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }

    let owner_uid = if let Some(uid) = q
        .owner_user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        uid.to_owned()
    } else if let Some(bot_id) = q.bot_id {
        sqlx::query_scalar::<_, String>("SELECT owner_user_id FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?
    } else {
        return Err(ApiError::bad_request(
            "invalid_request",
            "ownerUserId or botId is required to select a host screen machine",
        ));
    };

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machines = repo.list_host_machines(&owner_uid).await?;
    let online_set = state.host_bridge.relay.online_machine_ids().await;
    let views: Vec<HostMachinePublicView> = machines
        .iter()
        .map(|m| build_public_machine_view(m, online_set.contains(&m.machine_id), false))
        .collect();

    let validate_target = |target_id: Uuid| -> Result<&HostMachinePublicView, ApiError> {
        let Some(v) = views
            .iter()
            .find(|v| v.machine_id == target_id || v.id == target_id)
        else {
            return Err(
                ApiError::not_found("screen_machine_unknown", "Target machine not found")
                    .with_details(json!({ "machines": views })),
            );
        };
        if !v.enabled {
            return Err(ApiError::conflict(
                "screen_machine_disabled",
                "Target machine is disabled",
            )
            .with_details(json!({ "machines": views })));
        }
        if !v.online {
            return Err(ApiError::conflict(
                "screen_machine_offline",
                "Target machine is offline; will not silently drift to another device",
            )
            .with_details(json!({ "machines": views })));
        }
        if v.device_kind != "desktop" {
            return Err(ApiError::conflict(
                "screen_machine_unsupported",
                "Only desktop machines support HostScreen",
            )
            .with_details(json!({ "machines": views })));
        }
        if v.screen == "off" || v.screen == "unavailable" {
            return Err(ApiError::conflict(
                "screen_machine_off",
                "Screen control is switched off on the target machine",
            )
            .with_details(json!({ "machines": views })));
        }
        Ok(v)
    };

    if let Some(explicit) = q.machine_id {
        let chosen = validate_target(explicit)?;
        return Ok(Json(json!({
            "machineId": chosen.machine_id,
            "label": chosen.display_name,
            "screen": chosen.screen,
        })));
    }

    if let Some(preferred) = q.preferred_machine_id {
        let chosen = validate_target(preferred)?;
        return Ok(Json(json!({
            "machineId": chosen.machine_id,
            "label": chosen.display_name,
            "screen": chosen.screen,
        })));
    }

    let candidates: Vec<&HostMachinePublicView> = views
        .iter()
        .filter(|v| {
            v.enabled
                && v.online
                && v.device_kind == "desktop"
                && matches!(v.screen.as_str(), "ready" | "needs_permission")
        })
        .collect();

    match candidates.len() {
        0 => Err(ApiError::conflict(
            "screen_machine_offline",
            "No online desktop machine with screen control enabled",
        )
        .with_details(json!({ "machines": views }))),
        1 => {
            let c = candidates[0];
            Ok(Json(json!({
                "machineId": c.machine_id,
                "label": c.display_name,
                "screen": c.screen,
            })))
        }
        _ => Err(ApiError::conflict(
            "screen_machine_ambiguous",
            "Multiple desktop machines are available; specify machineId explicitly",
        )
        .with_details(json!({ "machines": views }))),
    }
}

/// `POST /api/internal/machines/{machine_id}/bridge/v1/capabilities`
pub async fn internal_bridge_capabilities(
    State(state): State<AppState>,
    Path(machine_id): Path<Uuid>,
    Json(payload): Json<Value>,
) -> ApiResult<Response> {
    let tool = payload.get("tool").and_then(|v| v.as_str()).unwrap_or("");
    if tool == "HostScreen" && state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }
    if state.config.is_enterprise()
        && (botseat_core::host_bridge::DESKTOP_MESSAGES_TOOLS.contains(&tool)
            || tool == botseat_core::host_bridge::MESSAGES_SEND_FILES_TOOL)
    {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages and Contacts integration is not available in enterprise spaces.",
        ));
    }

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    let owner_uid = payload
        .get("ownerUserId")
        .and_then(|v| v.as_str())
        .unwrap_or(&machine.owner_user_id);
    let scope_type = payload.get("scopeType").and_then(|v| v.as_str());
    let scope_id = payload.get("scopeId").and_then(|v| v.as_str());

    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: owner_uid,
            scope_type,
            scope_id,
            capability: if tool.is_empty() { None } else { Some(tool) },
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: false,
            enforce_grant: state.config.is_enterprise(),
        },
    )
    .await?;

    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let mut hdrs = HashMap::new();
    hdrs.insert("content-type".to_owned(), "application/json".to_owned());
    let resp = forward_to_host_machine(
        &state,
        &machine,
        RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/capabilities".to_owned(),
            headers: hdrs,
            body: Bytes::from(body),
            timeout: Duration::from_secs(30),
        },
    )
    .await?;

    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::OK);
    let mut out = (status, resp.body).into_response();
    if let Ok(hv) = HeaderValue::from_str(&resp.content_type) {
        out.headers_mut().insert(header::CONTENT_TYPE, hv);
    }
    Ok(out)
}

/// `POST /api/internal/machines/{machine_id}/bridge/v1/screen/{action}` (`voice-session`|`sync-frame`|`ax-list`).
pub async fn internal_bridge_screen_voice(
    State(state): State<AppState>,
    Path((machine_id, action)): Path<(Uuid, String)>,
    Json(payload): Json<Value>,
) -> ApiResult<Response> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "screen_space_unsupported",
            "Screen control of the user's computer is not available in an enterprise space.",
        ));
    }
    if !matches!(action.as_str(), "voice-session" | "sync-frame" | "ax-list") {
        return Err(ApiError::bad_request(
            "invalid_screen_endpoint",
            "Unsupported screen voice action",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let resp = forward_to_host_machine(
        &state,
        &machine,
        RelayForwardRequest {
            method: "POST".to_owned(),
            path: format!("/v1/screen/{action}"),
            headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Bytes::from(body),
            timeout: Duration::from_secs(15),
        },
    )
    .await?;
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::OK);
    Ok((status, resp.body).into_response())
}

// ---------------------------------------------------------------------------
// FP-098: Host Shell Jobs (`host/jobs`) & 256 MiB Streaming File Transfer
// ---------------------------------------------------------------------------

/// `POST /api/internal/machines/{machine_id}/host/jobs`
pub async fn internal_spawn_host_shell_job(
    State(state): State<AppState>,
    Path(machine_id): Path<Uuid>,
    Json(req): Json<HostShellJobRequest>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    // Strictly enforce `allow_host_shell = true`!
    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: &machine.owner_user_id,
            scope_type: Some(&req.scope_type),
            scope_id: Some(&req.scope_id),
            capability: Some("host_shell"),
            require_browser_egress: false,
            require_host_shell: true,
            require_file_transfer: false,
            enforce_grant: true,
        },
    )
    .await?;

    let job_id = Uuid::now_v7();
    // Register BEFORE enqueueing on the relay so concurrent revocation cannot miss this job.
    state
        .host_bridge
        .host_jobs
        .register_job(job_id, machine.machine_id, None)
        .await;

    let body_json = json!({
        "jobId": job_id,
        "botId": req.bot_id,
        "scopeType": req.scope_type,
        "scopeId": req.scope_id,
        "command": req.command,
        "cwd": req.cwd,
        "env": req.env,
        "timeoutMs": req.timeout_ms,
    });
    let req_payload = RelayForwardRequest {
        method: "POST".to_owned(),
        path: "/v1/shell".to_owned(),
        headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: Bytes::from(serde_json::to_vec(&body_json).unwrap_or_default()),
        timeout: Duration::from_secs(20),
    };

    let relay_resp = if machine.transport == "bridge" {
        forward_to_host_machine(&state, &machine, req_payload).await?
    } else {
        let (relay_req_id, rx) = state
            .host_bridge
            .relay
            .enqueue_request(machine.machine_id, req_payload)
            .await?;

        state
            .host_bridge
            .host_jobs
            .set_job_relay_request_id(job_id, relay_req_id)
            .await;

        match tokio::time::timeout(Duration::from_secs(20), rx).await {
            Ok(Ok(Ok(r))) => r,
            Ok(Ok(Err(e))) => return Err(ApiError::from(e)),
            Ok(Err(_)) => {
                return Err(ApiError::conflict(
                    "machine_disconnected",
                    "Relay dropped before host shell job could start",
                ));
            }
            Err(_) => {
                state
                    .host_bridge
                    .relay
                    .cancel_request(machine.machine_id, relay_req_id)
                    .await;
                return Err(ApiError::unavailable(
                    "machine_request_timeout",
                    "Timed out starting host shell job",
                ));
            }
        }
    };

    if relay_resp.status >= 400 {
        let msg = String::from_utf8_lossy(&relay_resp.body).into_owned();
        return Err(ApiError::custom(
            StatusCode::from_u16(relay_resp.status).unwrap_or(StatusCode::BAD_GATEWAY),
            "host_shell_failed",
            msg,
            false,
        ));
    }

    let parsed: Value = serde_json::from_slice(&relay_resp.body).unwrap_or_else(|_| {
        json!({
            "jobId": job_id,
            "machineId": machine.machine_id,
            "status": "running",
        })
    });
    Ok(Json(parsed))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwaitHostShellQuery {
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

/// `GET /api/internal/machines/{machine_id}/host/jobs/{job_id}?waitMs=...`
pub async fn internal_await_host_shell_job(
    State(state): State<AppState>,
    Path((machine_id, job_id)): Path<(Uuid, Uuid)>,
    Query(q): Query<AwaitHostShellQuery>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    if let Some(tracked) = state.host_bridge.host_jobs.get_job(job_id).await
        && tracked.revoked
    {
        return Ok(Json(
            serde_json::to_value(HostShellJobView {
                job_id,
                machine_id: machine.machine_id,
                status: HostShellJobStatus::Revoked,
                exit_code: None,
                stdout: String::new(),
                stderr: "Host shell job revoked and terminated".to_owned(),
                truncated: false,
            })
            .unwrap_or_else(|_| json!({ "jobId": job_id, "status": "revoked" })),
        ));
    }

    let wait_ms = q.wait_ms.unwrap_or(5_000).min(25_000);
    let resp = forward_to_host_machine(
        &state,
        &machine,
        RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/await-shell".to_owned(),
            headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Bytes::from(
                serde_json::to_vec(&json!({ "jobId": job_id, "waitMs": wait_ms }))
                    .unwrap_or_default(),
            ),
            timeout: Duration::from_millis(wait_ms + 5_000),
        },
    )
    .await?;

    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({}));
    Ok(Json(parsed))
}

/// `DELETE /api/internal/machines/{machine_id}/host/jobs/{job_id}`
pub async fn internal_cancel_host_shell_job(
    State(state): State<AppState>,
    Path((machine_id, job_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    let tracked = state
        .host_bridge
        .host_jobs
        .mark_job_cancelled(machine.machine_id, job_id, false)
        .await
        .ok_or_else(|| ApiError::not_found("host_job_not_found", "Host shell job not found"))?;

    if let Some(rid) = tracked.relay_request_id {
        state
            .host_bridge
            .relay
            .cancel_request(machine.machine_id, rid)
            .await;
    }

    // Also forward explicit kill request if machine is still connected
    let _ = forward_to_host_machine(
        &state,
        &machine,
        RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/await-shell".to_owned(),
            headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Bytes::from(
                serde_json::to_vec(&json!({ "jobId": job_id, "cancel": true })).unwrap_or_default(),
            ),
            timeout: Duration::from_secs(5),
        },
    )
    .await;

    Ok(Json(json!({ "cancelled": true, "jobId": job_id })))
}

/// `POST /api/internal/machines/{machine_id}/bridge/v1/file-transfer`
pub async fn internal_init_file_transfer(
    State(state): State<AppState>,
    Path(machine_id): Path<Uuid>,
    Json(req): Json<FileTransferInitRequest>,
) -> ApiResult<Json<FileTransferInitResponse>> {
    if req.byte_size > MAX_HOST_FILE_TRANSFER_BYTES {
        return Err(ApiError::payload_too_large(
            "file_transfer_too_large",
            format!(
                "File size {} exceeds maximum allowed {} bytes (256 MiB)",
                req.byte_size, MAX_HOST_FILE_TRANSFER_BYTES
            ),
        ));
    }
    req.validate()?;

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    // Strictly enforce `allow_file_transfer = true`!
    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: &machine.owner_user_id,
            scope_type: req.scope_type.as_deref(),
            scope_id: req.scope_id.as_deref(),
            capability: Some("file_transfer"),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: true,
            enforce_grant: true,
        },
    )
    .await?;

    let transfer_id = state
        .host_bridge
        .host_jobs
        .create_transfer(crate::host_bridge::host_jobs::CreateTransferInput {
            machine_id: machine.machine_id,
            direction: req.direction,
            host_path: req.host_path.clone(),
            box_path: req.box_path.clone(),
            declared_bytes: req.byte_size,
            expected_sha256: req.sha256.clone(),
            scope_type: req.scope_type.clone(),
            scope_id: req.scope_id.clone(),
        })
        .await?;

    // For `CopyToBox`, immediately enqueue `/v1/file-transfer` onto the host relay so the host
    // `HostBridgeWorker` streams the file into `/api/machines/channel/file-transfer/{transfer_id}`.
    if req.direction == botseat_core::host_bridge::FileTransferDirection::CopyToBox
        && state.host_bridge.relay.is_online(machine.machine_id).await
    {
        let cmd_body = json!({
            "transferId": transfer_id,
            "direction": "copy_to_box",
            "hostPath": req.host_path,
            "boxPath": req.box_path,
            "byteSize": req.byte_size,
            "sha256": req.sha256,
        });
        if let Ok((relay_req_id, rx)) = state
            .host_bridge
            .relay
            .enqueue_request(
                machine.machine_id,
                RelayForwardRequest {
                    method: "POST".to_owned(),
                    path: "/v1/file-transfer".to_owned(),
                    headers: HashMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: Bytes::from(serde_json::to_vec(&cmd_body).unwrap_or_default()),
                    timeout: Duration::from_secs(60),
                },
            )
            .await
        {
            state
                .host_bridge
                .host_jobs
                .set_transfer_relay_request_id(transfer_id, relay_req_id)
                .await;
            let jobs_tracker = state.host_bridge.host_jobs.clone();
            tokio::spawn(async move {
                match tokio::time::timeout(Duration::from_secs(60), rx).await {
                    Ok(Ok(Ok(resp))) if resp.status < 400 => {}
                    _ => {
                        jobs_tracker.fail_transfer(transfer_id).await;
                    }
                }
            });
        }
    }

    Ok(Json(FileTransferInitResponse {
        transfer_id,
        max_bytes: MAX_HOST_FILE_TRANSFER_BYTES,
    }))
}

/// `PUT /api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}`
/// Streams body directly to private disk staging (zero full-file RAM buffering), enforcing 256 MiB cap.
/// For `CopyFromBox`, once staged and machine is online, dispatches `/v1/file-transfer` over relay so
/// the host `HostBridgeWorker` pulls from `/api/machines/channel/file-transfer/{transfer_id}`.
pub async fn internal_upload_file_transfer(
    State(state): State<AppState>,
    Path((machine_id, transfer_id)): Path<(Uuid, Uuid)>,
    body: Body,
) -> ApiResult<Json<FileTransferCompleteResponse>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    let meta = state
        .host_bridge
        .host_jobs
        .get_transfer_meta(transfer_id)
        .await;

    let stream = body.into_data_stream();
    let res = state
        .host_bridge
        .host_jobs
        .write_transfer_stream(machine.machine_id, transfer_id, stream)
        .await;

    let (byte_size, sha256) = match res {
        Ok(pair) => pair,
        Err(e) if e.code() == "file_transfer_too_large" => {
            return Err(ApiError::payload_too_large(
                "file_transfer_too_large",
                e.message().to_owned(),
            ));
        }
        Err(e) => return Err(ApiError::from(e)),
    };

    if let Some(m) = meta
        && m.direction == botseat_core::host_bridge::FileTransferDirection::CopyFromBox
        && (machine.transport == "bridge"
            || state.host_bridge.relay.is_online(machine.machine_id).await)
    {
        let cmd_body = json!({
            "transferId": transfer_id,
            "direction": "copy_from_box",
            "hostPath": m.host_path,
            "boxPath": m.box_path,
            "byteSize": byte_size,
            "sha256": sha256,
        });
        let ft_req = RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/file-transfer".to_owned(),
            headers: HashMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Bytes::from(serde_json::to_vec(&cmd_body).unwrap_or_default()),
            timeout: Duration::from_secs(60),
        };
        let relay_resp = if machine.transport == "bridge" {
            forward_to_host_machine(&state, &machine, ft_req).await?
        } else {
            let (relay_req_id, rx) = state
                .host_bridge
                .relay
                .enqueue_request(machine.machine_id, ft_req)
                .await?;
            state
                .host_bridge
                .host_jobs
                .set_transfer_relay_request_id(transfer_id, relay_req_id)
                .await;

            match tokio::time::timeout(Duration::from_secs(60), rx).await {
                Ok(Ok(Ok(r))) => r,
                Ok(Ok(Err(e))) => return Err(ApiError::from(e)),
                Ok(Err(_)) => {
                    return Err(ApiError::conflict(
                        "machine_disconnected",
                        "Host disconnected before completing CopyFromBox transfer",
                    ));
                }
                Err(_) => {
                    state
                        .host_bridge
                        .relay
                        .cancel_request(machine.machine_id, relay_req_id)
                        .await;
                    return Err(ApiError::unavailable(
                        "file_transfer_timeout",
                        "Timed out waiting for host to pull CopyFromBox transfer",
                    ));
                }
            }
        };
        if relay_resp.status >= 400 {
            let msg = String::from_utf8_lossy(&relay_resp.body).into_owned();
            return Err(ApiError::custom(
                StatusCode::from_u16(relay_resp.status).unwrap_or(StatusCode::BAD_GATEWAY),
                "file_transfer_host_failed",
                msg,
                false,
            ));
        }
    }

    Ok(Json(FileTransferCompleteResponse {
        transfer_id,
        byte_size,
        sha256,
    }))
}

/// `GET /api/internal/machines/{machine_id}/bridge/v1/file-transfer/{transfer_id}`
/// Streams staged file out with `x-botseat-sha256` header and deletes staging file upon completion.
/// Waits briefly if a `CopyToBox` host upload is still streaming in from `HostBridgeWorker`.
pub async fn internal_download_file_transfer(
    State(state): State<AppState>,
    Path((machine_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;

    let (staging_path, byte_size, sha256) = state
        .host_bridge
        .host_jobs
        .wait_and_take_completed_transfer(machine.machine_id, transfer_id, Duration::from_secs(30))
        .await?;

    stream_staged_file_response(staging_path, byte_size, sha256).await
}

/// `PUT /api/v0/machines/channel/file-transfer/{transfer_id}`
/// Host-authenticated streaming upload endpoint (`CopyToBox`).
/// Enforces machine ownership of the transfer slot AND active `allow_file_transfer` grant.
pub async fn channel_upload_file_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(transfer_id): Path<Uuid>,
    body: Body,
) -> ApiResult<Json<FileTransferCompleteResponse>> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    state
        .host_bridge
        .relay
        .touch_activity(machine.machine_id, conn_id)
        .await;

    let meta = state
        .host_bridge
        .host_jobs
        .get_transfer_meta(transfer_id)
        .await
        .ok_or_else(|| {
            ApiError::not_found("file_transfer_not_found", "File transfer slot not found")
        })?;
    if meta.machine_id != machine.machine_id {
        return Err(ApiError::forbidden(
            "file_transfer_not_allowed",
            "Transfer belongs to a different machine",
        ));
    }

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let enforce_grant =
        state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;

    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: &machine.owner_user_id,
            scope_type: if enforce_grant {
                meta.scope_type.as_deref()
            } else {
                None
            },
            scope_id: if enforce_grant {
                meta.scope_id.as_deref()
            } else {
                None
            },
            capability: Some("file_transfer"),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: true,
            enforce_grant,
        },
    )
    .await?;

    let stream = body.into_data_stream();
    let res = state
        .host_bridge
        .host_jobs
        .write_transfer_stream(machine.machine_id, transfer_id, stream)
        .await;

    match res {
        Ok((byte_size, sha256)) => Ok(Json(FileTransferCompleteResponse {
            transfer_id,
            byte_size,
            sha256,
        })),
        Err(e) if e.code() == "file_transfer_too_large" => Err(ApiError::payload_too_large(
            "file_transfer_too_large",
            e.message().to_owned(),
        )),
        Err(e) => Err(ApiError::from(e)),
    }
}

/// `GET /api/v0/machines/channel/file-transfer/{transfer_id}`
/// Host-authenticated streaming download endpoint (`CopyFromBox`).
/// Enforces machine ownership of the transfer slot AND active `allow_file_transfer` grant.
pub async fn channel_download_file_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(transfer_id): Path<Uuid>,
) -> ApiResult<Response> {
    let (machine, conn_id) = authenticate_machine_channel(&state, &headers, true).await?;
    state
        .host_bridge
        .relay
        .touch_activity(machine.machine_id, conn_id)
        .await;

    let meta = state
        .host_bridge
        .host_jobs
        .get_transfer_meta(transfer_id)
        .await
        .ok_or_else(|| {
            ApiError::not_found("file_transfer_not_found", "File transfer slot not found")
        })?;
    if meta.machine_id != machine.machine_id {
        return Err(ApiError::forbidden(
            "file_transfer_not_allowed",
            "Transfer belongs to a different machine",
        ));
    }

    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let enforce_grant =
        state.config.is_enterprise() || repo.has_any_grant_for_machine(machine.id).await?;

    HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        &machine,
        &GrantAuthRequest {
            owner_user_id: &machine.owner_user_id,
            scope_type: if enforce_grant {
                meta.scope_type.as_deref()
            } else {
                None
            },
            scope_id: if enforce_grant {
                meta.scope_id.as_deref()
            } else {
                None
            },
            capability: Some("file_transfer"),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: true,
            enforce_grant,
        },
    )
    .await?;

    let (staging_path, byte_size, sha256) = state
        .host_bridge
        .host_jobs
        .take_completed_transfer(machine.machine_id, transfer_id)
        .await?;

    stream_staged_file_response(staging_path, byte_size, sha256).await
}

async fn stream_staged_file_response(
    staging_path: std::path::PathBuf,
    byte_size: u64,
    sha256: String,
) -> ApiResult<Response> {
    let file = tokio::fs::File::open(&staging_path).await.map_err(|e| {
        let _ = std::fs::remove_file(&staging_path);
        ApiError::unavailable("file_transfer_io", format!("Open staged file failed: {e}"))
    })?;

    // Unlink file immediately on Unix (fd remains readable until stream completes, guaranteeing zero orphan files!)
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&staging_path);
    }

    let reader_stream = ReaderStream::with_capacity(file, 64 * 1024);
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, byte_size.to_string())
        .body(Body::from_stream(reader_stream))
        .map_err(|e| ApiError::unavailable("file_transfer_io", e.to_string()))?;

    if let Ok(hv) = HeaderValue::from_str(&sha256) {
        resp.headers_mut().insert("x-botseat-sha256", hv);
    }
    Ok(resp)
}

// ---------------------------------------------------------------------------
// `approval_requests(kind = 'host_action')` remote owner confirmation endpoints
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateHostActionApprovalRequest {
    pub machine_id: Uuid,
    pub scope_type: String,
    pub scope_id: String,
    pub capability: String,
    pub target_summary: String,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub source_call_id: Option<String>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// `GET /api/v0/host-action-approvals`
pub async fn list_host_action_approvals(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let approvals = repo.list_host_action_approvals(&auth.user_id).await?;
    Ok(Json(json!({ "approvals": approvals })))
}

/// `POST /api/v0/host-action-approvals`
pub async fn create_host_action_approval(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateHostActionApprovalRequest>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(req.machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Host machine not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this host machine",
        ));
    }

    // Strictly sanitized request_payload (zero secrets/screenshots/typed text)
    let payload = json!({
        "machineId": machine.machine_id,
        "scopeType": req.scope_type,
        "scopeId": req.scope_id,
        "capability": req.capability,
        "targetSummary": req.target_summary,
    });
    let created = repo
        .insert_host_action_approval(
            &auth.user_id,
            req.bot_id,
            req.run_id,
            req.source_call_id.as_deref(),
            &payload,
            req.expires_at,
        )
        .await?;
    Ok(Json(
        serde_json::to_value(created).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideHostActionApprovalRequest {
    pub decision: String, // "approve" | "deny"
    #[serde(default)]
    pub comment: Option<String>,
}

/// `POST /api/v0/host-action-approvals/{approval_id}/decide`
pub async fn decide_host_action_approval(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<DecideHostActionApprovalRequest>,
) -> ApiResult<Json<Value>> {
    let approved = match req.decision.trim().to_ascii_lowercase().as_str() {
        "approve" | "approved" => true,
        "deny" | "denied" | "reject" => false,
        other => {
            return Err(ApiError::bad_request(
                "invalid_approval_decision",
                format!("Unsupported decision '{other}'; expected 'approve' or 'deny'"),
            ));
        }
    };
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let updated = repo
        .decide_host_action_approval(approval_id, &auth.user_id, approved, req.comment.as_deref())
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "approval_not_pending",
                "Host action approval does not exist or has already been decided",
            )
        })?;
    let _ = crate::plugins::drafts_and_bitwarden::enqueue_approval_decision_wake(
        &state.pool,
        crate::plugins::drafts_and_bitwarden::ApprovalWakeContext {
            approval: &updated,
            decision: if approved { "approved" } else { "denied" },
            note: req.comment.as_deref(),
            always_allow: false,
            storage_exec_outcome: None,
            dedupe_key_override: None,
            extra_payload: None,
        },
    )
    .await;
    state.wakeup.notify();
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

// ---------------------------------------------------------------------------
// Per-machine macOS Messages allowlist & auto-send settings (`FP-093`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchMachineMessagesRequest {
    #[serde(default)]
    pub send_without_asking: Option<bool>,
    #[serde(default)]
    pub remove_recipient: Option<String>,
}

/// `GET /api/v0/machines/{machine_id}/messages`
pub async fn get_machine_messages_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(machine_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages settings are not available in enterprise spaces.",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_machine_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Computer not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "machine_owner_forbidden",
            "Computer does not belong to current user",
        ));
    }
    let settings = repo
        .get_messages_settings(machine.machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Computer not found"))?;
    Ok(Json(
        serde_json::to_value(settings).unwrap_or_else(|_| json!({})),
    ))
}

/// `PATCH /api/v0/machines/{machine_id}/messages`
pub async fn patch_machine_messages_settings(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(machine_id): Path<Uuid>,
    Json(req): Json<PatchMachineMessagesRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_messages_forbidden",
            "Personal macOS Messages settings are not available in enterprise spaces.",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_machine_id(machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Computer not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "machine_owner_forbidden",
            "Computer does not belong to current user",
        ));
    }
    let caps: HostMachineCapabilities =
        serde_json::from_value(machine.capabilities.clone()).unwrap_or_default();
    let msg_enabled = caps.messages().is_some_and(|m| m.supported && m.enabled);
    if req.send_without_asking == Some(true) && !msg_enabled {
        return Err(ApiError::conflict(
            "messages_off",
            "Enable Messages on this Mac before changing auto-send rules.",
        ));
    }
    let updated = repo
        .update_messages_settings(
            machine.machine_id,
            req.send_without_asking,
            req.remove_recipient.as_deref(),
        )
        .await?
        .ok_or_else(|| ApiError::not_found("machine_not_found", "Computer not found"))?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn build_updated_capabilities(
    machine: &HostMachine,
    screen_input: Option<&ScreenHeartbeatInput>,
    messages_input: Option<&HostMessagesCapability>,
    is_enterprise: bool,
) -> (Option<Value>, bool) {
    if screen_input.is_none() && messages_input.is_none() {
        return (None, false);
    }
    let mut caps: HostMachineCapabilities =
        serde_json::from_value(machine.capabilities.clone()).unwrap_or_default();
    let mut changed = false;
    let mut messages_toggled = false;

    if let Some(scr) = screen_input
        && !is_enterprise
    {
        caps.screen = Some(HostScreenCapability {
            enabled: scr.enabled,
            permissions: HostScreenPermissions {
                screen_recording: scr.screen_recording,
                accessibility: scr.accessibility,
            },
            routes_ready: scr.routes_ready,
        });
        changed = true;
    }

    if let Some(msg) = messages_input
        && !is_enterprise
    {
        let prev_enabled = caps.messages().map(|m| m.enabled);
        if prev_enabled.is_some_and(|prev| prev != msg.enabled) {
            messages_toggled = true;
        }
        caps.set_messages(msg.clone());
        changed = true;
    }

    if !changed {
        return (None, false);
    }
    (serde_json::to_value(&caps).ok(), messages_toggled)
}

fn generate_machine_credential() -> ApiResult<String> {
    let mut buf = [0u8; 32];
    SystemRandom::new().fill(&mut buf).map_err(|_| {
        ApiError::custom(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Failed to generate cryptographically secure machine credential",
            false,
        )
    })?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}
