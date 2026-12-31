//! PG17 integration tests for Spec 024.1 (Tasks 2.1, 2.2, 2.3):
//! - Task 2.1: Seats passthrough (new Hub fields), streaming project knowledge upload/download/text/delete,
//!   delivery-to-knowledge save, and inbound `project.knowledge_changed` -> local `event_log` topic.
//! - Task 2.2: Project schedules CRUD (`GET/POST/PATCH/DELETE`, `/toggle`, `/test-run`), primary-bot
//!   enforcement ignoring client `botId`, rollback on Hub registration failure, local-first +
//!   `hubSynced=false` + automatic retry on next `GET /schedules`, internal worker gate (`allowed`,
//!   `skipped_unauthorized`, `skipped_paused`) & run reporting, and inbound `project.schedule_changed`.
//! - Task 2.3: Tier 3 `ProjectSpaceListKnowledge` & `ProjectSpaceReadKnowledge` routing (authorized
//!   seat gate before Hub content call, `projectId` inference from project turn context, 64 KiB text
//!   truncation, non-text automatic fallback & `saveToWorkspace=true` workspace download with
//!   filename sanitization).

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, SpacePolicyState, SpaceType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::Bot;
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::{Spec005BotRepo, Spec011CollabRepo};
use botseat_hub_protocol::headers::{
    HEADER_BOT_ID, HEADER_FILE_NAME, HEADER_HUB_INTERNAL_TOKEN, HEADER_INSTANCE_ID,
    HEADER_MEMBER_ID,
};
use botseat_hub_protocol::project::PROJECT_KNOWLEDGE_TEXT_MAX_BYTES;
use botseat_server::ServerConfig;
use botseat_worker::spec005::relay::{HttpProjectReplyRelay, ProjectReplyRelay};
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

const PROJ_1_ID: &str = "01960000-0000-7000-8000-000000000101";
const SEAT_ALICE_ID: &str = "01960000-0000-7000-8000-000000000201";
const SEAT_BOB_ID: &str = "01960000-0000-7000-8000-000000000202";
const ITEM_TXT_ID: &str = "01960000-0000-7000-8000-000000000301";
const ITEM_PDF_ID: &str = "01960000-0000-7000-8000-000000000302";
const ITEM_PDF_2_ID: &str = "01960000-0000-7000-8000-000000000303";

#[derive(Debug, Clone)]
struct RecordedHubRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: BTreeMap<String, String>,
    raw_body: Vec<u8>,
    json_body: Value,
}

type BinaryKnowledgeEntry = (Vec<u8>, String, String, Option<String>);

#[derive(Default)]
struct MockHubState {
    requests: Mutex<Vec<RecordedHubRequest>>,
    seats: Mutex<Vec<Value>>,
    participants: Mutex<Vec<Value>>,
    knowledge_items: Mutex<Vec<Value>>,
    knowledge_text_content: Mutex<BTreeMap<String, (StatusCode, Value)>>,
    knowledge_binary_content: Mutex<BTreeMap<String, BinaryKnowledgeEntry>>,
    schedules: Mutex<Vec<Value>>,
    project_messages: Mutex<Vec<Value>>,
    fail_schedule_put: Mutex<bool>,
    fail_schedule_delete: Mutex<bool>,
}

fn verify_instance_caller_only(hdr_map: &BTreeMap<String, String>) -> Result<(), Response> {
    if hdr_map.contains_key("authorization") {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": {
                    "code": "project_access_forbidden",
                    "message": "Schedule writes must not use user session Bearer auth"
                }
            })),
        )
            .into_response());
    }
    let has_tok = hdr_map.get(HEADER_HUB_INTERNAL_TOKEN).map(String::as_str) == Some("inst-tok");
    let has_inst = hdr_map
        .get(HEADER_INSTANCE_ID)
        .is_some_and(|v| !v.trim().is_empty());
    let has_bot = hdr_map
        .get(HEADER_BOT_ID)
        .is_some_and(|v| !v.trim().is_empty());
    if !has_tok || !has_inst || !has_bot {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": {
                    "code": "project_access_forbidden",
                    "message": "Only the owning instance may manage project schedules"
                }
            })),
        )
            .into_response());
    }
    Ok(())
}

fn query_param<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key && !v.trim().is_empty() {
            Some(v)
        } else {
            None
        }
    })
}

async fn mock_hub_handler(
    AxumState(state): AxumState<Arc<MockHubState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body_bytes: axum::body::Bytes,
) -> Response {
    let mut hdr_map = BTreeMap::new();
    for (k, v) in &headers {
        if let Ok(s) = v.to_str() {
            hdr_map.insert(k.as_str().to_ascii_lowercase(), s.to_owned());
        }
    }
    let json_body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    state.requests.lock().unwrap().push(RecordedHubRequest {
        method: method.as_str().to_owned(),
        path: path.clone(),
        query: query.clone(),
        headers: hdr_map.clone(),
        raw_body: body_bytes.to_vec(),
        json_body: json_body.clone(),
    });

    let proj_prefix = format!("/api/v1/projects/{PROJ_1_ID}");

    // Seats
    if method == Method::GET && path == format!("{proj_prefix}/seats") {
        let seats = state.seats.lock().unwrap().clone();
        let participants = state.participants.lock().unwrap().clone();
        return (
            StatusCode::OK,
            Json(json!({
                "projectId": PROJ_1_ID,
                "seats": seats,
                "participants": participants,
            })),
        )
            .into_response();
    }

    // Seat authorization
    if method == Method::POST
        && path.starts_with(&format!("{proj_prefix}/seats/"))
        && path.ends_with("/authorization")
    {
        let seat_id = path
            .strip_prefix(&format!("{proj_prefix}/seats/"))
            .and_then(|s| s.strip_suffix("/authorization"))
            .unwrap_or_default();
        let action = json_body["action"].as_str().unwrap_or("authorize");
        let status = if action == "revoke" {
            "REVOKED"
        } else {
            "AUTHORIZED"
        };
        return (
            StatusCode::OK,
            Json(json!({
                "seat": {
                    "seatId": seat_id,
                    "projectId": PROJ_1_ID,
                    "instanceId": "inst-alpha",
                    "ownerMemberId": "member-alice",
                    "primaryBotId": json_body.get("primaryBotId").cloned().unwrap_or(Value::Null),
                    "botDisplayName": json_body.get("botDisplayName").cloned().unwrap_or(Value::Null),
                    "botAvatarRef": json_body.get("botAvatarRef").cloned().unwrap_or(Value::Null),
                    "mentionHandle": "Jarvis-Alice",
                    "status": status,
                }
            })),
        )
            .into_response();
    }

    // Project chat messages POST (deduplicated by clientRequestId, matching Hub)
    if method == Method::POST && path == format!("{proj_prefix}/messages") {
        let client_req_id = json_body["clientRequestId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut msgs = state.project_messages.lock().unwrap();
        if !client_req_id.is_empty()
            && let Some(existing) = msgs
                .iter()
                .find(|m| m["clientRequestId"].as_str() == Some(&client_req_id))
                .cloned()
        {
            return (
                StatusCode::OK,
                Json(json!({ "message": existing, "created": false })),
            )
                .into_response();
        }
        let seq = (msgs.len() as i64) + 1;
        let msg = json!({
            "messageId": new_uuid_v7().to_string(),
            "projectId": PROJ_1_ID,
            "channelId": "hub-ch-proj-1",
            "sequence": seq,
            "senderKind": "PRIMARY_BOT",
            "senderMemberId": "member-alice",
            "senderSeatId": SEAT_ALICE_ID,
            "senderInstanceId": "inst-alpha",
            "senderBotId": hdr_map.get(HEADER_BOT_ID).cloned().unwrap_or_default(),
            "senderDisplay": "Jarvis",
            "ownerDisplay": "Alice",
            "messageType": "text",
            "content": json_body["content"],
            "mentions": [],
            "clientRequestId": client_req_id,
            "createdAt": Utc::now().to_rfc3339(),
        });
        msgs.push(msg.clone());
        return (
            StatusCode::CREATED,
            Json(json!({ "message": msg, "created": true })),
        )
            .into_response();
    }

    // Knowledge list
    if method == Method::GET && path == format!("{proj_prefix}/knowledge") {
        let items = state.knowledge_items.lock().unwrap().clone();
        return (
            StatusCode::OK,
            Json(json!({
                "items": items,
                "nextCursor": "cur-next-1",
                "storage": {
                    "name": "Project S3",
                    "configured": true
                }
            })),
        )
            .into_response();
    }

    // Knowledge upload (raw stream)
    if method == Method::POST && path == format!("{proj_prefix}/knowledge") {
        let file_name = hdr_map
            .get(HEADER_FILE_NAME)
            .cloned()
            .unwrap_or_else(|| "unnamed.bin".to_owned());
        let ct = hdr_map
            .get("content-type")
            .cloned()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let item_id = new_uuid_v7().to_string();
        let item = json!({
            "itemId": item_id,
            "projectId": PROJ_1_ID,
            "fileName": file_name,
            "mimeType": ct,
            "sizeBytes": body_bytes.len() as i64,
            "sha256": botseat_core::ids::sha256_hex(&body_bytes),
            "uploadedBy": { "memberId": "member-alice", "displayName": "Alice" },
            "sourceKind": "UPLOAD",
            "canDelete": true,
            "createdAt": Utc::now().to_rfc3339(),
            "updatedAt": Utc::now().to_rfc3339(),
        });
        state.knowledge_items.lock().unwrap().push(item.clone());
        return (StatusCode::CREATED, Json(json!({ "item": item }))).into_response();
    }

    // Knowledge content (binary | text)
    if method == Method::GET
        && path.starts_with(&format!("{proj_prefix}/knowledge/"))
        && path.ends_with("/content")
    {
        let item_id = path
            .strip_prefix(&format!("{proj_prefix}/knowledge/"))
            .and_then(|s| s.strip_suffix("/content"))
            .unwrap_or_default();
        let is_text = query
            .as_deref()
            .is_some_and(|q| q.split('&').any(|p| p == "mode=text"));
        if is_text {
            if let Some((st, val)) = state.knowledge_text_content.lock().unwrap().get(item_id) {
                return (*st, Json(val.clone())).into_response();
            }
            return (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                Json(json!({
                    "error": {
                        "code": "unsupported_media_type",
                        "message": "Binary file cannot be read in text mode"
                    }
                })),
            )
                .into_response();
        }
        if let Some((bytes, ct, cd, fn_hdr)) =
            state.knowledge_binary_content.lock().unwrap().get(item_id)
        {
            let mut resp = (StatusCode::OK, bytes.clone()).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_str(ct).unwrap());
            resp.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(cd).unwrap(),
            );
            if let Some(f) = fn_hdr {
                resp.headers_mut().insert(
                    header::HeaderName::from_static(HEADER_FILE_NAME),
                    HeaderValue::from_str(f).unwrap(),
                );
            }
            return resp;
        }
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": { "code": "project_knowledge_not_found", "message": "not found" } })),
        )
            .into_response();
    }

    // Knowledge delete
    if method == Method::DELETE && path.starts_with(&format!("{proj_prefix}/knowledge/")) {
        let item_id = path
            .strip_prefix(&format!("{proj_prefix}/knowledge/"))
            .unwrap_or_default();
        state
            .knowledge_items
            .lock()
            .unwrap()
            .retain(|it| it.get("itemId").and_then(Value::as_str) != Some(item_id));
        return (
            StatusCode::OK,
            Json(json!({ "deleted": true, "itemId": item_id })),
        )
            .into_response();
    }

    // Save delivery to knowledge
    if method == Method::POST
        && path.starts_with(&format!("{proj_prefix}/deliveries/"))
        && path.ends_with("/knowledge")
    {
        let delivery_id = path
            .strip_prefix(&format!("{proj_prefix}/deliveries/"))
            .and_then(|s| s.strip_suffix("/knowledge"))
            .unwrap_or_default();
        let item = json!({
            "itemId": format!("item-dlv-{delivery_id}"),
            "projectId": PROJ_1_ID,
            "fileName": format!("delivery-{delivery_id}.md"),
            "mimeType": "text/markdown",
            "sizeBytes": 128,
            "sha256": "deadbeef",
            "uploadedBy": { "memberId": "member-alice", "displayName": "Alice" },
            "sourceKind": "DELIVERY",
            "sourceDeliveryId": delivery_id,
            "canDelete": true,
            "createdAt": Utc::now().to_rfc3339(),
            "updatedAt": Utc::now().to_rfc3339(),
        });
        return (StatusCode::CREATED, Json(json!({ "item": item }))).into_response();
    }

    // Schedules list (CANONICAL: returns `schedules`, never `items`)
    if method == Method::GET && path == format!("{proj_prefix}/schedules") {
        let schedules = state.schedules.lock().unwrap().clone();
        return (StatusCode::OK, Json(json!({ "schedules": schedules }))).into_response();
    }

    // Schedules PUT upsert (CANONICAL: instance caller only + `enabled: bool`, no `status`)
    if method == Method::PUT && path.starts_with(&format!("{proj_prefix}/schedules/")) {
        if let Err(resp) = verify_instance_caller_only(&hdr_map) {
            return resp;
        }
        if *state.fail_schedule_put.lock().unwrap() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": {
                        "code": "hub_unreachable_fail_closed",
                        "message": "Simulated Hub schedule PUT failure"
                    }
                })),
            )
                .into_response();
        }
        let Some(enabled) = json_body.get("enabled").and_then(Value::as_bool) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_project_schedule",
                        "message": "PUT schedule requires boolean 'enabled'"
                    }
                })),
            )
                .into_response();
        };
        if json_body.get("status").is_some() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_project_schedule",
                        "message": "PUT schedule must send 'enabled', not 'status'"
                    }
                })),
            )
                .into_response();
        }
        let routine_ref = path
            .strip_prefix(&format!("{proj_prefix}/schedules/"))
            .unwrap_or_default()
            .to_owned();
        let view = json!({
            "scheduleId": format!("sched-{routine_ref}"),
            "projectId": PROJ_1_ID,
            "seatId": json_body["seatId"],
            "routineRef": routine_ref,
            "botDisplayName": "Jarvis",
            "ownerMemberId": "member-alice",
            "ownerDisplayName": "Alice",
            "ownedByMe": true,
            "name": json_body["name"],
            "promptSummary": json_body["promptSummary"],
            "scheduleKind": json_body["scheduleKind"],
            "cronExpression": json_body.get("cronExpression").cloned().unwrap_or(Value::Null),
            "intervalSeconds": json_body.get("intervalSeconds").cloned().unwrap_or(Value::Null),
            "timezone": json_body.get("timezone").cloned().unwrap_or(Value::Null),
            "status": if enabled { "enabled" } else { "disabled" },
            "nextRunAt": json_body.get("nextRunAt").cloned().unwrap_or(Value::Null),
            "updatedAt": Utc::now().to_rfc3339(),
        });
        let mut guard = state.schedules.lock().unwrap();
        guard.retain(|it| it.get("routineRef").and_then(Value::as_str) != Some(&routine_ref));
        guard.push(view.clone());
        return (StatusCode::OK, Json(json!({ "schedule": view }))).into_response();
    }

    // Schedules DELETE (CANONICAL: instance caller only + required `?seatId=<uuid>`)
    if method == Method::DELETE && path.starts_with(&format!("{proj_prefix}/schedules/")) {
        if let Err(resp) = verify_instance_caller_only(&hdr_map) {
            return resp;
        }
        let Some(seat_id) = query_param(query.as_deref(), "seatId") else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_request",
                        "message": "DELETE schedule requires ?seatId=<uuid>"
                    }
                })),
            )
                .into_response();
        };
        if Uuid::parse_str(seat_id).is_err() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_request",
                        "message": "seatId query parameter must be a valid UUID"
                    }
                })),
            )
                .into_response();
        }
        if *state.fail_schedule_delete.lock().unwrap() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": {
                        "code": "hub_unreachable_fail_closed",
                        "message": "Simulated Hub schedule DELETE failure"
                    }
                })),
            )
                .into_response();
        }
        let routine_ref = path
            .strip_prefix(&format!("{proj_prefix}/schedules/"))
            .unwrap_or_default();
        state
            .schedules
            .lock()
            .unwrap()
            .retain(|it| it.get("routineRef").and_then(Value::as_str) != Some(routine_ref));
        return (
            StatusCode::OK,
            Json(json!({ "deleted": true, "routineRef": routine_ref })),
        )
            .into_response();
    }

    // Schedule runs report (CANONICAL: instance caller only, no errorSummary)
    if method == Method::POST
        && path.starts_with(&format!("{proj_prefix}/schedules/"))
        && path.ends_with("/runs")
    {
        if let Err(resp) = verify_instance_caller_only(&hdr_map) {
            return resp;
        }
        if json_body.get("errorSummary").is_some() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "code": "invalid_project_schedule",
                        "message": "Run report must not include errorSummary"
                    }
                })),
            )
                .into_response();
        }
        let routine_ref = path
            .strip_prefix(&format!("{proj_prefix}/schedules/"))
            .and_then(|s| s.strip_suffix("/runs"))
            .unwrap_or_default();
        if !state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .any(|it| it.get("routineRef").and_then(Value::as_str) == Some(routine_ref))
        {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": {
                        "code": "project_schedule_not_found",
                        "message": "Project schedule not found"
                    }
                })),
            )
                .into_response();
        }
        return (
            StatusCode::OK,
            Json(json!({
                "recorded": true,
                "status": json_body["status"],
            })),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": { "code": "not_found", "message": path } })),
    )
        .into_response()
}

async fn start_mock_hub() -> (String, Arc<MockHubState>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(MockHubState::default());
    let router = Router::new()
        .fallback(any(mock_hub_handler))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind hub");
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), state, handle)
}

async fn new_enterprise_app_with_hub(hub_url: String) -> (TestApp, String) {
    let tmp = TempDir::new().expect("create temp dir");
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some("ent-spec024-1".to_owned()),
        enterprise_name: Some("Acme Corp".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("inst-tok".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.instance_id = Some("inst-alpha".to_owned());
    cfg.enterprise_owner_user_id = Some("member-alice".to_owned());
    cfg.control_token = Some("test-control-token".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;

    let token = "enterprise-user-session-token-241".to_owned();
    let hash = botseat_core::ids::sha256_hex(token.as_bytes());
    sqlx::query(
        r#"
        INSERT INTO users (id, username, display_name, password_hash, password_algo, is_shadow, created_at, updated_at)
        VALUES ('member-alice', 'alice', 'Alice', 'x', 'scrypt', true, now(), now())
        ON CONFLICT (id) DO NOTHING
        "#,
    )
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO sessions (id, user_id, token_hash, source, expires_at, created_at)
        VALUES ($1, 'member-alice', $2, 'hub_shadow', now() + interval '1 day', now())
        "#,
    )
    .bind(new_uuid_v7().to_string())
    .bind(&hash)
    .execute(&app.pool)
    .await
    .unwrap();

    (app, token)
}

async fn seed_enterprise_bots(pool: &sqlx::PgPool) -> (Bot, Bot) {
    let repo = Spec005BotRepo::new(pool.clone());
    let now = Utc::now();
    let make_bot = |name: &str, icon: Option<&str>, color: Option<&str>| Bot {
        id: new_uuid_v7(),
        owner_user_id: "member-alice".to_owned(),
        name: name.to_owned(),
        title: None,
        description: None,
        instructions: "Enterprise test bot".to_owned(),
        voice: None,
        icon: icon.map(str::to_owned),
        color: color.map(str::to_owned),
        named_by: Some("owner".to_owned()),
        is_primary: false,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 2,
        environment_mode: "none".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    let (primary, _) = repo
        .create_bot_with_dm(&make_bot("Jarvis", Some("robot-v1-cat-0100"), Some("teal")))
        .await
        .unwrap();
    let (secondary, _) = repo
        .create_bot_with_dm(&make_bot("Helper", None, None))
        .await
        .unwrap();
    (primary, secondary)
}

fn user_req(method: Method, path: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER);
    if let Some(val) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(val.to_string())).unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    }
}

fn internal_req(method: Method, path: &str, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", "Bearer test-control-token");
    if let Some(val) = body {
        b = b.header("content-type", "application/json");
        b.body(Body::from(val.to_string())).unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn task_2_1_seats_passthrough_knowledge_proxy_streaming_and_inbound_event() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;

    // 1. Seats passthrough preserves new Hub fields (`instanceOnline`, `botAvatarRef`, participants)
    //    and seat authorization sends primary bot's `botAvatarRef` JSON (`{"icon","color"}`).
    let (primary, _) = seed_enterprise_bots(&app.pool).await;
    let auth_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/seats/{SEAT_ALICE_ID}/authorization"),
            &token,
            Some(json!({ "action": "authorize" })),
        ))
        .await;
    assert_eq!(auth_resp.status(), StatusCode::OK);
    let auth_body = response_json(auth_resp).await;
    assert_eq!(auth_body["seat"]["primaryBotId"], json!(primary.id));
    let sent_avatar_ref = auth_body["seat"]["botAvatarRef"]
        .as_str()
        .expect("authorize must forward botAvatarRef");
    let parsed_avatar: Value = serde_json::from_str(sent_avatar_ref).unwrap();
    assert_eq!(parsed_avatar["icon"], json!("robot-v1-cat-0100"));
    assert_eq!(parsed_avatar["color"], json!("teal"));

    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "mentionHandle": "Jarvis-Alice",
        "status": "AUTHORIZED",
        "instanceOnline": true,
        "instanceHealth": "healthy",
        "botAvatarRef": r#"{"icon":"robot-v1-cat-0100","color":"teal"}"#
    })];
    *hub_state.participants.lock().unwrap() = vec![json!({
        "memberId": "member-alice",
        "displayName": "Alice",
        "projectRole": "PROJECT_ADMIN"
    })];

    let seats_resp = app
        .send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/seats"),
            &token,
            None,
        ))
        .await;
    assert_eq!(seats_resp.status(), StatusCode::OK);
    let seats_body = response_json(seats_resp).await;
    assert_eq!(seats_body["seats"][0]["instanceOnline"], json!(true));
    assert_eq!(
        seats_body["seats"][0]["botAvatarRef"],
        json!(r#"{"icon":"robot-v1-cat-0100","color":"teal"}"#)
    );
    assert_eq!(seats_body["participants"][0]["displayName"], json!("Alice"));

    // 2. Upload raw body + x-botseat-file-name streams to Hub without disk writes
    let missing_hdr_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/enterprise/projects/{PROJ_1_ID}/knowledge"))
                .header("authorization", format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from("hello"))
                .unwrap(),
        )
        .await;
    assert_eq!(missing_hdr_resp.status(), StatusCode::BAD_REQUEST);

    let upload_bytes = b"# Architecture Spec\nStreaming upload test body!".to_vec();
    let upload_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/enterprise/projects/{PROJ_1_ID}/knowledge"))
                .header("authorization", format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .header(HEADER_FILE_NAME, "architecture%20v1.md")
                .header(header::CONTENT_TYPE, "text/markdown")
                .body(Body::from(upload_bytes.clone()))
                .unwrap(),
        )
        .await;
    assert_eq!(upload_resp.status(), StatusCode::CREATED);
    let upload_body = response_json(upload_resp).await;
    let item_id = upload_body["item"]["itemId"].as_str().unwrap().to_owned();
    {
        let reqs = hub_state.requests.lock().unwrap();
        let up_req = reqs
            .iter()
            .find(|r| {
                r.method == "POST" && r.path == format!("/api/v1/projects/{PROJ_1_ID}/knowledge")
            })
            .expect("upload forwarded to Hub");
        assert_eq!(up_req.raw_body, upload_bytes);
        assert_eq!(
            up_req.headers.get(HEADER_FILE_NAME).map(String::as_str),
            Some("architecture%20v1.md")
        );
    }

    // 3. List knowledge forwards query/limit/cursor
    let list_resp = app
        .send(user_req(
            Method::GET,
            &format!(
                "/api/enterprise/projects/{PROJ_1_ID}/knowledge?query=arch&limit=10&cursor=c1"
            ),
            &token,
            None,
        ))
        .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = response_json(list_resp).await;
    assert_eq!(list_body["storage"]["configured"], json!(true));
    assert_eq!(list_body["items"].as_array().unwrap().len(), 1);
    {
        let reqs = hub_state.requests.lock().unwrap();
        let list_req = reqs
            .iter()
            .find(|r| {
                r.method == "GET" && r.path == format!("/api/v1/projects/{PROJ_1_ID}/knowledge")
            })
            .expect("list forwarded to Hub");
        assert_eq!(
            list_req.query.as_deref(),
            Some("query=arch&limit=10&cursor=c1")
        );
    }

    // 4. GET content binary & text modes preserve headers
    hub_state.knowledge_binary_content.lock().unwrap().insert(
        item_id.clone(),
        (
            b"\x89PNG\r\n\x1a\nbinary-data".to_vec(),
            "image/png".to_owned(),
            r#"attachment; filename="diagram.png""#.to_owned(),
            Some("diagram.png".to_owned()),
        ),
    );
    hub_state.knowledge_text_content.lock().unwrap().insert(
        item_id.clone(),
        (
            StatusCode::OK,
            json!({
                "itemId": item_id,
                "fileName": "architecture v1.md",
                "mimeType": "text/markdown",
                "sizeBytes": 42,
                "content": "# Architecture",
                "truncated": false
            }),
        ),
    );

    let bin_resp = app
        .send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/knowledge/{item_id}?mode=binary"),
            &token,
            None,
        ))
        .await;
    assert_eq!(bin_resp.status(), StatusCode::OK);
    assert_eq!(
        bin_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        bin_resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some(r#"attachment; filename="diagram.png""#)
    );
    let bin_bytes = axum::body::to_bytes(bin_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bin_bytes.as_ref(), b"\x89PNG\r\n\x1a\nbinary-data");

    let text_resp = app
        .send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/knowledge/{item_id}?mode=text"),
            &token,
            None,
        ))
        .await;
    assert_eq!(text_resp.status(), StatusCode::OK);
    let text_body = response_json(text_resp).await;
    assert_eq!(text_body["content"], json!("# Architecture"));

    // 5. Save delivery to knowledge
    let dlv_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/deliveries/dlv-42/knowledge"),
            &token,
            Some(json!({})),
        ))
        .await;
    assert_eq!(dlv_resp.status(), StatusCode::CREATED);
    let dlv_body = response_json(dlv_resp).await;
    assert_eq!(dlv_body["item"]["sourceDeliveryId"], json!("dlv-42"));

    // 6. DELETE knowledge item
    let del_resp = app
        .send(user_req(
            Method::DELETE,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/knowledge/{item_id}"),
            &token,
            None,
        ))
        .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    // 7. Inbound `project.knowledge_changed` emits `enterprise.project.knowledge_changed` in event_log
    let ev_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            Some(json!({
                "hubEventId": "ev-kb-1",
                "eventType": "project.knowledge_changed",
                "payload": {
                    "projectId": PROJ_1_ID,
                    "itemId": "item-remote-1",
                    "action": "added"
                }
            })),
        ))
        .await;
    assert_eq!(ev_resp.status(), StatusCode::OK);
    let kb_event_payload: Value = sqlx::query_scalar(
        "SELECT payload FROM events WHERE topic = $1 AND payload->>'itemId' = 'item-remote-1' ORDER BY sequence DESC LIMIT 1",
    )
    .bind(event_topics::ENTERPRISE_PROJECT_KNOWLEDGE_CHANGED)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(kb_event_payload["projectId"], json!(PROJ_1_ID));
    assert_eq!(kb_event_payload["action"], json!("added"));

    hub_handle.abort();
}

#[tokio::test]
async fn task_2_2_project_schedules_crud_rollback_unsynced_retry_gate_and_inbound_event() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, secondary) = seed_enterprise_bots(&app.pool).await;

    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "mentionHandle": "Jarvis-Alice",
        "status": "AUTHORIZED"
    })];

    // Seed another member's schedule on Hub so list ordering & read-only GET can be verified
    hub_state.schedules.lock().unwrap().push(json!({
        "scheduleId": "sched-bob-1",
        "projectId": PROJ_1_ID,
        "seatId": SEAT_BOB_ID,
        "routineRef": "rt-bob-1",
        "botDisplayName": "Friday",
        "ownerMemberId": "member-bob",
        "ownerDisplayName": "Bob",
        "ownedByMe": false,
        "name": "Bob Weekly Sync",
        "promptSummary": "Post weekly metrics",
        "scheduleKind": "cron",
        "cronExpression": "0 10 * * 1",
        "timezone": "UTC",
        "status": "enabled",
        "updatedAt": Utc::now().to_rfc3339(),
    }));

    // 1. Before local project channel binding exists -> 409 project_channel_not_linked
    let unlinked_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            Some(json!({
                "name": "Daily Standup",
                "prompt": "Summarize progress",
                "scheduleKind": "cron",
                "cronExpressions": ["0 9 * * 1-5"]
            })),
        ))
        .await;
    assert_eq!(unlinked_resp.status(), StatusCode::CONFLICT);
    let unlinked_body = response_json(unlinked_resp).await;
    assert_eq!(
        unlinked_body["error"]["code"],
        json!("project_channel_not_linked")
    );

    // Link local project channel binding
    let collab_repo = Spec011CollabRepo::new(app.pool.clone());
    let binding = collab_repo
        .ensure_project_channel_binding(
            "ent-spec024-1",
            "hub-ch-proj-1",
            PROJ_1_ID,
            "Alpha Project",
            "member",
            &json!({ "channelKind": "project" }),
            Some(primary.id),
            None,
        )
        .await
        .unwrap();

    // 2. Hub registration failure on POST MUST roll back the local routine!
    *hub_state.fail_schedule_put.lock().unwrap() = true;
    let rollback_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            Some(json!({
                "name": "Will Rollback",
                "prompt": "Should not remain in DB",
                "scheduleKind": "interval",
                "intervalSeconds": 600,
                "botId": secondary.id
            })),
        ))
        .await;
    assert_eq!(rollback_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let local_count_after_rollback: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM routines WHERE trigger_config->>'projectId' = $1")
            .bind(PROJ_1_ID)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        local_count_after_rollback, 0,
        "failed Hub registration must roll back local routine"
    );
    *hub_state.fail_schedule_put.lock().unwrap() = false;

    // 3. Create schedule passing secondary botId -> MUST ignore client botId and bind to primary bot + local project channel
    let create_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            Some(json!({
                "name": "Daily Standup",
                "prompt": "Post daily standup update",
                "scheduleKind": "cron",
                "cronExpressions": ["0 9 * * 1-5"],
                "timezone": "Asia/Shanghai",
                "botId": secondary.id
            })),
        ))
        .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let create_body = response_json(create_resp).await;
    assert_eq!(create_body["hubSynced"], json!(true));
    let routine_id = create_body["routine"]["id"].as_str().unwrap().to_owned();
    assert_eq!(create_body["routine"]["bot_id"], json!(primary.id));
    assert_eq!(create_body["routine"]["executor_bot_id"], json!(primary.id));
    assert_eq!(
        create_body["routine"]["channel_id"],
        json!(binding.channel_id)
    );
    assert_eq!(
        create_body["routine"]["trigger_config"]["projectId"],
        json!(PROJ_1_ID)
    );
    assert_eq!(
        create_body["routine"]["trigger_config"]["seatId"],
        json!(SEAT_ALICE_ID)
    );
    assert_eq!(
        create_body["routine"]["trigger_config"]["hubSynced"],
        json!(true)
    );

    // 4. GET list puts own routine FIRST under `schedules` with localRoutine + hubSynced, followed by Bob's read-only schedule
    let list_resp = app
        .send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            None,
        ))
        .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = response_json(list_resp).await;
    let items = list_body["schedules"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["routineRef"], json!(routine_id));
    assert_eq!(items[0]["ownedByMe"], json!(true));
    assert_eq!(items[0]["hubSynced"], json!(true));
    assert!(items[0]["localRoutine"].is_object());
    assert_eq!(items[1]["routineRef"], json!("rt-bob-1"));
    assert_eq!(items[1]["ownedByMe"], json!(false));

    // 5. GET item for own vs other member
    let own_detail = response_json(
        app.send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}"),
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(own_detail["ownedByMe"], json!(true));
    assert!(own_detail["routine"].is_object());
    assert!(own_detail["executions"].is_array());
    assert_eq!(own_detail["schedule"]["routineRef"], json!(routine_id));

    let other_detail = response_json(
        app.send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/rt-bob-1"),
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(other_detail["ownedByMe"], json!(false));
    assert_eq!(other_detail["schedule"]["name"], json!("Bob Weekly Sync"));
    assert!(other_detail.get("routine").is_none());

    // 6. PATCH when Hub fails -> keeps local edit with hubSynced=false, retries on next GET list!
    *hub_state.fail_schedule_put.lock().unwrap() = true;
    let patch_resp = app
        .send(user_req(
            Method::PATCH,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}"),
            &token,
            Some(json!({ "name": "Daily Standup V2" })),
        ))
        .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patch_body = response_json(patch_resp).await;
    assert_eq!(patch_body["hubSynced"], json!(false));
    assert_eq!(patch_body["routine"]["name"], json!("Daily Standup V2"));

    // Restore Hub and list -> retry succeeds and hubSynced flips back to true!
    *hub_state.fail_schedule_put.lock().unwrap() = false;
    let list_after_retry = response_json(
        app.send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(
        list_after_retry["schedules"][0]["name"],
        json!("Daily Standup V2")
    );
    assert_eq!(list_after_retry["schedules"][0]["hubSynced"], json!(true));

    // 6b. Generic routine routes (PATCH / pause / resume) AND UpdateRoutine tool MUST sync Hub!
    let generic_patch_resp = app
        .send(user_req(
            Method::PATCH,
            &format!("/api/v0/routines/{routine_id}"),
            &token,
            Some(json!({ "name": "Daily Standup Generic PATCH" })),
        ))
        .await;
    assert_eq!(generic_patch_resp.status(), StatusCode::OK);
    let generic_patch_body = response_json(generic_patch_resp).await;
    assert_eq!(generic_patch_body["hubSynced"], json!(true));
    assert_eq!(
        hub_state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .find(|s| s["routineRef"] == json!(routine_id))
            .unwrap()["name"],
        json!("Daily Standup Generic PATCH")
    );

    let generic_pause_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/v0/routines/{routine_id}/pause"),
            &token,
            None,
        ))
        .await;
    assert_eq!(generic_pause_resp.status(), StatusCode::OK);
    assert_eq!(
        hub_state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .find(|s| s["routineRef"] == json!(routine_id))
            .unwrap()["status"],
        json!("disabled")
    );

    let generic_resume_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/v0/routines/{routine_id}/resume"),
            &token,
            None,
        ))
        .await;
    assert_eq!(generic_resume_resp.status(), StatusCode::OK);
    assert_eq!(
        hub_state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .find(|s| s["routineRef"] == json!(routine_id))
            .unwrap()["status"],
        json!("enabled")
    );

    // UpdateRoutine bot tool updating cron schedule must preserve projectId/seatId AND sync Hub
    let tool_upd_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "UpdateRoutine",
                "botId": primary.id,
                "arguments": {
                    "action": "update",
                    "id": routine_id,
                    "name": "Daily Standup Bot Tool",
                    "schedule": "0 10 * * 1-5"
                }
            })),
        ))
        .await;
    assert_eq!(tool_upd_resp.status(), StatusCode::OK);
    let tool_upd_body = response_json(tool_upd_resp).await;
    assert_eq!(tool_upd_body["hubSynced"], json!(true));
    assert_eq!(
        tool_upd_body["routine"]["trigger_config"]["projectId"],
        json!(PROJ_1_ID)
    );
    assert_eq!(
        tool_upd_body["routine"]["trigger_config"]["seatId"],
        json!(SEAT_ALICE_ID)
    );
    assert_eq!(
        hub_state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .find(|s| s["routineRef"] == json!(routine_id))
            .unwrap()["name"],
        json!("Daily Standup Bot Tool")
    );

    // 7. Toggle off & test-run
    let toggle_body = response_json(
        app.send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/toggle"),
            &token,
            Some(json!({ "enabled": false })),
        ))
        .await,
    )
    .await;
    assert_eq!(toggle_body["hubSynced"], json!(true));
    assert_eq!(toggle_body["routine"]["enabled"], json!(false));

    let test_run_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/test-run"),
            &token,
            None,
        ))
        .await;
    assert_eq!(test_run_resp.status(), StatusCode::ACCEPTED);
    let test_run_body = response_json(test_run_resp).await;
    assert_eq!(test_run_body["accepted"], json!(true));

    // 8. Internal worker gate: authorized -> allowed; revoked -> skipped_unauthorized; paused policy -> skipped_paused
    let gate_ok = response_json(
        app.send(internal_req(
            Method::POST,
            &format!(
                "/api/internal/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/check-gate"
            ),
            Some(json!({ "botId": primary.id, "seatId": SEAT_ALICE_ID })),
        ))
        .await,
    )
    .await;
    assert_eq!(gate_ok["allowed"], json!(true));
    assert_eq!(gate_ok["seatId"], json!(SEAT_ALICE_ID));

    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "status": "REVOKED"
    })];
    let gate_unauth = response_json(
        app.send(internal_req(
            Method::POST,
            &format!(
                "/api/internal/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/check-gate"
            ),
            Some(json!({ "botId": primary.id, "seatId": SEAT_ALICE_ID })),
        ))
        .await,
    )
    .await;
    assert_eq!(gate_unauth["allowed"], json!(false));
    assert_eq!(gate_unauth["skipStatus"], json!("skipped_unauthorized"));

    app.state
        .enterprise_policy
        .set_policy_state(SpacePolicyState::PausedUnverified);
    let gate_paused = response_json(
        app.send(internal_req(
            Method::POST,
            &format!(
                "/api/internal/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/check-gate"
            ),
            Some(json!({ "botId": primary.id, "seatId": SEAT_ALICE_ID })),
        ))
        .await,
    )
    .await;
    assert_eq!(gate_paused["allowed"], json!(false));
    assert_eq!(gate_paused["skipStatus"], json!("skipped_paused"));
    app.state
        .enterprise_policy
        .set_policy_state(SpacePolicyState::Active);

    // 9. Internal report-run forwards ProjectScheduleRunReport to Hub without errorSummary
    let report_resp = app
        .send(internal_req(
            Method::POST,
            &format!(
                "/api/internal/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/report-run"
            ),
            Some(json!({
                "botId": primary.id,
                "seatId": SEAT_ALICE_ID,
                "status": "succeeded",
                "nextRunAt": Utc::now().to_rfc3339()
            })),
        ))
        .await;
    assert_eq!(report_resp.status(), StatusCode::OK);
    {
        let reqs = hub_state.requests.lock().unwrap();
        assert!(reqs.iter().any(|r| {
            r.method == "POST"
                && r.path == format!("/api/v1/projects/{PROJ_1_ID}/schedules/{routine_id}/runs")
                && r.json_body["status"] == json!("succeeded")
                && r.json_body.get("errorSummary").is_none()
        }));
    }

    // 10. DELETE when Hub fails -> keeps local disabled + pendingDelete + hubSynced=false; retries on next GET list with ?seatId=!
    *hub_state.fail_schedule_delete.lock().unwrap() = true;
    let del_fail_body = response_json(
        app.send(user_req(
            Method::DELETE,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}"),
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(del_fail_body["hubSynced"], json!(false));
    assert_eq!(del_fail_body["pendingDelete"], json!(true));

    *hub_state.fail_schedule_delete.lock().unwrap() = false;
    let _ = app
        .send(user_req(
            Method::GET,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            None,
        ))
        .await;
    let remaining_after_retry_del: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM routines WHERE id = $1")
            .bind(Uuid::parse_str(&routine_id).unwrap())
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        remaining_after_retry_del, 0,
        "pending delete must finish removing local routine once Hub DELETE succeeds on retry"
    );

    // 10b. Generic DELETE /api/v0/routines/{id} on a project routine syncs Hub DELETE with ?seatId=
    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "status": "AUTHORIZED"
    })];
    let second_create = response_json(
        app.send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/schedules"),
            &token,
            Some(json!({
                "name": "Generic Delete Test",
                "prompt": "Check",
                "scheduleKind": "interval",
                "intervalSeconds": 600
            })),
        ))
        .await,
    )
    .await;
    let second_id = second_create["routine"]["id"].as_str().unwrap().to_owned();
    let gen_del_resp = app
        .send(user_req(
            Method::DELETE,
            &format!("/api/v0/routines/{second_id}"),
            &token,
            None,
        ))
        .await;
    assert_eq!(gen_del_resp.status(), StatusCode::OK);
    let gen_del_body = response_json(gen_del_resp).await;
    assert_eq!(gen_del_body["hubSynced"], json!(true));
    assert!(
        !hub_state
            .schedules
            .lock()
            .unwrap()
            .iter()
            .any(|s| s["routineRef"] == json!(second_id))
    );

    // 11. Inbound `project.schedule_changed` emits `enterprise.project.schedule_changed`
    let sched_ev_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/enterprise/collab/events",
            Some(json!({
                "hubEventId": "ev-sched-1",
                "eventType": "project.schedule_changed",
                "payload": {
                    "projectId": PROJ_1_ID,
                    "seatId": SEAT_BOB_ID,
                    "routineRef": "rt-bob-1",
                    "action": "paused"
                }
            })),
        ))
        .await;
    assert_eq!(sched_ev_resp.status(), StatusCode::OK);
    let sched_ev_payload: Value = sqlx::query_scalar(
        "SELECT payload FROM events WHERE topic = $1 AND payload->>'routineRef' = 'rt-bob-1' ORDER BY sequence DESC LIMIT 1",
    )
    .bind(event_topics::ENTERPRISE_PROJECT_SCHEDULE_CHANGED)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(sched_ev_payload["action"], json!("paused"));

    // 12. Real HTTP relay path (I2): two routine messages sharing the same `run_id` MUST both
    //     reach Hub with distinct `clientRequestId = run:{run_id}:{local_message_id}`!
    let server_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_addr = server_listener.local_addr().unwrap();
    let router = botseat_server::build_api_router(app.state.clone());
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(server_listener, router).await;
    });
    let chat_repo = botseat_db::Spec005ChatRepo::new(app.pool.clone());
    let shared_run_id = new_uuid_v7();
    let m1 = chat_repo
        .append_agent_message(
            binding.channel_id,
            Some(primary.id),
            None,
            "Routine message part 1",
            None,
            json!({}),
        )
        .await
        .unwrap()
        .0;
    let m2 = chat_repo
        .append_agent_message(
            binding.channel_id,
            Some(primary.id),
            None,
            "Routine message part 2",
            None,
            json!({}),
        )
        .await
        .unwrap()
        .0;
    let relay = HttpProjectReplyRelay::new(
        format!("http://{server_addr}"),
        Some("test-control-token".to_owned()),
    );
    relay
        .relay_primary_bot_reply(
            PROJ_1_ID,
            primary.id,
            binding.channel_id,
            Some(m1.id),
            shared_run_id,
            "Routine message part 1",
        )
        .await
        .expect("relay msg 1");
    relay
        .relay_primary_bot_reply(
            PROJ_1_ID,
            primary.id,
            binding.channel_id,
            Some(m2.id),
            shared_run_id,
            "Routine message part 2",
        )
        .await
        .expect("relay msg 2");
    {
        let posted = hub_state.project_messages.lock().unwrap();
        assert_eq!(
            posted.len(),
            2,
            "both messages from the same run_id must reach Hub as distinct messages"
        );
        assert_eq!(
            posted[0]["clientRequestId"],
            json!(format!("run:{shared_run_id}:{}", m1.id))
        );
        assert_eq!(
            posted[1]["clientRequestId"],
            json!(format!("run:{shared_run_id}:{}", m2.id))
        );
        assert_eq!(posted[0]["content"], json!("Routine message part 1"));
        assert_eq!(posted[1]["content"], json!("Routine message part 2"));
    }
    server_handle.abort();
    hub_handle.abort();
}

#[tokio::test]
async fn task_2_2_schedules_recover_after_restore_and_follow_primary_bot_change() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, secondary) = seed_enterprise_bots(&app.pool).await;
    let seat = |status: &str| {
        vec![json!({
            "seatId": SEAT_ALICE_ID,
            "projectId": PROJ_1_ID,
            "instanceId": "inst-alpha",
            "ownerMemberId": "member-alice",
            "status": status
        })]
    };
    *hub_state.seats.lock().unwrap() = seat("AUTHORIZED");
    let binding = Spec011CollabRepo::new(app.pool.clone())
        .ensure_project_channel_binding(
            "ent-spec024-1",
            "hub-ch-proj-1",
            PROJ_1_ID,
            "Alpha Project",
            "member",
            &json!({ "channelKind": "project" }),
            Some(primary.id),
            None,
        )
        .await
        .unwrap();
    let schedules_uri = format!("/api/enterprise/projects/{PROJ_1_ID}/schedules");
    let list = || async {
        response_json(
            app.send(user_req(Method::GET, &schedules_uri, &token, None))
                .await,
        )
        .await
    };
    let created = response_json(
        app.send(user_req(
            Method::POST,
            &schedules_uri,
            &token,
            Some(json!({
                "name": "Twice Daily",
                "prompt": "Report",
                "scheduleKind": "cron",
                "cronExpressions": ["0 9 * * *", "0 18 * * *"]
            })),
        ))
        .await,
    )
    .await;
    let routine_id = created["routine"]["id"].as_str().unwrap().to_owned();
    let hub_entry = || hub_state.schedules.lock().unwrap().first().cloned();
    assert_eq!(
        hub_entry().unwrap()["cronExpression"],
        json!("0 9 * * *; 0 18 * * *")
    );

    // Paused on Hub while the seat is unauthorized: left alone.
    hub_state.schedules.lock().unwrap()[0]["status"] = json!("paused");
    *hub_state.seats.lock().unwrap() = seat("REVOKED");
    assert_eq!(list().await["schedules"][0]["status"], json!("paused"));

    // Re-authorizing through the instance re-registers it.
    *hub_state.seats.lock().unwrap() = seat("AUTHORIZED");
    let authorized = app
        .send(user_req(
            Method::POST,
            &format!("/api/enterprise/projects/{PROJ_1_ID}/seats/{SEAT_ALICE_ID}/authorization"),
            &token,
            Some(json!({ "action": "authorize" })),
        ))
        .await;
    assert_eq!(authorized.status(), StatusCode::OK);
    assert_eq!(hub_entry().unwrap()["status"], json!("enabled"));

    // A row that Hub dropped is restored by the next list.
    hub_state.schedules.lock().unwrap().clear();
    let listed = list().await;
    assert_eq!(listed["schedules"][0]["routineRef"], json!(routine_id));
    assert_eq!(listed["schedules"][0]["hubSynced"], json!(true));

    // report-run on a missing row re-registers and retries once.
    hub_state.schedules.lock().unwrap().clear();
    let reported = app
        .send(internal_req(
            Method::POST,
            &format!(
                "/api/internal/enterprise/projects/{PROJ_1_ID}/schedules/{routine_id}/report-run"
            ),
            Some(json!({ "botId": primary.id, "seatId": SEAT_ALICE_ID, "status": "succeeded" })),
        ))
        .await;
    assert_eq!(reported.status(), StatusCode::OK);
    assert!(hub_entry().is_some());

    // Switching the primary bot rebinds the routine and registers it as the new bot.
    for (bot_id, is_primary) in [(primary.id, false), (secondary.id, true)] {
        sqlx::query("UPDATE bots SET is_primary = $2 WHERE id = $1")
            .bind(bot_id)
            .bind(is_primary)
            .execute(&app.pool)
            .await
            .unwrap();
    }
    hub_state.requests.lock().unwrap().clear();
    let listed = list().await;
    assert_eq!(listed["schedules"][0]["hubSynced"], json!(true));
    assert_eq!(
        listed["schedules"][0]["localRoutine"]["bot_id"],
        json!(secondary.id)
    );
    assert_eq!(
        listed["schedules"][0]["localRoutine"]["executor_bot_id"],
        json!(secondary.id)
    );
    assert!(hub_state.requests.lock().unwrap().iter().any(|r| {
        r.method == "PUT" && r.headers.get(HEADER_BOT_ID) == Some(&secondary.id.to_string())
    }));
    let members: Vec<Uuid> =
        sqlx::query_scalar("SELECT bot_id FROM channel_members WHERE channel_id = $1")
            .bind(binding.channel_id)
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(members, vec![secondary.id]);
    hub_handle.abort();
}

#[tokio::test]
async fn task_2_3_knowledge_tools_seat_gate_text_truncation_and_workspace_download() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, _token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, secondary) = seed_enterprise_bots(&app.pool).await;

    // Bind local project channel so `projectId` can default from channelId context
    let collab_repo = Spec011CollabRepo::new(app.pool.clone());
    let binding = collab_repo
        .ensure_project_channel_binding(
            "ent-spec024-1",
            "hub-ch-proj-1",
            PROJ_1_ID,
            "Alpha Project",
            "member",
            &json!({ "channelKind": "project" }),
            Some(primary.id),
            None,
        )
        .await
        .unwrap();

    // 0. Invalid (non-UUID / traversal) projectId or itemId rejected with 400 BEFORE hitting Hub
    let bad_proj_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceListKnowledge",
                "botId": primary.id,
                "arguments": { "projectId": "../other-project" }
            })),
        ))
        .await;
    assert_eq!(bad_proj_resp.status(), StatusCode::BAD_REQUEST);
    let bad_item_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "itemId": "../../secret" }
            })),
        ))
        .await;
    assert_eq!(bad_item_resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        hub_state.requests.lock().unwrap().is_empty(),
        "invalid UUID args must be rejected before calling Hub"
    );

    // 1. Secondary (non-primary) bot is rejected with 403 primary_bot_required
    for tool in ["ProjectSpaceListKnowledge", "ProjectSpaceReadKnowledge"] {
        let resp = app
            .send(internal_req(
                Method::POST,
                "/api/internal/tools/call",
                Some(json!({
                    "toolName": tool,
                    "botId": secondary.id,
                    "channelId": binding.channel_id,
                    "arguments": { "itemId": ITEM_TXT_ID }
                })),
            ))
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let body = response_json(resp).await;
        assert_eq!(body["error"]["code"], json!("primary_bot_required"));
    }

    // 2. Unauthorized seat (`PENDING_AUTHORIZATION`) -> clear 403 `seat_not_authorized` WITHOUT calling Hub `/knowledge` or `/content`!
    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "status": "PENDING_AUTHORIZATION"
    })];
    let unauth_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "itemId": ITEM_TXT_ID }
            })),
        ))
        .await;
    assert_eq!(unauth_resp.status(), StatusCode::FORBIDDEN);
    let unauth_body = response_json(unauth_resp).await;
    assert_eq!(unauth_body["error"]["code"], json!("seat_not_authorized"));
    {
        let reqs = hub_state.requests.lock().unwrap();
        assert!(
            !reqs.iter().any(|r| r.path.contains("/knowledge")),
            "unauthorized seat must NOT call Hub knowledge content endpoint"
        );
    }

    // 3. Authorize seat; seed knowledge items, >64 KiB text item, and two binary PDF items sharing the same filename
    *hub_state.seats.lock().unwrap() = vec![json!({
        "seatId": SEAT_ALICE_ID,
        "projectId": PROJ_1_ID,
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "status": "AUTHORIZED"
    })];
    *hub_state.knowledge_items.lock().unwrap() = vec![json!({
        "itemId": ITEM_TXT_ID,
        "projectId": PROJ_1_ID,
        "fileName": "guide.md",
        "mimeType": "text/markdown",
        "sizeBytes": 70000,
        "sha256": "aaa",
        "sourceKind": "UPLOAD",
        "canDelete": true,
        "createdAt": Utc::now().to_rfc3339(),
        "updatedAt": Utc::now().to_rfc3339()
    })];
    let big_text = "A".repeat(PROJECT_KNOWLEDGE_TEXT_MAX_BYTES + 500);
    hub_state.knowledge_text_content.lock().unwrap().insert(
        ITEM_TXT_ID.to_owned(),
        (
            StatusCode::OK,
            json!({
                "itemId": ITEM_TXT_ID,
                "fileName": "guide.md",
                "mimeType": "text/markdown",
                "sizeBytes": big_text.len() as i64,
                "content": big_text,
                "truncated": false
            }),
        ),
    );
    hub_state.knowledge_binary_content.lock().unwrap().insert(
        ITEM_TXT_ID.to_owned(),
        (
            b"raw-text-bytes".to_vec(),
            "text/markdown".to_owned(),
            r#"attachment; filename="../../evil:guide.md""#.to_owned(),
            None,
        ),
    );
    hub_state.knowledge_binary_content.lock().unwrap().insert(
        ITEM_PDF_ID.to_owned(),
        (
            b"%PDF-1.7 first report".to_vec(),
            "application/pdf".to_owned(),
            r#"attachment; filename="report.pdf""#.to_owned(),
            Some("report.pdf".to_owned()),
        ),
    );
    hub_state.knowledge_binary_content.lock().unwrap().insert(
        ITEM_PDF_2_ID.to_owned(),
        (
            b"%PDF-1.7 second report".to_vec(),
            "application/pdf".to_owned(),
            r#"attachment; filename="report.pdf""#.to_owned(),
            Some("report.pdf".to_owned()),
        ),
    );

    // 4. ProjectSpaceListKnowledge infers projectId from channelId and forwards query & limit
    let list_tool_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceListKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "query": "guide", "limit": 5 }
            })),
        ))
        .await;
    assert_eq!(list_tool_resp.status(), StatusCode::OK);
    let list_tool_body = response_json(list_tool_resp).await;
    assert_eq!(list_tool_body["ok"], json!(true));
    assert_eq!(list_tool_body["projectId"], json!(PROJ_1_ID));
    assert_eq!(list_tool_body["items"][0]["itemId"], json!(ITEM_TXT_ID));

    // 5. ProjectSpaceReadKnowledge on text item -> enforces <= 64 KiB + truncated=true
    let read_txt_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "itemId": ITEM_TXT_ID }
            })),
        ))
        .await;
    assert_eq!(read_txt_resp.status(), StatusCode::OK);
    let read_txt_body = response_json(read_txt_resp).await;
    assert_eq!(read_txt_body["mode"], json!("text"));
    assert_eq!(read_txt_body["truncated"], json!(true));
    assert_eq!(
        read_txt_body["content"].as_str().unwrap().len(),
        PROJECT_KNOWLEDGE_TEXT_MAX_BYTES
    );

    // 6. ProjectSpaceReadKnowledge on non-text PDF (415 on mode=text) -> automatic workspace download
    let read_pdf_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "itemId": ITEM_PDF_ID }
            })),
        ))
        .await;
    assert_eq!(read_pdf_resp.status(), StatusCode::OK);
    let read_pdf_body = response_json(read_pdf_resp).await;
    assert_eq!(read_pdf_body["mode"], json!("workspace"));
    assert_eq!(
        read_pdf_body["workspacePath"],
        json!(format!("project-knowledge/{PROJ_1_ID}/report.pdf"))
    );
    let local_pdf_path = read_pdf_body["localPath"].as_str().unwrap();
    let written_pdf = tokio::fs::read(local_pdf_path).await.unwrap();
    assert_eq!(written_pdf, b"%PDF-1.7 first report");

    // 6b. Second same-name PDF item -> collision disambiguates as `{fileStem}-{itemId8}.{ext}` without overwriting first!
    let read_pdf2_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "channelId": binding.channel_id,
                "arguments": { "itemId": ITEM_PDF_2_ID }
            })),
        ))
        .await;
    assert_eq!(read_pdf2_resp.status(), StatusCode::OK);
    let read_pdf2_body = response_json(read_pdf2_resp).await;
    assert_eq!(
        read_pdf2_body["workspacePath"],
        json!(format!("project-knowledge/{PROJ_1_ID}/report-01960000.pdf"))
    );
    assert_eq!(
        tokio::fs::read(read_pdf2_body["localPath"].as_str().unwrap())
            .await
            .unwrap(),
        b"%PDF-1.7 second report"
    );
    assert_eq!(
        tokio::fs::read(local_pdf_path).await.unwrap(),
        b"%PDF-1.7 first report",
        "original file must not be overwritten on same-name collision"
    );

    // 7. ProjectSpaceReadKnowledge with saveToWorkspace=true sanitizes traversal filename
    let save_resp = app
        .send(internal_req(
            Method::POST,
            "/api/internal/tools/call",
            Some(json!({
                "toolName": "ProjectSpaceReadKnowledge",
                "botId": primary.id,
                "projectId": PROJ_1_ID,
                "arguments": { "itemId": ITEM_TXT_ID, "saveToWorkspace": true }
            })),
        ))
        .await;
    assert_eq!(save_resp.status(), StatusCode::OK);
    let save_body = response_json(save_resp).await;
    assert_eq!(save_body["mode"], json!("workspace"));
    assert_eq!(
        save_body["workspacePath"],
        json!(format!("project-knowledge/{PROJ_1_ID}/evil_guide.md"))
    );
    let written_txt = tokio::fs::read(save_body["localPath"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(written_txt, b"raw-text-bytes");

    // 8. Verify internal binary download endpoint works with primary bot + authorized seat
    let dl_ep = save_body["downloadEndpoint"].as_str().unwrap();
    let dl_resp = app.send(internal_req(Method::GET, dl_ep, None)).await;
    assert_eq!(dl_resp.status(), StatusCode::OK);
    let dl_bytes = axum::body::to_bytes(dl_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(dl_bytes.as_ref(), b"raw-text-bytes");

    // Verify canonical primary-bot headers on Hub knowledge calls
    {
        let reqs = hub_state.requests.lock().unwrap();
        let kb_req = reqs
            .iter()
            .find(|r| {
                r.method == "GET" && r.path == format!("/api/v1/projects/{PROJ_1_ID}/knowledge")
            })
            .expect("Hub knowledge list call recorded");
        assert_eq!(
            kb_req.headers.get(HEADER_BOT_ID).map(String::as_str),
            Some(primary.id.to_string().as_str())
        );
        assert_eq!(
            kb_req.headers.get(HEADER_INSTANCE_ID).map(String::as_str),
            Some("inst-alpha")
        );
        assert_eq!(
            kb_req.headers.get(HEADER_MEMBER_ID).map(String::as_str),
            Some("member-alice")
        );
    }

    hub_handle.abort();
}
