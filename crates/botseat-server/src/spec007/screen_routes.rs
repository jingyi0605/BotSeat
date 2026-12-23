//! Screen VNC ticket issuance, WebSocket proxy upgrade, takeover forwarding, and
//! `computer-handoff` card action handler (`FP-051`, `P1-1`).
//!
//! Security invariants:
//! - Strictly verifies `bot.owner_user_id == auth.user_id` (and `computer.owner_user_id == auth.user_id`
//!   when resolving a registered computer) before issuing tickets, taking over, or handling handoffs.
//! - NEVER accepts `upstreamWsUrl` or `viewerPassword` from client HTTP request bodies (zero SSRF).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::event_topics;
use botseat_core::execution_env::BotEnvironmentMode;
use botseat_core::models::NewEvent;
use botseat_db::{ComputersRepo, EventLogRepo};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::screen_vnc::{TicketError, VNC_SUBPROTOCOL};
use crate::state::AppState;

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

    // Strict Bot ownership check (`P1-1`): never issue VNC tickets for another user's bot!
    let mut binding = verify_bot_ownership(&state, &bot_id, &auth.user_id).await?;
    binding.computer_id = req.computer_id.or(binding.computer_id);
    let (computer_base, control_token) = resolve_owned_computer(&state, &auth, binding).await?;

    let control_check_url = format!(
        "{}/v1/screens/{bot_id}/control",
        computer_base.trim_end_matches('/')
    );

    // Query trusted computer control plane `/v1/screens/:botId` to discover viewerPort & viewerPassword.
    let screen_url = format!(
        "{}/v1/screens/{bot_id}",
        computer_base.trim_end_matches('/')
    );
    let client = reqwest::Client::new();
    let mut http_req = client.get(&screen_url);
    if let Some(tok) = control_token.as_deref().filter(|s| !s.is_empty()) {
        http_req = http_req.bearer_auth(tok);
    }
    let resp = http_req.send().await.map_err(|e| {
        ApiError::unavailable(
            "computer_unreachable",
            format!("Failed to query virtual screen session: {e}"),
        )
    })?;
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

    let host = url::Url::parse(&computer_base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    let upstream_ws_url = format!("ws://{host}:{viewer_port}");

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
    let binding = verify_bot_ownership(&state, &bot_id, &auth.user_id).await?;
    let (computer_base, control_token) = resolve_owned_computer(&state, &auth, binding).await?;

    let url = format!(
        "{}/v1/screens/{bot_id}/takeover",
        computer_base.trim_end_matches('/')
    );
    let client = reqwest::Client::new();
    let mut req = client.post(&url).json(&body);
    if let Some(tok) = control_token.as_deref().filter(|s| !s.is_empty()) {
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
    if !matches!(req.action.as_str(), "takeover" | "complete" | "skip") {
        return Err(ApiError::bad_request(
            "invalid_handoff_action",
            "action must be 'takeover', 'complete', or 'skip'",
        ));
    }

    let binding = verify_bot_ownership(&state, &req.bot_id, &auth.user_id).await?;

    // Forward takeover/release to computer control plane when configured.
    let mut control_result = json!(null);
    if let Ok((base, control_token)) = resolve_owned_computer(&state, &auth, binding).await {
        let active = req.action == "takeover";
        let url = format!(
            "{}/v1/screens/{}/takeover",
            base.trim_end_matches('/'),
            req.bot_id
        );
        let client = reqwest::Client::new();
        let mut http_req = client.post(&url).json(&json!({
            "active": active,
            "controlId": req.control_id,
            "generation": req.generation,
            "force": active,
        }));
        if let Some(tok) = control_token.as_deref().filter(|s| !s.is_empty()) {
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

struct ScreenBinding {
    computer_id: Option<Uuid>,
    mode: BotEnvironmentMode,
}

async fn verify_bot_ownership(
    state: &AppState,
    bot_id: &str,
    user_id: &str,
) -> ApiResult<ScreenBinding> {
    let parsed_id = Uuid::parse_str(bot_id)
        .map_err(|_| ApiError::not_found("bot_not_found", format!("Bot '{bot_id}' not found")))?;
    let row = sqlx::query(
        "SELECT owner_user_id, target_computer_id, environment_mode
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
    })
}

async fn resolve_owned_computer(
    state: &AppState,
    auth: &AuthContext,
    binding: ScreenBinding,
) -> ApiResult<(String, Option<String>)> {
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
        let token = c
            .control_token_enc
            .as_deref()
            .filter(|b| !b.is_empty())
            .and_then(|enc| botseat_db::decrypt_secret(&state.config.auth_secret, enc).ok())
            .and_then(|raw| String::from_utf8(raw).ok())
            .or_else(|| state.config.computer_control_token.clone());
        return Ok((c.base_url, token));
    }
    if let Some(base) = &state.config.computer_base_url {
        if binding.mode != BotEnvironmentMode::DefaultShared {
            return Err(unassigned());
        }
        return Ok((base.clone(), state.config.computer_control_token.clone()));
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
