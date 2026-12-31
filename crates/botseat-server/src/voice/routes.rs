//! HTTP REST & `botseat-voice.v1` WebSocket routes (`Spec 009`, `FP-067` .. `FP-070`).
//! All voice HTTP responses enforce `Cache-Control: no-store`.

use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::enterprise::VoicePolicyOp;
use botseat_core::voice::{CreateVoiceSessionRequest, VOICE_SUBPROTOCOL};
use botseat_db::repos::VoiceRepo;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::state::AppState;
use crate::voice::check::VoiceCheckRequest;
use crate::voice::connection::run_voice_ws_connection;

/// Mount all Spec 009 voice HTTP/WS routes on the canonical `/api/*` router.
/// (`ApiV0NormalizeLayer` automatically maps `/api/v0/*` -> `/api/*`.)
pub fn mount_voice_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Voice sessions & single-use WS tickets (`FP-067`, `FP-069`)
        .route("/api/voice/sessions", post(post_voice_session))
        .route(
            "/api/voice/sessions/{id}",
            get(get_voice_session).delete(delete_voice_session),
        )
        .route(
            "/api/voice/sessions/{id}/tickets",
            post(post_voice_session_ticket),
        )
        .route(
            "/api/voice/sessions/{id}/stream",
            get(get_voice_session_stream),
        )
        // Voice settings, connectivity check/preview & local models (`FP-068`)
        .route(
            "/api/server-settings/voice",
            get(get_voice_settings).put(put_voice_settings),
        )
        .route("/api/server-settings/voice/check", post(post_voice_check))
        .route(
            "/api/server-settings/voice/models",
            get(get_voice_local_models),
        )
        .route(
            "/api/server-settings/voice/models/actions",
            post(post_voice_local_model_action),
        )
        // Internal callbacks for single-chat reply TTS (`FP-067`) & group speech/settlement (`FP-069`)
        .route(
            "/api/internal/voice/reply-ready",
            post(post_internal_voice_reply_ready),
        )
        .route(
            "/api/internal/voice/group-speech-chunk",
            post(post_internal_group_speech_chunk),
        )
        .route(
            "/api/internal/voice/group-delivery-settled",
            post(post_internal_group_delivery_settled),
        )
}

fn no_store_json<T: serde::Serialize>(status: StatusCode, body: T) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(body),
    )
        .into_response()
}

async fn post_voice_session(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Json(req): Json<CreateVoiceSessionRequest>,
) -> ApiResult<Response> {
    if state.config.is_enterprise() {
        let inferred_client_type =
            auth.client_type
                .as_deref()
                .or(match req.client_platform.as_str() {
                    "web" => Some("web"),
                    "ios" | "android" => Some("mobile"),
                    "macos" | "windows" | "linux" => Some("desktop"),
                    _ => None,
                });
        let active_count = VoiceRepo::new(state.pool.clone())
            .count_active_sessions(&auth.user_id, auth.session_id.as_deref(), Utc::now())
            .await?;
        state.enterprise_policy.check_voice(
            true,
            inferred_client_type,
            VoicePolicyOp::Realtime {
                current_concurrent_sessions: active_count.max(0) as u32,
            },
        )?;
        let channel_kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
                .bind(req.channel_id)
                .fetch_optional(&state.pool)
                .await?;
        if channel_kind.as_deref() == Some("group")
            || req
                .participant_bot_ids
                .as_ref()
                .is_some_and(|ids| ids.len() > 1)
        {
            let requested_participants = req
                .participant_bot_ids
                .as_ref()
                .map(|ids| ids.len() as u32)
                .unwrap_or(1);
            state.enterprise_policy.check_voice(
                true,
                inferred_client_type,
                VoicePolicyOp::GroupCall {
                    requested_participants,
                },
            )?;
        }
    }
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let view = state.voice.create_session(&auth, &req, origin).await?;
    Ok(no_store_json(StatusCode::CREATED, view))
}

async fn get_voice_session(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let (session, turns) = state.voice.get_session(&auth, id).await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({ "session": session, "turns": turns }),
    ))
}

async fn delete_voice_session(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    state.voice.delete_session(&auth, id).await?;
    Ok(no_store_json(StatusCode::OK, json!({ "ok": true })))
}

async fn post_voice_session_ticket(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let view = state
        .voice
        .issue_reconnect_ticket(&auth, id, origin)
        .await?;
    Ok(no_store_json(StatusCode::OK, view))
}

async fn get_voice_session_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let proto = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());

    let runtime = state.voice.prepare_ws_upgrade(id, proto, origin).await?;
    let voice_svc = Arc::clone(&state.voice);

    let resp = ws
        .protocols([VOICE_SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            let svc_reg = Arc::clone(&voice_svc);
            let svc_close = Arc::clone(&voice_svc);
            let conn_id_slot = Arc::new(tokio::sync::Mutex::new(None::<Uuid>));
            let conn_id_reg = Arc::clone(&conn_id_slot);
            let conn_id_close = Arc::clone(&conn_id_slot);

            run_voice_ws_connection(
                socket,
                runtime,
                move |handle| {
                    Box::pin(async move {
                        *conn_id_reg.lock().await = Some(handle.conn_id);
                        svc_reg.register_active_connection(handle).await;
                    })
                },
                move |sid, reason| {
                    tokio::spawn(async move {
                        if let Some(cid) = *conn_id_close.lock().await {
                            svc_close.on_ws_connection_closed(sid, cid, reason).await;
                        }
                    });
                },
            )
            .await;
        });

    Ok(resp)
}

async fn get_voice_settings(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> ApiResult<Response> {
    let owner_uid = auth.as_ref().map(|Extension(a)| a.user_id.as_str());
    let view = state.voice.get_settings_view_for_user(owner_uid).await?;
    Ok(no_store_json(StatusCode::OK, view))
}

async fn put_voice_settings(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let owner_uid = auth.as_ref().map(|Extension(a)| a.user_id.as_str());
    let view = state.voice.put_settings_for_user(&body, owner_uid).await?;
    Ok(no_store_json(StatusCode::OK, view))
}

async fn post_voice_check(
    State(state): State<AppState>,
    Json(req): Json<VoiceCheckRequest>,
) -> ApiResult<Response> {
    state.voice.check_settings(&req).await
}

async fn get_voice_local_models(State(state): State<AppState>) -> ApiResult<Response> {
    let view = state.voice.list_local_models().await?;
    Ok(no_store_json(StatusCode::OK, view))
}

async fn post_voice_local_model_action(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let view = state.voice.run_local_model_action(&body).await?;
    Ok(no_store_json(StatusCode::ACCEPTED, view))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InternalVoiceReplyReadyReq {
    #[serde(default)]
    session_id: Option<Uuid>,
    channel_id: Uuid,
    bot_id: Uuid,
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    run_id: Option<String>,
    message_id: String,
    text: String,
    #[serde(default)]
    voice: Option<String>,
}

async fn post_internal_voice_reply_ready(
    State(state): State<AppState>,
    Json(req): Json<InternalVoiceReplyReadyReq>,
) -> ApiResult<Response> {
    let spoken = state
        .voice
        .on_assistant_reply_ready_with_run(
            req.session_id,
            req.channel_id,
            req.bot_id,
            req.turn_id.as_deref(),
            req.run_id.as_deref(),
            &req.message_id,
            &req.text,
            req.voice.as_deref(),
        )
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({ "ok": true, "spoken": spoken }),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InternalGroupSpeechChunkReq {
    session_id: Uuid,
    turn_id: String,
    run_id: String,
    call_id: String,
    speaker_bot_id: Uuid,
    chunk: String,
    #[serde(default)]
    voice: Option<String>,
}

async fn post_internal_group_speech_chunk(
    State(state): State<AppState>,
    Json(req): Json<InternalGroupSpeechChunkReq>,
) -> ApiResult<Response> {
    state
        .voice
        .speak_group_chunk(
            req.session_id,
            &req.turn_id,
            &req.run_id,
            &req.call_id,
            req.speaker_bot_id,
            &req.chunk,
            req.voice.as_deref(),
        )
        .await?;
    Ok(no_store_json(StatusCode::OK, json!({ "ok": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InternalGroupDeliverySettledReq {
    session_id: Uuid,
    turn_id: String,
    run_id: String,
    call_id: String,
    message_id: String,
    speaker_bot_id: Uuid,
    full_text: String,
    #[serde(default)]
    voice: Option<String>,
}

async fn post_internal_group_delivery_settled(
    State(state): State<AppState>,
    Json(req): Json<InternalGroupDeliverySettledReq>,
) -> ApiResult<Response> {
    let spoken_remainder = state
        .voice
        .on_group_delivery_settled(
            req.session_id,
            &req.turn_id,
            &req.run_id,
            &req.call_id,
            &req.message_id,
            req.speaker_bot_id,
            &req.full_text,
            req.voice.as_deref(),
        )
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({ "ok": true, "spokenRemainder": spoken_remainder }),
    ))
}
