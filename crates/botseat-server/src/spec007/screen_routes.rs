//! Screen VNC ticket issuance, WebSocket proxy upgrade, takeover forwarding, and
//! `computer-handoff` card action handler (`FP-051`, `P1-1`).
//!
//! Security invariants:
//! - Strictly verifies `bot.owner_user_id == auth.user_id` (and `computer.owner_user_id == auth.user_id`
//!   when resolving a registered computer) before issuing tickets, taking over, or handling handoffs.
//! - NEVER accepts `upstreamWsUrl` or `viewerPassword` from client HTTP request bodies (zero SSRF).

use std::sync::{Arc, OnceLock};

use axum::Json;
use axum::extract::{Extension, Path, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::ComputerRole;
use botseat_core::event_topics;
use botseat_core::execution_env::BotEnvironmentMode;
use botseat_core::models::NewEvent;
use botseat_core::sandbox::SandboxCapabilitiesMetadata;
use botseat_db::{ComputersRepo, EventLogRepo};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::screen_vnc::{TicketError, VNC_SUBPROTOCOL};
use crate::state::AppState;

static SCREEN_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn screen_http_client() -> &'static reqwest::Client {
    SCREEN_HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .pool_max_idle_per_host(8)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VncTicketRequest {
    #[serde(default)]
    pub control_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    /// Optional explicit computer ID (must belong to `auth.user_id`; otherwise resolves the bot's
    /// bound computer or server default computer URL).
    #[serde(default)]
    pub computer_id: Option<Uuid>,
}

/// `POST /api/bots/{bot_id}/screen/vnc-ticket`
pub async fn post_vnc_ticket(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<VncTicketRequest>>,
) -> ApiResult<Json<Value>> {
    let req = body.map(|b| b.0).unwrap_or(VncTicketRequest {
        control_id: None,
        generation: None,
        computer_id: None,
    });
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::View,
    )?;
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::Vnc,
    )?;
    if req.control_id.is_some() {
        state.enterprise_policy.check_computer_access(
            state.config.is_enterprise(),
            auth.client_type.as_deref(),
            botseat_core::enterprise::ComputerAccessOp::Control,
        )?;
    }

    // Strict Bot ownership check (`P1-1`): never issue VNC tickets for another user's bot!
    let mut binding = verify_bot_ownership(&state, &bot_id, &auth.user_id).await?;
    binding.computer_id = req.computer_id.or(binding.computer_id);
    let resolved = resolve_owned_computer(&state, &auth, binding).await?;

    let control_check_url = format!(
        "{}/v1/screens/{bot_id}/control",
        resolved.base_url.trim_end_matches('/')
    );

    // Query trusted computer control plane `/v1/screens/:botId` to discover viewerPort & viewerPassword.
    let screen_url = format!(
        "{}/v1/screens/{bot_id}",
        resolved.base_url.trim_end_matches('/')
    );
    let client = screen_http_client();
    let build_screen_req = || {
        let mut r = client.get(&screen_url);
        if let Some(tok) = resolved.control_token.as_deref().filter(|s| !s.is_empty()) {
            r = r.bearer_auth(tok);
        }
        r
    };
    let resp = match build_screen_req().send().await {
        Ok(r) => r,
        Err(first_err) if state.config.is_enterprise() => {
            if state
                .enterprise
                .hub_client
                .ensure_computer_awake(&state.config, Some(&auth.user_id), "screen_vnc_connect")
                .await
                .is_ok()
            {
                let live_url = format!("{}/health/live", resolved.base_url.trim_end_matches('/'));
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while std::time::Instant::now() < deadline {
                    if let Ok(ok_resp) = client
                        .get(&live_url)
                        .timeout(std::time::Duration::from_secs(2))
                        .send()
                        .await
                        && ok_resp.status().is_success()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                }
                build_screen_req().send().await.map_err(|e| {
                    ApiError::unavailable(
                        "computer_unreachable",
                        format!("Failed to query virtual screen session after wake: {e}"),
                    )
                })?
            } else {
                return Err(ApiError::unavailable(
                    "computer_unreachable",
                    format!("Failed to query virtual screen session: {first_err}"),
                ));
            }
        }
        Err(e) => {
            return Err(ApiError::unavailable(
                "computer_unreachable",
                format!("Failed to query virtual screen session: {e}"),
            ));
        }
    };
    if state.config.is_enterprise() {
        let hub_client = state.enterprise.hub_client.clone();
        let cfg = state.config.clone();
        let uid = auth.user_id.clone();
        tokio::spawn(async move {
            hub_client.report_computer_activity(&cfg, Some(&uid)).await;
        });
    }
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "screen_unavailable",
            format!("Computer screen endpoint returned HTTP {}", resp.status()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::unavailable("invalid_screen_response", e.to_string()))?;

    let viewer_port = data
        .get("viewerPort")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| {
            ApiError::unavailable(
                "invalid_screen_response",
                "Computer screen response missing viewerPort",
            )
        })?;
    let reported_slot = data.get("slot").and_then(|v| v.as_u64());
    let viewer_password = data
        .get("viewerPassword")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::unavailable(
                "invalid_screen_response",
                "Computer screen response missing viewerPassword",
            )
        })?
        .to_owned();

    let upstream_ws_url = resolve_upstream_vnc_ws_url(
        &resolved.base_url,
        resolved.viewer_host.as_deref(),
        resolved.viewer_port_base,
        viewer_port,
        reported_slot,
    );

    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());

    let issued = state
        .vnc_proxy
        .issue_ticket(
            bot_id,
            auth.user_id,
            auth.session_id,
            origin,
            upstream_ws_url,
            control_check_url,
            resolved.control_token,
            viewer_password,
            req.control_id,
            req.generation,
        )
        .map_err(map_ticket_error)?;

    Ok(Json(
        serde_json::to_value(issued).unwrap_or_else(|_| json!({})),
    ))
}

/// `GET /api/bots/{bot_id}/screen/vnc` (WebSocket upgrade using `Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`).
///
/// NOTE: Public in auth middleware because WS handshake authenticates atomically via the single-use
/// `ticket.<43-char>` subprotocol — NEVER via URL query tokens or VNC passwords!
pub async fn ws_vnc_proxy(
    State(state): State<AppState>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let proto_hdr = headers
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok());
    let origin_hdr = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());

    let (ticket, slot) = match state
        .vnc_proxy
        .consume_ticket_and_reserve_slot(&bot_id, proto_hdr, origin_hdr)
    {
        Ok(pair) => pair,
        Err(err) => return map_ticket_error(err).into_response(),
    };

    let proxy = Arc::clone(&state.vnc_proxy);
    let mut resp = ws
        .protocols([VNC_SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            proxy.run_bridge(socket, ticket, slot).await;
        });
    resp.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static(VNC_SUBPROTOCOL),
    );
    resp
}

/// `POST /api/bots/{bot_id}/screen/takeover`
pub async fn post_screen_takeover(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::Takeover,
    )?;
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::Control,
    )?;
    let binding = verify_bot_ownership(&state, &bot_id, &auth.user_id).await?;
    let resolved = resolve_owned_computer(&state, &auth, binding).await?;

    let client = screen_http_client();
    let resp = authorize_upstream(
        client
            .post(screen_upstream_url(&resolved, &bot_id, "/takeover"))
            .json(&body),
        &resolved,
    )
    .send()
    .await
    .map_err(computer_unreachable)?;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let data: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "error": "invalid_upstream_json" }));
    if !status.is_success() {
        return Ok((status, Json(data)).into_response());
    }
    // The original mobile apps read the takeover response as the new screen status, while the
    // desktop app reads the lease (`controlSession`, `ignored`); return both.
    let session = fetch_screen_session(client, &resolved, &bot_id)
        .await
        .unwrap_or_else(|_| data.clone());
    let mut view = screen_status_view(&bot_id, &session);
    if let (Some(view_obj), Some(lease)) = (view.as_object_mut(), data.as_object()) {
        for (key, value) in lease {
            view_obj.insert(key.clone(), value.clone());
        }
        if let Some(active) = lease
            .get("controlSession")
            .and_then(|c| c.get("active"))
            .and_then(Value::as_bool)
        {
            view_obj.insert("humanTakeover".to_owned(), Value::Bool(active));
        }
    }
    Ok((status, Json(view)).into_response())
}

/// `POST /api/bots/{bot_id}/screen/clipboard`
pub async fn post_screen_clipboard(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
    Json(mut body): Json<Value>,
) -> ApiResult<Response> {
    // The original Android app sends `{action: "paste", text}`; the computer expects `operation`.
    if let Some(obj) = body.as_object_mut()
        && !obj.contains_key("operation")
        && let Some(action) = obj.remove("action")
    {
        obj.insert("operation".to_owned(), action);
    }
    let op_str = body
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or("paste")
        .to_ascii_lowercase();
    let clip_action = if matches!(op_str.as_str(), "copy" | "read" | "get") {
        botseat_core::enterprise::FileTransferAction::ClipboardCopy
    } else {
        botseat_core::enterprise::FileTransferAction::ClipboardPaste
    };
    state.enterprise_policy.check_file_transfer(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        clip_action,
        None,
        None,
    )?;
    let binding = verify_bot_ownership(&state, &bot_id, &auth.user_id).await?;
    let resolved = resolve_owned_computer(&state, &auth, binding).await?;

    let url = format!(
        "{}/v1/screens/{bot_id}/clipboard",
        resolved.base_url.trim_end_matches('/')
    );
    let client = screen_http_client();
    let mut req = client.post(&url).json(&body);
    if let Some(tok) = resolved.control_token.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(tok);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ApiError::unavailable("computer_unreachable", e.to_string()))?;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let data: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "error": "invalid_upstream_json" }));
    Ok((status, Json(data)).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerHandoffRequest {
    pub action: String,
    pub bot_id: String,
    #[serde(default)]
    pub control_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /api/channel-messages/{mid}/computer-handoff` (`takeover` -> `complete` / `skip`闭环).
pub async fn post_computer_handoff(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(mid): Path<Uuid>,
    Json(req): Json<ComputerHandoffRequest>,
) -> ApiResult<Json<Value>> {
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::Handoff,
    )?;
    if req.action == "takeover" {
        state.enterprise_policy.check_computer_access(
            state.config.is_enterprise(),
            auth.client_type.as_deref(),
            botseat_core::enterprise::ComputerAccessOp::Takeover,
        )?;
    }
    if !matches!(req.action.as_str(), "takeover" | "complete" | "skip") {
        return Err(ApiError::bad_request(
            "invalid_handoff_action",
            "action must be 'takeover', 'complete', or 'skip'",
        ));
    }

    let binding = verify_bot_ownership(&state, &req.bot_id, &auth.user_id).await?;

    // Forward takeover/release to computer control plane when configured.
    let mut control_result = json!(null);
    if let Ok(resolved) = resolve_owned_computer(&state, &auth, binding).await {
        let active = req.action == "takeover";
        let url = format!(
            "{}/v1/screens/{}/takeover",
            resolved.base_url.trim_end_matches('/'),
            req.bot_id
        );
        let client = screen_http_client();
        let mut http_req = client.post(&url).json(&json!({
            "active": active,
            "controlId": req.control_id,
            "generation": req.generation,
            "force": active,
        }));
        if let Some(tok) = resolved.control_token.as_deref().filter(|s| !s.is_empty()) {
            http_req = http_req.bearer_auth(tok);
        }
        if let Ok(resp) = http_req.send().await
            && let Ok(val) = resp.json::<Value>().await
        {
            control_result = val;
        }
    }

    let resumed = matches!(req.action.as_str(), "complete" | "skip");
    let event_repo = EventLogRepo::new(state.pool.clone());
    let _ = event_repo
        .append(&NewEvent {
            topic: event_topics::CHANNEL_MESSAGE_UPDATED.to_owned(),
            entity_id: Some(mid.to_string()),
            payload: json!({
                "messageId": mid,
                "botId": req.bot_id,
                "handoffAction": req.action,
                "resumed": resumed,
                "actorUserId": auth.user_id,
                "note": req.note,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(json!({
        "messageId": mid,
        "botId": req.bot_id,
        "action": req.action,
        "botResumed": resumed,
        "control": control_result,
    })))
}

// --- Mobile screen compatibility endpoints (Spec 014 requirement 10.1) ---
//
// The original mobile apps call `GET /screen`, `/screen/frame`, `/screen/stream`,
// `POST /screen/actions` and `/screen/pause`. These proxy to the bot's computer but never
// expose its internal `ScreenSession` (viewer password, ports, profile dirs).

/// Upper bound for one upstream screen call; X11 capture can take a few seconds.
const SCREEN_UPSTREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// Pacing of the compatibility MJPEG stream (about 4 frames per second).
const SCREEN_STREAM_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
/// Must match the computer's `FRAME_STREAM_BOUNDARY`; upstream parts are forwarded verbatim.
const SCREEN_STREAM_BOUNDARY: &str = "botseat-frame";
/// Owner id the computer assigns to takeovers that do not carry a `controlId`.
const LEGACY_CONTROL_OWNER: &str = "__legacy__";
const DEFAULT_SCREEN_APPS: [&str; 3] = ["chromium", "thunar", "terminal"];

fn screen_upstream_url(resolved: &ResolvedComputerEndpoint, bot_id: &str, suffix: &str) -> String {
    format!(
        "{}/v1/screens/{bot_id}{suffix}",
        resolved.base_url.trim_end_matches('/')
    )
}

fn authorize_upstream(
    req: reqwest::RequestBuilder,
    resolved: &ResolvedComputerEndpoint,
) -> reqwest::RequestBuilder {
    match resolved.control_token.as_deref().filter(|s| !s.is_empty()) {
        Some(tok) => req.bearer_auth(tok),
        None => req,
    }
}

fn computer_unreachable(err: reqwest::Error) -> ApiError {
    ApiError::unavailable("computer_unreachable", err.to_string())
}

async fn screen_unavailable(resp: reqwest::Response) -> ApiError {
    let status = resp.status();
    let detail = resp.text().await.unwrap_or_default();
    ApiError::unavailable(
        "screen_unavailable",
        format!("Computer screen endpoint returned HTTP {status}: {detail}"),
    )
}

/// Resolve an owned, active bot's computer, or return the placeholder view for bots that are
/// still provisioning or failed (same as the original server's `pendingView`).
async fn resolve_screen_target(
    state: &AppState,
    auth: &AuthContext,
    bot_id: &str,
) -> ApiResult<Result<ResolvedComputerEndpoint, Value>> {
    let binding = verify_bot_ownership(state, bot_id, &auth.user_id).await?;
    if binding.status != "active" {
        let label = if binding.status == "failed" {
            "failed"
        } else {
            "starting"
        };
        return Ok(Err(pending_screen_view(bot_id, label)));
    }
    Ok(Ok(resolve_owned_computer(state, auth, binding).await?))
}

fn pending_screen_view(bot_id: &str, label: &str) -> Value {
    json!({
        "botId": bot_id,
        "state": label,
        "width": 1280,
        "height": 800,
        "display": -1,
        "humanTakeover": false,
        "controlPending": false,
        "controlSession": null,
        "controlGeneration": 0,
        "agentInputPaused": false,
        "apps": DEFAULT_SCREEN_APPS,
    })
}

/// Map the computer's `ScreenSession` (or a bare `{paused}` acknowledgement) onto the original
/// `ScreenStatusView` subset the mobile apps read. Internal fields are intentionally dropped.
pub fn screen_status_view(bot_id: &str, session: &Value) -> Value {
    let control = session.get("controlSession");
    let control_id = control
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let generation = control
        .and_then(|c| c.get("generation"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let human_takeover = control
        .and_then(|c| c.get("active"))
        .and_then(Value::as_bool)
        .unwrap_or(control_id.is_some());
    let control_pending = control
        .and_then(|c| c.get("controlPending"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let control_session = match control_id {
        Some(id) if human_takeover => json!({ "id": id, "generation": generation }),
        _ => Value::Null,
    };
    let is_session = session.get("display").is_some();
    let live = session
        .get("liveX11")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let display = session
        .get("display")
        .and_then(Value::as_str)
        .and_then(|d| d.trim_start_matches(':').parse::<i64>().ok())
        .unwrap_or(-1);
    let paused = session
        .get("agentPaused")
        .or_else(|| session.get("paused"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    json!({
        "botId": bot_id,
        "state": if is_session && live { "ready" } else { "starting" },
        "width": session.get("width").and_then(Value::as_u64).unwrap_or(1280),
        "height": session.get("height").and_then(Value::as_u64).unwrap_or(800),
        "display": display,
        "humanTakeover": human_takeover,
        "controlPending": control_pending,
        "controlSession": control_session,
        "controlGeneration": generation,
        "agentInputPaused": paused,
        "apps": DEFAULT_SCREEN_APPS,
    })
}

async fn fetch_screen_session(
    client: &reqwest::Client,
    resolved: &ResolvedComputerEndpoint,
    bot_id: &str,
) -> ApiResult<Value> {
    let resp = authorize_upstream(
        client.get(screen_upstream_url(resolved, bot_id, "")),
        resolved,
    )
    .timeout(SCREEN_UPSTREAM_TIMEOUT)
    .send()
    .await
    .map_err(computer_unreachable)?;
    if !resp.status().is_success() {
        return Err(screen_unavailable(resp).await);
    }
    resp.json()
        .await
        .map_err(|e| ApiError::unavailable("invalid_screen_response", e.to_string()))
}

/// `GET /api/bots/{bot_id}/screen`
pub async fn get_screen_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let resolved = match resolve_screen_target(&state, &auth, &bot_id).await? {
        Ok(resolved) => resolved,
        Err(pending) => return Ok(Json(pending)),
    };
    let session = fetch_screen_session(screen_http_client(), &resolved, &bot_id).await?;
    Ok(Json(screen_status_view(&bot_id, &session)))
}

/// `GET /api/bots/{bot_id}/screen/frame`
pub async fn get_screen_frame(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
) -> ApiResult<Response> {
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::View,
    )?;
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::FrameCapture,
    )?;
    let Ok(resolved) = resolve_screen_target(&state, &auth, &bot_id).await? else {
        return Err(ApiError::unavailable(
            "screen_unavailable",
            "The bot's computer is not ready yet",
        ));
    };
    let resp = authorize_upstream(
        screen_http_client().get(screen_upstream_url(&resolved, &bot_id, "/frame")),
        &resolved,
    )
    .timeout(SCREEN_UPSTREAM_TIMEOUT)
    .send()
    .await
    .map_err(computer_unreachable)?;
    if !resp.status().is_success() {
        return Err(screen_unavailable(resp).await);
    }
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("image/png"));
    let bytes = resp.bytes().await.map_err(computer_unreachable)?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, max-age=0"),
            ),
        ],
        bytes,
    )
        .into_response())
}

/// `GET /api/bots/{bot_id}/screen/stream`
///
/// The computer's `/stream` answers with a single MJPEG part per call, so the server keeps
/// pulling parts and concatenates them into one `multipart/x-mixed-replace` response. The loop
/// ends when the client disconnects (the body stream is dropped) or the computer stops answering.
pub async fn get_screen_stream(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
) -> ApiResult<Response> {
    let Ok(resolved) = resolve_screen_target(&state, &auth, &bot_id).await? else {
        return Err(ApiError::unavailable(
            "screen_unavailable",
            "The bot's computer is not ready yet",
        ));
    };
    let client = screen_http_client().clone();
    let url = screen_upstream_url(&resolved, &bot_id, "/stream");
    let first = authorize_upstream(client.get(&url), &resolved)
        .timeout(SCREEN_UPSTREAM_TIMEOUT)
        .send()
        .await
        .map_err(computer_unreachable)?;
    if !first.status().is_success() {
        if first.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(ApiError::custom(
                StatusCode::NOT_IMPLEMENTED,
                "screen_unavailable",
                "Computer video is unavailable",
                false,
            ));
        }
        return Err(screen_unavailable(first).await);
    }
    let first_part = first.bytes().await.map_err(computer_unreachable)?;

    let token = resolved.control_token.clone();
    let parts = futures_util::stream::unfold(
        (Some(first_part), client, url, token),
        |(pending, client, url, token)| async move {
            if let Some(part) = pending {
                return Some((Ok::<_, std::io::Error>(part), (None, client, url, token)));
            }
            tokio::time::sleep(SCREEN_STREAM_FRAME_INTERVAL).await;
            let mut req = client.get(&url).timeout(SCREEN_UPSTREAM_TIMEOUT);
            if let Some(tok) = token.as_deref().filter(|s| !s.is_empty()) {
                req = req.bearer_auth(tok);
            }
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let part = resp.bytes().await.ok()?;
            Some((Ok(part), (None, client, url, token)))
        },
    );
    let content_type = HeaderValue::from_str(&format!(
        "multipart/x-mixed-replace; boundary={SCREEN_STREAM_BOUNDARY}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("multipart/x-mixed-replace"));
    let mut resp = Response::new(axum::body::Body::from_stream(parts));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(resp)
}

/// How a human screen action proves it holds the control lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenActionLease {
    /// Modern clients: top-level `controlId` + `generation` (or an already nested `control`).
    Explicit,
    /// Original mobile clients took over without a `controlId`; the computer records such
    /// leases under `__legacy__` at the given generation.
    Legacy(u64),
}

/// Convert the original top-level `controlId` / `generation` into the computer's nested
/// `control` credential. Requests through this API always come from a human, so they are never
/// forwarded without a credential (the computer would treat that as agent input).
pub fn nest_screen_action_control(
    body: &mut Value,
    lease: &ScreenActionLease,
) -> Result<(), ApiError> {
    let Some(obj) = body.as_object_mut() else {
        return Err(ApiError::bad_request(
            "invalid_screen_action",
            "Screen action body must be a JSON object",
        ));
    };
    let control_id = obj.remove("controlId");
    let generation = obj.remove("generation");
    if obj.contains_key("control") {
        return Ok(());
    }
    match (control_id.as_ref().and_then(Value::as_str), lease) {
        (Some(id), _) => {
            let Some(gen_val) = generation.as_ref().and_then(Value::as_u64) else {
                return Err(ApiError::bad_request(
                    "invalid_screen_control",
                    "generation is required together with controlId",
                ));
            };
            obj.insert(
                "control".to_owned(),
                json!({ "controlId": id, "generation": gen_val }),
            );
        }
        (None, ScreenActionLease::Legacy(gen_val)) => {
            obj.insert(
                "control".to_owned(),
                json!({ "controlId": LEGACY_CONTROL_OWNER, "generation": gen_val }),
            );
        }
        (None, ScreenActionLease::Explicit) => {
            return Err(ApiError::bad_request(
                "invalid_screen_control",
                "controlId is required",
            ));
        }
    }
    Ok(())
}

/// `POST /api/bots/{bot_id}/screen/actions`
pub async fn post_screen_actions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
    Json(mut body): Json<Value>,
) -> ApiResult<Response> {
    state.enterprise_policy.check_computer_access(
        state.config.is_enterprise(),
        auth.client_type.as_deref(),
        botseat_core::enterprise::ComputerAccessOp::Control,
    )?;
    let Ok(resolved) = resolve_screen_target(&state, &auth, &bot_id).await? else {
        return Err(ApiError::conflict(
            "screen_unavailable",
            "The bot's computer is not ready yet",
        ));
    };
    let client = screen_http_client();
    let has_explicit_control =
        body.get("controlId").and_then(Value::as_str).is_some() || body.get("control").is_some();
    let lease = if has_explicit_control {
        ScreenActionLease::Explicit
    } else {
        let session = fetch_screen_session(client, &resolved, &bot_id).await?;
        let control = session.get("controlSession");
        let legacy = control
            .and_then(|c| c.get("id"))
            .and_then(Value::as_str)
            .is_some_and(|id| id == LEGACY_CONTROL_OWNER);
        if !legacy {
            return Err(ApiError::conflict(
                "screen_control_required",
                "Take control of the screen before sending input",
            ));
        }
        ScreenActionLease::Legacy(
            control
                .and_then(|c| c.get("generation"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
    };
    nest_screen_action_control(&mut body, &lease)?;

    let resp = authorize_upstream(
        client
            .post(screen_upstream_url(&resolved, &bot_id, "/actions"))
            .json(&body),
        &resolved,
    )
    .timeout(SCREEN_UPSTREAM_TIMEOUT)
    .send()
    .await
    .map_err(computer_unreachable)?;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let data: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "error": "invalid_upstream_json" }));
    if !status.is_success() {
        // The computer reports `{error: "<code>", message}`; surface it in the server's
        // `{error: {code, message}}` shape (e.g. `409 stale_control_generation`).
        let code = data
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("screen_action_rejected");
        let message = data
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("The computer rejected the screen action");
        return Err(ApiError::custom(status, code, message, false));
    }
    Ok((status, Json(data)).into_response())
}

#[derive(Debug, Deserialize)]
pub struct ScreenPauseRequest {
    pub paused: bool,
}

/// `POST /api/bots/{bot_id}/screen/pause`
pub async fn post_screen_pause(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<String>,
    Json(req): Json<ScreenPauseRequest>,
) -> ApiResult<Json<Value>> {
    let Ok(resolved) = resolve_screen_target(&state, &auth, &bot_id).await? else {
        return Err(ApiError::conflict(
            "screen_control_rejected",
            "The bot's computer is not ready yet",
        ));
    };
    // The computer only records the flag on an existing session; create it first.
    let client = screen_http_client();
    fetch_screen_session(client, &resolved, &bot_id).await?;
    let resp = authorize_upstream(
        client
            .post(screen_upstream_url(&resolved, &bot_id, "/pause"))
            .json(&json!({ "paused": req.paused })),
        &resolved,
    )
    .timeout(SCREEN_UPSTREAM_TIMEOUT)
    .send()
    .await
    .map_err(computer_unreachable)?;
    if !resp.status().is_success() {
        let detail = resp.text().await.unwrap_or_default();
        return Err(ApiError::conflict("screen_control_rejected", detail));
    }
    let session: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::unavailable("invalid_screen_response", e.to_string()))?;
    if session.get("display").is_none() {
        return Err(ApiError::conflict(
            "screen_control_rejected",
            "The computer did not keep the pause state; retry once the screen is ready",
        ));
    }
    Ok(Json(screen_status_view(&bot_id, &session)))
}

struct ScreenBinding {
    computer_id: Option<Uuid>,
    mode: BotEnvironmentMode,
    /// `bots.status` (`provisioning` / `active` / `failed`); archived bots never resolve.
    status: String,
}

async fn verify_bot_ownership(
    state: &AppState,
    bot_id: &str,
    user_id: &str,
) -> ApiResult<ScreenBinding> {
    let parsed_id = Uuid::parse_str(bot_id)
        .map_err(|_| ApiError::not_found("bot_not_found", format!("Bot '{bot_id}' not found")))?;
    let row = sqlx::query(
        "SELECT owner_user_id, target_computer_id, environment_mode, status
         FROM bots WHERE id = $1 AND archived_at IS NULL",
    )
    .bind(parsed_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::unavailable("db_error", e.to_string()))?;

    let Some(row) = row else {
        return Err(ApiError::not_found(
            "bot_not_found",
            format!("Bot '{bot_id}' not found"),
        ));
    };
    let owner: String = row
        .try_get("owner_user_id")
        .map_err(|e| ApiError::unavailable("db_error", e.to_string()))?;
    if owner != user_id {
        return Err(ApiError::forbidden(
            "bot_access_denied",
            "Authenticated user does not own this bot",
        ));
    }
    Ok(ScreenBinding {
        computer_id: row.try_get("target_computer_id")?,
        // Legacy 'box' bots use the shared default, as in worker dispatch.
        mode: BotEnvironmentMode::parse(row.try_get("environment_mode")?).unwrap_or_default(),
        status: row.try_get("status")?,
    })
}

const DEFAULT_CONTAINER_VIEWER_PORT_BASE: u64 = 6200;
const DEFAULT_CONTAINER_VIEWER_PORT_SPAN: u64 = 100;

struct ResolvedComputerEndpoint {
    base_url: String,
    control_token: Option<String>,
    viewer_host: Option<String>,
    viewer_port_base: Option<u16>,
}

fn resolve_upstream_vnc_ws_url(
    computer_base: &str,
    viewer_host: Option<&str>,
    viewer_port_base: Option<u16>,
    reported_viewer_port: u64,
    reported_slot: Option<u64>,
) -> String {
    let host = viewer_host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            url::Url::parse(computer_base)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
        })
        .unwrap_or_else(|| "127.0.0.1".to_owned());

    let port = match viewer_port_base.filter(|&p| p > 0) {
        Some(base) => {
            if let Some(slot) = reported_slot {
                u64::from(base).saturating_add(slot)
            } else if (DEFAULT_CONTAINER_VIEWER_PORT_BASE
                ..DEFAULT_CONTAINER_VIEWER_PORT_BASE + DEFAULT_CONTAINER_VIEWER_PORT_SPAN)
                .contains(&reported_viewer_port)
            {
                u64::from(base)
                    .saturating_add(reported_viewer_port - DEFAULT_CONTAINER_VIEWER_PORT_BASE)
            } else {
                reported_viewer_port
            }
        }
        None => reported_viewer_port,
    };

    format!("ws://{host}:{port}")
}

async fn resolve_owned_computer(
    state: &AppState,
    auth: &AuthContext,
    binding: ScreenBinding,
) -> ApiResult<ResolvedComputerEndpoint> {
    let unassigned = || {
        ApiError::not_found(
            "computer_not_assigned",
            "No cloud computer is assigned to this bot",
        )
    };
    if binding.mode == BotEnvironmentMode::HeadlessOnly {
        return Err(unassigned());
    }
    if let Some(cid) = binding.computer_id {
        let repo = ComputersRepo::new(state.pool.clone());
        let Some(c) = repo.get_by_id(cid).await? else {
            return Err(ApiError::not_found(
                "computer_not_found",
                format!("Computer '{cid}' not found"),
            ));
        };
        if c.owner_user_id != auth.user_id {
            return Err(ApiError::forbidden(
                "computer_access_denied",
                "Authenticated user does not own this computer",
            ));
        }
        return Ok(endpoint_from_computer(state, c));
    }
    if binding.mode == BotEnvironmentMode::DefaultShared {
        let repo = ComputersRepo::new(state.pool.clone());
        if let Some(default_comp) = repo
            .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
            .await?
            .into_iter()
            .find(|c| c.role == ComputerRole::Default)
        {
            return Ok(endpoint_from_computer(state, default_comp));
        }
    }
    let env_fallback_dismissed = !state.config.is_enterprise()
        && ComputersRepo::new(state.pool.clone())
            .is_default_auto_seed_dismissed(&auth.user_id)
            .await
            .unwrap_or(false);
    if !env_fallback_dismissed && let Some(base) = &state.config.computer_base_url {
        if binding.mode != BotEnvironmentMode::DefaultShared {
            return Err(unassigned());
        }
        return Ok(ResolvedComputerEndpoint {
            base_url: base.clone(),
            control_token: state.config.computer_control_token.clone(),
            viewer_host: None,
            viewer_port_base: state.config.computer_viewer_port_base,
        });
    }
    let has_computers: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM computers
         WHERE owner_user_id = $1 AND enterprise_id IS NOT DISTINCT FROM $2)",
    )
    .bind(&auth.user_id)
    .bind(auth.enterprise_id.as_deref())
    .fetch_one(&state.pool)
    .await?;
    if has_computers {
        return Err(unassigned());
    }
    Err(ApiError::unavailable(
        "computer_not_configured",
        "No virtual computer endpoint is configured",
    ))
}

fn endpoint_from_computer(
    state: &AppState,
    c: botseat_core::models::Computer,
) -> ResolvedComputerEndpoint {
    let token = c
        .control_token_enc
        .as_deref()
        .filter(|b| !b.is_empty())
        .and_then(|enc| botseat_db::decrypt_secret(&state.config.auth_secret, enc).ok())
        .and_then(|raw| String::from_utf8(raw).ok())
        .or_else(|| state.config.computer_control_token.clone());
    let meta: SandboxCapabilitiesMetadata =
        serde_json::from_value(c.capabilities.clone()).unwrap_or_default();
    ResolvedComputerEndpoint {
        base_url: c.base_url,
        control_token: token,
        viewer_host: meta.viewer_host,
        viewer_port_base: meta
            .viewer_port_base
            .or(state.config.computer_viewer_port_base),
    }
}

fn map_ticket_error(err: TicketError) -> ApiError {
    match err {
        TicketError::TooManyTickets => {
            ApiError::rate_limited("Maximum pending VNC tickets (256) exceeded")
        }
        TicketError::TooManyViewers => {
            ApiError::rate_limited("Maximum concurrent VNC viewers per bot (3) exceeded")
        }
        TicketError::InvalidProtocol => ApiError::bad_request(
            "invalid_vnc_protocol",
            "Missing botseat-vnc WebSocket subprotocol",
        ),
        TicketError::InvalidOrExpiredTicket => ApiError::forbidden(
            "invalid_vnc_ticket",
            "VNC ticket is invalid, expired, or already used",
        ),
        TicketError::OriginMismatch => ApiError::forbidden(
            "vnc_origin_mismatch",
            "WebSocket Origin does not match ticket Origin",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_upstream_vnc_ws_url;

    #[test]
    fn resolves_default_host_and_port() {
        assert_eq!(
            resolve_upstream_vnc_ws_url("http://10.255.0.45:28790", None, None, 6203, Some(3)),
            "ws://10.255.0.45:6203"
        );
    }

    #[test]
    fn remaps_port_using_slot_without_double_offset() {
        assert_eq!(
            resolve_upstream_vnc_ws_url(
                "http://10.255.0.45:28790",
                None,
                Some(6400),
                6202,
                Some(2)
            ),
            "ws://10.255.0.45:6402"
        );
        // Even if the container already advertised 6402 via BOTSEAT_VIEWER_PUBLIC_PORT_BASE,
        // using slot keeps the resolved port at 6402 (no double offset).
        assert_eq!(
            resolve_upstream_vnc_ws_url(
                "http://10.255.0.45:28790",
                None,
                Some(6400),
                6402,
                Some(2)
            ),
            "ws://10.255.0.45:6402"
        );
    }

    #[test]
    fn remaps_port_without_slot_and_preserves_ephemeral_ports() {
        assert_eq!(
            resolve_upstream_vnc_ws_url(
                "http://10.255.0.45:28790",
                Some("vnc.internal"),
                Some(6400),
                6205,
                None
            ),
            "ws://vnc.internal:6405"
        );
        assert_eq!(
            resolve_upstream_vnc_ws_url("http://127.0.0.1:8790", None, Some(6400), 54321, None),
            "ws://127.0.0.1:54321"
        );
    }
}
